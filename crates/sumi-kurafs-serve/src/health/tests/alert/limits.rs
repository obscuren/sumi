//! Rate limits and state entries: one alert per class per hour, state
//! repeats counted, damage repeats dropped without a count.
use super::*;

#[test]
fn one_alert_per_class_per_hour_to_the_nanosecond() {
    let mut a = Alerts::new(IDS);
    let t = 5 * SECOND;
    assert!(a.observe_state(Degraded, false, t, NOW));
    a.observe_state(Healthy, false, t + 1, NOW);
    assert!(!a.observe_state(Degraded, false, t + HOUR - 1, NOW));
    a.observe_state(Healthy, false, t + HOUR - 1, NOW);
    assert!(a.observe_state(Degraded, false, t + HOUR, NOW));
    assert_eq!(classes(&a), [(DEGRADED, 0), (DEGRADED, 1)]);
    let last = kept(&a)[1];
    assert_eq!(
        (last.seq, last.pool, last.state, last.read_only, last.utc),
        (2, 0, Degraded, false, NOW)
    );
}

#[test]
fn repeats_inside_the_window_are_carried_by_the_next_alert() {
    let mut a = Alerts::new(IDS);
    a.observe_state(Degraded, false, 0, NOW);
    for n in 1..=5 {
        a.observe_state(Healthy, false, n, NOW);
        assert!(!a.observe_state(Degraded, false, n, NOW));
    }
    // The count rides on the next emitted alert of that class, then resets.
    a.observe_state(Healthy, false, HOUR, NOW);
    assert!(a.observe_state(Degraded, false, HOUR, NOW));
    a.observe_state(Healthy, false, 2 * HOUR, NOW);
    assert!(a.observe_state(Degraded, false, 2 * HOUR, NOW));
    assert_eq!(classes(&a), [(DEGRADED, 0), (DEGRADED, 5), (DEGRADED, 0)]);
}

#[test]
fn classes_have_their_own_limits() {
    let mut a = Alerts::new(IDS);
    assert!(a.observe_state(Degraded, false, 0, NOW));
    assert!(a.observe_state(ReadOnly, true, 1, NOW));
    a.damage();
    assert!(a.observe_state(ReadOnly, true, 2, NOW));
    assert!(a.observe_state(Stopped, true, 3, NOW));
    // A second Degraded is dropped; the others are not touched by it.
    a.observe_state(Degraded, false, 4, NOW);
    assert_eq!(
        classes(&a),
        [(DEGRADED, 0), (READ_ONLY, 0), (DAMAGE, 0), (STOPPED, 0)]
    );
    assert!(kept(&a).iter().skip(1).all(|x| x.read_only));
}

#[test]
fn flapping_within_the_hour_is_one_alert() {
    let mut a = Alerts::new(IDS);
    let mut emitted = 0;
    for n in 0..100u64 {
        let state = if n % 2 == 0 { Degraded } else { Healthy };
        emitted += usize::from(a.observe_state(state, false, n * 30 * SECOND, NOW));
    }
    assert_eq!(emitted, 1);
    assert_eq!(a.latest(Admins), 1);
    // Staying in the state is not a repeat.
    for n in 0..10 {
        assert!(!a.observe_state(Healthy, false, HOUR + n, NOW));
    }
    a.observe_state(Degraded, false, 2 * HOUR, NOW);
    assert_eq!(classes(&a), [(DEGRADED, 0), (DEGRADED, 49)]);
}

#[test]
fn a_pool_that_starts_degraded_alerts_once() {
    let mut a = Alerts::new(IDS);
    assert!(a.observe_state(Degraded, false, 0, NOW));
    for n in 1..1000 {
        assert!(!a.observe_state(Degraded, false, n * HOUR, NOW));
    }
    assert_eq!(a.latest(Admins), 1);
    // A healthy start alerts nothing.
    let mut b = Alerts::new(IDS);
    assert!(!b.observe_state(Healthy, false, 0, NOW));
    assert_eq!(b.latest(Admins), 0);
}

#[test]
fn stopped_after_degraded_within_the_hour_still_emits() {
    let mut a = Alerts::new(IDS);
    a.observe_state(Degraded, false, 0, NOW);
    assert!(a.fail(1, NOW));
    assert_eq!(classes(&a), [(DEGRADED, 0), (STOPPED, 0)]);
    // Once per start: a stop already alerted is not repeated.
    assert!(!a.fail(2, NOW));
    assert!(!a.observe_state(Stopped, true, 3, NOW));
    let stop = kept(&a)[1];
    assert_eq!((stop.state, stop.read_only), (Stopped, true));

    // A failure after a stop the limit dropped still alerts, whatever
    // the limit says.
    let mut b = Alerts::new(IDS);
    assert!(b.observe_state(Stopped, true, 0, NOW));
    b.observe_state(Degraded, false, 1, NOW);
    assert!(!b.observe_state(Stopped, true, 2, NOW));
    assert!(b.fail(3, NOW));
    assert_eq!(classes(&b), [(STOPPED, 0), (DEGRADED, 0), (STOPPED, 1)]);
    // A failure before any observation alerts too.
    let mut c = Alerts::new(IDS);
    assert!(c.fail(0, 0));
    assert_eq!(classes(&c), [(STOPPED, 0)]);
}

#[test]
fn damage_comes_from_no_source_unresolved_and_repeated_damage() {
    use RepairProgress as P;
    let (mut fs, v, f) = fresh();
    let live = range(&mut fs, v, f);
    let saved = FileRange {
        snapshot: Some(1),
        ..live
    };
    for signal in [
        Signal::Repair(RepairSubject::File(live), P::NoSource),
        Signal::Repair(RepairSubject::File(saved), P::NoSource),
        Signal::Repair(RepairSubject::Metadata, P::NoSource),
        Signal::Scrub(Phase::Unresolved),
    ] {
        let mut h = Health::new(fs.pool(), IDS);
        h.note(signal);
        assert!(h.alerts_mut().observe_state(Degraded, false, 0, NOW));
        assert_eq!(
            classes(h.alerts()),
            [(DEGRADED, 0), (DAMAGE, 0)],
            "{signal:?}"
        );
    }
    for signal in [
        Signal::Repair(RepairSubject::File(live), P::Verified),
        Signal::Repair(RepairSubject::Metadata, P::Relocated),
        Signal::Scrub(Phase::Clean),
        Signal::Scrub(Phase::Failed),
        Signal::Repair(RepairSubject::File(live), P::Stale),
    ] {
        let mut h = Health::new(fs.pool(), IDS);
        h.note(signal);
        h.alerts_mut().observe_state(Healthy, false, 0, NOW);
        assert_eq!(h.alerts().latest(Admins), 0, "{signal:?}");
    }
    let mut h = Health::new(fs.pool(), IDS);
    h.quarantine(2);
    h.alerts_mut().observe_state(Healthy, false, 0, NOW);
    assert_eq!(classes(h.alerts()), [(DAMAGE, 0)]);
    // Several outcomes in one tick are one alert; repeats inside the hour
    // are dropped. A live file's same contents are not raised again
    // even after the hour; other damage is.
    let mut h = Health::new(fs.pool(), IDS);
    let nosource = Signal::Repair(RepairSubject::File(live), P::NoSource);
    h.note(nosource);
    h.note(nosource);
    h.note(Signal::Scrub(Phase::Unresolved));
    h.alerts_mut().observe_state(Healthy, false, 0, NOW);
    h.note(Signal::Repair(RepairSubject::Metadata, P::NoSource));
    assert!(!h.alerts_mut().observe_state(Healthy, false, 1, NOW));
    h.note(nosource);
    assert!(!h.alerts_mut().observe_state(Healthy, false, 2 * HOUR, NOW));
    h.alerts_mut().observe_state(Degraded, false, 2 * HOUR, NOW);
    h.note(Signal::Scrub(Phase::Unresolved));
    assert!(h.alerts_mut().observe_state(Degraded, false, 2 * HOUR, NOW));
    assert_eq!(
        classes(h.alerts()),
        [(DAMAGE, 0), (DEGRADED, 0), (DAMAGE, 0)]
    );
    assert_eq!(kept(h.alerts())[2].state, Degraded);
}

/// A count of damage would tell a user how many of other users' files
/// were damaged (their own notices subtracted), so a Damage alert never
/// carries one; the state classes count public transitions only.
#[test]
fn damage_alerts_carry_no_count() {
    let mut a = Alerts::new(IDS);
    a.damage();
    assert!(a.observe_state(Degraded, false, 0, NOW));
    for n in 1..=20 {
        a.damage();
        a.damage();
        assert!(!a.observe_state(Degraded, false, n, NOW));
        a.observe_state(Healthy, false, n, NOW);
        a.observe_state(Degraded, false, n, NOW);
    }
    a.damage();
    assert!(a.observe_state(Degraded, false, HOUR, NOW));
    a.observe_state(Healthy, false, HOUR, NOW);
    a.observe_state(Degraded, false, HOUR, NOW);
    assert_eq!(
        classes(&a),
        [(DEGRADED, 0), (DAMAGE, 0), (DAMAGE, 0), (DEGRADED, 20)]
    );
    assert!(
        kept(&a)
            .iter()
            .all(|x| x.class != DAMAGE || x.suppressed == 0)
    );
}

#[test]
fn a_state_that_refuses_writes_always_says_read_only() {
    // The shown state wins over a missing warning, so the alert encodes.
    for state in [ReadOnly, Stopped, PoolState::Unavailable] {
        let mut a = Alerts::new(IDS);
        a.damage();
        a.observe_state(state, false, 0, NOW);
        assert!(!kept(&a).is_empty(), "{state:?}");
        assert!(kept(&a).iter().all(|x| x.read_only), "{state:?}");
        let mut b = [0; sumi_proto::kura::alert::MAX];
        for x in kept(&a) {
            let k = Wake {
                instance: ADMINS,
                latest: a.latest(Admins),
                notices: 0,
                lost: false,
                alert: Some(x),
            };
            assert!(k.encode(&mut b).is_ok(), "{x:?}");
        }
    }
    // A writable state keeps the warning as given.
    let mut a = Alerts::new(IDS);
    a.observe_state(Degraded, false, 0, NOW);
    a.damage();
    a.observe_state(Degraded, true, 1, NOW);
    let got: Vec<_> = kept(&a).iter().map(|x| x.read_only).collect();
    assert_eq!(got, [false, true]);
}
