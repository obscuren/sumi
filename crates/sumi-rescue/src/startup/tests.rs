//! One test per row of the recovery contract's startup distinctions and admission table, and
//! the whole truth table.

use super::*;
use crate::access::Access;
use crate::menu::{Install, Menu};

const STORAGES: [Storage; 16] = [
    Storage::NoDevice,
    Storage::Unreadable,
    Storage::Blank,
    Storage::BadPartitionTable,
    Storage::NoPartition,
    Storage::NoLabel,
    Storage::Unsupported,
    Storage::Damaged,
    Storage::ActiveGuard,
    Storage::AmbiguousGuard,
    Storage::NoSafeRoot,
    Storage::NoDefaultSystem,
    Storage::ServiceFailed,
    Storage::ReadOnly,
    Storage::Degraded,
    Storage::Healthy,
];

const SECONDS: [SecondStage; 6] = [
    SecondStage::Pending,
    SecondStage::Started,
    SecondStage::NoSystem,
    SecondStage::BadSystemConfig,
    SecondStage::AccountsMissing,
    SecondStage::FreshInstall,
];

const SHIFTS: [Shift; 2] = [Shift::Held, Shift::NotHeld];

/// Each row: the storage report, the start without Shift and with a pending second stage, and
/// the access rescue gets. A storage row must not depend on the second stage or on Shift.
fn rows(table: &[(Storage, Startup, Access)]) {
    for &(storage, want, access) in table {
        assert_eq!(
            decide(Shift::NotHeld, storage, SecondStage::Pending),
            want,
            "{storage:?}"
        );
        assert_eq!(Access::of(storage), access, "{storage:?}");
        if let Startup::Rescue(_) = want {
            for second in SECONDS {
                for shift in SHIFTS {
                    assert_eq!(
                        decide(shift, storage, second),
                        want,
                        "{storage:?} {second:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn device_absent_or_lost_is_unavailable() {
    rows(&[(
        Storage::NoDevice,
        Startup::Rescue(Cause::NoDevice),
        Access::Unavailable,
    )]);
}

#[test]
fn an_active_guard_stops() {
    rows(&[(
        Storage::ActiveGuard,
        Startup::Rescue(Cause::ActiveGuard),
        Access::Stopped,
    )]);
}

#[test]
fn an_ambiguous_guard_invalid_replay_or_no_safe_root_stops() {
    rows(&[
        (
            Storage::AmbiguousGuard,
            Startup::Rescue(Cause::AmbiguousGuard),
            Access::Stopped,
        ),
        (
            Storage::NoSafeRoot,
            Startup::Rescue(Cause::NoSafeRoot),
            Access::Stopped,
        ),
    ]);
}

/// Owner ruling Q5 (2026-12-19): a read-only pool starts normally, with the system-wide
/// read-only warning. Shift still opens rescue, with read-only access.
#[test]
fn a_safe_read_view_starts_normally_and_shift_opens_it_read_only() {
    rows(&[(Storage::ReadOnly, Startup::Normal, Access::ReadOnly)]);
    assert_eq!(
        decide(Shift::NotHeld, Storage::ReadOnly, SecondStage::Started),
        Startup::Normal
    );
    for second in SECONDS {
        assert_eq!(
            decide(Shift::Held, Storage::ReadOnly, second),
            Startup::Rescue(Cause::Asked)
        );
    }
    assert_eq!(
        decide(Shift::NotHeld, Storage::ReadOnly, SecondStage::NoSystem),
        Startup::Rescue(Cause::NoSystem)
    );
    let menu = Menu::new(
        Cause::Asked,
        Access::of(Storage::ReadOnly),
        Install::Established,
    );
    assert_eq!(menu.access(), Access::ReadOnly);
}

#[test]
fn local_damage_with_proven_containment_starts_normally() {
    rows(&[(Storage::Degraded, Startup::Normal, Access::Admitted)]);
    assert_eq!(
        decide(Shift::NotHeld, Storage::Degraded, SecondStage::Started),
        Startup::Normal
    );
}

#[test]
fn no_known_damage_starts_normally_and_shift_still_opens_read_only() {
    rows(&[(Storage::Healthy, Startup::Normal, Access::Admitted)]);
    assert_eq!(
        decide(Shift::Held, Storage::Healthy, SecondStage::Pending),
        Startup::Rescue(Cause::Asked)
    );
    // "Intentional recovery still opens read-only": nothing writes without confirmation.
    let menu = Menu::new(
        Cause::Asked,
        Access::of(Storage::Healthy),
        Install::Established,
    );
    assert_eq!(menu.access(), Access::Admitted);
}

#[test]
fn missing_unreadable_blank_invalid_incompatible_and_damaged_are_told_apart() {
    rows(&[
        (
            Storage::NoDevice,
            Startup::Rescue(Cause::NoDevice),
            Access::Unavailable,
        ),
        (
            Storage::Unreadable,
            Startup::Rescue(Cause::Unreadable),
            Access::Uncertain,
        ),
        (
            Storage::Blank,
            Startup::Rescue(Cause::Blank),
            Access::NoPool,
        ),
        (
            Storage::BadPartitionTable,
            Startup::Rescue(Cause::BadPartitionTable),
            Access::Uncertain,
        ),
        (
            Storage::NoPartition,
            Startup::Rescue(Cause::NoPartition),
            Access::NoPool,
        ),
        (
            Storage::NoLabel,
            Startup::Rescue(Cause::NoLabel),
            Access::Uncertain,
        ),
        (
            Storage::Unsupported,
            Startup::Rescue(Cause::Unsupported),
            Access::Uncertain,
        ),
        (
            Storage::Damaged,
            Startup::Rescue(Cause::Damaged),
            Access::Stopped,
        ),
    ]);
}

/// KuraFS 6L-2b (owner ruling 2026-12-19): a pool whose record names no default system goes
/// to rescue at the report, Shift or not, with its own cause; its files may be read.
#[test]
fn a_pool_without_a_default_system_reaches_rescue_read_only() {
    rows(&[(
        Storage::NoDefaultSystem,
        Startup::Rescue(Cause::NoDefaultSystem),
        Access::ReadOnly,
    )]);
    assert!(!Cause::NoDefaultSystem.stops());
    assert!(Cause::NoDefaultSystem.explain().contains("recreated"));
}

/// KuraFS 6M-3b-2: AccountsMissing also follows a fresh installation booted read-only, so its
/// text claims no existing system, and says when a first administrator is made.
#[test]
fn the_missing_accounts_text_fits_a_fresh_installation_too() {
    let text = Cause::AccountsMissing.explain();
    assert!(!text.contains("existing"), "{text}");
    assert!(text.contains("only when started writable"), "{text}");
}

#[test]
fn a_failed_storage_service_reaches_rescue_with_an_unknown_disk() {
    rows(&[(
        Storage::ServiceFailed,
        Startup::Rescue(Cause::ServiceFailed),
        Access::Unknown,
    )]);
}

#[test]
fn a_missing_system_or_unusable_second_stage_reaches_rescue() {
    for storage in [Storage::Healthy, Storage::Degraded] {
        assert_eq!(
            decide(Shift::NotHeld, storage, SecondStage::NoSystem),
            Startup::Rescue(Cause::NoSystem)
        );
        assert_eq!(
            decide(Shift::NotHeld, storage, SecondStage::BadSystemConfig),
            Startup::Rescue(Cause::BadSystemConfig)
        );
    }
}

#[test]
fn broken_account_storage_reaches_rescue() {
    for storage in [Storage::Healthy, Storage::Degraded] {
        assert_eq!(
            decide(Shift::NotHeld, storage, SecondStage::AccountsMissing),
            Startup::Rescue(Cause::AccountsMissing)
        );
    }
}

#[test]
fn a_fresh_installation_reaches_provisioning() {
    assert_eq!(
        decide(Shift::NotHeld, Storage::Healthy, SecondStage::FreshInstall),
        Startup::Rescue(Cause::FreshInstall)
    );
}

#[test]
fn shift_enters_rescue_but_a_storage_problem_keeps_its_own_cause() {
    for storage in STORAGES {
        for second in SECONDS {
            let held = decide(Shift::Held, storage, second);
            match storage_cause(storage) {
                Some(cause) => assert_eq!(held, Startup::Rescue(cause), "{storage:?}"),
                None => assert_eq!(held, Startup::Rescue(Cause::Asked), "{storage:?}"),
            }
        }
    }
}

/// The whole table: normal exactly when Shift is not held, the storage is healthy, degraded or
/// read-only, and the second stage is pending or started.
#[test]
fn the_truth_table() {
    let mut normal = 0;
    for shift in SHIFTS {
        for storage in STORAGES {
            for second in SECONDS {
                let want = shift == Shift::NotHeld
                    && matches!(
                        storage,
                        Storage::Healthy | Storage::Degraded | Storage::ReadOnly
                    )
                    && matches!(second, SecondStage::Pending | SecondStage::Started);
                let got = decide(shift, storage, second);
                assert_eq!(
                    got == Startup::Normal,
                    want,
                    "{shift:?} {storage:?} {second:?}"
                );
                normal += usize::from(want);
            }
        }
    }
    assert_eq!(normal, 6);
}

/// Every storage problem has its own cause, and every cause is reachable.
#[test]
fn every_cause_is_reachable_and_storage_causes_are_distinct() {
    let mut seen = std::vec::Vec::new();
    for storage in STORAGES {
        if let Some(cause) = storage_cause(storage) {
            assert!(!seen.contains(&cause), "{cause:?} twice");
            seen.push(cause);
        }
    }
    for cause in Cause::ALL {
        let reached = SHIFTS.iter().any(|&shift| {
            STORAGES.iter().any(|&storage| {
                SECONDS
                    .iter()
                    .any(|&second| decide(shift, storage, second) == Startup::Rescue(cause))
            })
        });
        assert!(reached, "{cause:?}");
    }
}

/// Two sources of truth agree: the access is Stopped exactly for the storage causes that stop.
#[test]
fn stopped_access_is_exactly_the_stopping_causes() {
    for storage in STORAGES {
        assert_eq!(
            Access::of(storage) == Access::Stopped,
            storage_cause(storage).is_some_and(Cause::stops),
            "{storage:?}"
        );
    }
}

/// Blankness is never inferred from an error: only a disk that holds no pool may be offered
/// for formatting; an unreadable disk, a damaged table, a Kura partition whose labels fail
/// (they may front intact pool data) or an unsupported (perhaps newer) pool is kept.
#[test]
fn only_a_disk_that_holds_no_pool_may_be_formatted_without_one() {
    for storage in STORAGES {
        let may = Access::of(storage).no_format().is_none();
        let want = matches!(
            storage,
            Storage::Blank | Storage::NoPartition | Storage::Degraded | Storage::Healthy
        );
        assert_eq!(may, want, "{storage:?}");
    }
}
