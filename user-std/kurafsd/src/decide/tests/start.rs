//! How a start that did not open a pool ends (6J-4a): every `NoPool`, `OpenError`,
//! `GptError`, `DiskError` and `Replay` variant classified, the bounded retries, and the guard
//! blocks.

use sumi_kurafs::{Damage, DamageKind, DiskError};
use sumi_proto::{BUSY, UNAVAILABLE, from_error};

use super::*;

const DISK_ERRORS: [DiskError; 4] = [
    DiskError::Io,
    DiskError::Gone,
    DiskError::OutOfRange,
    DiskError::Unaligned,
];
const GUARDS: [u64; 2] = [9, 16374];

fn damaged(addr: u64) -> OpenError {
    OpenError::Damaged(Damage {
        addr,
        what: DamageKind::Checksum,
        vol: None,
        obj: None,
    })
}

fn absent(class: NoPoolClass) -> StorageReport {
    StorageReport::NoPool(class)
}

fn stopped(cause: StopCause) -> StorageReport {
    StorageReport::Stopped(cause)
}

/// Every engine error a guard replay can give that is not a disk error.
fn replay_refusals() -> Vec<Error> {
    vec![
        Error::NotFound,
        Error::Exists,
        Error::NotDir,
        Error::IsDir,
        Error::NotEmpty,
        Error::Busy,
        Error::InvalidName,
        Error::Invalid,
        Error::NoSpace,
        Error::ReadOnly,
        Error::TooBig,
        Error::Damaged(Damage {
            addr: GUARDS[0],
            what: DamageKind::Decode,
            vol: None,
            obj: None,
        }),
        Error::Failed,
    ]
}

/// The report of every `NoPool` variant, each `OpenError`, `GptError` and `DiskError` inside
/// it, and each `Replay` (lined up with `sumi-rescue`'s `Storage` table).
#[test]
fn classify_every_variant() {
    let denied = from_error(sumi_abi::Error::AccessDenied);
    let mut cases = vec![
        // The device.
        (NoPool::Device(NOT_FOUND), absent(NoPoolClass::NoDevice)),
        (NoPool::Device(BUSY), stopped(StopCause::Unreadable)),
        (NoPool::Device(UNAVAILABLE), stopped(StopCause::Unreadable)),
        (
            NoPool::Device(from_error(sumi_abi::Error::TimedOut)),
            stopped(StopCause::Unreadable),
        ),
        (NoPool::Device(denied), stopped(StopCause::Unreadable)),
        (NoPool::Disk, stopped(StopCause::Unreadable)),
        // The partition table.
        (NoPool::Gpt(GptError::NoGpt), absent(NoPoolClass::Blank)),
        (
            NoPool::Gpt(GptError::Damaged),
            stopped(StopCause::BadPartitionTable),
        ),
        (NoPool::NoPartition, absent(NoPoolClass::NoPartition)),
        (NoPool::Partition, stopped(StopCause::BadPartitionTable)),
        // The pool.
        (
            NoPool::Open(OpenError::NotKura),
            absent(NoPoolClass::NoLabel),
        ),
        (
            NoPool::Open(OpenError::Unsupported),
            absent(NoPoolClass::Unsupported),
        ),
        // 6L-1: a pool from before the installation record is another version.
        (
            NoPool::Open(OpenError::PredatesInstallRecord),
            absent(NoPoolClass::Unsupported),
        ),
        (
            NoPool::Open(OpenError::NoSuchRoot),
            stopped(StopCause::NoSafeRoot),
        ),
        (
            NoPool::Open(OpenError::Ineligible),
            stopped(StopCause::NoSafeRoot),
        ),
        // Only a read-write open gives it, and `next_step` opens read-only instead; were it
        // ever classified (a read-only open broke its contract), the service failed.
        (
            NoPool::Open(OpenError::ReadOnly),
            stopped(StopCause::Failed),
        ),
        (NoPool::Open(damaged(0)), stopped(StopCause::Damaged)),
        (
            NoPool::Open(damaged(GUARDS[0])),
            stopped(StopCause::Damaged),
        ),
        // The guards.
        (
            NoPool::Guard(Replay::NotRun),
            stopped(StopCause::ActiveGuard),
        ),
        (
            NoPool::Guard(Replay::Ran),
            stopped(StopCause::AmbiguousGuard),
        ),
        // 6L-2b: a record that names no default system.
        (NoPool::NoSystem, stopped(StopCause::NoDefaultSystem)),
    ];
    for e in DISK_ERRORS {
        cases.push((
            NoPool::Gpt(GptError::Disk(e)),
            stopped(StopCause::Unreadable),
        ));
        cases.push((
            NoPool::Open(OpenError::Disk(e)),
            stopped(StopCause::Unreadable),
        ));
        cases.push((
            NoPool::Guard(Replay::Refused(Error::Disk(e))),
            stopped(StopCause::ActiveGuard),
        ));
        cases.push((
            NoPool::Replay(Error::Disk(e)),
            stopped(StopCause::Unreadable),
        ));
    }
    for e in replay_refusals() {
        cases.push((
            NoPool::Guard(Replay::Refused(e)),
            stopped(StopCause::AmbiguousGuard),
        ));
        cases.push((NoPool::Replay(e), stopped(StopCause::AmbiguousGuard)));
    }
    for (why, want) in cases {
        assert_eq!(classify(why), want, "{why:?}");
        assert_eq!(
            no_pool(why),
            matches!(want, StorageReport::NoPool(_)),
            "{why:?}"
        );
    }
}

/// Only a device that is there but did not open, a disk that did not open or read, and a
/// guard replay that could not read are tried again; nothing definite is.
#[test]
fn only_device_and_disk_errors_are_transient() {
    let denied = from_error(sumi_abi::Error::AccessDenied);
    for why in [
        NoPool::Device(BUSY),
        NoPool::Device(UNAVAILABLE),
        NoPool::Device(denied),
    ] {
        assert!(transient(why), "{why:?}");
    }
    assert!(transient(NoPool::Disk));
    for e in DISK_ERRORS {
        for why in [
            NoPool::Gpt(GptError::Disk(e)),
            NoPool::Open(OpenError::Disk(e)),
            NoPool::Guard(Replay::Refused(Error::Disk(e))),
            NoPool::Replay(Error::Disk(e)),
        ] {
            assert!(transient(why), "{why:?}");
        }
    }
    let mut definite = vec![
        NoPool::Device(NOT_FOUND),
        NoPool::Gpt(GptError::NoGpt),
        NoPool::Gpt(GptError::Damaged),
        NoPool::NoPartition,
        NoPool::Partition,
        NoPool::Open(OpenError::NotKura),
        NoPool::Open(OpenError::Unsupported),
        NoPool::Open(OpenError::NoSuchRoot),
        NoPool::Open(damaged(0)),
        NoPool::Guard(Replay::NotRun),
        NoPool::Guard(Replay::Ran),
        NoPool::NoSystem,
    ];
    for e in replay_refusals() {
        definite.push(NoPool::Guard(Replay::Refused(e)));
        definite.push(NoPool::Replay(e));
    }
    for why in definite {
        assert!(!transient(why), "{why:?}");
    }
}

/// A transient failure is tried again four times, 100 ms after the first try and doubling,
/// then reported; a definite one is reported at once, whatever the count.
#[test]
fn transient_failures_are_retried_a_bounded_number_of_times() {
    let busy = NoPool::Device(BUSY);
    assert_eq!(OPEN_TRIES, 5);
    let waits: Vec<Step> = (1..OPEN_TRIES).map(|t| next_step(busy, t)).collect();
    const MS: u64 = 1_000_000;
    assert_eq!(
        waits,
        [
            Step::Retry(100 * MS),
            Step::Retry(200 * MS),
            Step::Retry(400 * MS),
            Step::Retry(800 * MS)
        ]
    );
    let unreadable = Step::Give(stopped(StopCause::Unreadable));
    assert_eq!(next_step(busy, OPEN_TRIES), unreadable);
    assert_eq!(next_step(busy, OPEN_TRIES + 1), unreadable);
    // A guard whose replay could not read is active once the tries are spent.
    let guard = NoPool::Guard(Replay::Refused(Error::Disk(DiskError::Io)));
    assert_eq!(next_step(guard, 1), Step::Retry(100 * MS));
    assert_eq!(
        next_step(guard, OPEN_TRIES),
        Step::Give(stopped(StopCause::ActiveGuard))
    );
    // Definite at the first try: no device, a blank disk, a damaged pool, a bad guard.
    for (why, want) in [
        (NoPool::Device(NOT_FOUND), absent(NoPoolClass::NoDevice)),
        (NoPool::Gpt(GptError::NoGpt), absent(NoPoolClass::Blank)),
        (NoPool::Open(damaged(0)), stopped(StopCause::Damaged)),
        (
            NoPool::Guard(Replay::Ran),
            stopped(StopCause::AmbiguousGuard),
        ),
    ] {
        assert_eq!(next_step(why, 1), Step::Give(want), "{why:?}");
    }
}

/// A damaged block at either guard is the guard; any other open error, a damaged block
/// elsewhere included, is the open's own.
#[test]
fn a_damaged_guard_block_is_the_guard() {
    for at in GUARDS {
        for replay in [Replay::NotRun, Replay::Ran, Replay::Refused(Error::Invalid)] {
            assert_eq!(opened(damaged(at), GUARDS, replay), NoPool::Guard(replay));
        }
    }
    for addr in [0, GUARDS[0] - 1, GUARDS[0] + 1, GUARDS[1] + 1] {
        assert_eq!(
            opened(damaged(addr), GUARDS, Replay::Ran),
            NoPool::Open(damaged(addr))
        );
    }
    for e in [
        OpenError::NotKura,
        OpenError::Unsupported,
        OpenError::NoSuchRoot,
        OpenError::Disk(DiskError::Io),
    ] {
        assert_eq!(opened(e, GUARDS, Replay::NotRun), NoPool::Open(e));
    }
}

/// KuraFS 6L-2b (owner ruling 2026-12-19): the record read before anything is written stops
/// the start only when it names no default system; a record that names one, or does not read,
/// leaves the pool to the open, which classifies its own refusal.
#[test]
fn only_a_record_without_a_default_stops_before_the_open() {
    use sumi_kurafs::{InstallRecord, TrialState};
    let record = |default_system| InstallRecord {
        generation: 3,
        install: [0x49; 16],
        default_system,
        trial: TrialState::None,
        provisioned: None,
        fresh: false,
    };
    assert_eq!(before_open(Ok(record(None))), Some(NoPool::NoSystem));
    assert_eq!(before_open(Ok(record(Some([0xa1; 16])))), None);
    let armed = InstallRecord {
        trial: TrialState::Armed([0xb2; 16]),
        ..record(Some([0xa1; 16]))
    };
    assert_eq!(before_open(Ok(armed)), None);
    for e in [
        OpenError::NotKura,
        OpenError::Unsupported,
        OpenError::PredatesInstallRecord,
        damaged(0),
        OpenError::Disk(DiskError::Io),
    ] {
        assert_eq!(before_open(Err(e)), None, "{e:?}");
    }
    let stop = classify(NoPool::NoSystem);
    assert_eq!(stop, stopped(StopCause::NoDefaultSystem));
    assert_eq!(next_step(NoPool::NoSystem, 1), Step::Give(stop));
}

/// A sound pool that refuses writable admission (KuraFS Stage 6 quarantine: a full ledger, an
/// exhausted generation or no room for the next commit) is opened again read-only, whatever
/// the count, instead of being reported damaged; the owner's choice of 2026-12-20.
#[test]
fn a_pool_that_refuses_writers_is_opened_read_only() {
    let why = NoPool::Open(OpenError::ReadOnly);
    assert!(!transient(why));
    for tries in [1, OPEN_TRIES, OPEN_TRIES + 1] {
        assert_eq!(next_step(why, tries), Step::ReadOnly, "{tries}");
    }
    // Not at a guard: `opened` keeps it the open's own error.
    assert_eq!(opened(OpenError::ReadOnly, GUARDS, Replay::Ran), why);
}
