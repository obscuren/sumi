//! A single live extent replacement in a disposable publication trial.

use super::*;
use crate::{format::STAGE6, quota::Trial};

impl Pool<Trial<'_>> {
    /// The caller proves retained ownership, supplies verified source bytes
    /// and authorizes any change of profile. Discard the trial on any error.
    /// Quota checks, destination readback and publication follow separately.
    pub(crate) fn replace_extent(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        from: BlockPtr,
        kind: ChunkKind,
        bytes: &[u8],
    ) -> Result<BlockPtr, Error> {
        self.writable()?;
        if !STAGE6 {
            return Err(Error::ReadOnly);
        }
        if self.has_background_work()
            || self.stage_on(vol)
            || self.space_rebuilt.is_some()
            || self.ring.blind()
            || !self.store.space().held().is_empty()
        {
            return Err(Error::Busy);
        }
        // file_reference requires a published view, decodes the shape at
        // this exact offset and checks any shared count against the pointer.
        let Some((current, count)) = self.file_reference(vol, obj, offset)? else {
            return Err(Error::Busy);
        };
        if current != from {
            return Err(Error::Busy);
        }
        let inode = self.file_inode(vol, obj)?;
        let old = self.store.space().release_kind(from.addr, from.blocks);
        if inode.size <= INLINE_MAX as u64
            || offset >= inode.size
            || from.birth == 0
            || from.birth > self.last_commit()
            || !old.is_some_and(ChunkKind::is_data)
            || self.store.space().is_logged(from.addr, from.blocks)
        {
            return Err(bad(vol, obj, from.addr));
        }
        // A relocation can preserve a stronger existing profile. A
        // conversion must target the current policy.
        let policy = self.data_kind(vol)?;
        let preserving_dup = kind == ChunkKind::DataDup && old == Some(kind);
        if (kind != policy && !preserving_dup)
            || bytes.len() != usize::from(from.blocks) * BLOCK
            || blake3::hash(bytes).as_bytes() != &from.checksum
        {
            return Err(Error::Invalid);
        }

        let blocks = u64::from(from.blocks);
        let mut need = Need::call(blocks, 1);
        if kind == ChunkKind::DataDup {
            need.dup = blocks;
            need.data = 0;
        }
        let releases = Releases {
            total: 1,
            shared: u64::from(count > 1),
        };
        // The isolated emergency allocator has no access to ordinary
        // DATA or META. Spend only its recovery budget, without requiring
        // the ordinary freeing margin a second time inside that budget.
        let purpose = if self.store.space().using_emergency() {
            Purpose::Freeing
        } else {
            Purpose::Normal
        };
        self.reserve_volume(vol, need, releases, purpose)?;
        if from.blocks == BIG && !self.store.space().big_fits_for(kind, BIG) {
            return Err(Error::NoSpace);
        }
        // Keep the entire old allocation held while placing the new unit.
        // The usual volume phase decrements the shared count or transfers
        // the final reference to history or pending, including wipe flags.
        let birth = self.next_commit()?;
        let to = self
            .store
            .write_new(kind, bytes, birth, 0, KIND_DATA, Purpose::Freeing)?;
        if to.addr.abs_diff(from.addr) < blocks {
            return Err(Error::Invalid);
        }
        self.vput(vol, extent_key(obj, offset), &encode_extent(&to))?;
        self.let_go(vol, from)?;
        Ok(to)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests {
    use super::*;
    use crate::{
        FormatOptions, MIN_POOL_BYTES, Owner, ROOT_OBJ, SnapshotKind, SnapshotRequest,
        sim::{Attempt, SimDisk},
    };

    const OWNER: Owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };

    fn fixture(kind: VolumeKind, bytes: &[u8]) -> (Pool<SimDisk>, VolId, ObjId, BlockPtr) {
        let mut p = Pool::format(
            SimDisk::new(MIN_POOL_BYTES),
            &FormatOptions {
                pool_uuid: [1; 16],
                device_uuid: [2; 16],
                install_uuid: [0x49; 16],
                now_ns: 1,
            },
        )
        .unwrap();
        let v = p.create_volume("v", [3; 16], kind, OWNER, 2).unwrap();
        let f = p
            .create(v, ROOT_OBJ, b"a", ObjKind::File, OWNER, 2)
            .unwrap();
        p.write(v, f, 0, bytes, 2).unwrap();
        p.commit(2).unwrap();
        let (old, count) = p.file_reference(v, f, 0).unwrap().unwrap();
        assert_eq!(count, 1);
        (p, v, f, old)
    }

    #[test]
    fn service_replacement_keeps_metadata_and_retires_both_old_copies_for_wipe() {
        let body = [0x73; BLOCK];
        let (mut p, v, f, old) = fixture(VolumeKind::Service, &body);
        let before = p.stat(v, f).unwrap();
        let prior = p.last_commit();
        p.disk_mut().start_attempts();
        let mut trial = p.trial();
        let new = trial
            .replace_extent(v, f, 0, old, ChunkKind::DataDup, &body)
            .unwrap();
        assert_ne!(old.addr, new.addr);
        assert_eq!(new.birth, prior + 1);
        assert_eq!(trial.last_commit(), prior);
        assert_eq!(trial.commit(3), Ok(new.birth));
        assert_eq!(trial.stat(v, f), Ok(before));
        assert_eq!(trial.file_reference(v, f, 0), Ok(Some((new, 1))));
        assert!(trial.store.space().wipes(old.addr));
        assert_eq!(
            trial.store.space().pending().get(&(new.birth, old.addr)),
            Some(&old.blocks)
        );
        assert_eq!(trial.overruns(), 0);
        assert!(trial.check().unwrap().is_clean());
        let placements = trial.store.chunks().locate(new.addr, new.blocks).unwrap();
        let writes = trial.into_disk().into_writes();
        for at in placements.map(Option::unwrap) {
            assert_eq!(writes[&(at * PAGE)], body);
        }
        assert!(
            p.disk_mut()
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
        assert_eq!(p.file_reference(v, f, 0), Ok(Some((old, 1))));
    }

    #[test]
    fn replacing_a_shared_big_extent_preserves_the_clone_and_snapshot() {
        let body = vec![0x42; WINDOW as usize];
        let (mut p, v, f, old) = fixture(VolumeKind::File, &body);
        let g = p.clone_file(v, f, ROOT_OBJ, b"b", OWNER, 3).unwrap();
        let saved = p
            .create_snapshot_set(
                SnapshotRequest {
                    members: &[v],
                    principal: 7,
                    set: [4; 16],
                    kind: SnapshotKind::Manual,
                    utc_ns: Some(4),
                    bucket: 0,
                    label: b"",
                },
                4,
                || Ok([5; 16]),
            )
            .unwrap()
            .members[0];
        let vol = p.vol_mut(v).unwrap();
        vol.room.copies = 2;
        vol.room.policy_generation += 1;
        vol.dirty = true;
        p.commit(5).unwrap();
        assert_eq!(p.file_reference(v, f, 0), Ok(Some((old, 2))));
        let before = p.stat(v, f).unwrap();
        let mut trial = p.trial();
        let new = trial
            .replace_extent(v, f, 0, old, ChunkKind::DataDup, &body)
            .unwrap();
        trial.commit(6).unwrap();
        assert_eq!(trial.stat(v, f), Ok(before));
        assert_eq!(new.blocks, BIG);
        assert!(trial.store.chunks().locate(new.addr, BIG).unwrap()[1].is_some());
        assert_eq!(trial.file_reference(v, f, 0), Ok(Some((new, 1))));
        assert_eq!(trial.file_reference(v, g, 0), Ok(Some((old, 1))));
        let reader = trial.open_snapshot(saved).unwrap();
        let mut bytes = vec![0; body.len()];
        assert_eq!(
            trial.snapshot_read(&reader, f, 0, &mut bytes),
            Ok(body.len())
        );
        assert_eq!(bytes, body);
        assert_eq!(trial.overruns(), 0);
        assert!(trial.check().unwrap().is_clean());
    }

    #[test]
    fn stale_identity_bad_bytes_and_weaker_policy_fail_before_reservation() {
        let body = [0x65; BLOCK];
        let (mut p, v, f, old) = fixture(VolumeKind::Service, &body);
        let mut trial = p.trial();
        let before = trial.store.space().reserved();
        let dup = ChunkKind::DataDup;
        let mut wrong = body;
        wrong[BLOCK - 1] ^= 1;
        for (off, ptr, kind, bytes) in [
            (0, old, dup, &wrong[..]),
            (0, old, dup, &body[..BLOCK - 1]),
            (PAGE, old, dup, &body),
            (
                0,
                BlockPtr {
                    birth: old.birth + 1,
                    ..old
                },
                dup,
                &body,
            ),
            (0, old, ChunkKind::Data, &body),
            (0, old, ChunkKind::Meta, &body),
        ] {
            assert!(trial.replace_extent(v, f, off, ptr, kind, bytes).is_err());
            assert_eq!(trial.store.space().reserved(), before);
            assert!(!trial.uncommitted());
        }
        assert!(trial.into_disk().into_writes().is_empty());
        p.write(v, f, 0, b"x", 3).unwrap();
        assert_eq!(
            p.trial().replace_extent(v, f, 0, old, dup, &body),
            Err(Error::Busy)
        );
    }
}
