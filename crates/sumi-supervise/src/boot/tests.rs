//! Host tests of `init`'s boot decision (6J-5): every row of the decision (Shift held, no
//! keyboard, each storage class, a timeout, the second stage missing or unusable, account
//! storage given up), the wires' mapping, the bounded asks, the reconciled access and the
//! teardown's two endings.

use super::*;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

const MS: u64 = 1_000_000;
const S: u64 = 1_000 * MS;

/// Every storage class, with what the normal start does with it (owner ruling Q5): `None`
/// starts normally, `Some(cause)` falls back to rescue with that cause.
const CLASSES: [(Storage, Option<Cause>); 16] = [
    (Storage::NoDevice, Some(Cause::NoDevice)),
    (Storage::Unreadable, Some(Cause::Unreadable)),
    (Storage::Blank, Some(Cause::Blank)),
    (Storage::BadPartitionTable, Some(Cause::BadPartitionTable)),
    (Storage::NoPartition, Some(Cause::NoPartition)),
    (Storage::NoLabel, Some(Cause::NoLabel)),
    (Storage::Unsupported, Some(Cause::Unsupported)),
    (Storage::Damaged, Some(Cause::Damaged)),
    (Storage::ActiveGuard, Some(Cause::ActiveGuard)),
    (Storage::AmbiguousGuard, Some(Cause::AmbiguousGuard)),
    (Storage::NoSafeRoot, Some(Cause::NoSafeRoot)),
    (Storage::NoDefaultSystem, Some(Cause::NoDefaultSystem)),
    (Storage::ServiceFailed, Some(Cause::ServiceFailed)),
    (Storage::ReadOnly, None),
    (Storage::Degraded, None),
    (Storage::Healthy, None),
];

/// A boot that asked the key and got `shift`.
fn after_shift(shift: Shift) -> (Decision, Next) {
    let (mut boot, next) = Decision::new(true);
    assert_eq!(next, Next::AskShift);
    let next = boot.shift(shift);
    (boot, next)
}

/// D21. The boot image can request recovery before a keyboard is available.
/// A disk problem still has priority over the generic reason for entry.
#[test]
fn explicit_recovery_skips_shift_and_normal_storage() {
    for asks_key in [false, true] {
        let (mut boot, next) = Decision::start(Entry::ExplicitRecovery, asks_key);
        assert_eq!(
            next,
            Next::Rescue {
                cause: Cause::Asked,
                teardown: false
            }
        );
        assert_eq!(boot.shift(Shift::NotHeld), Next::Stay);
        assert_eq!(boot.storage(Storage::Healthy), Next::Stay);
        assert_eq!(boot.second(SecondStage::Started), Next::Stay);
        assert_eq!(boot.normal_storage(), None);
        assert!(!boot.has_second());
        for (storage, fallback) in CLASSES {
            assert_eq!(
                boot.rescue_report(storage),
                Some((fallback.unwrap_or(Cause::Asked), Access::of(storage))),
                "{storage:?}"
            );
        }
        assert_eq!(
            Decision::start(Entry::Ordinary, asks_key).1,
            if asks_key {
                Next::AskShift
            } else {
                Next::StartStorage
            }
        );
    }
}

/// Shift held: rescue at once, as `Asked`, with nothing to tear down: the normal storage
/// service never started, so it never opened the disk for writing.
#[test]
fn shift_held_goes_to_rescue_before_the_storage_service() {
    let (mut boot, next) = after_shift(Shift::Held);
    assert_eq!(
        next,
        Next::Rescue {
            cause: Cause::Asked,
            teardown: false
        }
    );
    assert_eq!(boot.normal_storage(), None);
    // Nothing after the decision changes it.
    assert_eq!(boot.storage(Storage::Healthy), Next::Stay);
    assert_eq!(boot.second(SecondStage::Started), Next::Stay);
    assert_eq!(boot.shift(Shift::NotHeld), Next::Stay);
    assert_eq!(boot.normal_storage(), None);
    // The console names a disk that cannot start normally by its own cause; a healthy one as
    // asked, each with its own access.
    assert_eq!(
        boot.rescue_report(Storage::Healthy),
        Some((Cause::Asked, Access::Admitted))
    );
    assert_eq!(
        boot.rescue_report(Storage::ReadOnly),
        Some((Cause::Asked, Access::ReadOnly))
    );
    for (storage, fallback) in CLASSES {
        let (cause, access) = boot.rescue_report(storage).unwrap();
        assert_eq!(cause, fallback.unwrap_or(Cause::Asked), "{storage:?}");
        assert_eq!(access, Access::of(storage), "{storage:?}");
    }
}

/// The wire: Held is held; NotHeld, NoKeyboard and no answer are not (Q4).
#[test]
fn only_held_is_held() {
    assert_eq!(shift_of(Some(StartupShift::Held)), Shift::Held);
    assert_eq!(shift_of(Some(StartupShift::NotHeld)), Shift::NotHeld);
    assert_eq!(shift_of(Some(StartupShift::NoKeyboard)), Shift::NotHeld);
    assert_eq!(shift_of(None), Shift::NotHeld);
}

/// No keyboard, no answer, or no startup-key node: the storage service starts, and the
/// storage report decides.
#[test]
fn no_keyboard_starts_the_storage_service() {
    for answer in [
        Some(StartupShift::NoKeyboard),
        Some(StartupShift::NotHeld),
        None,
    ] {
        let (boot, next) = after_shift(shift_of(answer));
        assert_eq!(next, Next::StartStorage, "{answer:?}");
        assert_eq!(boot.normal_storage(), None);
    }
    let (mut boot, next) = Decision::new(false);
    assert_eq!(next, Next::StartStorage);
    assert_eq!(
        boot.shift(Shift::Held),
        Next::Stay,
        "the key was never asked"
    );
    assert_eq!(boot.storage(Storage::Healthy), Next::StartSecond);
}

/// Each storage class (Q5): a start that cannot go on falls back to rescue with the report's
/// cause and a teardown (the normal storage service runs); degraded and read-only start
/// normally with a warning, healthy without.
#[test]
fn each_storage_class_decides() {
    for (storage, fallback) in CLASSES {
        let (mut boot, _) = after_shift(Shift::NotHeld);
        let next = boot.storage(storage);
        match fallback {
            Some(cause) => {
                assert_eq!(
                    next,
                    Next::Rescue {
                        cause,
                        teardown: true
                    },
                    "{storage:?}"
                );
                assert_eq!(boot.warning(), None, "{storage:?}");
                assert_eq!(boot.second(SecondStage::Started), Next::Stay);
            }
            None => {
                assert_eq!(next, Next::StartSecond, "{storage:?}");
                assert_eq!(boot.second(SecondStage::Started), Next::Run);
            }
        }
        assert_eq!(boot.normal_storage(), Some(storage));
        assert_eq!(boot.storage(storage), Next::Stay, "once");
    }
    let warning = |storage| {
        let (mut boot, _) = after_shift(Shift::NotHeld);
        boot.storage(storage);
        boot.warning()
    };
    assert!(warning(Storage::ReadOnly).unwrap().contains("read-only"));
    assert!(warning(Storage::Degraded).unwrap().contains("degraded"));
    assert_eq!(warning(Storage::Healthy), None);
}

/// A storage report that never comes (a timeout, a refusal, `Pending` to the end) is a failed
/// storage service: rescue with a teardown.
#[test]
fn a_timeout_is_a_failed_storage_service() {
    assert_eq!(storage_after(None), Storage::ServiceFailed);
    assert_eq!(storage_after(Some(Storage::Healthy)), Storage::Healthy);
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert_eq!(
        boot.storage(storage_after(None)),
        Next::Rescue {
            cause: Cause::ServiceFailed,
            teardown: true
        }
    );
    // The ask itself: "not bound yet" is asked again until the deadline, then given up; a
    // refusal gives up at once; an answer ends it, even past the deadline.
    let mut ask = Asking::new(1000, STORAGE_WAIT_NS);
    assert_eq!(ask.deadline(), 1000 + 30 * S);
    let late = ask.deadline() - ASK_AGAIN_NS;
    assert_eq!(
        ask.after::<Storage>(late, Try::NotYet, true),
        Asked::GaveUp(GaveUp::Deadline)
    );
    assert_eq!(
        ask.after::<Storage>(late - 1, Try::NotYet, true),
        Asked::Again(ask.deadline() - 1)
    );
    assert_eq!(
        ask.after::<Storage>(1000, Try::Refused, true),
        Asked::GaveUp(GaveUp::Refused)
    );
    assert_eq!(
        ask.after(ask.deadline() + 5, Try::Answer(Storage::Blank), true),
        Asked::Got(Storage::Blank)
    );
    // Without renewal a `Pending` is asked again, but the deadline holds.
    assert_eq!(
        ask.after::<Storage>(late, Try::Pending, true),
        Asked::GaveUp(GaveUp::Deadline)
    );
    assert!(ask.pending());
    // The Shift wait outlasts dispd's worst start and its keyboard wait and window.
    const { assert!(SHIFT_WAIT_NS >= 5 * S + 3 * 10 * S + 3 * S + 3 * S / 2) };
    assert_eq!(
        Asking::new(u64::MAX - 1, SHIFT_WAIT_NS).deadline(),
        u64::MAX
    );
}

/// The second stage: missing is no system, unusable is a bad configuration, both fall back
/// with a teardown; started runs normally. A start with a degraded or read-only pool falls
/// back the same way.
#[test]
fn a_second_stage_missing_or_invalid_falls_back() {
    assert_eq!(second_of(SecondFailure::NoFile), Ok(SecondStage::NoSystem));
    assert_eq!(
        second_of(SecondFailure::Unusable),
        Ok(SecondStage::BadSystemConfig)
    );
    assert_eq!(
        second_of(SecondFailure::CannotSupervise),
        Ok(SecondStage::BadSystemConfig)
    );
    assert_eq!(
        second_of(SecondFailure::StorageFailed),
        Err(Cause::ServiceFailed)
    );
    for storage in [Storage::Healthy, Storage::Degraded, Storage::ReadOnly] {
        for (failure, cause) in [
            (SecondFailure::NoFile, Cause::NoSystem),
            (SecondFailure::Unusable, Cause::BadSystemConfig),
            (SecondFailure::CannotSupervise, Cause::BadSystemConfig),
            (SecondFailure::StorageFailed, Cause::ServiceFailed),
        ] {
            let (mut boot, _) = after_shift(Shift::NotHeld);
            assert_eq!(boot.storage(storage), Next::StartSecond);
            assert_eq!(
                boot.second_failed(failure),
                Next::Rescue {
                    cause,
                    teardown: true
                },
                "{storage:?} {failure:?}"
            );
            assert_eq!(boot.second(SecondStage::Started), Next::Stay);
        }
    }
    // Out of turn: before the storage report there is no second stage to judge.
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert_eq!(boot.second(SecondStage::NoSystem), Next::Stay);
    assert_eq!(boot.second_failed(SecondFailure::StorageFailed), Next::Stay);
    assert_eq!(boot.without_second(), Next::Stay);
}

/// 6J-5b: `NOT_FOUND` is no system, and so is `UNAVAILABLE` while the storage service runs
/// (a pool that serves no system: its `/sys` publish was refused); a storage service that is
/// gone, or does not serve the file otherwise, is a failed one; any other refusal is an
/// unusable configuration.
#[test]
fn the_second_stage_open_and_read_failures() {
    use sumi_proto::IO;
    let access_denied = from_error(Error::AccessDenied);
    let timed_out = from_error(Error::TimedOut);
    let gone = from_error(Error::PeerClosed);
    for alive in [true, false] {
        assert_eq!(open_failure(NOT_FOUND, alive), SecondFailure::NoFile);
    }
    assert_eq!(open_failure(UNAVAILABLE, true), SecondFailure::NoFile);
    assert_eq!(
        open_failure(UNAVAILABLE, false),
        SecondFailure::StorageFailed
    );
    for status in [IO, timed_out, gone] {
        for alive in [true, false] {
            assert_eq!(
                open_failure(status, alive),
                SecondFailure::StorageFailed,
                "{status} {alive}"
            );
        }
    }
    for status in [UNAVAILABLE, IO, timed_out, gone] {
        assert_eq!(
            read_failure(status),
            SecondFailure::StorageFailed,
            "{status}"
        );
    }
    for status in [access_denied, BUSY, from_error(Error::Invalid)] {
        for alive in [true, false] {
            assert_eq!(
                open_failure(status, alive),
                SecondFailure::Unusable,
                "{status} {alive}"
            );
        }
    }
    for status in [access_denied, NOT_FOUND, from_error(Error::Invalid)] {
        assert_eq!(read_failure(status), SecondFailure::Unusable, "{status}");
    }
}

/// 6J-5b: a pool that serves no system (a running `kurafsd` whose `/sys` mount is dead: since
/// 6L-2b a selected system that is missing or unusable; a pool with no default never gets
/// here, it reports `Stopped(NoDefaultSystem)`) falls back to rescue as no system; a
/// `kurafsd` that is gone as a failed storage service.
#[test]
fn a_dead_sys_mount_is_no_system_while_kurafsd_runs() {
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert_eq!(boot.storage(Storage::Healthy), Next::StartSecond);
    let next = boot.second_failed(open_failure(UNAVAILABLE, true));
    assert!(
        matches!(
            next,
            Next::Rescue {
                cause: Cause::NoSystem,
                teardown: true
            }
        ),
        "{next:?}"
    );
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert_eq!(boot.storage(Storage::Healthy), Next::StartSecond);
    let next = boot.second_failed(open_failure(UNAVAILABLE, false));
    assert!(
        matches!(
            next,
            Next::Rescue {
                cause: Cause::ServiceFailed,
                teardown: true
            }
        ),
        "{next:?}"
    );
}

/// 6J-5b: a first stage without `/sys` has no second stage: the start runs, and nothing later
/// is judged as a second-stage failure.
#[test]
fn no_second_stage_runs_the_first_alone() {
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert!(boot.has_second());
    assert_eq!(boot.storage(Storage::Healthy), Next::StartSecond);
    assert_eq!(boot.without_second(), Next::Run);
    assert!(!boot.has_second());
    assert_eq!(boot.without_second(), Next::Stay, "once");
    assert_eq!(boot.second(SecondStage::AccountsMissing), Next::Stay);
    assert_eq!(boot.second(SecondStage::Started), Next::Stay);
    assert_eq!(boot.second_failed(SecondFailure::NoFile), Next::Stay);
    assert_eq!(boot.rescue_report(Storage::Healthy), None);
}

/// 6J-5b, the slow start: once `kurafsd` answers `Pending`, each `Pending` keeps the storage
/// wait alive past the first 30 s while `kurafsd` stays alive; a crash, a refusal or no
/// answer for [`PENDING_RENEW_NS`] still end it.
#[test]
fn pending_keeps_the_storage_wait_alive() {
    let start = 1000;
    let mut ask = Asking::renewing(start, STORAGE_WAIT_NS, PENDING_RENEW_NS);
    assert_eq!(ask.deadline(), start + STORAGE_WAIT_NS);
    assert!(!ask.pending());
    // "Not bound yet" never renews.
    let late = ask.deadline() - ASK_AGAIN_NS;
    let mut copy = ask;
    assert_eq!(
        copy.after::<Storage>(late, Try::NotYet, true),
        Asked::GaveUp(GaveUp::Deadline)
    );
    // A `Pending` every 50 ms for ten minutes: never given up.
    let mut now = start;
    while now < start + 600 * S {
        match ask.after::<Storage>(now, Try::Pending, true) {
            Asked::Again(at) => now = at,
            other => panic!("{other:?} at {now}"),
        }
    }
    assert!(ask.pending());
    assert_eq!(ask.deadline(), now - ASK_AGAIN_NS + PENDING_RENEW_NS);
    // Then the answer.
    assert_eq!(
        ask.after(now, Try::Answer(Storage::Healthy), true),
        Asked::Got(Storage::Healthy)
    );
    // A `kurafsd` that stops answering (not bound, restarting) is given up once the last
    // `Pending`'s renewal runs out.
    let mut ask = Asking::renewing(start, STORAGE_WAIT_NS, PENDING_RENEW_NS);
    let at = start + 100 * S;
    ask.after::<Storage>(start, Try::Pending, true);
    ask.after::<Storage>(at, Try::Pending, true);
    assert_eq!(ask.deadline(), at + PENDING_RENEW_NS);
    let quiet = at + PENDING_RENEW_NS - ASK_AGAIN_NS;
    assert_eq!(
        ask.after::<Storage>(quiet - 1, Try::NotYet, true),
        Asked::Again(quiet - 1 + ASK_AGAIN_NS)
    );
    assert_eq!(
        ask.after::<Storage>(quiet, Try::NotYet, true),
        Asked::GaveUp(GaveUp::Deadline)
    );
    // A renewal never shortens the wait: with a renew shorter than the first wait, an early
    // `Pending` keeps the first deadline, and a late one moves it on.
    let mut ask = Asking::renewing(start, 30 * S, 5 * S);
    ask.after::<Storage>(start + S, Try::Pending, true);
    assert_eq!(ask.deadline(), start + 30 * S, "an early Pending");
    assert_eq!(
        ask.after::<Storage>(start + 20 * S, Try::NotYet, true),
        Asked::Again(start + 20 * S + ASK_AGAIN_NS)
    );
    ask.after::<Storage>(start + 28 * S, Try::Pending, true);
    assert_eq!(ask.deadline(), start + 33 * S, "a late Pending");
    // A crash (not alive) ends it at once, whatever came before; so does a refusal.
    let mut ask = Asking::renewing(start, STORAGE_WAIT_NS, PENDING_RENEW_NS);
    ask.after::<Storage>(start, Try::Pending, true);
    assert_eq!(
        ask.after::<Storage>(start + S, Try::Pending, false),
        Asked::GaveUp(GaveUp::Gone)
    );
    assert_eq!(
        ask.after::<Storage>(start + S, Try::NotYet, false),
        Asked::GaveUp(GaveUp::Gone)
    );
    assert_eq!(
        ask.after::<Storage>(start + S, Try::Refused, true),
        Asked::GaveUp(GaveUp::Refused)
    );
    // An answer counts even from a service that has just ended.
    assert_eq!(
        ask.after(start + S, Try::Answer(Storage::Blank), false),
        Asked::Got(Storage::Blank)
    );
    // Each ending: a failed storage service.
    assert_eq!(storage_after(None), Storage::ServiceFailed);
    for why in [GaveUp::Deadline, GaveUp::Refused, GaveUp::Gone] {
        assert!(!why.word().is_empty());
    }
}

/// 6J-5b: a `dispd` that is not running ends the Shift ask at once, without the 40 s: not
/// held.
#[test]
fn a_dispd_that_is_gone_ends_the_shift_ask() {
    let mut ask = Asking::new(0, SHIFT_WAIT_NS);
    assert_eq!(
        ask.after::<StartupShift>(0, Try::NotYet, false),
        Asked::GaveUp(GaveUp::Gone)
    );
    assert_eq!(shift_of(None), Shift::NotHeld);
    // Alive and not bound yet: asked again.
    let mut ask = Asking::new(0, SHIFT_WAIT_NS);
    assert_eq!(
        ask.after::<StartupShift>(0, Try::NotYet, true),
        Asked::Again(ASK_AGAIN_NS)
    );
}

/// Account storage given up while the system runs: rescue with a teardown. Only a give-up
/// counts, and only the account service's.
#[test]
fn account_storage_given_up_falls_back() {
    let (mut boot, _) = after_shift(Shift::NotHeld);
    boot.storage(Storage::Healthy);
    assert_eq!(boot.second(SecondStage::Started), Next::Run);
    assert_eq!(
        boot.second(SecondStage::AccountsMissing),
        Next::Rescue {
            cause: Cause::AccountsMissing,
            teardown: true
        }
    );
    assert!(accounts_gave_up(ChildState::GaveUp));
    assert!(!accounts_gave_up(ChildState::Running));
    assert!(!accounts_gave_up(ChildState::Stopped));
    assert!(!accounts_gave_up(ChildState::Waiting { until: 5 }));
    let node = |name: &str, storage: bool, publish: &str, parent: &str| Node {
        name: name.to_string(),
        parent: Some(parent.to_string()),
        storage: storage.then_some(OwnStorage::Own),
        publish: vec![(alloc::string::String::new(), publish.to_string())],
        ..Node::default()
    };
    let nodes = vec![
        node("ramfsd", false, "/tmp", ROOT),
        node("other", true, "/svc/other", ROOT),
        node("fake", false, ACCOUNTS, ROOT),
        node("accountd", true, ACCOUNTS, ROOT),
    ];
    assert_eq!(accounts_node(&nodes), Some(3));
    assert_eq!(accounts_node(&nodes[..3]), None);
    let below = vec![node("accountd", true, ACCOUNTS, "s")];
    assert_eq!(accounts_node(&below), None);
}

/// The shipped second stage names `accountd` as the account service.
#[test]
fn the_shipped_account_service_is_found() {
    let (_, second) = sumi_config::two_stage(
        include_str!("../../../../user/conf/services.conf"),
        include_str!("../../../../user/conf/services-system.conf"),
    )
    .unwrap();
    let nodes: Vec<Node> = second.children_of(ROOT).cloned().collect();
    let at = accounts_node(&nodes).unwrap();
    assert_eq!(nodes[at].name, "accountd");
}

/// Every `STARTUP_STATE` report maps variant by variant; `Pending` waits.
#[test]
fn every_report_maps_variant_by_variant() {
    use StorageReport as R;
    let all = [
        (R::Pending, None),
        (R::Mounted(Mounted::Healthy), Some(Storage::Healthy)),
        (R::Mounted(Mounted::Degraded), Some(Storage::Degraded)),
        (R::Mounted(Mounted::ReadOnly), Some(Storage::ReadOnly)),
        (R::NoPool(NoPoolClass::NoDevice), Some(Storage::NoDevice)),
        (R::NoPool(NoPoolClass::Blank), Some(Storage::Blank)),
        (
            R::NoPool(NoPoolClass::NoPartition),
            Some(Storage::NoPartition),
        ),
        (R::NoPool(NoPoolClass::NoLabel), Some(Storage::NoLabel)),
        (
            R::NoPool(NoPoolClass::Unsupported),
            Some(Storage::Unsupported),
        ),
        (R::Stopped(StopCause::Unreadable), Some(Storage::Unreadable)),
        (
            R::Stopped(StopCause::BadPartitionTable),
            Some(Storage::BadPartitionTable),
        ),
        (R::Stopped(StopCause::Damaged), Some(Storage::Damaged)),
        (
            R::Stopped(StopCause::ActiveGuard),
            Some(Storage::ActiveGuard),
        ),
        (
            R::Stopped(StopCause::AmbiguousGuard),
            Some(Storage::AmbiguousGuard),
        ),
        (R::Stopped(StopCause::NoSafeRoot), Some(Storage::NoSafeRoot)),
        (R::Stopped(StopCause::Failed), Some(Storage::ServiceFailed)),
        (
            R::Stopped(StopCause::NoDefaultSystem),
            Some(Storage::NoDefaultSystem),
        ),
    ];
    for (report, storage) in all {
        assert_eq!(storage_of(report), storage, "{report:?}");
    }
    // Every class but Pending is reached exactly once.
    for (class, _) in CLASSES {
        assert_eq!(
            all.iter().filter(|(_, s)| *s == Some(class)).count(),
            1,
            "{class:?}"
        );
    }
}

/// After a fallback the cause stays the fallback's, and the access is the stricter of the
/// normal start's report and the rescue service's (the 6J-4b review).
#[test]
fn a_fallback_shows_the_stricter_access() {
    let fallback = |normal: Storage, rescue: Storage| {
        let (mut boot, _) = after_shift(Shift::NotHeld);
        boot.storage(normal);
        boot.rescue_report(rescue)
    };
    // The normal service failed, the rescue one reads a healthy pool: still unknown.
    assert_eq!(
        fallback(Storage::ServiceFailed, Storage::Healthy),
        Some((Cause::ServiceFailed, Access::Unknown))
    );
    // Both agree.
    assert_eq!(
        fallback(Storage::Blank, Storage::Blank),
        Some((Cause::Blank, Access::NoPool))
    );
    // A second stage that failed on a healthy pool that rescue then finds stopped.
    let (mut boot, _) = after_shift(Shift::NotHeld);
    boot.storage(Storage::Healthy);
    boot.second(SecondStage::NoSystem);
    assert_eq!(
        boot.rescue_report(Storage::Damaged),
        Some((Cause::NoSystem, Access::Stopped))
    );
    assert_eq!(
        boot.rescue_report(Storage::Blank),
        Some((Cause::NoSystem, Access::Uncertain)),
        "a pool seen once is never formattable"
    );
    // No report before the decision went to rescue.
    let (mut boot, _) = after_shift(Shift::NotHeld);
    assert_eq!(boot.rescue_report(Storage::Healthy), None);
    boot.storage(Storage::Healthy);
    assert_eq!(boot.rescue_report(Storage::Healthy), None);
}

/// Q6: a storage service that exited in time and a drained driver switch in place; a killed
/// one, a drain not confirmed in time or a refused probe end on the screen.
#[test]
fn teardown_in_place_or_the_screen() {
    let (t, step) = Teardown::stopped(true, 100);
    assert_eq!(step, Step::Probe(100));
    assert_eq!(
        t.probed(Probe::Admitted, 100),
        Step::InPlace(Probe::Admitted)
    );
    assert_eq!(
        t.probed(Probe::NoDevice, 100),
        Step::InPlace(Probe::NoDevice)
    );
    assert_eq!(
        t.probed(Probe::Refused, 100),
        Step::Screen(NotInPlace::Refused)
    );
    assert_eq!(
        t.probed(Probe::Busy, 100),
        Step::Probe(100 + DRAIN_AGAIN_NS)
    );
    let last = 100 + DRAIN_WAIT_NS - DRAIN_AGAIN_NS;
    for late in [Probe::Admitted, Probe::NoDevice] {
        assert_eq!(
            t.probed(late, 100 + DRAIN_WAIT_NS),
            Step::Screen(NotInPlace::NotDrained)
        );
    }
    assert_eq!(
        t.probed(Probe::Busy, last - 1),
        Step::Probe(100 + DRAIN_WAIT_NS - 1)
    );
    assert_eq!(
        t.probed(Probe::Busy, last),
        Step::Screen(NotInPlace::NotDrained)
    );
    // A busy driver that frees the disk inside the window is in place.
    let mut now = 100;
    let mut step = t.probed(Probe::Busy, now);
    for _ in 0..3 {
        let Step::Probe(at) = step else {
            panic!("{step:?}")
        };
        now = at;
        step = t.probed(Probe::Busy, now);
    }
    assert_eq!(
        t.probed(Probe::Admitted, now),
        Step::InPlace(Probe::Admitted)
    );
    // Killed: the screen, without a probe.
    let (_, step) = Teardown::stopped(false, 100);
    assert_eq!(step, Step::Screen(NotInPlace::Killed));
    for why in [
        NotInPlace::Killed,
        NotInPlace::NotDrained,
        NotInPlace::Refused,
    ] {
        assert!(!why.word().is_empty());
    }
    assert_eq!(DRAIN_WAIT_NS, 2 * S);
}

/// Only the storage service's kill decides; another killed child does not.
#[test]
fn only_the_storage_service_kill_counts() {
    assert!(storage_exited([]));
    assert!(storage_exited(["accountd", "logind"]));
    assert!(!storage_exited(["accountd", "kurafsd"]));
}

/// Which failed asks are asked again, and how a reply becomes a try.
#[test]
fn not_bound_and_restarting_are_asked_again() {
    use sumi_proto::{BAD_MESSAGE, IO};
    let access_denied = from_error(Error::AccessDenied);
    for status in [NOT_FOUND, UNAVAILABLE, BUSY, from_error(Error::PeerClosed)] {
        assert!(asks_again(status), "{status}");
        assert_eq!(try_of::<()>(status, None), Try::NotYet);
    }
    for status in [
        IO,
        BAD_MESSAGE,
        access_denied,
        from_error(Error::TimedOut),
        from_error(Error::Invalid),
    ] {
        assert!(!asks_again(status), "{status}");
        assert_eq!(try_of::<()>(status, Some(Some(()))), Try::Refused);
    }
    assert_eq!(try_of(OK, Some(Some(7))), Try::Answer(7));
    assert_eq!(try_of::<u8>(OK, Some(None)), Try::Pending, "Pending");
    assert_eq!(try_of::<u8>(OK, None), Try::Refused, "a malformed answer");
}

/// The probe's refusals: busy and a restarting driver wait, only no node is no device (and
/// drained), anything else cannot be confirmed.
#[test]
fn rescan_requires_an_exact_idle_reply_even_if_a_reader_opened() {
    use sumi_proto::{
        block,
        header::{HEADER_LEN, Header},
    };
    let mut b = [0; HEADER_LEN + 1];
    let good = Header {
        txid: 42,
        ..Header::new(block::CHECK_IDLE)
    };
    good.encode(&mut b).unwrap();
    assert_eq!(idle_reply(&b[..HEADER_LEN]), Probe::Admitted);
    assert_eq!(idle_reply(&b), Probe::Refused);
    assert_eq!(idle_reply(&b[..HEADER_LEN - 1]), Probe::Refused);
    for bad in [
        Header { txid: 0, ..good },
        Header { flags: 1, ..good },
        Header {
            ordinal: block::GET_INFO,
            ..good
        },
        Header {
            status: NOT_FOUND,
            ..good
        },
        Header {
            status: sumi_proto::UNSUPPORTED,
            ..good
        },
    ] {
        bad.encode(&mut b).unwrap();
        assert_eq!(idle_reply(&b[..HEADER_LEN]), Probe::Refused);
    }
    for status in [BUSY, UNAVAILABLE] {
        Header { status, ..good }.encode(&mut b).unwrap();
        assert_eq!(idle_reply(&b[..HEADER_LEN]), Probe::Busy);
    }
}

#[test]
fn the_probe_refusals() {
    use sumi_proto::IO;
    let access_denied = from_error(Error::AccessDenied);
    assert_eq!(probe_of(BUSY), Probe::Busy);
    assert_eq!(probe_of(NOT_FOUND), Probe::NoDevice);
    assert_eq!(probe_of(UNAVAILABLE), Probe::Busy);
    // A driver restarting until the deadline is not in place.
    let (t, _) = Teardown::stopped(true, 0);
    assert_eq!(
        t.probed(probe_of(UNAVAILABLE), DRAIN_WAIT_NS - DRAIN_AGAIN_NS),
        Step::Screen(NotInPlace::NotDrained)
    );
    assert_eq!(
        t.probed(probe_of(NOT_FOUND), 0),
        Step::InPlace(Probe::NoDevice)
    );
    assert_eq!(Probe::Admitted.word(), "drained");
    assert_eq!(Probe::NoDevice.word(), "no device");
    for status in [IO, access_denied, from_error(Error::TimedOut)] {
        assert_eq!(probe_of(status), Probe::Refused, "{status}");
    }
}
