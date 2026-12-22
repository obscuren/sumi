//! An unconsumed approval, maintenance or not (KuraFS 6G-R), holds every publishing turn until
//! it is consumed or expires, within the hold budget (K-I2), so a pause or cancel of a running
//! conversion, or a clean, can bind the exact commit.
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

/// A pool with no scrub record, so its first scrub is due at once, and an approved `kura clean`
/// of `v3`'s file waiting for its password box (prepared at `mono`).
fn clean_waiting(mono: u64) -> (Fs<Shared>, Maintenance, Request, Approval) {
    let (mut pool, _disk) = fresh();
    add(&mut pool, 3, VolumeKind::File);
    let m = Maintenance::new(&pool, 0, UTC);
    let mut fs = Fs::new(pool, [1; 16], || Ok([6; 16]));
    assert!(fs.pool().scrub_status().is_none());
    let mut q = Request::new(Op::Clean);
    q.volume = "/v3/record".into();
    q.revision = fs.pool().last_commit();
    q.nonce = 77;
    let a = prepare(&mut fs, &q, mono);
    (fs, m, q, a)
}

/// KuraFS 6G-R (the `login-persist` boot of the first AArch64 guest run): a waiting clean
/// approval holds the first scrub of a pool with no scrub record, so the scrub publishes
/// nothing while the password box is up and the consume applies; the scrub runs after it.
#[test]
fn a_waiting_clean_holds_the_first_scrub_and_then_applies() {
    let (mut fs, mut m, q, a) = clean_waiting(0);
    m.hold(hold([&a], 0), 0);
    assert_eq!(m.held(0), Some(TTL));
    let head = fs.pool().last_commit();
    // The box is up for two seconds with no other traffic.
    assert!(!turns(&mut m, &mut fs, 0, 2 * SECOND), "the scrub is held");
    assert_eq!(fs.pool().last_commit(), head);
    consume(&mut fs, a, &q, 2 * SECOND).unwrap();
    assert!(fs.pool().last_commit() > head, "the clean applied");
    assert!(fs.pool().scrub_status().is_none());
    m.hold(None, 2 * SECOND);
    assert!(
        turns(&mut m, &mut fs, 2 * SECOND, 2 * SECOND),
        "the scrub resumes"
    );
    assert!(fs.pool().scrub_status().is_some());
}

/// The budget still bounds the hold (K-I2, K-M1): a clean approval made once one budget of
/// hold is spent holds nothing, the first scrub publishes while its box is up, and its consume
/// answers `BUSY` with nothing applied (what every clean met before 6G-R).
#[test]
fn a_clean_approved_with_the_budget_spent_is_broken_by_the_scrub() {
    let end = TTL;
    let (mut fs, mut m, q, a) = clean_waiting(end);
    m.hold(Some(TTL), 0);
    assert_eq!(m.held(0), Some(TTL));
    m.hold(hold([&a], end), end);
    assert_eq!(
        hold([&a], end),
        Some(end + TTL),
        "the approval asks for a hold"
    );
    assert_eq!(m.held(end), None, "the budget is spent");
    let head = fs.pool().last_commit();
    assert!(turns(&mut m, &mut fs, end, 2 * SECOND), "the scrub runs");
    assert!(fs.pool().last_commit() > head, "and publishes");
    assert_eq!(
        consume(&mut fs, a, &q, end + 2 * SECOND),
        Err(sumi_proto::BUSY)
    );
}

/// Preview alternative approval sets without changing the clock or budget.
/// An in-drain approval can defer a NOTICE while time remains. An approval
/// made after exhaustion cannot. The handler charges the actual choice
/// with `Waiting::notice_hold`, covered by the in-drain and refill tests.
#[test]
fn a_notice_sees_a_hold_only_within_the_budget() {
    let (mut fs, mut m, q, a) = clean_waiting(0);
    assert!(
        m.budget().would_hold(hold([&a], 0), 0),
        "prepared in this drain"
    );
    assert!(!m.budget().would_hold(None, 0));
    let before = format!("{:?}", m.budget());
    assert!(m.budget().would_hold(Some(TTL), 0));
    assert_eq!(
        format!("{:?}", m.budget()),
        before,
        "a test preview must leave the budget unchanged"
    );
    m.hold(hold([&a], 0), 0);
    assert!(m.budget().would_hold(hold([&a], SECOND), SECOND));
    // The budget is spent at the approval's expiry; a new box there holds nothing.
    let end = TTL;
    let late = prepare(&mut fs, &q, end);
    assert_eq!(
        hold([&late], end),
        Some(end + TTL),
        "the approval asks for a hold"
    );
    assert!(
        !m.budget().would_hold(hold([&late], end), end),
        "the budget is spent"
    );
    m.hold(hold([&late], end), end);
    assert_eq!(m.held(end), None, "as the loop decides");
}

/// A consumed approval ends the hold for NOTICE in this drain. Preview
/// both outcomes, then apply the update as the handler does.
#[test]
fn a_notice_after_the_approval_was_consumed_sees_no_hold() {
    let (_fs, mut m, _q, a) = clean_waiting(0);
    m.hold(hold([&a], 0), 0);
    assert!(m.held(SECOND).is_some(), "the loop's hold still runs");
    assert!(
        !m.budget().would_hold(None, SECOND),
        "nothing waits any more"
    );
    assert!(m.budget().would_hold(hold([&a], SECOND), SECOND));
    let mut handler = m.budget().clone();
    handler.set(None, SECOND);
    assert!(!handler.notice_hold(None, SECOND));
    assert_eq!(m.held(SECOND), None);
}

/// A drain can serve PREPARE, NOTICE and another PREPARE before the loop
/// next accounts the hold. It may spend considerable time on other I/O.
#[test]
fn a_hold_already_deferring_notices_counts_from_inside_the_drain() {
    let (mut fs, mut m, _, clean) = clean_waiting(0);
    let mut handler = m.budget().clone();
    handler.set(hold([&clean], 0), 0);
    assert!(handler.notice_hold(hold([&clean], SECOND), SECOND));
    let at = 30 * SECOND;
    let read = Request::new(Op::Volumes);
    let list = prepare(&mut fs, &read, at);
    handler.set(hold([&clean, &list], at), at);
    // The drain ends. The later read cannot buy the 30 seconds again.
    m.hold(hold([&clean, &list], at), at);
    assert_eq!(m.held(at), Some(TTL));
    assert!(!turn(&mut m, fs.pool_mut(), TTL - 1, false));
    assert!(!handler.notice_hold(hold([&list], TTL), TTL));
    assert!(turn(&mut m, fs.pool_mut(), TTL, false));
    assert_eq!(
        consume(&mut fs, list, &read, TTL + 1),
        Err(sumi_proto::BUSY)
    );
}

#[test]
fn a_notice_at_refill_starts_charging_before_the_drain_ends() {
    let (mut fs, mut m, _, clean) = clean_waiting(0);
    let mut handler = m.budget().clone();
    handler.set(hold([&clean], 0), 0);
    m.hold(None, TTL);
    assert!(turn(&mut m, fs.pool_mut(), TTL, false));
    let refill = 2 * TTL;
    let read = Request::new(Op::Volumes);
    let a = prepare(&mut fs, &read, refill - 1);
    handler.set(hold([&a], refill - 1), refill - 1);
    assert_eq!(handler.held(refill - 1), None);
    assert!(handler.notice_hold(hold([&a], refill), refill));
    let later = refill + 30 * SECOND;
    let b = prepare(&mut fs, &read, later);
    handler.set(hold([&a, &b], later), later);
    assert_eq!(m.held(later), Some(refill + TTL));
}

/// All events and expiries in this trace fall on whole seconds. The
/// overlap with a moving 240 s window varies linearly between those
/// boundaries, so checking every second also covers fractional starts.
#[test]
fn overlapping_approvals_including_reads_obey_every_rolling_window() {
    let (mut fs, mut m, _, clean) = clean_waiting(0);
    let mut handler = m.budget().clone();
    let mut permits = vec![clean];
    let mut trace = Vec::new();
    let mut resumes = 0;
    for s in 0..1200 {
        let mono = s * SECOND;
        // Renew before expiry. Drop every connection at different
        // intervals so some holds end early and others overlap.
        if s % 173 == 51 {
            permits.clear();
        }
        if s % 37 == 0 {
            let op = if s % 2 == 0 {
                Op::Volumes
            } else {
                Op::PoolStatus
            };
            permits.push(prepare(&mut fs, &Request::new(op), mono));
        }
        let until = hold(&permits, mono);
        handler.set(until, mono);
        m.hold(until, mono);
        let held = m.held(mono).is_some();
        assert_eq!(m.held(mono + SECOND - 1).is_some(), held);
        assert_eq!(handler.notice_hold(until, mono), held);
        if held && trace.last() == Some(&0) {
            resumes += 1;
        }
        trace.push(u64::from(held));
        let ran = turn(&mut m, fs.pool_mut(), mono, false);
        assert!(!(held && ran));
    }
    let peak = trace
        .windows(240)
        .map(|w| w.iter().sum::<u64>())
        .max()
        .unwrap();
    println!(
        "S06 elapsed_s={} window_s=240 peak_hold_s={peak} resumptions={resumes}",
        trace.len()
    );
    assert_eq!(peak, 120);
    assert!(resumes >= 4);
    assert_eq!(state(fs.pool().scrub_status()), State::Clean);
}

#[test]
fn a_foreground_commit_under_a_hold_invalidates_an_approved_read() {
    let (mut pool, _) = fresh();
    let (vol, obj) = add(&mut pool, 3, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let mut fs = Fs::new(pool, [1; 16], || Ok([6; 16]));
    let read = Request::new(Op::Volumes);
    let a = prepare(&mut fs, &read, 0);
    m.hold(hold([&a], 0), 0);
    let node = sumi_kurafs_serve::Node::In { vol, obj };
    fs.with_room(UTC, |fs| fs.write(node, 0, b"edit", UTC))
        .unwrap();
    assert!(foreground_changes(&fs));
    assert!(!m.commit_due(&fs, 0, UTC));
    let at = fs.next_commit_at().unwrap();
    assert_eq!(m.held(at - UTC), Some(TTL));
    assert!(m.commit_due(&fs, at - UTC, at));
    fs.commit(at).unwrap();
    assert_eq!(
        consume(&mut fs, a, &read, at - UTC + 1),
        Err(sumi_proto::BUSY)
    );
}
