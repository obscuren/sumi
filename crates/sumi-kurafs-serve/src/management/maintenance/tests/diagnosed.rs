//! A completed `kura check` with findings turns the pool degraded until a covering clean
//! scrub (owner ruling 2026-12-19, "Scrub as ZFS does"). The scan still writes nothing: a
//! writable mount records the known fault at its next ordinary commit, a read-only mount
//! keeps it in memory only.
use super::{
    check::{finish, start},
    degraded::{health, scrub, start_scrub, status, word},
    *,
};
use sumi_kurafs::scrub::ScrubWorker;

const STAYS: &str = "The pool stays degraded until a scrub completes clean.";
/// A read-only mount runs no scrub and keeps the findings only in memory.
const UNTIL_UNMOUNT: &str = "The pool is read-only: these findings are kept until it is unmounted.";

fn check(fs: &mut Fs<Device>) -> String {
    let mut checks = Checks::default();
    let q = start(fs, &mut checks);
    finish(fs, &mut checks, &q)
}

#[test]
fn findings_turn_the_pool_degraded_and_survive_a_restart() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    disk.quiet();
    let report = check(&mut fs);
    assert!(report.contains("completed with findings"), "{report}");
    assert!(report.ends_with(STAYS), "{report}");
    assert_eq!(disk.writes.get(), 0, "the scan writes nothing");
    assert_eq!(fs.pool().repair_status().pending, 0, "and queues nothing");
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    // The next ordinary commit is due at once and records the mark.
    assert!(fs.pool().fault_unwritten());
    assert_eq!(fs.next_commit_at(), Some(crate::Mono(0)));
    fs.pool_mut().commit(NOW).unwrap();
    assert!(!fs.pool().fault_unwritten());
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    let text = status(&mut fs);
    assert!(text.contains("Unresolved fault known: yes."), "{text}");
    // The device returns good bytes. A clean check clears nothing.
    disk.disk.borrow_mut().corrupt(at, &[1]);
    let report = check(&mut fs);
    assert!(report.contains(" clean."), "{report}");
    assert!(!report.contains(STAYS), "{report}");
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    // Only a clean scrub of a cut at or after the mark does.
    start_scrub(&mut fs, 0x41);
    assert_eq!(scrub(&mut fs, &mut ScrubWorker::default()), Phase::Clean);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

#[test]
fn a_clean_check_changes_nothing() {
    let (mut fs, disk, ..) = fresh(1);
    disk.quiet();
    let report = check(&mut fs);
    assert!(report.contains(" clean."), "{report}");
    assert!(!report.contains(STAYS), "{report}");
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    assert!(!fs.pool().fault_unwritten());
    assert_eq!(fs.next_commit_at(), None);
    assert_eq!(disk.writes.get(), 0);
}

#[test]
fn findings_on_a_read_only_mount_stay_in_memory() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut ro = mount(&disk, Mode::ReadOnly);
    disk.quiet();
    let report = check(&mut ro);
    assert!(report.ends_with(UNTIL_UNMOUNT), "{report}");
    assert!(!report.contains(STAYS), "{report}");
    let text = status(&mut ro);
    assert!(text.starts_with("Pool read-only."), "{text}");
    assert!(text.contains("Unresolved fault known: yes."), "{text}");
    let read_only = Row::Health {
        state: PoolState::ReadOnly,
        read_only: true,
    };
    assert_eq!(health(&mut ro), read_only);
    assert!(
        !ro.pool().fault_unwritten(),
        "a read-only mount never writes it"
    );
    assert_eq!(disk.writes.get(), 0);
    // Known gap: unmounting forgets it.
    drop(ro);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

/// A result whose cut no longer matches the session answers `BUSY`, findings and all, and
/// notes nothing: only the cut the approval's session bound may degrade the pool.
#[test]
fn findings_from_a_mismatched_cut_note_nothing() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut checks = Checks::default();
    let q = start(&mut fs, &mut checks);
    let first = fs.poll_check(&mut checks, &actor(), &q, 2).unwrap();
    assert!(matches!(first.row, Row::Report { poll, .. } if poll == q.value));
    checks.skew_revision();
    let mut end = None;
    for i in 0..5000 {
        match fs.poll_check(&mut checks, &actor(), &q, 3 + i) {
            Ok(Page {
                row: Row::Report { poll, .. },
                ..
            }) if poll == q.value => {}
            other => {
                end = Some(other);
                break;
            }
        }
    }
    assert_eq!(end, Some(Err(sumi_proto::BUSY)));
    assert!(!fs.pool().fault_recorded());
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
}

/// A clean check after one with findings, before any commit, leaves the in-memory fault:
/// the commit still records it.
#[test]
fn a_clean_check_before_the_commit_keeps_the_noted_fault() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert!(check(&mut fs).ends_with(STAYS));
    disk.disk.borrow_mut().corrupt(at, &[1]);
    assert!(check(&mut fs).contains(" clean."));
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
    assert!(fs.pool().fault_unwritten(), "still owed to the next commit");
    fs.pool_mut().commit(NOW).unwrap();
    assert!(!fs.pool().fault_unwritten());
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}
