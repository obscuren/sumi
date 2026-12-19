//! An unconsumed `kura.maintenance` approval holds every publishing turn until it is consumed
//! or expires (K-I2), so a pause or cancel of a running conversion can bind the exact commit.
use super::*;
use crate::maintenance::hold;
use sumi_abi::Stamp;
use sumi_kurafs_serve::{Approval, Clocks, Fs};
use sumi_proto::kura::{Control, Op, Prepare, Request};

const TTL: u64 = 120 * SECOND;

fn stamp() -> Stamp {
    Stamp {
        uid: 55,
        pid: 5,
        app: 17,
        ..Stamp::default()
    }
}

fn ask(fs: &Fs<Shared>, op: Op, value: u64) -> Request {
    let mut q = Request::new(op);
    q.volume = "v3".into();
    q.revision = fs.pool().last_commit();
    q.nonce = 77;
    q.value = value;
    q
}

fn prepare(fs: &mut Fs<Shared>, q: &Request, clock: u64) -> Approval {
    let s = stamp();
    let grant = Prepare {
        uid: s.uid,
        pid: s.pid,
        app: s.app,
        request: q.clone(),
    };
    fs.prepare(grant, UTC, clock).unwrap()
}

fn consume(fs: &mut Fs<Shared>, a: Approval, q: &Request, clock: u64) -> Result<(), i32> {
    let at = Clocks {
        now: UTC,
        wall: UTC,
        clock,
    };
    fs.consume_with(a, &stamp(), q, at, None).map(drop)
}

fn control(fs: &mut Fs<Shared>, op: Op, value: u64, clock: u64) {
    let q = ask(fs, op, value);
    let a = prepare(fs, &q, clock);
    consume(fs, a, &q, clock).unwrap();
}

/// A pool whose weekly scrub is done, with a conversion running on `v3`'s one extent.
fn converting() -> (Fs<Shared>, Maintenance, VolId, u64) {
    let (mut pool, _disk) = fresh();
    let (v, _) = add(&mut pool, 3, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    assert!(!turn(&mut m, &mut pool, 0, false));
    assert!(turn(&mut m, &mut pool, SECOND, false));
    let at = finish(&mut m, &mut pool, SECOND);
    let mut fs = Fs::new(pool, [1; 16], || Ok([6; 16]));
    control(&mut fs, Op::Copies, 2, at);
    control(&mut fs, Op::Protect, Control::Start as u64, at);
    (fs, m, v, at)
}

/// Turns over `span` from `from`, past the quiet and conversion delays: whether any worked.
fn turns(m: &mut Maintenance, fs: &mut Fs<Shared>, from: u64, span: u64) -> bool {
    let mut worked = false;
    let mut mono = from;
    while mono < from + span {
        worked |= turn(m, fs.pool_mut(), mono, false);
        mono += CONVERT_NS;
    }
    worked
}

#[test]
fn a_waiting_pause_holds_the_conversion_and_then_applies() {
    let (mut fs, mut m, v, at) = converting();
    let job = fs.pool().conversion(v).unwrap().unwrap();
    let q = ask(&fs, Op::Protect, Control::Pause as u64);
    let a = prepare(&mut fs, &q, at);
    m.hold(hold([&a], at), at);
    assert_eq!(m.deadline(fs.pool(), at, UTC), Some(at + TTL));
    let head = fs.pool().last_commit();
    // The password box takes its time; every due conversion step is held off.
    assert!(!turns(&mut m, &mut fs, at, 5 * SECOND));
    assert_eq!(fs.pool().last_commit(), head);
    assert_eq!(fs.pool().conversion(v).unwrap(), Some(job));
    consume(&mut fs, a, &q, at + 5 * SECOND).unwrap();
    assert!(fs.pool().conversion(v).unwrap().unwrap().paused);
}

#[test]
fn an_abandoned_approval_releases_the_hold_at_its_expiry() {
    let (mut fs, mut m, v, at) = converting();
    let job = fs.pool().conversion(v).unwrap().unwrap();
    let q = ask(&fs, Op::Protect, Control::Cancel as u64);
    let a = prepare(&mut fs, &q, at);
    m.hold(hold([&a], at), at);
    let head = fs.pool().last_commit();
    assert!(!turns(&mut m, &mut fs, at, 5 * SECOND));
    assert!(!turn(&mut m, fs.pool_mut(), at + TTL - 1, false));
    assert_eq!(fs.pool().last_commit(), head);
    // The timer woke at the expiry. The hold lapses on its own, and the loop's
    // recomputation finds nothing holding either.
    let end = at + TTL;
    assert_eq!(m.held(end - 1), Some(end));
    assert_eq!(m.held(end), None);
    assert_eq!(hold([&a], end - 1), Some(end));
    assert_eq!(hold([&a], end), None);
    m.hold(hold([&a], end), end);
    assert!(turns(&mut m, &mut fs, end, SECOND), "maintenance resumes");
    assert!(fs.pool().last_commit() > head);
    assert_ne!(
        fs.pool().conversion(v).unwrap(),
        Some(job),
        "the job moved on"
    );
    assert!(consume(&mut fs, a, &q, end).is_err(), "expired");
}

#[test]
fn the_latest_waiting_approval_sets_the_end() {
    let (mut fs, ..) = converting();
    let q = Request::new(Op::PoolStatus);
    let early = prepare(&mut fs, &q, 10);
    let late = prepare(&mut fs, &q, 20);
    assert_eq!(hold([&early, &late], 20), Some(20 + TTL));
    assert_eq!(hold([&late, &early], 10 + TTL), Some(20 + TTL));
    assert_eq!(hold([&early, &late], 20 + TTL), None);
    assert_eq!(hold([], 0), None);
}

#[test]
fn chained_approvals_hold_for_one_budget_then_maintenance_runs() {
    let (mut fs, mut m, _, at) = converting();
    let head = fs.pool().last_commit();
    // A new approval arrives just before each one expires, with no password typed.
    m.hold(Some(at + TTL), at);
    assert_eq!(m.held(at), Some(at + TTL));
    let next = at + TTL - SECOND;
    m.hold(Some(next + TTL), next);
    assert_eq!(m.held(next), Some(at + TTL), "capped at one budget");
    let end = at + TTL;
    m.hold(Some(next + TTL), end);
    assert_eq!(m.held(end), None, "the budget is spent");
    assert!(
        m.deadline(fs.pool(), end, UTC).is_some_and(|t| t <= end),
        "work is due"
    );
    assert!(turns(&mut m, &mut fs, end, SECOND), "maintenance runs");
    assert!(fs.pool().last_commit() > head);
    // Approvals hold again only after a budget of free time with a turn in it.
    let soon = end + TTL - SECOND;
    m.hold(Some(soon + TTL), soon);
    assert_eq!(m.held(soon), None);
    let rested = end + TTL;
    m.hold(Some(rested + TTL), rested);
    assert_eq!(m.held(rested), Some(rested + TTL));
}

#[test]
fn the_budget_counts_every_hold_and_needs_a_turn_to_refill() {
    use crate::maintenance::waiting::{BUDGET, Waiting};
    let mut w = Waiting::default();
    w.turned(0);
    // Separate holds add up while the free time between them is short.
    w.set(Some(100 * SECOND), 0);
    w.set(None, 60 * SECOND);
    w.set(Some(400 * SECOND), 70 * SECOND);
    assert_eq!(w.held(70 * SECOND), Some(130 * SECOND));
    w.set(None, 130 * SECOND);
    // A budget of free time without a turn refills nothing; a turn earlier does not count.
    let later = 130 * SECOND + BUDGET + 1;
    w.set(Some(later + TTL), later);
    assert_eq!(w.held(later), None);
    w.turned(later + 1);
    w.set(Some(later + TTL), later + 2);
    assert_eq!(w.held(later + 2), Some(later + TTL));
    // An expired or past end never holds.
    let mut w = Waiting::default();
    w.set(Some(5), 5);
    assert_eq!(w.held(5), None);
}

/// A hold ended early (its approval consumed) starts its free time then, not at the
/// approval's expiry: a turn soon after refills nothing before a full budget of free time.
#[test]
fn a_hold_ended_early_frees_from_then() {
    use crate::maintenance::waiting::Waiting;
    let mut w = Waiting::default();
    w.set(Some(120 * SECOND), 0);
    w.set(None, 50 * SECOND);
    assert_eq!(w.held(50 * SECOND), None);
    w.turned(60 * SECOND);
    w.set(Some(245 * SECOND), 125 * SECOND);
    assert_eq!(
        w.held(125 * SECOND),
        Some(195 * SECOND),
        "70 s of budget left"
    );
}
