//! Audiences (owner ruling 2026-12-19, "Admins only"): Damage reaches
//! only administrators, and each audience numbers its own alerts, so what
//! everyone sees is the same whether or not hidden Damage alerts happened.
use super::*;

/// Every alert `audience` keeps, oldest first, read as its client would.
fn kept_in(a: &Alerts, audience: Audience) -> Vec<Alert> {
    let mut out = Vec::new();
    let mut after = 0;
    for _ in 0..=RING {
        let wait = Wait {
            instance: a.instance(audience),
            after,
            notices: u64::MAX,
            flags: 0,
        };
        match a.answer(&wait, 1, audience) {
            AlertAnswer::Now(Wake { alert: Some(x), .. }) if x.seq > after => {
                out.push(x);
                after = x.seq;
            }
            _ => break,
        }
    }
    out
}

fn seqs_and_classes(a: &Alerts, audience: Audience) -> Vec<(u64, u8)> {
    kept_in(a, audience)
        .iter()
        .map(|x| (x.seq, x.class))
        .collect()
}

#[test]
fn administrators_get_every_class_and_everyone_the_state_classes() {
    let mut a = Alerts::new(IDS);
    a.observe_state(Degraded, false, 0, NOW);
    a.observe_state(ReadOnly, true, 1, NOW);
    a.damage();
    a.observe_state(ReadOnly, true, 2, NOW);
    a.observe_state(Stopped, true, 3, NOW);
    assert_eq!(
        seqs_and_classes(&a, Admins),
        [(1, DEGRADED), (2, READ_ONLY), (3, DAMAGE), (4, STOPPED)]
    );
    assert_eq!(
        seqs_and_classes(&a, Everyone),
        [(1, DEGRADED), (2, READ_ONLY), (3, STOPPED)]
    );
    assert_eq!((a.latest(Admins), a.latest(Everyone)), (4, 3));
    assert_eq!(
        (a.instance(Admins), a.instance(Everyone)),
        (ADMINS, EVERYONE)
    );
}

#[test]
fn a_damage_alert_parks_everyone_and_wakes_administrators() {
    let mut a = Alerts::new(IDS);
    let mut w: Waiters<u32> = Waiters::new(8);
    a.observe_state(Healthy, false, 0, NOW);
    let all = Wait {
        instance: EVERYONE,
        ..Default::default()
    };
    let admin = Wait {
        instance: ADMINS,
        ..Default::default()
    };
    assert_eq!(w.wait(&a, Everyone, 1, 7, all, 10), Waited::Parked);
    assert_eq!(w.wait(&a, Admins, 2, 8, admin, 20), Waited::Parked);
    let before = a.changes();
    a.damage();
    a.observe_state(Healthy, false, 1, NOW);
    assert_ne!(a.changes(), before, "one counter for both audiences");
    let woke = w.ready(&a);
    assert_eq!(woke.len(), 1);
    assert_eq!((woke[0].conn, woke[0].token), (2, 20));
    assert_eq!(woke[0].wake.alert.unwrap().class, DAMAGE);
    // Everyone's wait answers `Park` again, and NOWAIT finds nothing.
    assert_eq!(w.len(), 1);
    let nowait = Wait {
        flags: NOWAIT,
        ..all
    };
    let AlertAnswer::Now(seen) = a.answer(&nowait, 7, Everyone) else {
        panic!("NOWAIT parked");
    };
    assert_eq!((seen.latest, seen.alert, seen.lost), (0, None, false));
}

/// The same state transitions with and without hidden Damage alerts give
/// everyone the same answers to every cursor: no gap in the sequence, no
/// early `lost`, no shorter replay.
#[test]
fn hidden_damage_leaves_no_trace_for_everyone() {
    let run = |with_damage: bool| {
        let mut a = Alerts::new(IDS);
        for n in 0..RING as u64 + 3 {
            let t = n * HOUR;
            if with_damage {
                a.damage();
            }
            let state = if n % 2 == 0 { Degraded } else { ReadOnly };
            a.observe_state(state, state == ReadOnly, t, NOW);
            if with_damage {
                // A second damage inside the hour is dropped either way.
                a.damage();
                a.observe_state(state, state == ReadOnly, t + 1, NOW);
            }
        }
        a
    };
    let (plain, hidden) = (run(false), run(true));
    assert!(hidden.latest(Admins) > plain.latest(Admins));
    assert_eq!(plain.latest(Everyone), RING as u64 + 3);
    assert_eq!(hidden.latest(Everyone), plain.latest(Everyone));
    let ask = |a: &Alerts, wait: Wait| a.answer(&wait, 1, Everyone);
    for after in 0..=plain.latest(Everyone) + 1 {
        for flags in [0, NOWAIT] {
            let wait = Wait {
                instance: EVERYONE,
                after,
                notices: 0,
                flags,
            };
            assert_eq!(ask(&hidden, wait), ask(&plain, wait), "after {after}");
        }
    }
    // A previous run's cursor replays the same, from the same oldest.
    let old = Wait {
        instance: 0x0bad,
        after: 3,
        ..Default::default()
    };
    assert_eq!(ask(&hidden, old), ask(&plain, old));
    let AlertAnswer::Now(replay) = ask(&plain, old) else {
        panic!("a foreign cursor parked");
    };
    assert_eq!((replay.alert.unwrap().seq, replay.lost), (4, true));
    assert_eq!(kept_in(&hidden, Everyone), kept_in(&plain, Everyone));
}

/// A session whose audience changed (made or unmade an administrator)
/// holds the other feed's cursor: it reads as foreign and replays from
/// the oldest alert its new audience keeps.
#[test]
fn a_cursor_from_the_other_audience_reads_as_foreign() {
    let mut a = Alerts::new(IDS);
    a.damage();
    a.observe_state(Degraded, false, 0, NOW);
    a.observe_state(ReadOnly, true, 1, NOW);
    // Everyone's seq 1 is Degraded; the administrators' 1 and 2 are
    // Degraded and Damage, in the order raised.
    let admin_cursor = Wait {
        instance: ADMINS,
        after: a.latest(Admins),
        ..Default::default()
    };
    let AlertAnswer::Now(w) = a.answer(&admin_cursor, 7, Everyone) else {
        panic!("another audience's cursor parked");
    };
    let first = w.alert.unwrap();
    assert_eq!(
        (first.seq, first.class, w.lost, w.instance),
        (1, DEGRADED, false, EVERYONE)
    );
    let everyone_cursor = Wait {
        instance: EVERYONE,
        after: a.latest(Everyone),
        ..Default::default()
    };
    let AlertAnswer::Now(w) = a.answer(&everyone_cursor, 7, Admins) else {
        panic!("another audience's cursor parked");
    };
    assert_eq!((w.alert.unwrap().seq, w.instance), (1, ADMINS));
    // In its own audience the same cursor is caught up.
    assert_eq!(a.answer(&everyone_cursor, 7, Everyone), AlertAnswer::Park);
}

/// `fail` drops damage noted since the last observation: the Stopped
/// alert answers every parked wait, administrators' included, and the
/// dropped damage is not raised later either.
#[test]
fn a_failure_drops_pending_damage_and_answers_with_stopped() {
    let mut a = Alerts::new(IDS);
    let mut w: Waiters<u32> = Waiters::new(8);
    a.observe_state(Healthy, false, 0, NOW);
    let admin = Wait {
        instance: ADMINS,
        ..Default::default()
    };
    assert_eq!(w.wait(&a, Admins, 1, 7, admin, 10), Waited::Parked);
    a.damage();
    assert!(a.fail(1, NOW));
    let woke = w.ready(&a);
    assert_eq!(woke.len(), 1);
    assert_eq!(woke[0].wake.alert.unwrap().class, STOPPED);
    a.observe_state(Stopped, true, 2, NOW);
    a.observe_state(Healthy, false, HOUR, NOW);
    assert_eq!(seqs_and_classes(&a, Admins), [(1, STOPPED)]);
}

#[test]
fn instances_are_nonzero_and_distinct() {
    let i = Instances::new(5, 9);
    assert_eq!((i.of(Everyone), i.of(Admins)), (5, 9));
    let same = Instances::new(5, 5);
    assert_eq!((same.of(Everyone), same.of(Admins)), (5, 6));
    let top = Instances::new(u64::MAX, u64::MAX);
    assert_eq!((top.of(Everyone), top.of(Admins)), (u64::MAX, 1));
    let zero = Instances::new(0, 1);
    assert_eq!((zero.of(Everyone), zero.of(Admins)), (1, 2));
}
