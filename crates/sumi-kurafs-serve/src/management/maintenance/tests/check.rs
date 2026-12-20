//! `kura check`: read-only, works on a read-only pool, discloses no names,
//! needs its client attached and releases its pin when abandoned.
use super::*;
use sumi_kurafs::scrub::{ScrubProgress, ScrubWorker};

/// Start a check: the poll request carrying the token.
pub(super) fn start(fs: &mut Fs<Device>, checks: &mut Checks) -> Request {
    let mut q = Request::new(Op::Check);
    let page = run(fs, checks, &q).unwrap();
    let Row::Report { poll, .. } = page.row else {
        panic!("{page:?}")
    };
    assert_ne!(poll, 0);
    q.value = poll;
    q
}

pub(super) fn finish(fs: &mut Fs<Device>, checks: &mut Checks, q: &Request) -> String {
    for i in 0..5000 {
        let page = fs.poll_check(checks, &actor(), q, 2 + i).unwrap();
        match page.row {
            Row::Report { poll: 0, .. } => return text(page),
            Row::Report { poll, .. } => assert_eq!(poll, q.value),
            _ => panic!("{page:?}"),
        }
    }
    panic!("check did not terminate")
}

#[test]
fn a_check_is_read_only_and_names_nothing() {
    let (mut fs, disk, ..) = fresh(1);
    let head = fs.pool().last_commit();
    let mut checks = Checks::default();
    disk.quiet();
    let q = start(&mut fs, &mut checks);
    let report = finish(&mut fs, &mut checks, &q);
    assert!(
        report.starts_with(&format!("Check of commit {head} clean.")),
        "{report}"
    );
    assert!(report.contains("No repairs."));
    assert!(!report.contains("private-name") && !report.contains("home"));
    assert_eq!(disk.writes.get(), 0, "no commit, log append or repair");
    assert_eq!(fs.pool().last_commit(), head);
    assert_eq!(fs.pool().repair_status().pending, 0);
    assert!(!checks.active(), "a finished check holds nothing");
}

#[test]
fn a_check_runs_on_a_read_only_pool_without_a_pin() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let q = start(&mut ro, &mut checks);
    let report = finish(&mut ro, &mut checks, &q);
    assert!(report.contains("clean"), "{report}");
    assert_eq!(disk.writes.get(), 0);
}

#[test]
fn findings_are_counted_without_a_repair() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut checks = Checks::default();
    disk.quiet();
    let q = start(&mut fs, &mut checks);
    let report = finish(&mut fs, &mut checks, &q);
    assert!(report.contains("completed with findings"), "{report}");
    assert!(!report.contains("private-name"));
    assert_eq!(disk.writes.get(), 0);
    assert_eq!(fs.pool().repair_status().pending, 0, "a check never queues");
}

#[test]
fn only_the_starter_may_poll_and_a_poll_is_never_approved() {
    let (mut fs, disk, ..) = fresh(1);
    let mut checks = Checks::default();
    let q = start(&mut fs, &mut checks);
    for thief in [
        Stamp { uid: 56, ..actor() },
        Stamp { app: 18, ..actor() },
        Stamp { pid: 6, ..actor() },
    ] {
        assert_eq!(fs.poll_check(&mut checks, &thief, &q, 2), Err(denied()));
    }
    let guess = Request {
        value: q.value ^ 1,
        ..q.clone()
    };
    assert_eq!(
        fs.poll_check(&mut checks, &actor(), &guess, 2),
        Err(denied())
    );
    // A second check waits for the first; a poll cannot be prepared.
    assert_eq!(
        run(&mut fs, &mut checks, &Request::new(Op::Check)),
        Err(BUSY)
    );
    assert_eq!(fs.prepare(grant(&q), NOW, 0).unwrap_err(), denied());
    // Without a session store the server cannot start one.
    let a = fs.prepare(grant(&Request::new(Op::Check)), NOW, 0).unwrap();
    let none = fs.consume_with(a, &actor(), &Request::new(Op::Check), at(1), None);
    assert_eq!(none, Err(BAD_MESSAGE));
    // Another mount of the same pool does not continue it.
    let mut twin = mount(&disk, Mode::ReadWrite);
    assert_eq!(twin.poll_check(&mut checks, &actor(), &q, 2), Err(BUSY));
    assert!(!checks.active(), "a failed turn drops the session");
}

#[test]
fn an_abandoned_check_expires_and_releases_the_scrub_pin() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    let scrub = change(&fs, Op::Scrub, "", Control::Start as u64);
    execute(&mut fs, &scrub).unwrap();
    let q = start(&mut fs, &mut checks);
    // The first poll takes the pin.
    let page = fs.poll_check(&mut checks, &actor(), &q, 2).unwrap();
    assert!(matches!(page.row, Row::Report { poll, .. } if poll == q.value));
    let mut worker = ScrubWorker::default();
    let step = worker.step(fs.pool_mut(), 1, NOW).unwrap();
    assert_eq!(step, ScrubProgress::Blocked, "the check holds the pin");
    // Polling keeps it alive; silence past the deadline ends it.
    let deadline = checks.deadline().unwrap();
    assert_eq!(deadline, 2 + TTL);
    assert!(!checks.expire(deadline - 1));
    assert!(checks.expire(deadline));
    assert_eq!((checks.active(), checks.deadline()), (false, None));
    assert_eq!(
        fs.poll_check(&mut checks, &actor(), &q, deadline),
        Err(denied())
    );
    let step = worker.step(fs.pool_mut(), 1, NOW).unwrap();
    assert_eq!(step, ScrubProgress::Checking, "the scrub proceeds");
}

#[test]
fn status_shows_an_active_check() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    start(&mut fs, &mut checks);
    let report = text(run(&mut fs, &mut checks, &Request::new(Op::PoolStatus)).unwrap());
    assert!(report.contains("Check active."), "{report}");
}

#[test]
fn a_first_poll_turned_away_keeps_the_session() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    let scrub = change(&fs, Op::Scrub, "", Control::Start as u64);
    execute(&mut fs, &scrub).unwrap();
    // The scrub takes the pin first.
    let mut worker = ScrubWorker::default();
    assert_eq!(
        worker.step(fs.pool_mut(), 1, NOW).unwrap(),
        ScrubProgress::Checking
    );
    let q = start(&mut fs, &mut checks);
    assert_eq!(fs.poll_check(&mut checks, &actor(), &q, 2), Err(BUSY));
    assert!(checks.active(), "no second approval needed");
    assert_eq!(
        checks.deadline(),
        Some(2 + TTL),
        "the poll counts as attached"
    );
    // Once the scrub lets go, the same session runs to its end.
    drop(worker);
    let report = finish(&mut fs, &mut checks, &q);
    assert!(report.contains("clean"), "{report}");
}

#[test]
fn a_poll_from_before_the_start_is_denied() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    // Started at clock 1 (`run`): a clock behind that ran backward.
    let q = start(&mut fs, &mut checks);
    assert_eq!(fs.poll_check(&mut checks, &actor(), &q, 0), Err(denied()));
    assert!(checks.active(), "a refused poll is not a turn");
    assert!(fs.poll_check(&mut checks, &actor(), &q, 2).is_ok());
}

#[test]
fn closing_the_polling_connection_abandons_the_check() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    let q = start(&mut fs, &mut checks);
    // Before the first poll no connection is known: only the deadline ends it.
    assert!(!checks.closed(40));
    fs.poll_check(&mut checks, &actor(), &q, 2).unwrap();
    checks.attach(41);
    assert!(!checks.closed(40), "another connection");
    assert!(checks.active());
    assert!(checks.closed(41));
    assert!(!checks.active());
}

#[test]
fn status_does_not_report_an_expired_check() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    start(&mut fs, &mut checks);
    let q = Request::new(Op::PoolStatus);
    let a = fs.prepare(grant(&q), NOW, 1 + TTL).unwrap();
    let report = text(
        fs.consume_with(a, &actor(), &q, at(1 + TTL), Some(&mut checks))
            .unwrap(),
    );
    assert!(report.contains("Check idle."), "{report}");
    assert!(!checks.active());
}

#[test]
fn a_commit_before_the_first_turn_costs_no_second_approval() {
    let (mut fs, _, v, f) = fresh(1);
    let mut checks = Checks::default();
    let q = start(&mut fs, &mut checks);
    // A client's write lands before the first poll, as maintenance may once the hold ends.
    fs.pool_mut().write(v, f, 0, b"later", NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let head = fs.pool().last_commit();
    let report = finish(&mut fs, &mut checks, &q);
    assert!(
        report.starts_with(&format!("Check of commit {head} clean.")),
        "{report}"
    );
}

#[test]
fn a_kept_session_survives_a_commit_before_the_pin_frees() {
    let (mut fs, _, v, f) = fresh(1);
    let mut checks = Checks::default();
    let scrub = change(&fs, Op::Scrub, "", Control::Start as u64);
    execute(&mut fs, &scrub).unwrap();
    let mut worker = ScrubWorker::default();
    assert_eq!(
        worker.step(fs.pool_mut(), 1, NOW).unwrap(),
        ScrubProgress::Checking
    );
    let q = start(&mut fs, &mut checks);
    assert_eq!(fs.poll_check(&mut checks, &actor(), &q, 2), Err(BUSY));
    fs.pool_mut().write(v, f, 0, b"later", NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    drop(worker);
    let report = finish(&mut fs, &mut checks, &q);
    assert!(report.contains("clean"), "{report}");
}

#[test]
fn only_the_starters_polls_attach_the_session() {
    let (mut fs, ..) = fresh(1);
    let mut checks = Checks::default();
    let scrub = change(&fs, Op::Scrub, "", Control::Start as u64);
    execute(&mut fs, &scrub).unwrap();
    let mut worker = ScrubWorker::default();
    worker.step(fs.pool_mut(), 1, NOW).unwrap();
    let q = start(&mut fs, &mut checks);
    let thief = Stamp { uid: 56, ..actor() };
    assert_eq!(
        fs.poll_check_on(&mut checks, 50, &thief, &q, 2),
        Err(denied())
    );
    assert!(!checks.closed(50), "a refused poll attaches nothing");
    // Turned away by the pin, with the session kept: attached.
    assert_eq!(
        fs.poll_check_on(&mut checks, 51, &actor(), &q, 2),
        Err(BUSY)
    );
    assert!(checks.active());
    assert!(checks.closed(51));
    assert!(!checks.active());
}
