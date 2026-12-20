//! Every approved control's success path, the plain `consume` refusal, and the hold an
//! unconsumed approval puts on background publication (K-I2).
use super::*;

fn control(fs: &mut Fs<Device>, op: Op, volume: &str, c: Control) -> Page {
    let q = change(fs, op, volume, c as u64);
    let page = execute(fs, &q).unwrap();
    assert!(matches!(page.row, Row::Applied { commit, .. } if commit == page.revision));
    // `kura` accepts an applied change only at a commit after the one it bound.
    assert!(page.revision > q.revision, "{:?}", q.op);
    page
}

#[test]
fn protection_starts_pauses_resumes_and_cancels() {
    let (mut fs, _, v, _) = fresh(1);
    let copies = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &copies).unwrap();
    let job = |fs: &Fs<Device>| fs.pool().conversion(v).unwrap();
    control(&mut fs, Op::Protect, "home/test", Control::Start);
    let started = job(&fs).unwrap();
    assert!(!started.paused);
    control(&mut fs, Op::Protect, "home/test", Control::Pause);
    assert!(job(&fs).unwrap().paused);
    control(&mut fs, Op::Protect, "home/test", Control::Resume);
    assert_eq!(job(&fs), Some(started));
    control(&mut fs, Op::Protect, "home/test", Control::Cancel);
    assert_eq!(job(&fs), None);
}

#[test]
fn a_scrub_starts_pauses_resumes_and_cancels() {
    let (mut fs, ..) = fresh(1);
    let phase = |fs: &Fs<Device>| fs.pool().scrub_status().unwrap().phase;
    control(&mut fs, Op::Scrub, "", Control::Start);
    assert_eq!(phase(&fs), Phase::Active);
    control(&mut fs, Op::Scrub, "", Control::Pause);
    assert_eq!(phase(&fs), Phase::Paused);
    control(&mut fs, Op::Scrub, "", Control::Resume);
    assert_eq!(phase(&fs), Phase::Active);
    control(&mut fs, Op::Scrub, "", Control::Cancel);
    assert_eq!(phase(&fs), Phase::Cancelled);
}

#[test]
fn plain_consume_refuses_maintenance_untouched() {
    let (mut fs, ..) = fresh(1);
    let head = fs.pool().last_commit();
    for q in [
        Request::new(Op::Check),
        Request::new(Op::PoolStatus),
        change(&fs, Op::Scrub, "", Control::Start as u64),
    ] {
        let a = fs.prepare(grant(&q), NOW, 0).unwrap();
        assert_eq!(
            fs.consume(a, &actor(), &q, NOW, 1),
            Err(sumi_proto::UNSUPPORTED)
        );
    }
    assert_eq!(fs.pool().last_commit(), head);
    assert_eq!(
        fs.pool().scrub_status(),
        None,
        "no scrub with a zero wall time"
    );
}

/// Every unexpired approval holds background work, a maintenance one as any other (6G-R:
/// before it only maintenance approvals did, and a clean's broke under a scrub); its expiry
/// releases it. The other families: `tests::management`.
#[test]
fn every_unexpired_approval_holds_background_work() {
    let (mut fs, ..) = fresh(1);
    let q = Request::new(Op::PoolStatus);
    let a = fs.prepare(grant(&q), NOW, 10).unwrap();
    assert_eq!(a.holds_background(10), Some(10 + TTL));
    assert_eq!(a.holds_background(9 + TTL), Some(10 + TTL));
    assert_eq!(a.holds_background(10 + TTL), None, "expiry releases it");
    let other = Request::new(Op::Volumes);
    let a = fs.prepare(grant(&other), NOW, 10).unwrap();
    assert_eq!(
        a.holds_background(10),
        Some(10 + TTL),
        "not maintenance, held too"
    );
    assert_eq!(a.holds_background(10 + TTL), None);
}

/// A control that does not fit the job's state is refused at prepare with a lasting status,
/// never `BUSY` (which `kura` asks again for): `NOT_FOUND` with no job to pause, resume or
/// cancel, `EXISTS` with a job already running or already as asked.
#[test]
fn a_control_that_does_not_fit_the_job_is_refused_for_good() {
    let (mut fs, ..) = fresh(1);
    let prepare = |fs: &mut Fs<Device>, op, volume, c: Control| {
        let q = change(fs, op, volume, c as u64);
        fs.prepare(grant(&q), NOW, 0).map(|_| ())
    };
    for c in [Control::Pause, Control::Resume, Control::Cancel] {
        assert_eq!(prepare(&mut fs, Op::Scrub, "", c), Err(NOT_FOUND), "{c:?}");
        assert_eq!(
            prepare(&mut fs, Op::Protect, "home/test", c),
            Err(NOT_FOUND),
            "{c:?}"
        );
    }
    control(&mut fs, Op::Scrub, "", Control::Start);
    assert_eq!(prepare(&mut fs, Op::Scrub, "", Control::Start), Err(EXISTS));
    assert_eq!(
        prepare(&mut fs, Op::Scrub, "", Control::Resume),
        Err(EXISTS)
    );
    control(&mut fs, Op::Scrub, "", Control::Pause);
    assert_eq!(prepare(&mut fs, Op::Scrub, "", Control::Pause), Err(EXISTS));
    let copies = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &copies).unwrap();
    control(&mut fs, Op::Protect, "home/test", Control::Start);
    assert_eq!(
        prepare(&mut fs, Op::Protect, "home/test", Control::Start),
        Err(EXISTS)
    );
    assert_eq!(
        prepare(&mut fs, Op::Protect, "home/test", Control::Resume),
        Err(EXISTS)
    );
}

/// A conversion does not start with nothing to convert (`EXISTS`) or while a live mapping has
/// a quarantined copy (`DAMAGED`: it waits for a repair, not for time).
#[test]
fn a_conversion_start_names_why_it_cannot_run() {
    let (mut fs, _, v, _) = fresh(1);
    let none = fs.pool_mut().preview_conversion(v).unwrap();
    assert_eq!(none.remaining_extents, 0);
    assert_eq!(super::super::check_start(&none), Err(EXISTS));
    let q = change(&fs, Op::Protect, "home/test", Control::Start as u64);
    assert_eq!(fs.prepare(grant(&q), NOW, 0).map(|_| ()), Err(EXISTS));
    let copies = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &copies).unwrap();
    let mut p = fs.pool_mut().preview_conversion(v).unwrap();
    assert_ne!(p.remaining_extents, 0);
    assert_eq!(super::super::check_start(&p), Ok(()));
    p.excluded_extents = 1;
    assert_eq!(super::super::check_start(&p), Err(sumi_proto::DAMAGED));
}
