//! Host tests of the supervisor policy with a fake clock: policies, backoff, the sliding
//! window, giving up and escalation, and the `Busy` retry's backoff.

use super::*;
use Action::{Escalate, GiveUp, Start, Stop};
use ChildState::{Running, Stopped, Waiting};
use alloc::string::ToString;
use alloc::vec;

const MS: u64 = 1_000_000;
const S: u64 = 1_000 * MS;

/// Spec §12.3's defaults: 5 restarts in 60 s, backoff from 100 ms to 5 s.
const DEFAULT: Policy = Policy {
    max_restarts: 5,
    window_ns: 60 * S,
    backoff_min_ns: 100 * MS,
    backoff_max_ns: 5 * S,
};

fn child(restart: Restart) -> (ChildSpec, Policy) {
    (ChildSpec { restart }, DEFAULT)
}

fn supervisor(restarts: &[Restart], escalates: bool) -> Supervisor {
    let mut s = Supervisor::new(restarts.iter().map(|&r| child(r)).collect(), escalates);
    let starts: Vec<Action> = (0..restarts.len()).map(Start).collect();
    assert_eq!(s.start(0), starts);
    s
}

/// Crashes child `i` at `now` and runs the clock to its restart; returns the restart's time.
#[track_caller]
fn crash_and_restart(s: &mut Supervisor, i: usize, now: u64, delay: u64) -> u64 {
    assert_eq!(s.exited(i, Ended::Crash, now), []);
    assert_eq!(s.state(i), Waiting { until: now + delay });
    assert_eq!(s.next_deadline(), Some(now + delay));
    assert_eq!(s.tick(now + delay - 1), []);
    assert_eq!(s.tick(now + delay), [Start(i)]);
    assert_eq!(s.state(i), Running);
    now + delay
}

#[test]
fn backoff_sequence() {
    let mut s = supervisor(&[Restart::Always], false);
    let mut now = 0;
    for (n, delay) in [100, 200, 400, 800, 1600].into_iter().enumerate() {
        now = crash_and_restart(&mut s, 0, now, delay * MS);
        assert_eq!(s.restarts(0), n as u32 + 1);
    }
}

#[test]
fn backoff_stops_at_its_maximum() {
    let policy = Policy {
        max_restarts: 10,
        ..DEFAULT
    };
    let mut s = Supervisor::new(
        vec![(
            ChildSpec {
                restart: Restart::Always,
            },
            policy,
        )],
        false,
    );
    assert_eq!(s.start(0), [Start(0)]);
    let mut now = 0;
    for delay in [100, 200, 400, 800, 1600, 3200, 5000, 5000, 5000, 5000] {
        now = crash_and_restart(&mut s, 0, now, delay * MS);
    }
    assert_eq!(s.exited(0, Ended::Crash, now), [GiveUp(0)]);
}

#[test]
fn cap_root_gives_up() {
    let mut s = supervisor(&[Restart::Always, Restart::Always], false);
    let mut now = 0;
    for delay in [100, 200, 400, 800, 1600] {
        now = crash_and_restart(&mut s, 0, now, delay * MS);
    }
    // The 6th crash within 60 s.
    assert_eq!(s.exited(0, Ended::Crash, now), [GiveUp(0)]);
    assert_eq!(s.state(0), ChildState::GaveUp);
    assert_eq!(s.restarts(0), 5);
    assert_eq!(s.next_deadline(), None);
    // The other child keeps running, and is still restarted.
    assert_eq!(s.state(1), Running);
    crash_and_restart(&mut s, 1, now, 100 * MS);
    // A given-up child stays given up.
    assert_eq!(s.exited(0, Ended::Crash, now), []);
    assert_eq!(s.tick(now + 60 * S), []);
    assert_eq!(s.state(0), ChildState::GaveUp);
}

#[test]
fn cap_escalates() {
    let r = Restart::Always;
    let mut s = supervisor(&[r, r, Restart::Never, r, r], true);
    // Child 2 ended for good; child 4 is waiting for a restart.
    assert_eq!(s.exited(2, Ended::Clean, 0), []);
    let mut now = 0;
    for delay in [100, 200, 400, 800, 1600] {
        now = crash_and_restart(&mut s, 1, now, delay * MS);
    }
    assert_eq!(s.exited(4, Ended::Crash, now), []);
    assert_eq!(s.exited(1, Ended::Crash, now), [Stop(3), Stop(0), Escalate]);
    assert_eq!(s.state(1), ChildState::GaveUp);
    for i in [0, 2, 3, 4] {
        assert_eq!(s.state(i), Stopped, "child {i}");
    }
    // Once escalated, nothing more happens: the supervisor exits.
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.tick(now + 60 * S), []);
    assert_eq!(s.exited(0, Ended::Crash, now), []);
}

#[test]
fn window_slides() {
    let mut s = supervisor(&[Restart::Always], false);
    let mut now = 0;
    let mut crashes = 0;
    while now + 13 * S <= 600 * S {
        let crash = now + 13 * S;
        assert_eq!(s.exited(0, Ended::Crash, crash), []);
        let Waiting { until } = s.state(0) else {
            panic!("gave up after {crashes} crashes: {:?}", s.state(0));
        };
        assert!(s.restarts(0) <= 5);
        assert_eq!(s.tick(until), [Start(0)]);
        now = crash;
        crashes += 1;
    }
    assert_eq!(crashes, 46);
}

#[test]
fn on_crash_clean_exit_stays_down() {
    let mut s = supervisor(&[Restart::OnCrash, Restart::OnCrash], false);
    assert_eq!(s.exited(0, Ended::Clean, 5 * MS), []);
    assert_eq!(s.state(0), Stopped);
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.tick(10 * S), []);
    // A crash is restarted.
    crash_and_restart(&mut s, 1, 5 * MS, 100 * MS);
}

#[test]
fn never_stays_down() {
    let mut s = supervisor(&[Restart::Never, Restart::Never], false);
    assert_eq!(s.exited(0, Ended::Crash, 0), []);
    assert_eq!(s.exited(1, Ended::Clean, 0), []);
    assert_eq!((s.state(0), s.state(1)), (Stopped, Stopped));
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.tick(10 * S), []);
    assert_eq!(s.restarts(0), 0);
}

#[test]
fn always_restarts_clean_exit() {
    let mut s = supervisor(&[Restart::Always], false);
    assert_eq!(s.exited(0, Ended::Clean, 7 * MS), []);
    assert_eq!(s.state(0), Waiting { until: 107 * MS });
    assert_eq!(s.tick(107 * MS), [Start(0)]);
}

#[test]
fn next_deadline_is_the_earliest_pending_restart() {
    let r = Restart::Always;
    let mut s = supervisor(&[r, r, r], false);
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.exited(0, Ended::Crash, 30 * MS), []); // until 130 ms
    assert_eq!(s.exited(1, Ended::Crash, 0), []); // until 100 ms
    assert_eq!(s.next_deadline(), Some(100 * MS));
    assert_eq!(s.tick(99 * MS), []);
    assert_eq!(s.tick(100 * MS), [Start(1)]);
    assert_eq!(s.next_deadline(), Some(130 * MS));
    // Several due at once start in deadline order.
    assert_eq!(s.exited(2, Ended::Crash, 20 * MS), []); // until 120 ms
    assert_eq!(s.tick(200 * MS), [Start(2), Start(0)]);
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn exits_of_children_not_running_are_ignored() {
    let mut s = supervisor(&[Restart::Always], false);
    assert_eq!(s.exited(0, Ended::Crash, 0), []);
    // A second exit report for an instance already handled changes nothing.
    assert_eq!(s.exited(0, Ended::Crash, 0), []);
    assert_eq!(s.state(0), Waiting { until: 100 * MS });
    assert_eq!(s.restarts(0), 1);
    // Out of range.
    assert_eq!(s.exited(7, Ended::Crash, 0), []);
    assert_eq!(s.state(7), Stopped);
    assert_eq!(s.restarts(7), 0);
}

#[test]
fn start_twice_starts_nothing_more() {
    let mut s = supervisor(&[Restart::Always], false);
    assert_eq!(s.start(1), []);
}

#[test]
fn zero_restarts_allowed_gives_up_at_once() {
    let policy = Policy {
        max_restarts: 0,
        ..DEFAULT
    };
    let mut s = Supervisor::new(
        vec![(
            ChildSpec {
                restart: Restart::Always,
            },
            policy,
        )],
        false,
    );
    assert_eq!(s.start(0), [Start(0)]);
    assert_eq!(s.exited(0, Ended::Crash, 0), [GiveUp(0)]);
}

#[test]
fn extreme_policies_do_not_overflow() {
    let policy = Policy {
        max_restarts: 200,
        window_ns: u64::MAX,
        backoff_min_ns: u64::MAX / 2,
        backoff_max_ns: u64::MAX,
    };
    let mut s = Supervisor::new(
        vec![(
            ChildSpec {
                restart: Restart::Always,
            },
            policy,
        )],
        false,
    );
    s.start(0);
    let mut now = u64::MAX - 10;
    for _ in 0..200 {
        assert_eq!(s.exited(0, Ended::Crash, now), []);
        assert_eq!(s.state(0), Waiting { until: u64::MAX });
        assert_eq!(s.tick(u64::MAX), [Start(0)]);
        now = u64::MAX;
    }
    assert_eq!(s.exited(0, Ended::Crash, now), [GiveUp(0)]);
}

#[test]
fn policy_from_a_config_node() {
    let config = sumi_config::parse(
        "[service a]\nmax_restarts = 3\nwindow_s = 30\nbackoff_min_ms = 50\nbackoff_max_ms = 800\n\
         \n[service b]\n",
    )
    .unwrap();
    assert_eq!(
        Policy::from_node(&config.nodes[0]),
        Policy {
            max_restarts: 3,
            window_ns: 30 * S,
            backoff_min_ns: 50 * MS,
            backoff_max_ns: 800 * MS
        }
    );
    assert_eq!(Policy::from_node(&config.nodes[1]), DEFAULT);
}

/// `devd`'s retry of `Busy` (spec §13.1, Task 5's carried item): 50 ms, doubling, the
/// last wait cut to end at 2 s after the first try, then no more.
#[test]
fn busy_retry_backs_off_for_two_seconds() {
    let mut retry = BusyRetry::new(10 * S);
    let mut now = 10 * S;
    let mut waits = Vec::new();
    while let Some(wait) = retry.next(now) {
        waits.push(wait / MS);
        now += wait;
    }
    assert_eq!(waits, [50, 100, 200, 400, 800, 450]);
    assert_eq!(now, 12 * S);
    // Late calls (a slow create) only shorten what is left.
    let mut retry = BusyRetry::new(0);
    assert_eq!(retry.next(1_900 * MS), Some(50 * MS));
    assert_eq!(retry.next(1_990 * MS), Some(10 * MS));
    assert_eq!(retry.next(2 * S), None);
    assert_eq!(retry.next(u64::MAX), None);
    // A clock that goes backwards (it does not) saturates instead of overflowing.
    let mut retry = BusyRetry::new(u64::MAX - MS);
    assert_eq!(retry.next(0), Some(50 * MS));
}

/// Phase 10 stage 3, Task 11 (fix round 1): a start's wait that serves meanwhile (`init`'s
/// `serve_until`) ends at its deadline whatever keeps arriving. The awaited packet ends it
/// (even late: its channel is read at once); any other packet is still served or held (it was
/// taken off the port, and a `/boot` connection whose packet is lost is never watched again),
/// but at or past the deadline the wait then ends `TimedOut`, so steady `/boot` traffic cannot
/// keep a supervisor inside one start step.
#[test]
fn a_serving_wait_ends_at_its_deadline() {
    use crate::{AfterPacket, after_packet};
    let deadline = 10 * S;
    assert_eq!(after_packet(true, 0, deadline), AfterPacket::Done);
    assert_eq!(
        after_packet(true, deadline + S, deadline),
        AfterPacket::Done
    );
    assert_eq!(after_packet(false, 0, deadline), AfterPacket::Serve);
    assert_eq!(
        after_packet(false, deadline - 1, deadline),
        AfterPacket::Serve
    );
    assert_eq!(
        after_packet(false, deadline, deadline),
        AfterPacket::ServeThenTimedOut
    );
    assert_eq!(
        after_packet(false, u64::MAX, deadline),
        AfterPacket::ServeThenTimedOut
    );
    // Steady traffic: one packet every millisecond from 0 is served until the deadline, never
    // past it.
    let served = (0..)
        .map(|i| i * MS)
        .take_while(|&now| after_packet(false, now, deadline) == AfterPacket::Serve)
        .count();
    assert_eq!(served as u64, deadline / MS);
}

/// A fake namespace for [`missing_keeps`]: each readable directory and what it lists.
fn listing<'a>(dirs: &'a [(&'a str, &'a [&'a str])]) -> impl Fn(&str, &str) -> Option<bool> + 'a {
    move |dir, name| {
        dirs.iter()
            .find(|(d, _)| *d == dir)
            .map(|(_, names)| names.contains(&name))
    }
}

/// R85: `dispd` keeps `/dev/kbd0` while `devd` has bound only the clock: the keyboard is
/// missing (and `/boot` is not).
#[test]
fn keep_wait_finds_a_missing_node() {
    let dirs: &[(&str, &[&str])] = &[("/", &["boot", "dev"]), ("/dev", &["rtc0"])];
    assert_eq!(
        missing_keeps(&["/boot", "/dev/kbd0"], listing(dirs)),
        Some("/dev/kbd0".into())
    );
    // The first missing one, in keep order.
    assert_eq!(
        missing_keeps(&["/dev/mouse0", "/svc/x", "/dev/kbd0"], listing(dirs)),
        Some("/dev/mouse0".into())
    );
}

/// Everything bound: nothing to wait for. `/` has no parent and is always there; no keeps, no
/// wait.
#[test]
fn keep_wait_all_present() {
    let dirs: &[(&str, &[&str])] = &[
        ("/", &["boot", "dev", "admin"]),
        ("/dev", &["rtc0", "kbd0", "mouse0"]),
        ("/admin/accounts", &["verify"]),
    ];
    let keeps = [
        "/boot",
        "/dev/kbd0",
        "/dev/mouse0",
        "/dev/rtc0",
        "/admin/accounts/verify",
    ];
    assert_eq!(missing_keeps(&keeps, listing(dirs)), None);
    assert_eq!(missing_keeps(&["/"], listing(&[])), None);
    assert_eq!(missing_keeps(&[], listing(&[])), None);
}

/// KuraFS 6J-6, `ns_optional`: past the wait, unbound optional keeps are dropped (all of them,
/// in keep order, an unreadable parent's too); an unbound required keep is the error even
/// after optional ones; all bound drops nothing.
#[test]
fn keep_wait_settles_without_optional_paths() {
    let dirs: &[(&str, &[&str])] = &[("/", &["boot", "dev"]), ("/dev", &["rtc0"])];
    let keeps = ["/boot", "/tmp", "/dev/rtc0", "/pool/sys", "/pool/home"];
    let optional = ["/tmp", "/dev/rtc0", "/pool/sys", "/pool/home"];
    assert_eq!(
        settle_keeps(&keeps, &optional, listing(dirs)),
        Ok(vec![
            "/tmp".to_string(),
            "/pool/sys".to_string(),
            "/pool/home".to_string()
        ])
    );
    // `/boot` required and missing: the error, whatever comes first.
    let bare: &[(&str, &[&str])] = &[("/", &["dev"])];
    assert_eq!(
        settle_keeps(&["/tmp", "/boot"], &["/tmp"], listing(bare)),
        Err("/boot".to_string())
    );
    assert_eq!(
        settle_keeps(&["/boot", "/dev/kbd0"], &[], listing(dirs)),
        Err("/dev/kbd0".to_string())
    );
    assert_eq!(
        settle_keeps(&["/boot", "/dev/rtc0"], &["/dev/rtc0"], listing(dirs)),
        Ok(vec![])
    );
}

/// A parent that cannot be listed yet (`/dev` before `devd` binds anything) counts as missing.
#[test]
fn keep_wait_unreadable_parent() {
    let dirs: &[(&str, &[&str])] = &[("/", &["boot"])];
    assert_eq!(
        missing_keeps(&["/boot", "/dev/rtc0"], listing(dirs)),
        Some("/dev/rtc0".into())
    );
    assert_eq!(
        missing_keeps(&["/admin/accounts/verify"], listing(dirs)),
        Some("/admin/accounts/verify".into())
    );
}

/// `stop_all` (shutdown spec §6.4): the running children, last first; nothing restarts.
#[test]
fn stop_all_reverse() {
    let mut s = supervisor(&[Restart::Always; 3], false);
    assert_eq!(s.stop_all(), [2, 1, 0]);
    for i in 0..3 {
        assert_eq!(s.state(i), Stopped);
    }
    assert_eq!(s.next_deadline(), None);
}

/// A child waiting for its restart is not listed (nothing runs to stop), is dropped, and the
/// next `tick` starts nothing.
#[test]
fn stop_all_skips_waiting() {
    let mut s = supervisor(&[Restart::Always; 3], false);
    assert_eq!(s.exited(1, Ended::Crash, 0), []);
    assert_eq!(s.state(1), Waiting { until: 100 * MS });
    assert_eq!(s.stop_all(), [2, 0]);
    assert_eq!(s.state(1), Stopped);
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.tick(S), []);
    assert_eq!(s.tick(1000 * S), []);
}

/// The end of a child that `stop_all` listed is expected: no restart, no give-up, and the
/// state stays `Stopped`; a second `stop_all` finds nothing.
#[test]
fn stop_all_then_exit_is_quiet() {
    let mut s = supervisor(&[Restart::Always, Restart::OnCrash], true);
    assert_eq!(s.stop_all(), [1, 0]);
    assert_eq!(s.exited(0, Ended::Crash, S), []);
    assert_eq!(s.state(0), Stopped);
    assert_eq!(s.exited(1, Ended::Clean, S), []);
    assert_eq!(s.state(1), Stopped);
    assert_eq!(s.tick(100 * S), []);
    assert_eq!(s.restarts(0), 0);
    assert_eq!(s.stop_all(), []);
}

/// After an escalation every other child is already stopped: `stop_all` has nothing left but
/// the child that gave up, which is not running either.
#[test]
fn stop_all_after_escalation() {
    let mut s = supervisor(&[Restart::Always; 3], true);
    let mut now = 0;
    for _ in 0..5 {
        assert_eq!(s.exited(1, Ended::Crash, now), []);
        now += 10 * S;
        assert_eq!(s.tick(now), [Start(1)]);
    }
    assert_eq!(s.exited(1, Ended::Crash, now), [Stop(2), Stop(0), Escalate]);
    assert_eq!(s.stop_all(), []);
    assert_eq!(s.stop_all(), []);
}

/// A stop that comes before the start (task 4 review m17): `start` then starts nothing, and
/// every child stays `Stopped`.
#[test]
fn start_after_stop_all_starts_nothing() {
    let mut s = Supervisor::new(vec![child(Restart::Always); 2], false);
    assert_eq!(s.stop_all(), []);
    assert_eq!(s.start(0), []);
    assert_eq!(s.state(0), Stopped);
    assert_eq!(s.state(1), Stopped);
    assert_eq!(s.tick(100 * S), []);
}

/// A storage step answered `UNAVAILABLE` (a `kurafsd` still starting, KuraFS 6J-5b) is asked
/// again 50 ms later while that is before the deadline; any other answer is final, and so is
/// `UNAVAILABLE` once the next try would not start before the deadline.
#[test]
fn a_storage_step_asks_again_while_kurafsd_starts() {
    use sumi_abi::Error;
    use sumi_proto::{BUSY, NOT_FOUND, OK, UNAVAILABLE, from_error};
    let deadline = 10 * S;
    assert_eq!(storage_again(UNAVAILABLE, 0, deadline), Some(50 * MS));
    assert_eq!(
        storage_again(UNAVAILABLE, 9 * S, deadline),
        Some(9 * S + 50 * MS)
    );
    assert_eq!(
        storage_again(UNAVAILABLE, deadline - 50 * MS, deadline),
        None
    );
    assert_eq!(storage_again(UNAVAILABLE, deadline, deadline), None);
    assert_eq!(storage_again(UNAVAILABLE, u64::MAX, deadline), None);
    for status in [
        OK,
        NOT_FOUND,
        BUSY,
        from_error(Error::AccessDenied),
        from_error(Error::PeerClosed),
        from_error(Error::TimedOut),
    ] {
        assert_eq!(storage_again(status, 0, deadline), None, "{status:?}");
    }
}

/// KuraFS 6J-6b: a node without `identity` acts as its supervisor (a null identity, whatever
/// the supervisor holds); `identity = rescue` is spawned as the recovery console's fixed
/// identity with the supervisor's authority, or not at all without one. In the shipped rescue
/// start only `rescued` is spawned as someone else, and as nobody but that identity: not root,
/// a system uid no account has, its own group, no other group.
#[test]
fn only_the_rescue_console_is_spawned_as_its_identity() {
    use sumi_config::NodeIdentity;
    use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};
    assert_eq!(spawn_identity(None, None), Ok(None));
    assert_eq!(spawn_identity(None, Some(7)), Ok(None));
    assert_eq!(
        spawn_identity(Some(NodeIdentity::Rescue), None),
        Err(NoAuthority)
    );
    let id = spawn_identity(Some(NodeIdentity::Rescue), Some(7))
        .unwrap()
        .unwrap();
    assert_eq!(
        (id.authority, id.uid, id.gid, id.ngroups),
        (7, RESCUE_UID, RESCUE_GID, 0)
    );
    assert_eq!(id.groups, [0; sumi_abi::MAX_GROUPS]);
    // Not root's: a system uid (below 1000) that no account may have.
    assert!((1..1000).contains(&id.uid) && id.gid > 0);
    let stage = sumi_config::rescue_stage(
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/conf/rescue.conf"),
    )
    .unwrap();
    for node in stage.first.nodes.iter().chain(&stage.rescue.nodes) {
        let spawned = spawn_identity(node.identity, Some(7)).unwrap();
        match spawned {
            Some(s) => {
                assert_eq!(node.name, sumi_config::RESCUE_LOGIN);
                assert_eq!(s, id);
            }
            None => assert_ne!(node.name, sumi_config::RESCUE_LOGIN),
        }
    }
}
