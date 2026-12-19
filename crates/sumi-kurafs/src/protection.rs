//! Volume policy governs future allocations. Each existing extent keeps
//! the protection recorded by the chunk map of its own root.
mod preview;
pub use preview::Preview;

mod record;
pub use record::Conversion;
pub(crate) use record::TY_CONVERSION;
mod worker;
pub use worker::{ConversionProgress, ConversionWorker};
mod control;
pub use control::ConversionAction;

use crate::{
    Disk, Error, Mode, Pool, VolId,
    allocator::{Need, Purpose},
    format::STAGE6,
    pool::checked_header,
};

/// The validated wall time a policy or conversion change is dated with, or
/// none. kurafsd passes 0 for an unset clock or one behind its mark; a time
/// before 2000 dates nothing, so the change keeps the last commit's time and
/// leaves the commit clock alone. Taken as `Some(0)` it would become the clock
/// the next raw commit counts from, and that commit would jump by its whole
/// raw time (`record_time`: a jump costs one step).
fn wall_stamp(now: u64) -> Option<u64> {
    (crate::snapshot::timing::START..u64::MAX)
        .contains(&now)
        .then_some(now)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyPolicy {
    pub volume: [u8; 16],
    pub copies: u8,
    pub generation: u64,
}

impl<D: Disk> Pool<D> {
    /// Read the configured count without walking any files.
    pub fn copy_policy(&self, v: VolId) -> Result<CopyPolicy, Error> {
        self.usable()?;
        self.check_attached(v)?;
        let vol = self.vol(v)?;
        Ok(CopyPolicy {
            volume: vol.uuid,
            copies: vol.room.copies,
            generation: vol.room.policy_generation,
        })
    }

    /// The caller must authorize administration of this volume and bind
    /// any reduction confirmation to this pool and the observed policy.
    /// A change retires any old job and never initiates a conversion.
    pub fn set_copy_policy(
        &mut self,
        v: VolId,
        expected: CopyPolicy,
        copies: u8,
        confirm_reduction: bool,
        now: u64,
    ) -> Result<CopyPolicy, Error> {
        self.writable()?;
        if !STAGE6 {
            return Err(Error::ReadOnly);
        }
        let current = self.copy_policy(v)?;
        self.maintenance_ready()?;
        if current != expected || self.stage_on(v) {
            return Err(Error::Busy);
        }
        if !matches!(copies, 1 | 2)
            || (copies < current.copies && !confirm_reduction)
            || current.volume == [0; 16]
            || self
                .vols
                .live
                .iter()
                .any(|(&id, vol)| id != v.0 && vol.uuid == current.volume)
        {
            return Err(Error::Invalid);
        }
        if copies == current.copies {
            return Ok(current);
        }
        let generation = current.generation.checked_add(1).ok_or(Error::Invalid)?;
        let gate = if checked_header(self.store.disk_mut()) == Ok(self.label) {
            self.confirm_ledger(Mode::ReadWrite)
        } else {
            Err(Error::ReadOnly)
        };
        self.settled(gate)?;

        // The descriptor is pool metadata. A refused change must not
        // spend the freeing margin or trigger early expiry of old roots.
        self.publish_verified(wall_stamp(now), None, |p| {
            p.store
                .space_mut()
                .reserve_quiet(Need::call(0, 0), Purpose::Normal)?;
            if p.history.records.conversions.contains_key(&v.0) {
                p.stage_conversion(v, None, Purpose::Normal)?;
            }
            let vol = p.vol_mut(v)?;
            vol.room.copies = copies;
            vol.room.policy_generation = generation;
            vol.dirty = true;
            Ok(None)
        })?;
        Ok(CopyPolicy {
            copies,
            generation,
            ..current
        })
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests {
    use super::*;
    use crate::{
        BIG, BLOCK, FormatOptions, MIN_POOL_BYTES, ObjId, ObjKind, Owner, ROOT_OBJ, SnapshotKind,
        SnapshotRequest, VolumeKind,
        quota::Limits,
        sim::{Attempt, Rng, SimDisk},
    };

    type P = Pool<SimDisk>;
    const OWNER: Owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    const PAGE: u64 = BLOCK as u64;
    const NEXT: u64 = BIG as u64 * PAGE;

    fn fresh() -> (P, VolId, ObjId) {
        let mut p = Pool::format(
            SimDisk::new(MIN_POOL_BYTES),
            &FormatOptions {
                pool_uuid: [1; 16],
                device_uuid: [2; 16],
                now_ns: 1,
            },
        )
        .unwrap();
        let v = p
            .create_volume("home/test", [3; 16], VolumeKind::File, OWNER, 2)
            .unwrap();
        let f = p
            .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, 2)
            .unwrap();
        p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
        p.commit(2).unwrap();
        (p, v, f)
    }

    fn copies(p: &mut P, v: VolId, f: ObjId, offset: u64) -> usize {
        let ptr = p.file_reference(v, f, offset).unwrap().unwrap().0;
        p.store
            .chunks()
            .locate(ptr.addr, ptr.blocks)
            .unwrap()
            .into_iter()
            .flatten()
            .count()
    }

    #[test]
    fn both_directions_change_only_future_allocations() {
        let (mut p, v, f) = fresh();
        let clone = p.clone_file(v, f, ROOT_OBJ, b"other", OWNER, 3).unwrap();
        let snapshot = p
            .create_snapshot_set(
                SnapshotRequest {
                    members: &[v],
                    principal: 7,
                    set: [4; 16],
                    kind: SnapshotKind::Manual,
                    label: b"",
                    utc_ns: Some(4),
                    bucket: 0,
                },
                4,
                || Ok([5; 16]),
            )
            .unwrap()
            .members[0];
        let reader = p.open_snapshot(snapshot).unwrap();
        let limits = Limits {
            limit: 128 * PAGE,
            reserve: 32 * PAGE,
            warning: 64 * PAGE,
        };
        let charge = p.set_limits(v, limits, 5).unwrap().charged();
        let old = p.file_reference(v, f, 0).unwrap();
        assert_eq!(old.unwrap().1, 2);
        let one = CopyPolicy {
            volume: [3; 16],
            copies: 1,
            generation: 1,
        };
        let two = CopyPolicy {
            copies: 2,
            generation: 2,
            ..one
        };
        let back = CopyPolicy {
            generation: 3,
            ..one
        };
        assert_eq!(p.set_copy_policy(v, one, 2, false, 6), Ok(two));
        assert_eq!(p.file_reference(v, clone, 0), Ok(old));
        assert_eq!(
            p.volume_usage(v, p.last_commit()).unwrap().charged(),
            charge
        );
        let mut saved = [0; BLOCK];
        assert_eq!(p.snapshot_read(&reader, f, 0, &mut saved), Ok(BLOCK));
        assert_eq!(saved, [7; BLOCK]);
        drop(reader);
        let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert_eq!(p.copy_policy(v), Ok(two));
        assert_eq!(p.file_reference(v, f, 0), Ok(old));
        assert_eq!(copies(&mut p, v, f, 0), 1);
        p.write(v, f, NEXT, &[8; BLOCK], 7).unwrap();
        p.commit(7).unwrap();
        assert_eq!(copies(&mut p, v, f, NEXT), 2);
        let dup = p.file_reference(v, f, NEXT).unwrap();
        let before = p.volume_usage(v, p.last_commit()).unwrap().charged();
        assert_eq!(p.set_copy_policy(v, two, 1, true, 8), Ok(back));
        let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert_eq!(p.copy_policy(v), Ok(back));
        assert_eq!(p.limits(v), Ok(limits));
        assert_eq!(
            p.volume_usage(v, p.last_commit()).unwrap().charged(),
            before
        );
        assert_eq!(p.file_reference(v, f, NEXT), Ok(dup));
        p.write(v, f, 2 * NEXT, &[9; BLOCK], 9).unwrap();
        p.commit(9).unwrap();
        assert_eq!(copies(&mut p, v, f, 2 * NEXT), 1);
        assert_eq!(copies(&mut p, v, f, NEXT), 2);
        assert_eq!(p.file_reference(v, clone, 0), Ok(old));
        assert!(p.check().unwrap().is_clean());
    }

    fn unchanged(
        p: &mut P,
        v: VolId,
        expected: CopyPolicy,
        copies: u8,
        confirm: bool,
        result: Result<CopyPolicy, Error>,
    ) {
        let before = p.last_commit();
        let policy = p.copy_policy(v);
        let reserved = p.store.space().reserved();
        p.disk_mut().start_attempts();
        assert_eq!(p.set_copy_policy(v, expected, copies, confirm, 10), result);
        assert_eq!(p.last_commit(), before);
        assert_eq!(p.copy_policy(v), policy);
        assert_eq!(p.store.space().reserved(), reserved);
        assert!(
            p.disk_mut()
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
    }

    #[test]
    fn no_op_invalid_stale_and_unconfirmed_requests_do_not_publish() {
        let (mut p, v, _) = fresh();
        let one = p.copy_policy(v).unwrap();
        unchanged(&mut p, v, one, 1, false, Ok(one));
        unchanged(&mut p, v, one, 3, true, Err(Error::Invalid));
        let wrong = CopyPolicy {
            volume: [9; 16],
            ..one
        };
        unchanged(&mut p, v, wrong, 2, true, Err(Error::Busy));
        let two = p.set_copy_policy(v, one, 2, false, 4).unwrap();
        unchanged(&mut p, v, two, 1, false, Err(Error::Invalid));
        let current = p.set_copy_policy(v, two, 1, true, 5).unwrap();
        unchanged(&mut p, v, one, 2, true, Err(Error::Busy));
        p.store.space_mut().protect(u64::MAX);
        unchanged(&mut p, v, current, 2, true, Err(Error::NoSpace));
        p.vol_mut(v).unwrap().room.policy_generation = u64::MAX;
        let last = p.copy_policy(v).unwrap();
        unchanged(&mut p, v, last, 2, true, Err(Error::Invalid));
    }

    #[test]
    fn dirty_and_partly_staged_files_remain_untouched() {
        let (mut p, v, f) = fresh();
        let one = p.copy_policy(v).unwrap();
        for i in 1..=16 {
            p.write(v, f, 2 * i * PAGE, &[7; BLOCK], 3).unwrap();
        }
        unchanged(&mut p, v, one, 2, false, Err(Error::Busy));
        p.commit(3).unwrap();
        let mut job = p.begin_clone(v, f, ROOT_OBJ, b"other", OWNER, 4).unwrap();
        assert_eq!(p.advance_clone(&mut job, 4, |_| Ok(())), Ok(None));
        assert!(p.stage_on(v));
        unchanged(&mut p, v, one, 2, false, Err(Error::Busy));
        assert!(p.advance_clone(&mut job, 5, |_| Ok(())).unwrap().is_some());
        p.prepare_home(v, OWNER.uid, 6).unwrap();
        unchanged(&mut p, v, one, 2, false, Err(Error::Busy));
    }

    #[test]
    fn a_failed_flush_stops_the_writer_and_the_last_complete_policy_survives() {
        let (mut p, v, _) = fresh();
        let prior = p.copy_policy(v).unwrap();
        p.disk_mut().fail_flush_after(0);
        assert!(p.set_copy_policy(v, prior, 2, false, 3).is_err());
        assert_eq!(p.copy_policy(v), Err(Error::Failed));
        let disk = p.into_disk().power_cut(&mut Rng::new(4));
        let mut p = Pool::open(disk, Mode::ReadOnly).unwrap();
        assert_eq!(p.copy_policy(v), Ok(prior));
        unchanged(&mut p, v, prior, 2, false, Err(Error::ReadOnly));
    }

    #[test]
    fn ambiguous_target_and_changed_maintenance_guards_refuse_without_writes() {
        let (mut p, v, _) = fresh();
        let policy = p.copy_policy(v).unwrap();
        let other = p
            .create_volume("other", policy.volume, VolumeKind::File, OWNER, 3)
            .unwrap();
        p.commit(3).unwrap();
        unchanged(&mut p, v, policy, 2, true, Err(Error::Invalid));
        assert_eq!(p.copy_policy(other), Ok(policy));

        let (mut p, v, _) = fresh();
        let second = crate::format::history::fence_blocks(MIN_POOL_BYTES / PAGE)[1];
        p.disk_mut().corrupt(second * PAGE, &[1]);
        p.disk_mut().start_attempts();
        assert_eq!(
            p.set_copy_policy(v, policy, 2, false, 4),
            Err(Error::ReadOnly)
        );
        assert!(p.is_failed());
        assert!(
            p.disk_mut()
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
    }

    #[test]
    fn lost_policy_slot_refuses_acknowledgment_and_requires_reopen() {
        use crate::ring::{recent_pos, slot_block};
        for copy in 0..2 {
            let (mut p, v, _) = fresh();
            let prior = p.copy_policy(v).unwrap();
            let next = p.last_commit() + 1;
            let block = slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(next));
            p.disk_mut().lose_next_write_at = Some(block * PAGE);
            assert!(p.set_copy_policy(v, prior, 2, false, 3).is_err());
            assert!(p.is_failed());
            let p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
            // The alternate copy landed. A fresh reader owns the result.
            assert_eq!(p.copy_policy(v).unwrap().copies, 2);
        }
    }
}
