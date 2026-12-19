//! Every approved control's success path, the plain `consume` refusal, and the hold an
//! unconsumed approval puts on publishing maintenance (K-I2).
use super::*;

fn control(fs: &mut Fs<Device>, op: Op, volume: &str, c: Control) -> Page {
    let q = change(fs, op, volume, c as u64);
    let page = execute(fs, &q).unwrap();
    assert!(matches!(page.row, Row::Applied { commit, .. } if commit == page.revision));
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

#[test]
fn only_an_unexpired_maintenance_approval_holds_maintenance() {
    let (mut fs, ..) = fresh(1);
    let q = Request::new(Op::PoolStatus);
    let a = fs.prepare(grant(&q), NOW, 10).unwrap();
    assert_eq!(a.holds_maintenance(10), Some(10 + TTL));
    assert_eq!(a.holds_maintenance(9 + TTL), Some(10 + TTL));
    assert_eq!(a.holds_maintenance(10 + TTL), None, "expiry releases it");
    let other = Request::new(Op::Volumes);
    let a = fs.prepare(grant(&other), NOW, 10).unwrap();
    assert_eq!(a.holds_maintenance(10), None, "not maintenance");
}
