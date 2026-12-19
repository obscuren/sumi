//! A known fault keeps the pool degraded until evidence resolves it (design Q3 "no known
//! outstanding fault", "a restart cannot improve health"; row I07). Health stays redacted:
//! the state word only.
use super::*;
use sumi_kurafs::{
    RepairProgress, RepairWorker,
    scrub::{ScrubProgress, ScrubWorker},
};

pub(super) fn health(fs: &mut Fs<Device>) -> Row {
    fs.personal(9, &Request::new(Op::Health), NOW).unwrap().row
}

pub(super) fn word(state: PoolState) -> Row {
    Row::Health {
        state,
        read_only: false,
    }
}

pub(super) fn status(fs: &mut Fs<Device>) -> String {
    text(execute(fs, &Request::new(Op::PoolStatus)).unwrap())
}

pub(super) fn repair(fs: &mut Fs<Device>) -> RepairProgress {
    let mut worker = RepairWorker::default();
    loop {
        match worker.step(fs.pool_mut(), 64).unwrap() {
            RepairProgress::Checking => continue,
            done => return done,
        }
    }
}

/// Replace the file's only block. Until the new generation is observed, the live row still
/// describes the damaged one, and it stays a finding (the state reads memory only).
fn rewrite(fs: &mut Fs<Device>, v: VolId, f: ObjId) {
    fs.pool_mut().write(v, f, 0, &[0x3e; BLOCK], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(health(fs), word(PoolState::Degraded));
    let mut buf = [0; 16];
    fs.pool_mut().read(v, f, 0, &mut buf).unwrap();
    assert_eq!(buf, [0x3e; 16]);
}

/// The one-copy file of `fresh`, damaged on disk, read once and refused by the repair worker.
/// Also returns the damaged byte offset.
pub(super) fn refused() -> (Fs<Device>, Device, VolId, ObjId, u64) {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(repair(&mut fs), RepairProgress::NoSource);
    let repairs = fs.pool().repair_status();
    assert_eq!((repairs.pending, repairs.refused), (0, 1));
    (fs, disk, v, f, at)
}

#[test]
fn a_refused_repair_is_still_degraded() {
    let (mut fs, _, v, f, _) = refused();
    assert_eq!(fs.pool().integrity_unresolved(), 1);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    let text = status(&mut fs);
    assert!(text.starts_with("Pool degraded."), "{text}");
    assert!(text.contains("Repairs pending 0, refused 1. Files with findings 1."));
    // A rewrite read back leaves the file a bare incomplete marker, not a finding. The refused
    // target alone still holds the state until a whole scrub retries it.
    rewrite(&mut fs, v, f);
    assert_eq!(fs.pool().integrity_unresolved(), 0);
    assert_eq!(fs.pool().repair_status().refused, 1);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    let scrub = change(&fs, Op::Scrub, "", Control::Start as u64);
    execute(&mut fs, &scrub).unwrap();
    let mut worker = ScrubWorker::default();
    let phase = loop {
        match worker.step(fs.pool_mut(), 64, NOW).unwrap() {
            ScrubProgress::Finished(phase) => break phase,
            ScrubProgress::Checking => {}
            other => panic!("{other:?}"),
        }
    };
    // The scrub retries the refusal, and still meets the damaged block that history keeps:
    // the fault moves to the scrub record, and the pool stays degraded.
    assert_eq!(phase, Phase::Unresolved);
    assert_ne!(fs.pool().scrub_status().unwrap().findings, 0);
    assert_eq!(fs.pool().repair_status().refused, 0);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}

/// Start a scrub and run it to its end, across commits made meanwhile.
pub(super) fn scrub(fs: &mut Fs<Device>, worker: &mut ScrubWorker) -> Phase {
    for _ in 0..5000 {
        match worker.step(fs.pool_mut(), 64, NOW).unwrap() {
            ScrubProgress::Finished(phase) => return phase,
            ScrubProgress::Checking | ScrubProgress::Stale | ScrubProgress::Blocked => {}
            other => panic!("{other:?}"),
        }
    }
    panic!("scrub did not finish")
}

/// Each run needs its own operation ID.
pub(super) fn start_scrub(fs: &mut Fs<Device>, id: u8) {
    fs.pool_mut().start_scrub([id; 16], NOW).unwrap();
}

#[test]
fn a_known_fault_outlives_restarts_and_rewrites_until_a_later_clean_scrub() {
    let (mut fs, disk, v, f, at) = refused();
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    drop(fs);
    // A new mount has no repair queue and no refusals: the saved finding and the mark remain.
    let mut fs = mount(&disk, Mode::ReadWrite);
    let repairs = fs.pool().repair_status();
    assert_eq!((repairs.pending, repairs.refused), (0, 0));
    assert_eq!(fs.pool().integrity_unresolved(), 1);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    let text = status(&mut fs);
    assert!(text.starts_with("Pool degraded."), "{text}");
    assert!(text.contains("Unresolved fault known: yes."), "{text}");
    // A rewrite read back supersedes the saved finding while history may still hold the
    // damaged block: no file shows a finding, but the fault stays known, after a checkpoint
    // and another restart too.
    rewrite(&mut fs, v, f);
    assert_eq!(fs.pool().integrity_unresolved(), 0);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(fs.pool().integrity_unresolved(), 0);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    // The damage turns out transient: the device returns good bytes again.
    disk.disk.borrow_mut().corrupt(at, &[1]);
    // A clean scrub of a later cut retires it, and the next checkpoint removes it.
    start_scrub(&mut fs, 0x31);
    assert_eq!(scrub(&mut fs, &mut ScrubWorker::default()), Phase::Clean);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    let text = status(&mut fs);
    assert!(text.contains("Unresolved fault known: no."), "{text}");
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

/// A finding the pool knew when it committed survives a restart before any checkpoint as a
/// recorded fault, not only as lost evidence (Q3), until a clean scrub of a later cut.
#[test]
fn a_finding_pending_at_a_commit_is_still_degraded_after_a_restart() {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    fs.pool_mut().commit(NOW).unwrap();
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(fs.pool().repair_status().pending, 0);
    assert!(fs.pool().integrity_incomplete());
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    let text = status(&mut fs);
    assert!(text.contains("Unresolved fault known: yes."), "{text}");
    // The device returns good bytes again; a clean scrub of a later cut clears it.
    disk.disk.borrow_mut().corrupt(at, &[1]);
    start_scrub(&mut fs, 0x33);
    assert_eq!(scrub(&mut fs, &mut ScrubWorker::default()), Phase::Clean);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

#[test]
fn a_verified_repair_is_healthy_again() {
    let (mut fs, disk, v, f) = fresh(1);
    let copies = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &copies).unwrap();
    fs.pool_mut().write(v, f, 0, &[0x71; BLOCK], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    drop(fs);
    corrupt(&disk, &[0x71; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    fs.pool_mut().read(v, f, 0, &mut buf).unwrap();
    assert_eq!(buf, [0x71; 16], "the other copy answers");
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    assert!(matches!(
        repair(&mut fs),
        RepairProgress::Verified | RepairProgress::Relocated
    ));
    let repairs = fs.pool().repair_status();
    assert_eq!((repairs.pending, repairs.refused), (0, 0));
    assert_eq!(fs.pool().integrity_unresolved(), 0);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

#[test]
fn degraded_inputs_never_make_health_read_only() {
    let (mut fs, ..) = refused();
    let Row::Health { state, read_only } = health(&mut fs) else {
        panic!()
    };
    assert_eq!((state, read_only), (PoolState::Degraded, false));
}

/// The recorded state (6J-4b: what `kurafsd`'s rescue mode, always mounted read-only, reports
/// as the pool's health) is the state without the read-only mount or warning: a read-only
/// mount of a healthy pool is `ReadOnly` to `state` and `Healthy` recorded, and a degraded
/// pool stays `Degraded` recorded under the warning. A failed pool is `Stopped` to both, with
/// or without the warning. (A read-only pool does not fail through the library's public
/// calls, so the failed arms are reached on a read-write mount.)
#[test]
fn a_failed_pool_is_stopped_by_its_state_and_its_record() {
    let (mut fs, disk, v, f) = fresh(1);
    assert_eq!(
        (fs.state(), fs.recorded_state()),
        (PoolState::Healthy, PoolState::Healthy)
    );
    let mut ro = mount(&disk, Mode::ReadOnly);
    assert_eq!(
        (ro.state(), ro.recorded_state()),
        (PoolState::ReadOnly, PoolState::Healthy)
    );
    ro.set_read_only_warning(true);
    assert_eq!(
        (ro.state(), ro.recorded_state()),
        (PoolState::ReadOnly, PoolState::Healthy)
    );
    drop(ro);
    disk.disk.borrow_mut().arm_cut_after(0);
    fs.pool_mut().write(v, f, 0, b"x", NOW).unwrap();
    assert!(fs.pool_mut().commit(NOW).is_err());
    assert!(fs.pool().is_failed() && fs.pool().mode() == Mode::ReadWrite);
    assert_eq!(
        (fs.state(), fs.recorded_state()),
        (PoolState::Stopped, PoolState::Stopped)
    );
    fs.set_read_only_warning(true);
    assert_eq!(
        (fs.state(), fs.recorded_state()),
        (PoolState::Stopped, PoolState::Stopped)
    );
    let (mut degraded, ..) = refused();
    degraded.set_read_only_warning(true);
    assert_eq!(
        (degraded.state(), degraded.recorded_state()),
        (PoolState::ReadOnly, PoolState::Degraded)
    );
}

/// The two ways a transient fault outlives its repair: a commit drops the pending request
/// (the queue binds the new cut), or the worker finds no source. Heal the copy first.
fn transient(dropped: bool) -> (Fs<Device>, Device) {
    let (mut fs, disk, v, f, at) = refused_or_dropped(dropped);
    let _ = (v, f);
    disk.disk.borrow_mut().corrupt(at, &[1]);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    (fs, disk)
}

fn refused_or_dropped(dropped: bool) -> (Fs<Device>, Device, VolId, ObjId, u64) {
    if !dropped {
        return refused();
    }
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(fs.pool().repair_status().pending, 1);
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(
        fs.pool().repair_status().pending,
        0,
        "the commit dropped it"
    );
    (fs, disk, v, f, at)
}

/// A clean scrub that reread the healed copy, with no observation during the pass,
/// discharges the stale finding: healthy at once, and after a checkpoint and a restart.
#[test]
fn a_clean_scrub_discharges_a_stale_finding() {
    for dropped in [true, false] {
        let (mut fs, disk) = transient(dropped);
        while fs.pool().integrity_pending() {
            fs.pool_mut().checkpoint_integrity(NOW).unwrap();
        }
        start_scrub(&mut fs, 0x34);
        assert_eq!(scrub(&mut fs, &mut ScrubWorker::default()), Phase::Clean);
        assert_eq!(fs.pool().integrity_unresolved(), 0, "dropped={dropped}");
        assert_eq!(
            health(&mut fs),
            word(PoolState::Healthy),
            "dropped={dropped}"
        );
        while fs.pool().integrity_pending() {
            fs.pool_mut().checkpoint_integrity(NOW).unwrap();
        }
        assert_eq!(fs.close(NOW).map(|_| ()), Ok(()));
        drop(fs);
        let mut fs = mount(&disk, Mode::ReadWrite);
        assert_eq!(
            health(&mut fs),
            word(PoolState::Healthy),
            "dropped={dropped}"
        );
    }
}

/// A finding observed during the pass changes the repair epoch: the pass is unresolved and
/// discharges nothing, not even an older stale finding it reread clean.
#[test]
fn a_finding_observed_during_the_scrub_discharges_nothing() {
    let (mut fs, disk, v, f) = fresh(1);
    let g = fs
        .pool_mut()
        .create(v, ROOT_OBJ, b"other", ObjKind::File, ROOT, NOW)
        .unwrap();
    fs.pool_mut().write(v, g, 0, &[0x6d; BLOCK], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    drop(fs);
    // A stale finding on the first file: its repair dropped by a commit, the device healed.
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    fs.pool_mut().commit(NOW).unwrap();
    disk.disk.borrow_mut().corrupt(at, &[1]);
    start_scrub(&mut fs, 0x35);
    let mut worker = ScrubWorker::default();
    assert_eq!(
        worker.step(fs.pool_mut(), 1, NOW).unwrap(),
        ScrubProgress::Checking
    );
    // Mid-pass, a transient fault on the other file is observed and its repair confirms it.
    let other = corrupt(&disk, &[0x6d; BLOCK]);
    assert!(fs.pool_mut().read(v, g, 0, &mut buf).is_err());
    disk.disk.borrow_mut().corrupt(other, &[1]);
    repair(&mut fs);
    assert_eq!(scrub(&mut fs, &mut worker), Phase::Unresolved);
    assert_eq!(
        fs.pool().integrity_unresolved(),
        1,
        "the older finding stays"
    );
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}

/// A read of a dirty file records no row; the commit that drops its pending request (the queue
/// binds the new cut) records the fault in the same commit, so a restart before any other
/// write is still degraded, until a clean scrub of a later cut.
#[test]
fn a_dirty_files_fault_dropped_by_a_commit_is_still_degraded_after_a_restart() {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    fs.pool_mut()
        .write(v, f, BLOCK as u64, &[0x2a; 16], NOW)
        .unwrap();
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(fs.pool().repair_status().pending, 1);
    assert_eq!(
        fs.pool().integrity_unresolved(),
        0,
        "a dirty file keeps no row"
    );
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(
        fs.pool().repair_status().pending,
        0,
        "the commit dropped it"
    );
    assert!(!fs.pool().fault_unwritten(), "and recorded it");
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert!(fs.pool().fault_recorded());
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    disk.disk.borrow_mut().corrupt(at, &[1]);
    start_scrub(&mut fs, 0x36);
    assert_eq!(scrub(&mut fs, &mut ScrubWorker::default()), Phase::Clean);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    assert_eq!(fs.close(NOW).map(|_| ()), Ok(()));
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

/// A commit with no pending request and nothing else known records no fault.
#[test]
fn a_commit_with_nothing_pending_records_no_fault() {
    let (mut fs, disk, v, f) = fresh(1);
    fs.pool_mut().write(v, f, 0, &[0x2b; BLOCK], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    assert!(!fs.pool().fault_recorded());
    assert!(!fs.pool().fault_unwritten());
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert!(!fs.pool().fault_recorded());
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

/// Commits during the pass do not stop a clean scrub from discharging a stale finding: every
/// finding it discharges was observed on committed data before its cut, which it reread
/// clean. Healthy at once, and after a restart.
#[test]
fn a_clean_scrub_with_commits_during_the_pass_discharges_a_stale_finding() {
    let (mut fs, disk, v, _, at) = refused_or_dropped(true);
    disk.disk.borrow_mut().corrupt(at, &[1]);
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    let g = fs
        .pool_mut()
        .create(v, ROOT_OBJ, b"busy", ObjKind::File, ROOT, NOW)
        .unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    start_scrub(&mut fs, 0x51);
    let mut worker = ScrubWorker::default();
    assert_eq!(
        worker.step(fs.pool_mut(), 1, NOW).unwrap(),
        ScrubProgress::Checking
    );
    fs.pool_mut().write(v, g, 0, &[0x11; 16], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(scrub(&mut fs, &mut worker), Phase::Clean);
    assert_eq!(fs.pool().integrity_unresolved(), 0);
    assert!(
        fs.pool().repair_status().needs_rescan,
        "a pass across commits is not the rescan a dropped repair asked for"
    );
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    assert_eq!(fs.close(NOW).map(|_| ()), Ok(()));
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}
