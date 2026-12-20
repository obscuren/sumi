//! A policy or conversion change dated with an invalid wall stamp (kurafsd's
//! 0 for an unset clock or one behind its mark) dates nothing: the next raw
//! commit still costs at most one step (`record_time`), never a jump by its
//! whole raw time.
use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, ObjKind, Owner, ROOT_OBJ, VolumeKind, sim::SimDisk,
};
use ConversionAction::Pause;

type P = Pool<SimDisk>;
const OWNER: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};
/// The pool's time, well past 2000.
const T: u64 = 2_000_000_000_000_000_000;
/// A raw clock that later reads behind it.
const BEHIND: u64 = 1_600_000_000_000_000_000;

fn fresh() -> (P, VolId, ObjId) {
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: T,
        },
    )
    .unwrap();
    let v = p
        .create_volume("home/a", [3; 16], VolumeKind::File, OWNER, T)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, T)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], T).unwrap();
    p.commit(T).unwrap();
    (p, v, f)
}

fn time(p: &P, commit: u64) -> u64 {
    p.kept_roots()
        .into_iter()
        .find(|r| r.commit == commit)
        .unwrap()
        .time_ns
}

/// After `change` published at stamp 0, its own root keeps the last time, and
/// a commit with a raw clock behind the pool stays at the pool's time.
fn pinned(p: &mut P, v: VolId, f: ObjId, change: impl FnOnce(&mut P)) {
    let before = time(p, p.last_commit());
    change(p);
    let changed = p.last_commit();
    assert_eq!(time(p, changed), before, "the change keeps the last time");
    p.write(v, f, BLOCK as u64, &[8; BLOCK], BEHIND).unwrap();
    let next = p.commit(BEHIND).unwrap();
    assert!(next > changed);
    assert_eq!(time(p, next), before, "no jump by the raw time");
}

#[test]
fn a_copy_policy_change_at_stamp_zero_dates_nothing() {
    let (mut p, v, f) = fresh();
    pinned(&mut p, v, f, |p| {
        let policy = p.copy_policy(v).unwrap();
        p.set_copy_policy(v, policy, 2, false, 0).unwrap();
    });
}

#[test]
fn a_conversion_start_at_stamp_zero_dates_nothing() {
    let (mut p, v, f) = fresh();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, T).unwrap();
    pinned(&mut p, v, f, |p| {
        let view = p.preview_conversion(v).unwrap();
        p.start_conversion(v, &view, [9; 16], false, 0).unwrap();
    });
    // A valid stamp dates the start.
    let (mut p, v, _) = fresh();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, T).unwrap();
    let view = p.preview_conversion(v).unwrap();
    p.start_conversion(v, &view, [9; 16], false, T + 7).unwrap();
    assert_eq!(time(&p, p.last_commit()), T + 7);
}

#[test]
fn a_conversion_control_at_stamp_zero_dates_nothing() {
    let (mut p, v, f) = fresh();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, T).unwrap();
    let view = p.preview_conversion(v).unwrap();
    let job = p.start_conversion(v, &view, [9; 16], false, T).unwrap();
    pinned(&mut p, v, f, |p| {
        p.control_conversion(v, job, Pause, 0).unwrap();
    });
    // A valid stamp dates the control.
    let job = p.conversion(v).unwrap().unwrap();
    p.control_conversion(v, job, ConversionAction::Resume, T + 9)
        .unwrap();
    assert_eq!(time(&p, p.last_commit()), T + 9);
}

/// A valid stamp still dates the change.
#[test]
fn a_valid_stamp_still_dates_the_change() {
    let (mut p, v, _) = fresh();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, T + 5).unwrap();
    assert_eq!(time(&p, p.last_commit()), T + 5);
}

#[test]
fn a_stamp_dates_only_from_2000_and_never_at_the_maximum() {
    use crate::snapshot::timing::{START, wall_stamp};
    assert_eq!(wall_stamp(0), None);
    assert_eq!(wall_stamp(START - 1), None);
    assert_eq!(wall_stamp(START), Some(START));
    assert_eq!(wall_stamp(T), Some(T));
    assert_eq!(wall_stamp(u64::MAX - 1), Some(u64::MAX - 1));
    assert_eq!(wall_stamp(u64::MAX), None);
}

/// The integrity checkpoint shares the rule (`checkpoint_integrity`).
#[test]
fn a_checkpoint_at_stamp_zero_dates_nothing() {
    let (mut p, v, f) = fresh();
    pinned(&mut p, v, f, |p| {
        let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
        let id = p.integrity(v, f).unwrap().file();
        p.store.integrity.note_fault(v, id, ptr, 0, true);
        while p.integrity_pending() {
            p.checkpoint_integrity(0).unwrap();
        }
    });
}
