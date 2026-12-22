//! Read-only rescue inspection. A public check exposes only its outcome and
//! a continuation token. The administrator's report requires separate permission.
use super::*;
use alloc::{string::String, vec, vec::Vec};

const CONN: u64 = 9;

/// Ask for an administrator's report.
fn ask(fs: &mut Fs<Device>, checks: &mut Checks, s: &Stamp, q: &Request) -> Result<Page, Status> {
    fs.inspect_read_only(checks, CONN, s, q, true, NOW, 1, || Ok([0x2a; 16]))
}

/// Ask on the public connection.
fn public(fs: &mut Fs<Device>, checks: &mut Checks, q: &Request) -> Result<Page, Status> {
    fs.inspect_read_only(checks, CONN, &actor(), q, false, NOW, 1, || Ok([0x2a; 16]))
}

fn every_other_op() -> Vec<Request> {
    let mut out = Vec::new();
    for op in [
        Op::Usage,
        Op::Volumes,
        Op::Points,
        Op::Systems,
        Op::Scrub,
        Op::Protection,
    ] {
        let mut q = Request::new(op);
        if op == Op::Scrub {
            q.value = Control::Start as u64;
        }
        if op == Op::Protection {
            q.volume = "home/test".into();
        }
        if op.changes() {
            q.revision = 1;
            q.nonce = 1;
        }
        q.validate().unwrap();
        out.push(q);
    }
    out
}

/// A writable mount answers nothing, before any read; so does a read-only one for every
/// operation but the three.
#[test]
fn only_a_read_only_mount_and_only_status_and_check() {
    let (mut fs, disk, ..) = fresh(1);
    let mut checks = Checks::default();
    disk.quiet();
    let mut asks = vec![
        Request::new(Op::Health),
        Request::new(Op::PoolStatus),
        Request::new(Op::Check),
    ];
    asks.extend(every_other_op());
    for q in &asks {
        assert_eq!(
            ask(&mut fs, &mut checks, &actor(), q),
            Err(denied()),
            "{q:?}"
        );
        assert_eq!(public(&mut fs, &mut checks, q), Err(denied()), "{q:?}");
    }
    assert_eq!(disk.io(), (0, 0));
    assert!(!checks.active());
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    for q in &every_other_op() {
        assert_eq!(
            ask(&mut ro, &mut checks, &actor(), q),
            Err(denied()),
            "{q:?}"
        );
    }
    assert_eq!(disk.writes.get(), 0);
}

/// On a read-only mount: the public state, the report at the mount's commit (another
/// revision is `BUSY`), and a check from start to its clean result, polled only by its
/// starter; nothing written.
#[test]
fn a_read_only_mount_reports_and_checks() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let health = ask(&mut ro, &mut checks, &actor(), &Request::new(Op::Health)).unwrap();
    assert!(matches!(health.row, Row::Health { .. }));
    let report = ask(
        &mut ro,
        &mut checks,
        &actor(),
        &Request::new(Op::PoolStatus),
    )
    .unwrap();
    let Row::Report { poll: 0, text } = report.row else {
        panic!("{report:?}");
    };
    assert!(text.starts_with("Pool "), "{text}");
    assert_eq!(report.revision, ro.pool().last_commit());
    let mut stale = Request::new(Op::PoolStatus);
    stale.revision = ro.pool().last_commit() + 1;
    assert_eq!(ask(&mut ro, &mut checks, &actor(), &stale), Err(BUSY));
    // The check: started with no token, polled with it.
    let started = ask(&mut ro, &mut checks, &actor(), &Request::new(Op::Check)).unwrap();
    let Row::Report { poll: token, .. } = started.row else {
        panic!("{started:?}");
    };
    assert_eq!(token, u64::from_le_bytes([0x2a; 8]));
    // A second start while one runs is busy; another stamp's poll is refused.
    assert_eq!(
        ask(&mut ro, &mut checks, &actor(), &Request::new(Op::Check)),
        Err(BUSY)
    );
    let mut poll = Request::new(Op::Check);
    poll.value = token;
    let stranger = Stamp { pid: 99, ..actor() };
    assert_eq!(ask(&mut ro, &mut checks, &stranger, &poll), Err(denied()));
    let mut text = String::new();
    for _ in 0..10_000 {
        let page = ask(&mut ro, &mut checks, &actor(), &poll).unwrap();
        match page.row {
            Row::Report { poll: 0, text: t } => {
                text = t;
                break;
            }
            Row::Report { poll: p, .. } => assert_eq!(p, token),
            row => panic!("{row:?}"),
        }
    }
    assert!(text.contains(" clean. "), "{text}");
    assert!(!checks.active());
    assert_eq!(disk.writes.get(), 0);
}

/// A check needs a token: a random source that fails starts nothing.
#[test]
fn a_check_needs_its_token() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    let got = ro.inspect_read_only(
        &mut checks,
        CONN,
        &actor(),
        &Request::new(Op::Check),
        true,
        NOW,
        1,
        || Err(IO),
    );
    assert_eq!(got, Err(IO));
    assert!(!checks.active());
}

/// Public health is available. The administrative report, a poll without a
/// session and every other management operation are denied.
#[test]
fn a_public_reader_cannot_ask_for_details_or_change_the_pool() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let health = public(&mut ro, &mut checks, &Request::new(Op::Health)).unwrap();
    assert!(matches!(health.row, Row::Health { .. }));
    let mut poll = Request::new(Op::Check);
    poll.value = 7;
    for q in [Request::new(Op::PoolStatus), poll] {
        assert_eq!(public(&mut ro, &mut checks, &q), Err(denied()), "{q:?}");
    }
    for q in &every_other_op() {
        assert_eq!(public(&mut ro, &mut checks, q), Err(denied()), "{q:?}");
    }
    assert!(!checks.active());
    assert_eq!(disk.writes.get(), 0);
}

/// Compare the entire page, including its cursor and revision. Even a
/// perfectly redacted sentence could accompany a leaked commit number.
fn public_report(poll: u64, text: &str) -> Page {
    Page {
        revision: 0,
        next: 0,
        row: Row::Report {
            poll,
            text: text.into(),
        },
    }
}

fn start_public(ro: &mut Fs<Device>, checks: &mut Checks) -> Request {
    let mut q = Request::new(Op::Check);
    let token = u64::from_le_bytes([0x2a; 8]);
    assert_eq!(
        public(ro, checks, &q),
        Ok(public_report(
            token,
            "Check requested. Coverage incomplete."
        ))
    );
    q.value = token;
    q
}

#[test]
fn a_public_check_reveals_only_progress_and_a_completed_outcome() {
    for damage in [false, true] {
        let (fs, disk, ..) = fresh(1);
        drop(fs);
        if damage {
            corrupt(&disk, &[0x5c; BLOCK]);
        }
        let mut ro = mount(&disk, Mode::ReadOnly);
        let mut checks = Checks::default();
        disk.quiet();
        let q = start_public(&mut ro, &mut checks);
        let pending = public_report(q.value, "Checking. Coverage incomplete.");
        assert_eq!(public(&mut ro, &mut checks, &q).unwrap(), pending);
        let expected = if damage {
            "Check completed with findings. No repairs."
        } else {
            "Check completed. No damage found. No repairs."
        };
        for _ in 0..10_000 {
            let page = public(&mut ro, &mut checks, &q).unwrap();
            if !checks.active() {
                assert_eq!(page, public_report(0, expected));
                break;
            }
            assert_eq!(page, pending);
        }
        assert!(!checks.active());
        assert_eq!(public(&mut ro, &mut checks, &q), Err(denied()));
        assert_eq!(ro.pool().fault_recorded(), damage);
        assert_eq!(ro.pool().repair_status().pending, 0);
        assert_eq!(disk.writes.get(), 0, "including flush attempts");
    }
}

#[test]
fn a_public_check_cannot_change_reader_or_disclosure_on_a_poll() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let mut extra = Request::new(Op::Check);
    extra.revision = ro.pool().last_commit();
    assert_eq!(public(&mut ro, &mut checks, &extra), Err(BAD_MESSAGE));
    assert!(!checks.active());
    let poll = start_public(&mut ro, &mut checks);
    let changed = Stamp { gid: 88, ..actor() };
    for (conn, stamp) in [(CONN + 1, actor()), (CONN, changed)] {
        let got = ro.inspect_read_only(&mut checks, conn, &stamp, &poll, false, NOW, 2, || {
            panic!("a poll never issues a token")
        });
        assert_eq!(got, Err(denied()));
    }
    assert_eq!(ask(&mut ro, &mut checks, &actor(), &poll), Err(denied()));
    assert_eq!(
        ro.poll_check_on(&mut checks, CONN, &actor(), &poll, 2),
        Err(denied())
    );
    assert_eq!(disk.io(), (0, 0), "refusals never advance the scan");
    assert!(!checks.closed(CONN + 1));
    assert!(checks.closed(CONN));
    assert_eq!(public(&mut ro, &mut checks, &poll), Err(denied()));
    let q = start_public(&mut ro, &mut checks);
    let deadline = checks.deadline().unwrap();
    assert!(checks.expire(deadline));
    assert_eq!(public(&mut ro, &mut checks, &q), Err(denied()));
    assert_eq!(disk.io(), (0, 0));
}

/// Hiding the revision on the wire must not weaken the internal cut
/// check. An otherwise clean scan of the wrong commit has no verdict.
#[test]
fn a_public_check_never_reports_success_for_a_mismatched_cut() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let q = start_public(&mut ro, &mut checks);
    let pending = public_report(q.value, "Checking. Coverage incomplete.");
    assert_eq!(public(&mut ro, &mut checks, &q).unwrap(), pending);
    checks.skew_revision();
    for _ in 0..10_000 {
        let result = public(&mut ro, &mut checks, &q);
        if !checks.active() {
            assert_eq!(result, Err(BUSY));
            break;
        }
        assert_eq!(result.unwrap(), pending);
    }
    assert!(!checks.active());
    assert_eq!(disk.writes.get(), 0);
}

/// A check is attached to the connection that started it: closing that connection before
/// the first poll ends it, so the next start is not busy; closing another connection does not.
#[test]
fn a_check_ends_with_its_connection_before_the_first_poll() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    ask(&mut ro, &mut checks, &actor(), &Request::new(Op::Check)).unwrap();
    assert!(checks.active());
    assert!(!checks.closed(CONN + 1));
    assert!(checks.active());
    assert!(checks.closed(CONN));
    assert!(!checks.active());
    assert!(ask(&mut ro, &mut checks, &actor(), &Request::new(Op::Check)).is_ok());
    assert_eq!(disk.writes.get(), 0);
}
