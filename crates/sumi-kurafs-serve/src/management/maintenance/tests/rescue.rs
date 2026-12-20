//! The recovery console's read-only inspection (KuraFS 6J-7, `Fs::inspect_read_only`): only on
//! a read-only mount; there the public state is answered, and with the administrator's reads
//! allowed (`admin_reads`, off in rescue pending the owner) the report and a whole check, with
//! no approval; every other operation is refused, polls belong to the starter, a check ends
//! with its connection, and nothing is written.
use super::*;
use alloc::{string::String, vec, vec::Vec};

const CONN: u64 = 9;

/// With the administrator's reads allowed (the switch on).
fn ask(fs: &mut Fs<Device>, checks: &mut Checks, s: &Stamp, q: &Request) -> Result<Page, Status> {
    fs.inspect_read_only(checks, CONN, s, q, true, NOW, 1, || Ok([0x2a; 16]))
}

/// As rescue asks today: the administrator's reads not allowed.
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

/// The switch off, as rescue runs pending the owner (ruling 20, the 6I audience): only the
/// public state is answered; the report and a check are `ACCESS_DENIED` and start nothing.
#[test]
fn without_the_admin_reads_only_the_public_state() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let mut checks = Checks::default();
    disk.quiet();
    let health = public(&mut ro, &mut checks, &Request::new(Op::Health)).unwrap();
    assert!(matches!(health.row, Row::Health { .. }));
    let mut poll = Request::new(Op::Check);
    poll.value = 7;
    for q in [Request::new(Op::PoolStatus), Request::new(Op::Check), poll] {
        assert_eq!(public(&mut ro, &mut checks, &q), Err(denied()), "{q:?}");
    }
    for q in &every_other_op() {
        assert_eq!(public(&mut ro, &mut checks, q), Err(denied()), "{q:?}");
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
