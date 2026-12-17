//! A repair needs a verified parent and complete ownership, even for
//! a service volume without snapshots. The proof itself cannot repair.
#![cfg(feature = "stage6-fixtures")]

use super::pool::{MIB, S, copies, opts, tkey};
use super::volume::ROOT;
use crate::format::BlockPtr;
use crate::ring::{COPIES, RING_SLOTS, slot_block};
use crate::sim::{Attempt, SimDisk};
use crate::space::{decode_ptr, space_key};
use crate::{BLOCK, Disk, Error, Mode, ObjId, ObjKind, Pool, ROOT_OBJ, VolId, VolumeKind};

const PAGE: u64 = BLOCK as u64;

fn fixture() -> (Pool<SimDisk>, VolId, ObjId, BlockPtr) {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("service", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, 1);
    assert_eq!(copies(&p, &ptr).len(), 2);
    (p, v, f, ptr)
}

fn reads_only(disk: &mut SimDisk) {
    for op in disk.take_attempts() {
        assert!(matches!(op, Attempt::Read(..)), "unexpected {op:?}");
    }
}

fn prove(disk: &mut SimDisk, ptr: BlockPtr) -> Result<(), Error> {
    disk.start_attempts();
    let result = Pool::open(&mut *disk, Mode::ReadOnly)
        .unwrap()
        .verify_ownership(&ptr);
    reads_only(disk);
    result
}

#[test]
fn exact_parent_is_required_even_for_identical_bytes() {
    let (p, _, _, ptr) = fixture();
    let cb = p.store.chunks().chunk_blocks();
    let index = ptr.addr / cb;
    let bits = p.store.space().bitmap(index).unwrap();
    let free = (0..cb)
        .find(|b| bits[(b / 8) as usize] & (1 << (b % 8)) == 0)
        .unwrap();
    let orphan = BlockPtr {
        addr: index * cb + free,
        ..ptr
    };
    let source = copies(&p, &ptr);
    let targets = copies(&p, &orphan);
    let mut disk = p.into_disk();
    let mut bytes = [0; BLOCK];
    disk.read(source[0] * PAGE, &mut bytes).unwrap();
    for at in targets {
        disk.write(at * PAGE, &bytes).unwrap();
    }
    disk.flush().unwrap();
    disk.corrupt(source[0] * PAGE, &[1]);
    assert_eq!(prove(&mut disk, ptr), Ok(()));
    let mut wrong = ptr;
    wrong.checksum[0] ^= 1;
    assert!(prove(&mut disk, wrong).is_err());
    assert!(prove(&mut disk, orphan).is_err());
}

#[test]
fn retained_parent_counts_and_its_loss_blocks_even_an_unrelated_live_repair() {
    let (mut p, v, f, old) = fixture();
    let old_root = p.vol(v).unwrap().disk_root.unwrap();
    p.write(v, f, 0, &[9; BLOCK], 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let live = p.file_reference(v, f, 0).unwrap().unwrap().0;
    assert_ne!(old.addr, live.addr);
    assert_ne!(Some(old_root), p.vol(v).unwrap().disk_root);
    let old_metadata = copies(&p, &old_root);
    let damaged = copies(&p, &old)[1];
    let mut disk = p.into_disk();
    disk.corrupt(damaged * PAGE, &[1]);
    assert_eq!(prove(&mut disk, old), Ok(()));
    assert_eq!(prove(&mut disk, live), Ok(()));
    for at in old_metadata {
        disk.fail_reads(at * PAGE, PAGE);
    }
    assert!(prove(&mut disk, live).is_err());
    // The pending list still holds old's allocation without its parent.
    assert!(prove(&mut disk, old).is_err());
}

#[test]
fn blind_ring_position_blocks_repair_of_a_known_live_target() {
    let (p, _, _, ptr) = fixture();
    let blocks = p.label.pool_blocks;
    let mut disk = p.into_disk();
    for copy in 0..COPIES {
        disk.fail_reads(slot_block(blocks, copy, RING_SLOTS - 1) * PAGE, PAGE);
    }
    assert!(prove(&mut disk, ptr).is_err());
}

#[test]
fn unreadable_bitmap_cannot_be_skipped_for_repair() {
    let (mut p, _, _, ptr) = fixture();
    let index = ptr.addr / p.store.chunks().chunk_blocks();
    let item = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &space_key(index, 0))
        .unwrap()
        .unwrap();
    let page = decode_ptr(&item).unwrap();
    for at in copies(&p, &page) {
        p.disk_mut().fail_reads(at * PAGE, PAGE);
    }
    assert!(prove(&mut p.into_disk(), ptr).is_err());
}

#[test]
fn reachable_block_marked_free_cannot_authorize_repair() {
    let (mut p, _, _, ptr) = fixture();
    assert!(!p.flip_bit(ptr.addr).unwrap());
    p.test_put(tkey(1), b"publish changed bitmap").unwrap();
    p.commit(2 * S).unwrap();
    assert!(prove(&mut p.into_disk(), ptr).is_err());
}

#[test]
fn a_new_counting_slot_invalidates_the_view_even_with_identical_trees() {
    let (p, _, _, ptr) = fixture();
    let mut stale = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    // Simulate another publication after opening the inspection view.
    let later = Pool::open(stale.disk_mut(), Mode::ReadWrite)
        .unwrap()
        .commit(2 * S)
        .unwrap();
    assert!(later > stale.last_commit());
    stale.disk_mut().start_attempts();
    assert!(stale.verify_ownership(&ptr).is_err());
    reads_only(stale.disk_mut());
    assert_eq!(prove(stale.disk_mut(), ptr), Ok(()));
}

#[test]
fn both_maintenance_guards_are_rechecked_before_slot_selection() {
    use crate::format::history::fence_blocks;
    for side in 0..2 {
        let (p, _, _, ptr) = fixture();
        let n = p.label.pool_blocks;
        let mut view = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
        let guard = fence_blocks(n)[side];
        view.disk_mut().corrupt(guard * PAGE, &[1]);
        view.disk_mut().start_attempts();
        assert!(view.verify_ownership(&ptr).is_err());
        let attempts = view.disk_mut().take_attempts();
        assert!(attempts.contains(&Attempt::Read(guard * PAGE, BLOCK)));
        assert!(attempts.iter().all(|op| matches!(op, Attempt::Read(at, BLOCK)
             if [0, (n - 1) * PAGE].contains(at) || fence_blocks(n).map(|p| p * PAGE).contains(at))));
    }
}

#[test]
fn a_previously_readable_bitmap_cannot_go_blind_during_a_proof() {
    let (mut p, _, _, ptr) = fixture();
    let index = ptr.addr / p.store.chunks().chunk_blocks();
    let item = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &space_key(index, 0))
        .unwrap()
        .unwrap();
    let page = decode_ptr(&item).unwrap();
    let locations = copies(&p, &page);
    let mut view = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(view.verify_ownership(&ptr), Ok(()));
    for at in locations {
        view.disk_mut().fail_reads(at * PAGE, PAGE);
    }
    view.disk_mut().start_attempts();
    assert!(view.verify_ownership(&ptr).is_err());
    reads_only(view.disk_mut());
}

#[test]
fn earlier_view_does_not_authorize_repair_even_when_it_has_the_owner() {
    let (mut p, _, _, ptr) = fixture();
    let at = p.last_commit();
    p.commit(2 * S).unwrap();
    let mut old = Pool::open_at(p.into_disk(), at, Mode::ReadOnly).unwrap();
    old.disk_mut().start_attempts();
    assert!(old.verify_ownership(&ptr).is_err());
    reads_only(old.disk_mut());
}

#[test]
fn saved_and_draining_lists_are_required_even_for_an_independent_live_target() {
    use crate::{SnapshotKind, SnapshotRequest};
    for draining in [false, true] {
        let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
        let v = p
            .create_volume("home", [2; 16], VolumeKind::File, ROOT, S)
            .unwrap();
        let f = p
            .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
            .unwrap();
        p.write(v, f, 0, &[7; 4 * BLOCK], S).unwrap();
        let saved = p
            .create_snapshot_set(
                SnapshotRequest {
                    members: &[v],
                    principal: 501,
                    set: [10; 16],
                    kind: SnapshotKind::Manual,
                    utc_ns: Some(S),
                    bucket: 0,
                    label: b"",
                },
                S,
                || Ok([110; 16]),
            )
            .unwrap()
            .members[0];
        let old = p.file_reference(v, f, 0).unwrap().unwrap().0;
        p.write(v, f, 0, &[9; 4 * BLOCK], 2 * S).unwrap();
        p.commit(2 * S).unwrap();
        let live = p.file_reference(v, f, 0).unwrap().unwrap().0;
        if draining {
            p.history.batch = Some(1);
            p.remove_snapshot(saved, 501, [180; 16], 3 * S).unwrap();
        }
        let row = &p.history.catalogue.rows[&(v.0, saved.number)];
        assert_eq!(row.drain.is_some(), draining);
        let list = row.list;
        let locations = copies(&p, &list);
        let mut disk = p.into_disk();
        for ptr in [old, live, list] {
            assert_eq!(prove(&mut disk, ptr), Ok(()), "{draining} {ptr:?}");
        }
        for at in locations {
            disk.corrupt(at * PAGE, &[1]);
        }
        assert!(prove(&mut disk, live).is_err());
    }
}
