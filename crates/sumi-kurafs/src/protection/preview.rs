//! Explicit conversion planning. Never use a preview to authorize a write.
//! Counts describe mapped copies. Integrity is established separately.
use super::CopyPolicy;
use crate::{
    BLOCK, DamageKind, Disk, Error, FileRange, INLINE_MAX, MAX_FILE, ObjId, ObjKind, Pool, VolId,
    check::{checkpoint, finish},
    data::decode_extent,
    format::{BlockPtr, Key, STAGE6, TY_CLONE, TY_EXTENT, TY_INLINE, TY_INODE, history::Shared},
    health::Cut,
    object::Inode,
    pool::damaged,
    quota::VolumeUsage,
};

/// Allocation coverage of one committed live volume. Logical byte counts
/// include each clone. Physical counts include padding and deduplicate
/// shared extents. None of the counts certify readable data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub cut: Cut,
    pub policy: CopyPolicy,
    /// Existing quota charges and history-only usage at this same cut.
    pub usage: VolumeUsage,
    /// Logical file bytes held in SINGLE data.
    pub single: u64,
    /// Logical file bytes held in DUP data.
    pub duplicate: u64,
    /// Logical file bytes in duplicated metadata.
    pub inline: u64,
    /// Unallocated bytes. These four counts sum to usage.logical.
    pub holes: u64,
    /// Distinct live data stripes, in bytes.
    pub physical_data: u64,
    /// Subset of physical_data shared by more than one live mapping.
    pub shared_data: u64,
    /// Subset of physical_data also reached by active snapshots. May
    /// overlap shared_data. Older commit slots can hold more data.
    pub snapshot_held: u64,
    /// Live mappings with at least one quarantined replica.
    pub excluded_extents: u64,
    /// Live extent references whose profile differs from policy.
    pub remaining_extents: u64,
    /// Gross new data bytes for replacing those references individually.
    /// No assumed sharing or release of prior copies. Metadata, allocation
    /// feasibility and quota admission must be checked for each batch.
    pub replacement_data: u64,
    pub(crate) first: Option<(FileRange, BlockPtr)>,
}

const PAGE: u64 = BLOCK as u64;
const BATCH: usize = 32;

#[derive(Default)]
struct Physical {
    bytes: u64,
    held: u64,
}

fn add(total: &mut u64, n: u64) -> Result<(), Error> {
    *total = total.checked_add(n).ok_or(Error::TooBig)?;
    Ok(())
}

impl<D: Disk> Pool<D> {
    /// Explicit read-only walk of a stable, committed volume. Refuse an
    /// incomplete proof. No events, cache entries or queued repairs escape
    /// the private view. This is separate from inexpensive policy lookup.
    pub fn preview_conversion(&mut self, v: VolId) -> Result<Preview, Error> {
        self.usable()?;
        if !STAGE6 {
            return Err(Error::ReadOnly);
        }
        if self.policy.preview
            || self.uncommitted()
            || self.changing_membership(v)
            || self.history.submission_meta() != 0
            || self.history.audit_meta() != 0
        {
            return Err(Error::Busy);
        }
        let mut view = self.trial();
        view.store.set_read_only(true);
        // Preview and confirmation independently check every retained
        // root. Writable admission repeats the ownership check on restart.
        let root = Cut::of(&view)?.pool_root;
        finish(view.repair_authority(&root, None))?;
        finish(view.conversion_coverage(v, false))
    }

    pub(super) async fn conversion_coverage(
        &mut self,
        v: VolId,
        verify: bool,
    ) -> Result<Preview, Error> {
        let policy = self.copy_policy(v)?;
        if policy.volume == [0; 16]
            || self
                .vols
                .live
                .iter()
                .any(|(&id, vol)| id != v.0 && vol.uuid == policy.volume)
        {
            return Err(Error::Invalid);
        }
        let cut = Cut::of(self)?;
        // Read only this volume and its saved dead lists. Never follow
        // an old pool root or inspect an old slot here. A suspended
        // worker rechecks these roots before every poll.
        let usage = self.measure_steps(v).await?;
        let mut out = Preview {
            cut,
            policy,
            holes: usage.logical,
            usage,
            single: 0,
            duplicate: 0,
            inline: 0,
            physical_data: 0,
            shared_data: 0,
            snapshot_held: 0,
            excluded_extents: 0,
            remaining_extents: 0,
            replacement_data: 0,
            first: None,
        };
        let bad = damaged(cut.pool_root.addr, DamageKind::Tree);
        let mut extra = Physical::default();
        let mut current: Option<FileRange> = None;
        let mut from = Key {
            obj: 0,
            ty: 0,
            off: 0,
        };
        let to = Key {
            obj: self.vol(v)?.next_obj,
            ..from
        };
        let range = (v.0, 0)..=(v.0, u64::MAX);
        let latest = self
            .history
            .catalogue
            .rows
            .range(range.clone())
            .next_back()
            .map(|(_, s)| s.cut);
        loop {
            checkpoint().await;
            let items = self.vrange(v, &from, &to, BATCH)?;
            let Some((last, _)) = items.last() else {
                break;
            };
            from = if let Some(off) = last.off.checked_add(1) {
                Key { off, ..*last }
            } else {
                Key {
                    ty: last.ty.checked_add(1).ok_or(bad)?,
                    off: 0,
                    ..*last
                }
            };
            for (k, raw) in items {
                let (ptr, aliases) = match k.ty {
                    TY_INODE => {
                        let inode = Inode::decode(&raw).map_err(|_| bad)?;
                        if inode.kind == ObjKind::File && inode.size > MAX_FILE {
                            return Err(bad);
                        }
                        current = (inode.kind == ObjKind::File).then_some(FileRange {
                            volume: policy.volume,
                            object: ObjId(k.obj),
                            owner: inode.uid,
                            data_generation: inode.data_gen,
                            offset: 0,
                            length: inode.size,
                            snapshot: None,
                        });
                        continue;
                    }
                    TY_INLINE => {
                        let file = current.filter(|f| f.object.0 == k.obj).ok_or(bad)?;
                        let bytes = raw.len() as u64;
                        if file.length > INLINE_MAX as u64 || bytes > file.length {
                            return Err(bad);
                        }
                        add(&mut out.inline, bytes)?;
                        continue;
                    }
                    TY_CLONE => {
                        let row = Shared::decode(k, &raw).map_err(|_| bad)?;
                        (row.ptr, u64::from(row.count - 1))
                    }
                    TY_EXTENT => (decode_extent(k.off, &raw).map_err(|_| bad)?, 0),
                    _ => continue,
                };
                let map = self.store.chunks();
                let stripes = map.locate(ptr.addr, ptr.blocks).map_err(|_| bad)?;
                let copies = if stripes[1].is_some() { 2u8 } else { 1 };
                let bytes = u64::from(ptr.blocks) * PAGE;
                let physical = bytes * u64::from(copies);
                let catalogue = &self.history.catalogue;
                // The latest cut is enough for ordinary live lifetime
                // intervals. A purge can leave holes in that membership.
                let held = if catalogue.spans.contains_key(&ptr.addr) {
                    catalogue
                        .rows
                        .range(range.clone())
                        .any(|(_, s)| catalogue.holds(v.0, ptr, s.cut, u64::MAX))
                } else {
                    latest.is_some_and(|cut| ptr.birth <= cut)
                };
                if aliases != 0 {
                    add(&mut out.shared_data, physical)?;
                    add(&mut extra.bytes, physical * aliases)?;
                    if held {
                        add(&mut extra.held, physical * aliases)?;
                    }
                    continue;
                }
                let mut file = current
                    .filter(|f| {
                        f.object.0 == k.obj && f.length > INLINE_MAX as u64 && k.off < f.length
                    })
                    .ok_or(bad)?;
                file.offset = k.off;
                let logical = bytes.min(file.length - k.off);
                if copies == 1 {
                    add(&mut out.single, logical)?;
                } else {
                    add(&mut out.duplicate, logical)?;
                }
                add(&mut out.physical_data, physical)?;
                if held {
                    add(&mut out.snapshot_held, physical)?;
                }
                if stripes
                    .into_iter()
                    .flatten()
                    .any(|at| map.excluded(at, u64::from(ptr.blocks)))
                {
                    add(&mut out.excluded_extents, 1)?;
                }
                if verify {
                    checkpoint().await;
                    let observed = self.store.inspect_replicas(&ptr, None)?;
                    if observed.faults.iter().any(Option::is_some) || observed.bytes.is_err() {
                        return Err(Error::Busy);
                    }
                }
                if copies != policy.copies {
                    out.first.get_or_insert((file, ptr));
                    add(&mut out.remaining_extents, 1)?;
                    add(&mut out.replacement_data, bytes * u64::from(policy.copies))?;
                }
            }
        }
        for n in [out.inline, out.single, out.duplicate] {
            out.holes = out.holes.checked_sub(n).ok_or(bad)?;
        }
        out.physical_data = out.physical_data.checked_sub(extra.bytes).ok_or(bad)?;
        out.snapshot_held = out.snapshot_held.checked_sub(extra.held).ok_or(bad)?;
        Ok(out)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests {
    use super::*;
    use crate::{
        BIG, BLOCK, Disk, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, ROOT_OBJ,
        SnapshotKind, SnapshotRequest, VolumeKind,
        format::ledger::{Device, Exclusion, Ledger, Reason},
        sim::{Attempt, SimDisk},
    };
    use alloc::vec;
    type P = Pool<SimDisk>;
    const PAGE: u64 = BLOCK as u64;
    const OWNER: Owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    const DEV: Device = Device {
        pool: [1; 16],
        device: [2; 16],
        blocks: MIN_POOL_BYTES / PAGE,
    };
    fn fresh() -> (P, VolId, ObjId) {
        let mut p = Pool::format(
            SimDisk::new(MIN_POOL_BYTES),
            &FormatOptions {
                pool_uuid: DEV.pool,
                device_uuid: DEV.device,
                install_uuid: [0x49; 16],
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
    fn reads_only(p: &mut P) {
        let ops = p.disk_mut().take_attempts();
        assert!(!ops.is_empty());
        assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
    }
    #[test]
    fn preview_counts_copies_per_mapping_and_physical_holds_once() {
        let (mut p, v, f) = fresh();
        let g = p.clone_file(v, f, ROOT_OBJ, b"other", OWNER, 3).unwrap();
        let point = p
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
        let reader = p.open_snapshot(point).unwrap();
        let one = p.copy_policy(v).unwrap();
        let two = p.set_copy_policy(v, one, 2, false, 5).unwrap();
        p.write(v, f, 2 * PAGE, &[1; 7], 6).unwrap();
        let small = p
            .create(v, ROOT_OBJ, b"tiny", ObjKind::File, OWNER, 6)
            .unwrap();
        p.write(v, small, 0, b"abc", 6).unwrap();
        p.commit(6).unwrap();
        p.set_size(v, small, 9, 6).unwrap();
        p.commit(6).unwrap();
        let cut = Cut::of(&p).unwrap();
        let usage = p.volume_usage(v, cut.commit).unwrap();
        assert!(usage.history > 0);
        let ptr = p.file_reference(v, g, 0).unwrap().unwrap().0;
        let queue = p.repair_status();
        p.disk_mut().start_attempts();
        let up = p.preview_conversion(v).unwrap();
        reads_only(&mut p);
        assert_eq!(p.repair_status(), queue);
        assert_eq!(Cut::of(&p), Ok(cut));
        assert_eq!((up.cut, up.policy, up.usage), (cut, two, usage));
        assert_eq!(
            (up.single, up.duplicate, up.inline, up.holes),
            (PAGE * 2, 7, 3, PAGE + 6)
        );
        assert_eq!(
            (up.physical_data, up.shared_data, up.snapshot_held),
            (3 * PAGE, PAGE, PAGE)
        );
        assert_eq!((up.remaining_extents, up.replacement_data), (2, 4 * PAGE));
        let (file, from) = up.first.unwrap();
        assert_eq!(
            (
                file.object,
                file.owner,
                file.volume,
                file.length,
                file.offset,
                from
            ),
            (f, 7, one.volume, 2 * PAGE + 7, 0, ptr)
        );
        assert_eq!(file.data_generation, p.stat(v, f).unwrap().data_gen);
        p.set_copy_policy(v, two, 1, true, 7).unwrap();
        let down = p.preview_conversion(v).unwrap();
        assert_eq!((down.remaining_extents, down.replacement_data), (1, PAGE));
        assert_eq!(down.first.unwrap().0.offset, 2 * PAGE);
        let mut read = [0; BLOCK];
        assert_eq!(p.snapshot_read(&reader, f, 0, &mut read), Ok(BLOCK));
        assert_eq!(read, [7; BLOCK]);
        drop(reader);
        let mut reopened = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
        assert_eq!(reopened.preview_conversion(v), Ok(down));
    }

    #[test]
    fn preview_reaches_mismatches_after_the_first_page_and_counts_whole_big_units() {
        let (mut p, v, f) = fresh();
        let double = p
            .set_copy_policy(v, p.copy_policy(v).unwrap(), 2, false, 3)
            .unwrap();
        let unit = PAGE * u64::from(BIG);
        p.write(v, f, unit, &vec![0x4a; unit as usize], 4).unwrap();
        // Put the mismatched BIG extent beyond the first page of keys.
        p.commit(4).unwrap();
        p.set_copy_policy(v, double, 1, true, 5).unwrap();
        for i in 1..u64::from(BIG) {
            p.write(v, f, i * PAGE, &[9; BLOCK], 6).unwrap();
        }
        p.commit(6).unwrap();
        let out = p.preview_conversion(v).unwrap();
        assert_eq!((out.single, out.duplicate, out.holes), (unit, unit, 0));
        assert_eq!((out.remaining_extents, out.replacement_data), (1, unit));
        let (file, ptr) = out.first.unwrap();
        assert_eq!((file.offset, ptr.blocks), (unit, BIG));
    }
    #[test]
    fn preview_rejects_dirty_or_incomplete_views_without_publishing() {
        let (mut p, v, f) = fresh();
        p.write(v, f, 0, &[9; BLOCK], 3).unwrap();
        assert_eq!(p.preview_conversion(v), Err(Error::Busy));
        p.commit(3).unwrap();
        let ptr = p.vol(v).unwrap().disk_root.unwrap();
        let [a, b] = p
            .store
            .chunks()
            .locate(ptr.addr, 1)
            .unwrap()
            .map(Option::unwrap);
        let status = p.repair_status();
        p.disk_mut().start_attempts();
        p.disk_mut().corrupt(a * PAGE, &[1]);
        let valid = p.preview_conversion(v).unwrap();
        assert_eq!((valid.remaining_extents, valid.first), (0, None));
        p.disk_mut().corrupt(b * PAGE, &[1]);
        assert!(p.preview_conversion(v).is_err());
        reads_only(&mut p);
        assert_eq!(p.repair_status(), status);
        assert!(!p.is_failed());
    }

    #[test]
    fn preview_refuses_private_clone_prefix_ambiguous_volume_and_old_root() {
        let (mut p, v, f) = fresh();
        let earlier = p.last_commit();
        for i in 1..=16 {
            p.write(v, f, i * 2 * PAGE, &[9; BLOCK], 3).unwrap();
        }
        p.commit(3).unwrap();
        let mut job = p.begin_clone(v, f, ROOT_OBJ, b"other", OWNER, 4).unwrap();
        assert_eq!(p.advance_clone(&mut job, 4, |_| Ok(())), Ok(None));
        let cut = Cut::of(&p).unwrap();
        assert_eq!(p.preview_conversion(v), Err(Error::Busy));
        drop(job);
        assert_eq!(p.preview_conversion(v), Err(Error::Busy));
        assert_eq!(Cut::of(&p), Ok(cut));
        let mut old = Pool::open_at(p.into_disk(), earlier, Mode::ReadOnly).unwrap();
        old.disk_mut().start_attempts();
        assert!(old.preview_conversion(v).is_err());
        reads_only(&mut old);
        let (mut p, v, _) = fresh();
        p.create_volume("other", [3; 16], VolumeKind::File, OWNER, 3)
            .unwrap();
        p.commit(3).unwrap();
        assert_eq!(p.preview_conversion(v), Err(Error::Invalid));
    }
    #[test]
    fn preview_reports_excluded_mappings_without_treating_them_as_missing_allocations() {
        let (mut p, v, f) = fresh();
        let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
        let start = p.store.chunks().locate(ptr.addr, 1).unwrap()[0].unwrap();
        let ledger = Ledger {
            generation: 2,
            exclusions: vec![Exclusion {
                start,
                blocks: 1,
                incident: 1,
                occurrences: 2,
                reason: Reason::Io,
            }],
        };
        let mut d = p.into_disk();
        for at in DEV.pages().unwrap() {
            d.write(at * PAGE, &ledger.encode(DEV, at).unwrap())
                .unwrap();
            d.flush().unwrap();
        }
        let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
        p.disk_mut().start_attempts();
        let out = p.preview_conversion(v).unwrap();
        assert_eq!(
            (out.single, out.excluded_extents, out.remaining_extents),
            (PAGE, 1, 0)
        );
        reads_only(&mut p);
    }
}
