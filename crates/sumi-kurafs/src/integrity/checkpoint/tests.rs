//! A checkpoint saves unresolved findings in one bounded publication,
//! the next open restores them, and nothing else changes: no volume
//! tree, repair queue, epoch or scrub record.
use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, Owner, ROOT_OBJ, VolumeKind,
    format::BlockPtr,
    integrity::{Issue, Repair, Replicas, State},
    sim::{Attempt, Rng, SimDisk},
};

mod loss;
mod rulings;
mod unsaved;

const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o700,
};
const NOW: u64 = 1_800_000_000_000_000_000;
const PAGE: u64 = BLOCK as u64;
type P = Pool<SimDisk>;

fn pool(name: &str, kind: VolumeKind) -> (P, VolId, FileRange, BlockPtr) {
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        },
    )
    .unwrap();
    let v = p.create_volume(name, [3; 16], kind, OWNER, NOW).unwrap();
    let file = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, OWNER, NOW)
        .unwrap();
    p.write(v, file, 0, &[0x76; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    let ptr = p.file_reference(v, file, 0).unwrap().unwrap().0;
    let id = p.integrity(v, file).unwrap().file();
    (p, v, id, ptr)
}

/// An unreadable unit recorded for the live file, not yet saved.
fn pending() -> (P, VolId, FileRange, BlockPtr) {
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    assert!(p.integrity_pending());
    (p, v, f, ptr)
}

fn reads_only(p: &mut P) -> usize {
    let ops = p.disk_mut().take_attempts();
    assert!(
        ops.iter().all(|op| matches!(op, Attempt::Read(..))),
        "{ops:?}"
    );
    ops.len()
}

fn reopen(p: P) -> P {
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(p.check().unwrap().is_clean());
    p
}

/// Run the checkpoint until nothing is pending. Returns the commits.
fn drain(p: &mut P) -> u64 {
    let before = p.last_commit();
    for _ in 0..4 * LIMIT {
        if !p.integrity_pending() {
            return p.last_commit() - before;
        }
        p.checkpoint_integrity(NOW).unwrap();
    }
    panic!("checkpoint made no progress");
}

#[test]
fn reads_and_service_storage_never_write_rows() {
    for (name, kind) in [
        ("home", VolumeKind::File),
        ("service/a", VolumeKind::Service),
        ("service/b", VolumeKind::File),
    ] {
        let (mut p, v, f, ptr) = pool(name, kind);
        p.disk_mut().start_attempts();
        p.read(v, f.object, 0, &mut [0; BLOCK]).unwrap();
        assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Verified);
        assert!(!p.integrity_pending());
        if name != "home" {
            // Kept in memory for the service, never on disk (K9).
            p.store.integrity.note_fault(v, f, ptr, 0, true);
            assert_eq!(p.checkpoint_integrity(NOW), Ok(false));
            assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Damaged);
        }
        assert!(!p.integrity_pending());
        assert_eq!(p.checkpoint_integrity(NOW), Ok(false));
        reads_only(&mut p);
        assert!(p.history.records.integrity.is_empty());
    }
}

#[test]
fn a_saved_finding_survives_reopen_and_leaves_once_resolved() {
    let (mut p, v, f, ptr) = pending();
    p.store.integrity.failed(v, f, ptr, 0);
    let tree = p.vol(v).unwrap().disk_root;
    let others = (p.repair_status(), p.scrub_status(), p.store.repairs.epoch());
    let old = p.last_commit();
    assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
    assert_eq!(p.last_commit(), old + 1);
    assert_eq!(p.vol(v).unwrap().disk_root, tree);
    assert_eq!(
        (p.repair_status(), p.scrub_status(), p.store.repairs.epoch()),
        others
    );
    assert!(p.check().unwrap().is_clean());
    assert!(!p.integrity_pending());
    assert_eq!(p.checkpoint_integrity(NOW), Ok(false));

    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert!(!ro.integrity_pending());
    assert_eq!(ro.checkpoint_integrity(NOW), Err(Error::ReadOnly));
    let damaged = ro.integrity(v, f.object).unwrap();
    assert_eq!(damaged.state(), State::Damaged);
    assert_eq!(damaged.repair(), Repair::Failed);
    assert_eq!(damaged.replicas(), Replicas::Unavailable);
    assert_eq!(damaged.verified_bytes(), 0);
    assert_eq!(damaged.details().next().unwrap().issue, Issue::Damaged);

    // Each restored row is reviewed once, with reads only.
    let mut p = reopen(ro);
    assert!(p.integrity_pending());
    p.disk_mut().start_attempts();
    assert_eq!(p.checkpoint_integrity(NOW), Ok(false));
    reads_only(&mut p);
    assert!(!p.integrity_pending());
    // The other copy proves nothing about this one.
    p.store.integrity.verified(v, f, ptr, 1, true, NOW);
    assert!(!p.integrity_pending());
    p.store.integrity.verified(v, f, ptr, 0, true, NOW);
    assert_eq!(
        p.integrity(v, f.object).unwrap().state(),
        State::RepairedAndVerified
    );
    assert_eq!(drain(&mut p), 1);
    let mut p = reopen(p);
    assert!(p.history.records.integrity.is_empty());
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
}

#[test]
fn refusals_keep_the_work_pending_and_change_nothing() {
    // Uncommitted foreground work.
    let (mut p, v, f, _) = pending();
    p.create(v, ROOT_OBJ, b"other", ObjKind::File, OWNER, NOW)
        .unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.checkpoint_integrity(NOW), Err(Error::Busy));
    reads_only(&mut p);
    assert!(p.integrity_pending());
    p.commit(NOW).unwrap();

    // No room for the publication.
    p.store.space_mut().protect(u64::MAX);
    let initial = p.last_commit();
    p.disk_mut().start_attempts();
    assert_eq!(p.checkpoint_integrity(NOW), Err(Error::NoSpace));
    reads_only(&mut p);
    assert!(p.integrity_pending());
    assert_eq!(p.last_commit(), initial);
    p.store.space_mut().protect(0);
    assert_eq!(drain(&mut p), 1);
    let mut p = reopen(p);
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Damaged);

    // A pending repair runs first, and its queue is left as it was.
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    let copy = p.store.chunks().locate(ptr.addr, 1).unwrap()[0].unwrap();
    p.disk_mut().corrupt(copy * PAGE, &[1]);
    let _ = p.read(v, f.object, 0, &mut [0; BLOCK]);
    let queue = (p.repair_status(), p.store.repairs.epoch());
    assert_ne!(queue.0.pending, 0);
    assert!(p.integrity_pending());
    p.disk_mut().start_attempts();
    assert_eq!(p.checkpoint_integrity(NOW), Err(Error::Busy));
    assert_eq!(reads_only(&mut p), 0);
    assert_eq!((p.repair_status(), p.store.repairs.epoch()), queue);
}

#[test]
fn an_interrupted_checkpoint_never_grants_credit() {
    for flushes in [0, 1] {
        let (mut p, v, f, _) = pending();
        let before = p.last_commit();
        p.disk_mut().fail_flush_after(flushes);
        assert!(p.checkpoint_integrity(NOW).is_err());
        assert!(p.is_failed());
        assert!(!p.integrity_pending());
        let disk = p.into_disk().power_cut(&mut Rng::new(8));
        let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert!(p.check().unwrap().is_clean());
        let row = p.integrity(v, f.object).unwrap();
        assert_eq!(row.verified_bytes(), 0);
        match p.last_commit() - before {
            0 => assert_eq!(row.state(), State::Unknown),
            1 => assert_eq!(row.state(), State::Damaged),
            _ => panic!("unexpected publication"),
        }
    }
}

#[test]
fn each_call_reads_one_inode_and_publishes_at_most_one_row() {
    let (mut p, v, ..) = pool("home", VolumeKind::File);
    let mut files = alloc::vec::Vec::new();
    for i in 0..24u8 {
        let name = alloc::format!("f{i}");
        let obj = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, NOW)
            .unwrap();
        p.write(v, obj, 0, &[i; BLOCK], NOW).unwrap();
        files.push(obj);
    }
    p.commit(NOW).unwrap();
    for &obj in &files {
        let ptr = p.file_reference(v, obj, 0).unwrap().unwrap().0;
        let id = p.integrity(v, obj).unwrap().file();
        p.store.integrity.note_fault(v, id, ptr, 1, false);
    }
    let start = p.last_commit();
    for n in 1..=files.len() as u64 {
        assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
        assert_eq!(p.last_commit(), start + n);
    }
    assert!(!p.integrity_pending());
    // After an open every row is reviewed, one bounded read per call.
    let mut p = reopen(p);
    let mut most = 0;
    for _ in &files {
        p.disk_mut().start_attempts();
        assert_eq!(p.checkpoint_integrity(NOW), Ok(false));
        most = most.max(reads_only(&mut p));
    }
    assert!(!p.integrity_pending());
    assert!(most <= 2 * crate::format::MAX_HEIGHT, "{most} reads");
    assert_eq!(p.history.records.integrity.len(), files.len());
}
