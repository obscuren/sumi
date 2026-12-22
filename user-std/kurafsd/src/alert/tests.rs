//! `ALERT` routing, audiences, parking, the tick and the stop (module docs; K-I4).
use sumi_abi::{Error, MAX_GROUPS, Stamp};
use sumi_kurafs::scrub::Phase;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Pool};
use sumi_kurafs_serve::Node;
use sumi_kurafs_serve::health::Audience::Everyone;
use sumi_kurafs_serve::health::{Alerts, Audience, Health, Signal};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::kura::alert::{DAMAGE, DEGRADED, NOWAIT, READ_ONLY, STOPPED};
use sumi_proto::kura::{PoolState, Wait, Wake};
use sumi_proto::{BAD_MESSAGE, BUSY, Status, dir, from_error, kind};
use sumi_ramfs::Who;

use super::*;
use crate::open::{At, Conn};

mod hold;

/// Everyone's instance, then the administrators'.
const EVERYONE_ID: u64 = 0x5eed;
const ADMIN_ID: u64 = 0xad;
const IDS: Instances = Instances::new(EVERYONE_ID, ADMIN_ID);
const NOW: u64 = 1_800_000_000_000_000_000;
/// The `admin` group of [`admins`]'s files.
const ADMIN: u32 = 10;

fn stamp(pid: u64, uid: u32) -> Stamp {
    in_groups(pid, uid, &[])
}

/// A stamp of `uid` (primary group `uid`) with the supplementary `groups`.
fn in_groups(pid: u64, uid: u32, groups: &[u32]) -> Stamp {
    let mut all = [0; MAX_GROUPS];
    all[..groups.len()].copy_from_slice(groups);
    Stamp {
        pid,
        app: pid,
        uid,
        gid: uid,
        ngroups: groups.len() as u32,
        groups: all,
    }
}

/// The shipped policy, with `admin` resolved to [`ADMIN`].
fn admins() -> Admins {
    let policy = include_str!("../../../../user/conf/policy.conf");
    let passwd = "ada:1000:1000:Ada:/home/ada:/bin/fude\n";
    let (admins, log) = Admins::load(Ok(policy), passwd, "admin:10:ada\n");
    assert!(log.is_empty(), "{log:?}");
    admins
}

/// `uid`'s own connection on `/home` itself, as `NOTICE` takes it.
fn home(uid: u32) -> Conn {
    Conn::for_test(
        At::Tree(Node::Homes),
        kind::DIR,
        Who::from_stamp(&stamp(9, uid)),
    )
}

/// A `Wait` request with `txid`, and its header as `conn.rs` decodes it.
fn msg(wait: Wait, txid: u32) -> (Header, Vec<u8>) {
    let mut b = vec![0; sumi_proto::kura::alert::MAX];
    let n = wait.encode(&mut b).unwrap();
    b.truncate(n);
    set_txid(&mut b, txid).unwrap();
    (Header::decode(&b).unwrap(), b)
}

/// A wait for news after everything so far in `alerts`, for everyone.
fn current(alerts: &Alerts) -> Wait {
    current_in(alerts, Audience::Everyone)
}

fn current_in(alerts: &Alerts, audience: Audience) -> Wait {
    Wait {
        instance: alerts.instance(audience),
        after: alerts.latest(audience),
        ..Default::default()
    }
}

/// `request` on connection `conn` as `who` (pid 9, no administrator), with no handles.
fn ask(
    alerts: &Alerts,
    parked: &mut Parked,
    conn: u64,
    c: &Conn,
    wait: Wait,
    who: u32,
) -> Result<Option<Wake>, Status> {
    let (h, b) = msg(wait, 40 + conn as u32);
    let nobody = Admins::default();
    request(alerts, parked, &nobody, conn, c, &h, &b, &stamp(9, who), 0)
}

#[test]
fn a_wait_is_answered_now_or_parked() {
    let alerts = Alerts::new(IDS);
    let mut parked = parked();
    let c = home(1000);
    // Registering answers at once, with no replay.
    let wake = ask(&alerts, &mut parked, 1, &c, Wait::default(), 1000).unwrap();
    let wake = wake.expect("registering answers at once");
    assert_eq!(
        (wake.instance, wake.latest, wake.alert),
        (EVERYONE_ID, 0, None)
    );
    // NOWAIT answers at once too.
    let nowait = Wait {
        flags: NOWAIT,
        ..current(&alerts)
    };
    let got = ask(&alerts, &mut parked, 1, &c, nowait, 1000).unwrap();
    assert!(got.is_some_and(|w| w.alert.is_none()));
    assert!(parked.is_empty());
    // Nothing new: parked, for the stamp's uid.
    let got = ask(&alerts, &mut parked, 1, &c, current(&alerts), 1000);
    assert_eq!(got, Ok(None));
    assert_eq!((parked.len(), parked.parked_for(1000)), (1, 1));
    // A malformed wait is refused before anything is parked.
    let (h, mut b) = msg(current(&alerts), 50);
    b.push(0);
    let got = request(
        &alerts,
        &mut parked,
        &Admins::default(),
        2,
        &c,
        &h,
        &b,
        &stamp(9, 1000),
        0,
    );
    assert_eq!(got, Err(BAD_MESSAGE));
    assert_eq!(parked.len(), 1);
}

#[test]
fn only_the_senders_own_home_connection_may_wait() {
    let alerts = Alerts::new(IDS);
    let mut parked = parked();
    let denied = Err(from_error(Error::AccessDenied));
    let q = current(&alerts);
    // A foreign uid: the connection is someone else's.
    assert_eq!(ask(&alerts, &mut parked, 1, &home(1000), q, 1001), denied);
    // Not `/home` itself: a home volume's directory, or the node connection.
    let vol = Conn::for_test(
        At::Tree(Node::In {
            vol: sumi_kurafs::VolId(1),
            obj: sumi_kurafs::ROOT_OBJ,
        }),
        kind::DIR,
        Who::from_stamp(&stamp(9, 1000)),
    );
    assert_eq!(ask(&alerts, &mut parked, 1, &vol, q, 1000), denied);
    let node = Conn::for_test(
        At::TreeNode(Node::Homes),
        kind::DIR,
        Who::from_stamp(&stamp(9, 1000)),
    );
    assert_eq!(ask(&alerts, &mut parked, 1, &node, q, 1000), denied);
    // A confined connection.
    for access in [dir::Access::Data, dir::Access::ReadOnly] {
        let mut c = home(1000);
        c.access = access;
        assert_eq!(ask(&alerts, &mut parked, 1, &c, q, 1000), denied);
    }
    // No stamp, no transaction id, or a handle.
    let c = home(1000);
    let (h, b) = msg(q, 7);
    let none = request(
        &alerts,
        &mut parked,
        &Admins::default(),
        1,
        &c,
        &h,
        &b,
        &stamp(0, 1000),
        0,
    );
    assert_eq!(none, Err(BAD_MESSAGE));
    let handle = request(
        &alerts,
        &mut parked,
        &Admins::default(),
        1,
        &c,
        &h,
        &b,
        &stamp(9, 1000),
        1,
    );
    assert_eq!(handle, Err(BAD_MESSAGE));
    let (h0, b0) = msg(q, 0);
    let untracked = request(
        &alerts,
        &mut parked,
        &Admins::default(),
        1,
        &c,
        &h0,
        &b0,
        &stamp(9, 1000),
        0,
    );
    assert_eq!(untracked, Err(BAD_MESSAGE));
    assert!(parked.is_empty());
}

#[test]
fn a_second_wait_on_one_connection_is_busy_and_each_uid_has_a_cap() {
    let alerts = Alerts::new(IDS);
    let mut parked = parked();
    let q = current(&alerts);
    let c = home(1000);
    assert_eq!(ask(&alerts, &mut parked, 1, &c, q, 1000), Ok(None));
    assert_eq!(ask(&alerts, &mut parked, 1, &c, q, 1000), Err(BUSY));
    for conn in 2..=PARKED_PER_UID as u64 {
        assert_eq!(ask(&alerts, &mut parked, conn, &c, q, 1000), Ok(None));
    }
    let over = PARKED_PER_UID as u64 + 1;
    assert_eq!(ask(&alerts, &mut parked, over, &c, q, 1000), Err(BUSY));
    // Another user still parks.
    assert_eq!(
        ask(&alerts, &mut parked, over, &home(1001), q, 1001),
        Ok(None)
    );
    assert_eq!(parked.parked_for(1000), PARKED_PER_UID);
    assert_eq!(parked.len(), PARKED_PER_UID + 1);
}

#[test]
fn a_closed_connection_drops_its_wait() {
    let mut alerts = Alerts::new(IDS);
    let mut parked = parked();
    let mut seen = alerts.changes();
    let q = current(&alerts);
    assert_eq!(ask(&alerts, &mut parked, 1, &home(1000), q, 1000), Ok(None));
    assert_eq!(ask(&alerts, &mut parked, 2, &home(1001), q, 1001), Ok(None));
    // `Kurafsd::closed` makes this call.
    assert_eq!(parked.close(1).map(|h| h.txid), Some(41));
    assert!(parked.close(1).is_none());
    let woken = tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::Degraded,
        1,
        NOW,
    );
    assert_eq!(woken.iter().map(|w| w.conn).collect::<Vec<_>>(), [2]);
    // The closed connection's slot is free again.
    assert_eq!(
        ask(&alerts, &mut parked, 1, &home(1000), current(&alerts), 1000),
        Ok(None)
    );
}

#[test]
fn a_tick_feeds_the_shown_state_and_wakes_parked_waits() {
    let mut alerts = Alerts::new(IDS);
    let mut parked = parked();
    let mut seen = alerts.changes();
    let q = current(&alerts);
    assert_eq!(ask(&alerts, &mut parked, 1, &home(1000), q, 1000), Ok(None));
    // A healthy start raises nothing; the wait stays parked.
    assert!(
        tick(
            &mut alerts,
            &mut parked,
            &mut seen,
            PoolState::Healthy,
            1,
            NOW
        )
        .is_empty()
    );
    assert_eq!(parked.len(), 1);
    let woken = tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::Degraded,
        2,
        NOW,
    );
    let [w] = &woken[..] else {
        panic!("one wait answered: {woken:?}");
    };
    // The reply answers the parked request's transaction.
    assert_eq!((w.conn, w.token.txid), (1, 41));
    let alert = w.wake.alert.unwrap();
    assert_eq!(
        (alert.class, alert.read_only, alert.utc),
        (DEGRADED, false, NOW)
    );
    assert!(parked.is_empty());
    // Read-only: the alert says writes are refused; an unknown clock dates it zero.
    let q = current(&alerts);
    assert_eq!(ask(&alerts, &mut parked, 1, &home(1000), q, 1000), Ok(None));
    let woken = tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::ReadOnly,
        3,
        0,
    );
    let alert = woken[0].wake.alert.unwrap();
    assert_eq!(
        (alert.class, alert.read_only, alert.utc),
        (READ_ONLY, true, 0)
    );
}

#[test]
fn fail_answers_every_parked_wait_with_stopped() {
    let mut alerts = Alerts::new(IDS);
    let mut parked = parked();
    let q = current(&alerts);
    for (conn, uid) in [(1, 1000), (2, 1001), (3, 1000)] {
        assert_eq!(
            ask(&alerts, &mut parked, conn, &home(uid), q, uid),
            Ok(None)
        );
    }
    let mut woken = fail(&mut alerts, &mut parked, 5, NOW);
    woken.sort_by_key(|w| w.conn);
    assert_eq!(woken.iter().map(|w| w.conn).collect::<Vec<_>>(), [1, 2, 3]);
    for w in &woken {
        let alert = w.wake.alert.unwrap();
        assert_eq!((alert.class, alert.state), (STOPPED, PoolState::Stopped));
        assert!(alert.read_only);
    }
    assert!(parked.is_empty());
    // A Stopped alert already standing is not sent again: a wait that saw it stays parked.
    let q = current(&alerts);
    assert_eq!(ask(&alerts, &mut parked, 1, &home(1000), q, 1000), Ok(None));
    assert!(fail(&mut alerts, &mut parked, 6, NOW).is_empty());
    assert_eq!(parked.len(), 1);
}

#[test]
fn the_instances_are_random_distinct_and_never_zero() {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&0x0123_4567_89ab_cdef_u64.to_le_bytes());
    bytes[8..].copy_from_slice(&7u64.to_le_bytes());
    let got = instances(Some(bytes), 7);
    assert_eq!(got, Instances::new(0x0123_4567_89ab_cdef, 7));
    let zero = instances(Some([0; 16]), 7);
    assert_eq!((zero.of(Everyone), zero.of(Audience::Admins)), (1, 2));
    // Without randomness the clock at start tells runs apart, and the audiences apart.
    assert_ne!(instances(None, 7), instances(None, 8));
    let clock = instances(None, 7);
    assert_ne!(clock.of(Everyone), clock.of(Audience::Admins));
    let odd = instances(None, 0x9e37_79b9_7f4a_7c15);
    assert_eq!((odd.of(Everyone), odd.of(Audience::Admins)), (1, 2));
}

/// A `Health` on a fresh pool, whose noted damage the next tick raises.
fn health() -> Health {
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let pool = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    Health::new(&pool, IDS)
}

/// `request` as uid 1000 with the stamp's `groups`, on her session's own home connection.
fn ask_in(
    h: &Health,
    parked: &mut Parked,
    admins: &Admins,
    conn: u64,
    groups: &[u32],
    q: Wait,
) -> Result<Option<Wake>, Status> {
    let (hd, b) = msg(q, 40 + conn as u32);
    let s = in_groups(9, 1000, groups);
    // The session's own connection carries the identity, groups included, of its stamp.
    let c = Conn::for_test(At::Tree(Node::Homes), kind::DIR, Who::from_stamp(&s));
    request(h.alerts(), parked, admins, conn, &c, &hd, &b, &s, 0)
}

/// The audience comes from the stamp's groups and `privd`'s rule: an administrator's session
/// gets Damage, anyone else's never, and its feed is numbered without it.
#[test]
fn damage_reaches_only_sessions_the_maintenance_rule_matches() {
    let mut h = health();
    let mut parked = parked();
    let mut seen = h.alerts().changes();
    let admins = admins();
    // The registration names the feed: the instance is the audience's.
    let reg = ask_in(&h, &mut parked, &admins, 1, &[ADMIN], Wait::default());
    assert_eq!(reg.unwrap().unwrap().instance, ADMIN_ID);
    let reg = ask_in(&h, &mut parked, &admins, 1, &[], Wait::default());
    assert_eq!(reg.unwrap().unwrap().instance, EVERYONE_ID);
    // Ada with the group on her stamp, and Ada without it.
    let admin_q = current_in(h.alerts(), Audience::Admins);
    assert_eq!(
        ask_in(&h, &mut parked, &admins, 1, &[ADMIN], admin_q),
        Ok(None)
    );
    let plain_q = current(h.alerts());
    assert_eq!(ask_in(&h, &mut parked, &admins, 2, &[], plain_q), Ok(None));
    let tick_at = |h: &mut Health, parked: &mut Parked, seen: &mut u64, state, mono| {
        tick(h.alerts_mut(), parked, seen, state, mono, NOW)
    };
    assert!(tick_at(&mut h, &mut parked, &mut seen, PoolState::Healthy, 1).is_empty());
    h.note(Signal::Scrub(Phase::Unresolved));
    let woken = tick_at(&mut h, &mut parked, &mut seen, PoolState::Healthy, 2);
    let [w] = &woken[..] else {
        panic!("only the administrator's wait: {woken:?}");
    };
    assert_eq!((w.conn, w.wake.alert.unwrap().class), (1, DAMAGE));
    assert_eq!(parked.len(), 1);
    // Everyone's feed did not move: its next alert is its seq 1.
    let woken = tick_at(&mut h, &mut parked, &mut seen, PoolState::Degraded, 3);
    let [w] = &woken[..] else {
        panic!("everyone's wait: {woken:?}");
    };
    let alert = w.wake.alert.unwrap();
    assert_eq!(
        (w.conn, alert.seq, alert.class, w.wake.lost),
        (2, 1, DEGRADED, false)
    );
    assert_eq!(
        (
            h.alerts().latest(Everyone),
            h.alerts().latest(Audience::Admins)
        ),
        (1, 2)
    );
}

/// A policy that cannot be read makes nobody an administrator: the group on a stamp then
/// gets everyone's feed, and Damage reaches no one.
#[test]
fn an_unreadable_policy_sends_damage_to_nobody() {
    let mut h = health();
    let mut parked = parked();
    let mut seen = h.alerts().changes();
    let (nobody, log) = Admins::load(Err("not found".into()), "", "admin:10:\n");
    assert_eq!(log.len(), 1);
    let reg = ask_in(&h, &mut parked, &nobody, 1, &[ADMIN], Wait::default());
    assert_eq!(reg.unwrap().unwrap().instance, EVERYONE_ID);
    let q = current(h.alerts());
    assert_eq!(ask_in(&h, &mut parked, &nobody, 1, &[ADMIN], q), Ok(None));
    h.note(Signal::Scrub(Phase::Unresolved));
    assert!(
        tick(
            h.alerts_mut(),
            &mut parked,
            &mut seen,
            PoolState::Healthy,
            1,
            NOW
        )
        .is_empty()
    );
    assert_eq!(
        h.alerts().latest(Audience::Admins),
        1,
        "raised, for administrators only"
    );
    assert_eq!(parked.len(), 1);
}

/// A session whose audience changed (the group added or dropped since it last asked) sends
/// the other feed's cursor: it is answered at once, as a foreign instance, from the oldest
/// alert its audience now keeps.
#[test]
fn a_changed_audience_reads_its_old_cursor_as_foreign() {
    let mut h = health();
    let mut parked = parked();
    let mut seen = h.alerts().changes();
    let admins = admins();
    h.note(Signal::Scrub(Phase::Unresolved));
    tick(
        h.alerts_mut(),
        &mut parked,
        &mut seen,
        PoolState::Degraded,
        1,
        NOW,
    );
    // Caught up as an administrator (Degraded, then Damage), now without the group.
    let old = current_in(h.alerts(), Audience::Admins);
    let got = ask_in(&h, &mut parked, &admins, 1, &[], old).unwrap();
    let wake = got.expect("answered at once, not parked");
    let alert = wake.alert.unwrap();
    assert_eq!(
        (wake.instance, alert.seq, alert.class),
        (EVERYONE_ID, 1, DEGRADED)
    );
    // The other way: everyone's cursor from a new administrator.
    let old = current(h.alerts());
    let wake = ask_in(&h, &mut parked, &admins, 1, &[ADMIN], old)
        .unwrap()
        .unwrap();
    assert_eq!((wake.instance, wake.alert.unwrap().seq), (ADMIN_ID, 1));
    assert!(parked.is_empty());
}

/// The tick asks the parked waits only when the source changed.
#[test]
fn the_tick_asks_parked_waits_only_when_the_source_changed() {
    let mut alerts = Alerts::new(IDS);
    let mut parked = parked();
    let mut seen = alerts.changes();
    tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::Degraded,
        1,
        NOW,
    );
    assert_eq!(seen, alerts.changes());
    let stale = Wait {
        instance: EVERYONE_ID,
        ..Default::default()
    };
    // Parked by hand, caught up (`after` is the newest, 1): only a change makes the tick
    // look again.
    assert!(matches!(
        parked.wait(
            &alerts,
            Everyone,
            1,
            1000,
            Wait { after: 1, ..stale },
            Header::new(1)
        ),
        sumi_kurafs_serve::health::Waited::Parked
    ));
    assert!(
        tick(
            &mut alerts,
            &mut parked,
            &mut seen,
            PoolState::Degraded,
            2,
            NOW
        )
        .is_empty()
    );
    let woken = tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::ReadOnly,
        3,
        NOW,
    );
    assert_eq!(woken.len(), 1);
}

/// `changes` moved before the tick (here by an alert raised outside it; in the service an
/// owner's notice bump in the health turn moves it the same way) still wakes the parked waits
/// at the next tick, though that tick's own `observe_state` sees no new state and raises
/// nothing. The held dispatch test also drives a real owner bump.
#[test]
fn the_tick_wakes_on_a_change_made_before_it() {
    let mut alerts = Alerts::new(IDS);
    let mut parked = parked();
    let mut seen = alerts.changes();
    let q = current(&alerts);
    assert!(matches!(
        parked.wait(&alerts, Everyone, 1, 1000, q, Header::new(1)),
        sumi_kurafs_serve::health::Waited::Parked
    ));
    // `changes` moves outside the tick; the tick then sees the same state, so its own
    // `observe_state` returns false.
    alerts.observe_state(PoolState::ReadOnly, true, 2, NOW);
    let woken = tick(
        &mut alerts,
        &mut parked,
        &mut seen,
        PoolState::ReadOnly,
        3,
        NOW,
    );
    let [w] = &woken[..] else {
        panic!("the parked wait is answered: {woken:?}");
    };
    assert_eq!((w.conn, w.wake.alert.unwrap().class), (1, READ_ONLY));
    assert!(parked.is_empty());
}
