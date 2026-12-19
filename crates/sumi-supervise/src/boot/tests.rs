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
const CLASSES: [(Storage, Option<Cause>); 15] = [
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
    (Storage::ServiceFailed, Some(Cause::ServiceFailed)),
    (Storage::ReadOnly, None),
    (Storage::Degraded, None),
    (Storage::Healthy, None),
];

/// A boot that asked the key and got `shift`.
fn after_shift(shift: Shift) -> (Boot, Next) {
    let (mut boot, next) = Boot::new(true);
    assert_eq!(next, Next::AskShift);
    let next = boot.shift(shift);
    (boot, next)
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
    let (mut boot, next) = Boot::new(false);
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
    // The ask itself: `Pending` and "not bound yet" are asked again until the deadline, then
    // given up; a refusal gives up at once; an answer ends it.
    let ask = Asking::new(1000, STORAGE_WAIT_NS);
    assert_eq!(ask.deadline(), 1000 + 30 * S);
    let pending = storage_of(StorageReport::Pending).map_or(Try::NotYet, Try::Answer);
    assert_eq!(ask.after(1000, pending), Asked::Again(1000 + ASK_AGAIN_NS));
    let late = ask.deadline() - ASK_AGAIN_NS;
    assert_eq!(ask.after::<Storage>(late, Try::NotYet), Asked::GaveUp);
    assert_eq!(
        ask.after::<Storage>(late - 1, Try::NotYet),
        Asked::Again(ask.deadline() - 1)
    );
    assert_eq!(ask.after::<Storage>(1000, Try::Refused), Asked::GaveUp);
    assert_eq!(
        ask.after(ask.deadline() + 5, Try::Answer(Storage::Blank)),
        Asked::Got(Storage::Blank)
    );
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
    assert_eq!(second_of(SecondFailure::NoFile), SecondStage::NoSystem);
    assert_eq!(
        second_of(SecondFailure::Unusable),
        SecondStage::BadSystemConfig
    );
    assert_eq!(
        second_of(SecondFailure::CannotSupervise),
        SecondStage::BadSystemConfig
    );
    for storage in [Storage::Healthy, Storage::Degraded, Storage::ReadOnly] {
        for (failure, cause) in [
            (SecondFailure::NoFile, Cause::NoSystem),
            (SecondFailure::Unusable, Cause::BadSystemConfig),
            (SecondFailure::CannotSupervise, Cause::BadSystemConfig),
        ] {
            let (mut boot, _) = after_shift(Shift::NotHeld);
            assert_eq!(boot.storage(storage), Next::StartSecond);
            assert_eq!(
                boot.second(second_of(failure)),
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
    assert_eq!(t.probed(Probe::Admitted, 100), Step::InPlace);
    assert_eq!(t.probed(Probe::NoDevice, 100), Step::InPlace);
    assert_eq!(t.probed(Probe::Refused, 100), Step::Screen(Unsafe::Refused));
    assert_eq!(
        t.probed(Probe::Busy, 100),
        Step::Probe(100 + DRAIN_AGAIN_NS)
    );
    let last = 100 + DRAIN_WAIT_NS - DRAIN_AGAIN_NS;
    assert_eq!(
        t.probed(Probe::Busy, last - 1),
        Step::Probe(100 + DRAIN_WAIT_NS - 1)
    );
    assert_eq!(
        t.probed(Probe::Busy, last),
        Step::Screen(Unsafe::NotDrained)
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
    assert_eq!(t.probed(Probe::Admitted, now), Step::InPlace);
    // Killed: the screen, without a probe.
    let (_, step) = Teardown::stopped(false, 100);
    assert_eq!(step, Step::Screen(Unsafe::Killed));
    for why in [Unsafe::Killed, Unsafe::NotDrained, Unsafe::Refused] {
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
    assert_eq!(try_of::<u8>(OK, Some(None)), Try::NotYet, "Pending");
    assert_eq!(try_of::<u8>(OK, None), Try::Refused, "a malformed answer");
}

/// The probe's refusals: busy waits, no device is drained, anything else cannot be confirmed.
#[test]
fn the_probe_refusals() {
    use sumi_proto::IO;
    let access_denied = from_error(Error::AccessDenied);
    assert_eq!(probe_of(BUSY), Probe::Busy);
    assert_eq!(probe_of(NOT_FOUND), Probe::NoDevice);
    assert_eq!(probe_of(UNAVAILABLE), Probe::NoDevice);
    for status in [IO, access_denied, from_error(Error::TimedOut)] {
        assert_eq!(probe_of(status), Probe::Refused, "{status}");
    }
}
