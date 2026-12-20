//! Evidence retires with its volume or with a purged object, and a
//! purge wipes every pool leaf copy that ever held the object's row.
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, Pool, ROOT_OBJ, VolId,
    VolumeKind,
    format::{Key, Node, history::POLICY_RO},
    integrity::{IntegrityRecord, TY_INTEGRITY},
    purge::Authorized,
    sim::SimDisk,
};
use alloc::collections::BTreeSet;

const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o700,
};
type P = Pool<SimDisk>;

fn pool() -> P {
    Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap()
}

fn file(p: &mut P, v: VolId, name: &[u8], byte: u8) -> ObjId {
    let f = p
        .create(v, ROOT_OBJ, name, ObjKind::File, OWNER, 2)
        .unwrap();
    p.write(v, f, 0, &[byte; BLOCK], 2).unwrap();
    p.commit(2).unwrap();
    f
}

// Seed a real pointer directly. These tests exercise retirement independently
// of the ordinary background observation and publication schedule.
fn seed(p: &mut P, v: VolId, f: ObjId) -> IntegrityRecord {
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let file = p.integrity(v, f).unwrap().file();
    let mut row = IntegrityRecord::new(file).unwrap();
    row.fault(file, ptr, 0, false).unwrap();
    insert(p, v, f, &row);
    p.commit(3).unwrap();
    row
}

fn insert(p: &mut P, v: VolId, f: ObjId, row: &IntegrityRecord) {
    let key = Key {
        obj: v.0,
        ty: TY_INTEGRITY,
        off: f.0,
    };
    p.pool_tree
        .insert(&mut p.cache, &mut p.store, key, &row.encode().unwrap())
        .unwrap();
    p.history.records.integrity.insert((v.0, f.0), row.clone());
    p.ro_compat |= POLICY_RO;
}

fn copies(p: &mut P, v: VolId, f: ObjId) -> BTreeSet<u64> {
    let key = Key {
        obj: v.0,
        ty: TY_INTEGRITY,
        off: f.0,
    };
    let mut leaf = None;
    p.pool_tree
        .walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
            if let Some(Node::Leaf { items, .. }) = node
                && items.iter().any(|(k, _)| *k == key)
            {
                assert!(leaf.replace(*ptr).is_none());
            }
            Ok(())
        })
        .unwrap();
    let copies: BTreeSet<_> = p
        .store
        .chunks()
        .locate(leaf.unwrap().addr, 1)
        .unwrap()
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(copies.len(), 2);
    copies
}

#[test]
fn remove_volume_retires_only_its_durable_and_cached_records() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let other = p
        .create_volume("other", [4; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = file(&mut p, v, b"a", 1);
    let g = file(&mut p, other, b"a", 2);
    assert_eq!(f, g);
    let old = seed(&mut p, v, f);
    let keep = seed(&mut p, other, g);
    let prior = p.last_commit();
    p.store.integrity.read(v, old.file(), BLOCK as u64, 0);
    p.store.integrity.read(other, keep.file(), BLOCK as u64, 0);
    let gone = (v, old.file().volume, f);
    let kept = (other, keep.file().volume, g);
    p.store.integrity.enqueue(gone);
    p.store.integrity.enqueue(kept);
    p.remove_volume(v).unwrap();
    assert!(p.store.integrity.pending().all(|k| k.0 != v));
    assert!(p.store.integrity.pending().any(|k| *k == kept));
    assert!(!p.history.records.integrity.contains_key(&(v.0, f.0)));
    assert!(!p.store.integrity.has_row(&gone));
    assert!(p.store.integrity.has_row(&kept));
    p.commit(4).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(p.check().unwrap().is_clean());
    assert_eq!(p.history.records.integrity.len(), 1);
    assert_eq!(p.history.records.integrity[&(other.0, g.0)], keep);
    let p = Pool::open_at(p.into_disk(), prior, Mode::ReadOnly).unwrap();
    assert_eq!(p.history.records.integrity[&(v.0, f.0)], old);
}

#[test]
fn purge_wipes_both_pool_leaf_copies_even_before_and_after_a_historical_name() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = file(&mut p, v, b"kept", 1);
    seed(&mut p, v, f);
    let mut wipe = copies(&mut p, v, f);
    p.rename(v, ROOT_OBJ, b"kept", ROOT_OBJ, b"purged", 4)
        .unwrap();
    p.commit(4).unwrap();
    wipe.extend(copies(&mut p, v, f));
    p.rename(v, ROOT_OBJ, b"purged", ROOT_OBJ, b"kept", 5)
        .unwrap();
    p.commit(5).unwrap();
    wipe.extend(copies(&mut p, v, f));
    let g = file(&mut p, v, b"other", 2);
    let keep = seed(&mut p, v, g);
    wipe.extend(copies(&mut p, v, f));
    assert!(wipe.len() >= 4);
    let mut p = purge(p, wipe, false);
    assert_eq!(p.history.records.integrity.len(), 1);
    assert_eq!(p.history.records.integrity[&(v.0, g.0)], keep);
    assert_eq!(p.lookup(v, ROOT_OBJ, b"kept").unwrap(), Some(f));
}

fn purge(mut p: P, wipe: BTreeSet<u64>, live: bool) -> P {
    let review = p.review_purge("v", "purged").unwrap();
    assert_eq!(review.live, live);
    let mut op = [37; 16];
    op[..8].copy_from_slice(&review.newest.to_le_bytes());
    p.purge_authorized(Authorized {
        volume: "v",
        path: "purged",
        review: &review,
        actor: 501,
        op,
        now: 6,
        request_hash: [39; 32],
    })
    .unwrap();
    let disk = p.into_disk();
    for at in wipe {
        let start = at as usize * BLOCK;
        assert!(
            disk.image()[start..start + BLOCK].iter().all(|&b| b == 0),
            "surviving evidence leaf {at}"
        );
    }
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(p.check().unwrap().is_clean());
    p
}

#[test]
fn purge_covers_evicted_evidence_and_the_live_replacement() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let old = file(&mut p, v, b"purged", 1);
    seed(&mut p, v, old);
    let mut wipe = copies(&mut p, v, old);
    p.unlink(v, ROOT_OBJ, b"purged", 4).unwrap();
    // The unlink's own commit retires the row. Only an old pool root
    // still has this evidence by the time the purge is reviewed.
    p.commit(4).unwrap();
    assert!(!p.history.records.integrity.contains_key(&(v.0, old.0)));
    let new = file(&mut p, v, b"purged", 2);
    assert_ne!(old, new);
    seed(&mut p, v, new);
    wipe.extend(copies(&mut p, v, new));
    let mut p = purge(p, wipe, true);
    assert!(p.history.records.integrity.is_empty());
    assert_eq!(p.lookup(v, ROOT_OBJ, b"purged").unwrap(), None);
}

#[test]
fn a_full_run_of_records_fits_the_freeing_margin() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    for i in 0..crate::integrity::LIMIT {
        let name = alloc::format!("f{i}");
        let obj = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, 2)
            .unwrap();
        let file = p.integrity(v, obj).unwrap().file();
        let mut row = IntegrityRecord::new(file).unwrap();
        // An incomplete marker: the smallest stored row.
        row.lose_coverage().unwrap();
        insert(&mut p, v, obj, &row);
        if i % 8 == 7 {
            p.commit(3).unwrap();
        }
    }
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.history.records.integrity.len(), crate::integrity::LIMIT);
    let cost = p.integrity_removal_cost(v, None);
    assert!(cost > 0 && cost + crate::allocator::RESERVE_PER_OP <= p.store.space().margin());
    p.remove_volume(v).unwrap();
    p.commit(4).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(p.history.records.integrity.is_empty());
    assert!(p.check().unwrap().is_clean());
}

/// A finding on another file, recorded with or without a commit before
/// a purge, survives the purge's reload and an unclean stop after it.
#[test]
fn a_purge_reload_never_improves_another_file() {
    use crate::integrity::State;
    for commit_first in [false, true] {
        let mut p = pool();
        let v = p
            .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
            .unwrap();
        file(&mut p, v, b"purged", 1);
        let g = file(&mut p, v, b"other", 2);
        let ptr = p.file_reference(v, g, 0).unwrap().unwrap().0;
        let id = p.integrity(v, g).unwrap().file();
        p.store.integrity.note_fault(v, id, ptr, 0, true);
        if commit_first {
            file(&mut p, v, b"third", 3);
        }
        let review = p.review_purge("v", "purged").unwrap();
        let mut op = [37; 16];
        op[..8].copy_from_slice(&review.newest.to_le_bytes());
        p.purge_authorized(Authorized {
            volume: "v",
            path: "purged",
            review: &review,
            actor: 501,
            op,
            now: 6,
            request_hash: [39; 32],
        })
        .unwrap();
        let mut buf = [0; BLOCK];
        p.read(v, g, 0, &mut buf).unwrap();
        assert_eq!(p.integrity(v, g).unwrap().state(), State::Damaged);
        assert!(p.history.records.integrity_unsaved.is_some());
        // Stop before any checkpoint: the purge commit named it.
        let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        p.read(v, g, 0, &mut buf).unwrap();
        let row = p.integrity(v, g).unwrap();
        assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
    }
}

/// A removed volume takes its saved findings, but kept roots may still hold the damaged
/// blocks: the removal's commit records the known fault, with the cache's copy of the row
/// (after a reopen) or without it.
#[test]
fn removing_a_volume_with_a_saved_finding_records_the_fault() {
    for reopen in [false, true] {
        let mut p = pool();
        let v = p
            .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
            .unwrap();
        let f = file(&mut p, v, b"a", 1);
        seed(&mut p, v, f);
        if reopen {
            p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        }
        assert!(!p.fault_recorded(), "the saved row carries the finding");
        p.remove_volume(v).unwrap();
        p.commit(4).unwrap();
        assert!(p.history.records.integrity.is_empty());
        assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
        let p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert!(p.fault_recorded());
    }
}

/// A live finding no row saved yet leaves with its volume and stays known.
#[test]
fn removing_a_volume_with_a_live_finding_records_the_fault() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = file(&mut p, v, b"a", 1);
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let id = p.integrity(v, f).unwrap().file();
    p.store.integrity.note_fault(v, id, ptr, 0, true);
    assert!(p.history.records.integrity.is_empty());
    p.remove_volume(v).unwrap();
    p.commit(4).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
}

/// A purge retires the purged object's findings and records the known fault in its own
/// commit, which the reopen after it shows.
#[test]
fn a_purge_of_a_file_with_a_finding_records_the_fault_in_its_commit() {
    let mut p = pool();
    let v = p
        .create_volume("v", [3; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = file(&mut p, v, b"purged", 1);
    seed(&mut p, v, f);
    assert_eq!(p.history.records.integrity_fault, None);
    let wipe = copies(&mut p, v, f);
    let p = purge(p, wipe, true);
    assert!(p.history.records.integrity.is_empty());
    assert!(p.history.records.integrity_fault.is_some());
    assert!(p.fault_recorded());
}
