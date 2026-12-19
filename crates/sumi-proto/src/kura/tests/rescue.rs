//! The rescue status's wire (6J-4b): the request is a bare header at 0x1129; every class
//! round-trips in fixed bytes, a pool exactly with `Mounted`; anything else is refused.

use super::*;
use crate::kura::rescue::{GetStatus, MAX as STATUS_MAX, Mount, RescueStatus, STATUS, STATUS_LEN};
use crate::storage::{Mounted, NoPoolClass, StartupState, StopCause, StorageReport};
use alloc::vec;

const MOUNT: Mount = Mount {
    uuid: [0xa5; 16],
    commit: 0x0102_0304_0506_0708,
    read_only: true,
};

/// Every class rescue may send: all but `Pending`.
fn every_class() -> Vec<StorageReport> {
    let mut all: Vec<StorageReport> = [Mounted::Healthy, Mounted::Degraded, Mounted::ReadOnly]
        .map(StorageReport::Mounted)
        .to_vec();
    all.extend(
        [
            NoPoolClass::NoDevice,
            NoPoolClass::Blank,
            NoPoolClass::NoPartition,
            NoPoolClass::NoLabel,
            NoPoolClass::Unsupported,
        ]
        .map(StorageReport::NoPool),
    );
    all.extend(
        [
            StopCause::Unreadable,
            StopCause::BadPartitionTable,
            StopCause::Damaged,
            StopCause::ActiveGuard,
            StopCause::AmbiguousGuard,
            StopCause::NoSafeRoot,
            StopCause::Failed,
        ]
        .map(StorageReport::Stopped),
    );
    all
}

/// The valid status of `storage`: [`MOUNT`] exactly when it is `Mounted`.
fn status_of(storage: StorageReport) -> RescueStatus {
    let pool = matches!(storage, StorageReport::Mounted(_)).then_some(MOUNT);
    RescueStatus { storage, pool }
}

fn encoded(s: RescueStatus) -> Vec<u8> {
    let mut buf = [0u8; 128];
    let n = s.encode(&mut buf).unwrap();
    buf[..n].to_vec()
}

/// An answer's header followed by `body`, bypassing the encoder's checks.
fn raw(body: &[u8]) -> Vec<u8> {
    let mut b = [0; HEADER_LEN];
    Header::new(STATUS).encode(&mut b).unwrap();
    let mut v = b.to_vec();
    v.extend_from_slice(body);
    v
}

/// The ordinal is the `kura` range's next one, used by nothing else, and the request is a
/// bare header that nothing else decodes as.
#[test]
fn the_request_is_a_bare_header_at_its_own_ordinal() {
    assert_eq!(STATUS, 0x1129);
    for other in [
        MANAGE,
        PREPARE,
        VERSIONS,
        NOTICE,
        crate::dir::watch::WATCH,
        recovery::BROWSE,
        recovery::TRANSACT,
        integrity::INTEGRITY,
        ALERT,
        crate::storage::STARTUP_STATE,
    ] {
        assert_ne!(STATUS, other);
    }
    let mut buf = [0u8; 64];
    let n = GetStatus.encode(&mut buf).unwrap();
    assert_eq!(n, HEADER_LEN);
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(STATUS)));
    assert_eq!(GetStatus::decode(&buf[..n]), Ok(GetStatus));
    assert_eq!(GetStatus::decode(&buf[..n + 1]), Err(BAD_MESSAGE));
    // The storage report's request is not this one, nor this one that.
    assert_eq!(StartupState::decode(&buf[..n]), Err(BAD_MESSAGE));
    let m = StartupState.encode(&mut buf).unwrap();
    assert_eq!(GetStatus::decode(&buf[..m]), Err(BAD_MESSAGE));
}

/// Every class round-trips in [`STATUS_LEN`] bytes with its pool, and the bytes are the
/// module docs': the storage report's two, the mounted byte, the UUID, the commit
/// little-endian and the read-only byte.
#[test]
fn every_class_round_trips_in_fixed_bytes() {
    let all = every_class();
    assert_eq!(all.len(), 15);
    assert_eq!(STATUS_LEN, 28);
    assert_eq!(STATUS_MAX, HEADER_LEN + 28);
    for storage in all {
        let s = status_of(storage);
        let bytes = encoded(s);
        assert_eq!(bytes.len(), STATUS_MAX, "{s:?}");
        assert_eq!(RescueStatus::decode(&bytes), Ok(s), "{s:?}");
        let mut with_txid = bytes.clone();
        crate::header::set_txid(&mut with_txid, 9).unwrap();
        assert_eq!(RescueStatus::decode(&with_txid), Ok(s));
        assert_eq!(s.health().is_some(), s.pool.is_some());
    }
    let mounted = encoded(status_of(StorageReport::Mounted(Mounted::Degraded)));
    let mut want = vec![2, 2, 1];
    want.extend_from_slice(&[0xa5; 16]);
    want.extend_from_slice(&[8, 7, 6, 5, 4, 3, 2, 1]);
    want.push(1);
    assert_eq!(&mounted[HEADER_LEN..], &want[..]);
    let stopped = encoded(status_of(StorageReport::Stopped(StopCause::ActiveGuard)));
    let mut want = vec![4, 4];
    want.extend_from_slice(&[0; 26]);
    assert_eq!(&stopped[HEADER_LEN..], &want[..]);
    // A writable mount, and a zero UUID and commit, are representable.
    for pool in [
        Mount {
            read_only: false,
            ..MOUNT
        },
        Mount {
            uuid: [0; 16],
            commit: 0,
            read_only: false,
        },
    ] {
        let s = RescueStatus {
            storage: StorageReport::Mounted(Mounted::Healthy),
            pool: Some(pool),
        };
        assert_eq!(RescueStatus::decode(&encoded(s)), Ok(s));
    }
    assert_eq!(
        status_of(StorageReport::Mounted(Mounted::ReadOnly)).health(),
        Some(Mounted::ReadOnly)
    );
    assert_eq!(
        status_of(StorageReport::NoPool(NoPoolClass::Blank)).health(),
        None
    );
}

/// A pool without `Mounted`, `Mounted` without a pool, and `Pending` neither encode nor
/// decode.
#[test]
fn a_pool_comes_exactly_with_mounted() {
    let mut buf = [0u8; 128];
    for storage in every_class() {
        let mounted = matches!(storage, StorageReport::Mounted(_));
        let wrong = RescueStatus {
            storage,
            pool: (!mounted).then_some(MOUNT),
        };
        assert_eq!(wrong.encode(&mut buf), Err(BAD_MESSAGE), "{wrong:?}");
        // The same on the wire: the mounted byte flipped (set, a pool of zeros is still a
        // pool; cleared, the pool's bytes are not zero).
        let mut bytes = encoded(status_of(storage));
        bytes[HEADER_LEN + 2] ^= 1;
        assert_eq!(
            RescueStatus::decode(&bytes),
            Err(BAD_MESSAGE),
            "{storage:?}"
        );
    }
    for pool in [None, Some(MOUNT)] {
        let pending = RescueStatus {
            storage: StorageReport::Pending,
            pool,
        };
        assert_eq!(pending.encode(&mut buf), Err(BAD_MESSAGE));
    }
    let mut body = vec![1, 0];
    body.extend_from_slice(&[0; 26]);
    assert_eq!(RescueStatus::decode(&raw(&body)), Err(BAD_MESSAGE));
    body[2] = 1;
    assert_eq!(RescueStatus::decode(&raw(&body)), Err(BAD_MESSAGE));
}

/// Without a pool every one of the last 26 bytes must be zero; the two flags take only 0
/// and 1.
#[test]
fn an_absent_pool_is_all_zeros_and_flags_are_strict() {
    let base = encoded(status_of(StorageReport::NoPool(NoPoolClass::NoLabel)));
    assert_eq!(RescueStatus::decode(&base).map(|s| s.pool), Ok(None));
    for at in HEADER_LEN + 3..base.len() {
        let mut bytes = base.clone();
        bytes[at] = 1;
        assert_eq!(RescueStatus::decode(&bytes), Err(BAD_MESSAGE), "{at}");
    }
    let mounted = encoded(status_of(StorageReport::Mounted(Mounted::Healthy)));
    for (at, v) in [
        (HEADER_LEN + 2, 2u8),
        (HEADER_LEN + 2, 0xff),
        (STATUS_MAX - 1, 2),
    ] {
        let mut bytes = mounted.clone();
        bytes[at] = v;
        assert_eq!(RescueStatus::decode(&bytes), Err(BAD_MESSAGE), "{at} {v}");
    }
    let mut bytes = base.clone();
    bytes[HEADER_LEN + 2] = 2;
    assert_eq!(RescueStatus::decode(&bytes), Err(BAD_MESSAGE));
}

/// Only the storage report's pairs other than `Pending` decode as the class.
#[test]
fn only_known_classes_decode() {
    let mut decoded = 0;
    for outcome in 0..=255u8 {
        for detail in 0..=255u8 {
            let mut body = vec![outcome, detail];
            body.extend_from_slice(&[0; 26]);
            let none = RescueStatus::decode(&raw(&body));
            body[2] = 1;
            body[3] = 0x11;
            body[STATUS_LEN - 1] = 1;
            let some = RescueStatus::decode(&raw(&body));
            match StorageReport::from_bytes([outcome, detail]) {
                Some(StorageReport::Mounted(m)) => {
                    assert_eq!(none, Err(BAD_MESSAGE));
                    assert_eq!(some.map(|s| s.health()), Ok(Some(m)));
                    decoded += 1;
                }
                Some(StorageReport::Pending) | None => {
                    assert_eq!(none, Err(BAD_MESSAGE), "{outcome} {detail}");
                    assert_eq!(some, Err(BAD_MESSAGE), "{outcome} {detail}");
                }
                Some(storage) => {
                    assert_eq!(
                        none,
                        Ok(RescueStatus {
                            storage,
                            pool: None
                        })
                    );
                    assert_eq!(some, Err(BAD_MESSAGE));
                    decoded += 1;
                }
            }
        }
    }
    // 16 since KuraFS 6L-2b's `Stopped(NoDefaultSystem)`.
    assert_eq!(decoded, 16);
}

/// A short or long body, another ordinal, a flag, or a status other than `OK` is refused.
#[test]
fn malformed_answers_are_refused() {
    let msg = encoded(status_of(StorageReport::Mounted(Mounted::Healthy)));
    for end in 0..msg.len() {
        assert_eq!(RescueStatus::decode(&msg[..end]), Err(BAD_MESSAGE), "{end}");
    }
    let mut long = msg.clone();
    long.push(0);
    assert_eq!(RescueStatus::decode(&long), Err(BAD_MESSAGE));
    assert_eq!(GetStatus::decode(&msg), Err(BAD_MESSAGE));
    assert_eq!(StorageReport::decode(&msg), Err(BAD_MESSAGE));
    let mut buf = [0u8; 64];
    let n = GetStatus.encode(&mut buf).unwrap();
    assert_eq!(RescueStatus::decode(&buf[..n]), Err(BAD_MESSAGE));
    let mut other = msg.clone();
    other[4..8].copy_from_slice(&crate::storage::STARTUP_STATE.to_le_bytes());
    assert_eq!(RescueStatus::decode(&other), Err(BAD_MESSAGE));
    let mut refused = msg.clone();
    refused[8..12].copy_from_slice(&crate::IO.to_le_bytes());
    assert_eq!(RescueStatus::decode(&refused), Err(BAD_MESSAGE));
    let mut flagged = msg;
    flagged[12] = 1;
    assert_eq!(RescueStatus::decode(&flagged), Err(BAD_MESSAGE));
}
