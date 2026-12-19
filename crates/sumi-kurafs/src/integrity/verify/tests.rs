//! A whole-file verification rereads every copy of every unit on one
//! cut. Only a clean pass clears a marker, durable or not.
use super::*;
use crate::{
    FormatOptions, MIN_POOL_BYTES, Mode, ObjKind, Owner, ROOT_OBJ, VolumeKind,
    format::BlockPtr,
    integrity::{Replicas, State, Verified},
    sim::{Attempt, SimDisk},
};
use alloc::vec::Vec;

const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o700,
};
const NOW: u64 = 1_800_000_000_000_000_000;
const PAGE: u64 = BLOCK as u64;
type P = Pool<SimDisk>;

/// A three-unit file on two copies, with a saved finding on unit one.
fn saved() -> (P, VolId, ObjId, BlockPtr) {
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
    let v = p
        .create_volume("home", [3; 16], VolumeKind::File, OWNER, NOW)
        .unwrap();
    p.vol_mut(v).unwrap().room.copies = 2;
    let f = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, OWNER, NOW)
        .unwrap();
    p.write(v, f, 0, &[7; 3 * BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    let ptr = p.file_reference(v, f, PAGE).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, 1);
    let id = p.integrity(v, f).unwrap().file();
    p.store
        .integrity
        .note_fault(v, FileRange { offset: PAGE, ..id }, ptr, 1, false);
    drain(&mut p);
    assert_eq!(p.history.records.integrity.len(), 1);
    (p, v, f, ptr)
}

/// As [`saved`], then a partial rewrite that leaves a stored marker.
fn marked() -> (P, VolId, ObjId, BlockPtr) {
    let (mut p, v, f, ptr) = saved();
    p.write(v, f, 0, &[8; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    drain(&mut p);
    let stored = &p.history.records.integrity[&(v.0, f.0)];
    assert!(stored.incomplete() && stored.details().count() == 0);
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    // The review at open changes nothing, so nothing else is pending.
    assert_eq!(drain(&mut p), 0);
    p.read(v, f, 0, &mut [0; 3 * BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f).unwrap().state(), State::Unknown);
    (p, v, f, ptr)
}

fn drain(p: &mut P) -> u64 {
    let before = p.last_commit();
    while p.integrity_pending() {
        p.checkpoint_integrity(NOW).unwrap();
    }
    p.last_commit() - before
}

fn run(p: &mut P, check: FileCheck) -> FileProgress {
    let mut progress = FileProgress::Checking(check);
    while let FileProgress::Checking(check) = progress {
        progress = p.step_file_check(check, 1, NOW).unwrap();
    }
    progress
}

#[test]
fn a_clean_pass_clears_a_rewrite_marker_on_a_multi_unit_file() {
    let (mut p, v, f, _) = marked();
    let mut placed = Vec::new();
    for unit in 0..3 {
        let ptr = p.file_reference(v, f, unit * PAGE).unwrap().unwrap().0;
        let at = p.store.chunks().locate(ptr.addr, 1).unwrap();
        placed.extend(at.into_iter().flatten().map(|c| c * PAGE));
    }
    assert_eq!(placed.len(), 6);
    let check = p.start_file_check(v, f).unwrap();
    p.disk_mut().start_attempts();
    let FileProgress::Finished(row) = run(&mut p, check) else {
        panic!("stale");
    };
    let ops = p.disk_mut().take_attempts();
    assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
    for at in placed {
        assert!(ops.contains(&Attempt::Read(at, BLOCK)), "copy at {at}");
    }
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.replicas(), Replicas::Healthy);
    assert_eq!(row.verified(), Verified::At(NOW));
    // The next checkpoint retires the stored marker; no scrub credit.
    let scrub = p.scrub_status();
    assert_eq!(drain(&mut p), 1);
    assert!(p.history.records.integrity.is_empty());
    assert_eq!(p.scrub_status(), scrub);
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    p.read(v, f, 0, &mut [0; 3 * BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f).unwrap().state(), State::Verified);
}

#[test]
fn one_bad_copy_fails_the_pass_and_keeps_the_marker() {
    let (mut p, v, f, _) = marked();
    let last = p.file_reference(v, f, 2 * PAGE).unwrap().unwrap().0;
    let second = p.store.chunks().locate(last.addr, 1).unwrap()[1].unwrap();
    p.disk_mut().corrupt(second * PAGE, &[1]);
    let check = p.start_file_check(v, f).unwrap();
    let FileProgress::Finished(row) = run(&mut p, check) else {
        panic!("stale");
    };
    assert_eq!(row.state(), State::Unknown);
    assert!(row.incomplete());
    assert_eq!(row.replicas(), Replicas::Degraded);
    assert_eq!(row.details().next().unwrap().offset, 2 * PAGE);
    // Queued as a read would queue it.
    assert_ne!(p.repair_status().pending, 0);
    assert_eq!(p.checkpoint_integrity(NOW), Err(Error::Busy));
    assert!(!p.history.records.integrity.is_empty());
}

#[test]
fn a_commit_or_a_change_between_steps_makes_the_pass_stale() {
    let (mut p, v, f, _) = marked();
    let check = p.start_file_check(v, f).unwrap();
    let FileProgress::Checking(check) = p.step_file_check(check, 1, NOW).unwrap() else {
        panic!("one unit per step");
    };
    p.create(v, ROOT_OBJ, b"b", ObjKind::File, OWNER, NOW)
        .unwrap();
    assert_eq!(
        p.step_file_check(check.clone(), 1, NOW),
        Ok(FileProgress::Stale)
    );
    assert_eq!(p.start_file_check(v, f), Err(Error::Busy));
    p.commit(NOW).unwrap();
    assert_eq!(p.step_file_check(check, 1, NOW), Ok(FileProgress::Stale));
    let row = p.integrity(v, f).unwrap();
    assert!(row.incomplete());
    // A new generation started before the pass cannot finish it either.
    let check = p.start_file_check(v, f).unwrap();
    p.write(v, f, 0, &[9; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    assert_eq!(p.step_file_check(check, 3, NOW), Ok(FileProgress::Stale));
    assert!(p.integrity(v, f).unwrap().incomplete());
}

#[test]
fn bounds_and_modes() {
    let (mut p, v, f, _) = saved();
    let check = p.start_file_check(v, f).unwrap();
    for units in [0, FILE_CHECK_UNITS + 1] {
        assert_eq!(
            p.step_file_check(check.clone(), units, NOW),
            Err(Error::Invalid)
        );
    }
    assert_eq!(p.start_file_check(v, ROOT_OBJ), Err(Error::IsDir));
    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(ro.start_file_check(v, f), Err(Error::ReadOnly));
    assert_eq!(ro.step_file_check(check, 1, NOW), Err(Error::ReadOnly));
}
