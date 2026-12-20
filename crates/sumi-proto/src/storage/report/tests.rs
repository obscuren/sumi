//! The storage report's wire (6J-4a): every outcome round-trips in two fixed bytes; anything
//! else is refused.

use std::vec;
use std::vec::Vec;

use super::*;
use crate::HEADER_LEN;
use crate::header::set_txid;

const ALL_MOUNTED: [Mounted; 3] = [Mounted::Healthy, Mounted::Degraded, Mounted::ReadOnly];
const ALL_NO_POOL: [NoPoolClass; 5] = [
    NoPoolClass::NoDevice,
    NoPoolClass::Blank,
    NoPoolClass::NoPartition,
    NoPoolClass::NoLabel,
    NoPoolClass::Unsupported,
];
const ALL_STOPPED: [StopCause; 8] = [
    StopCause::Unreadable,
    StopCause::BadPartitionTable,
    StopCause::Damaged,
    StopCause::ActiveGuard,
    StopCause::AmbiguousGuard,
    StopCause::NoSafeRoot,
    StopCause::Failed,
    StopCause::NoDefaultSystem,
];

fn every_report() -> Vec<StorageReport> {
    let mut all = vec![StorageReport::Pending];
    all.extend(ALL_MOUNTED.map(StorageReport::Mounted));
    all.extend(ALL_NO_POOL.map(StorageReport::NoPool));
    all.extend(ALL_STOPPED.map(StorageReport::Stopped));
    all
}

fn encoded(report: StorageReport) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let n = report.encode(&mut buf).unwrap();
    buf[..n].to_vec()
}

/// The ordinal is the storage protocol's next one, and the request is a bare header.
#[test]
fn the_request_is_a_bare_header() {
    assert_eq!(STARTUP_STATE, 0x1103);
    let mut buf = [0u8; 64];
    let n = StartupState.encode(&mut buf).unwrap();
    assert_eq!(n, HEADER_LEN);
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(STARTUP_STATE)));
    assert_eq!(StartupState::decode(&buf[..n]), Ok(StartupState));
    // A byte after it, or another ordinal, is not the request.
    assert_eq!(StartupState::decode(&buf[..n + 1]), Err(BAD_MESSAGE));
    let open = crate::storage::OpenDesktop { uid: 1 };
    let m = open.encode(&mut buf).unwrap();
    assert_eq!(StartupState::decode(&buf[..m]), Err(BAD_MESSAGE));
}

/// Every outcome round-trips, in exactly two bytes after the header, with the bytes of the
/// module docs' table.
#[test]
fn every_report_round_trips_in_two_bytes() {
    let all = every_report();
    assert_eq!(all.len(), 17);
    for report in all {
        let bytes = encoded(report);
        assert_eq!(bytes.len(), HEADER_LEN + REPORT_LEN, "{report:?}");
        assert_eq!(StorageReport::decode(&bytes), Ok(report), "{report:?}");
        // The txid a reply carries does not matter to the body.
        let mut with_txid = bytes.clone();
        set_txid(&mut with_txid, 7).unwrap();
        assert_eq!(StorageReport::decode(&with_txid), Ok(report), "{report:?}");
    }
    let body = |r| encoded(r)[HEADER_LEN..].to_vec();
    assert_eq!(body(StorageReport::Pending), [1, 0]);
    assert_eq!(body(StorageReport::Mounted(Mounted::Healthy)), [2, 1]);
    assert_eq!(body(StorageReport::Mounted(Mounted::Degraded)), [2, 2]);
    assert_eq!(body(StorageReport::Mounted(Mounted::ReadOnly)), [2, 3]);
    for (i, c) in ALL_NO_POOL.iter().enumerate() {
        assert_eq!(body(StorageReport::NoPool(*c)), [3, i as u8 + 1]);
    }
    for (i, c) in ALL_STOPPED.iter().enumerate() {
        assert_eq!(body(StorageReport::Stopped(*c)), [4, i as u8 + 1]);
    }
}

/// The mounted bytes are the public pool state's (`kura::PoolState`).
#[test]
fn mounted_bytes_are_the_pool_state_bytes() {
    use crate::kura::PoolState;
    assert_eq!(Mounted::Healthy as u8, PoolState::Healthy as u8);
    assert_eq!(Mounted::Degraded as u8, PoolState::Degraded as u8);
    assert_eq!(Mounted::ReadOnly as u8, PoolState::ReadOnly as u8);
    for m in ALL_MOUNTED {
        let state = match m {
            Mounted::Healthy => PoolState::Healthy,
            Mounted::Degraded => PoolState::Degraded,
            Mounted::ReadOnly => PoolState::ReadOnly,
        };
        assert_eq!(m.word(), state.word());
    }
}

/// Only the table's pairs decode: every other outcome or detail byte, a Pending with a
/// detail, and a zero detail are refused.
#[test]
fn unknown_bytes_are_refused() {
    let base = encoded(StorageReport::Pending);
    let known = every_report()
        .into_iter()
        .map(|r| encoded(r)[HEADER_LEN..].to_vec())
        .collect::<Vec<_>>();
    let mut decoded = 0;
    for outcome in 0..=255u8 {
        for detail in 0..=255u8 {
            let mut msg = base.clone();
            msg[HEADER_LEN] = outcome;
            msg[HEADER_LEN + 1] = detail;
            let got = StorageReport::decode(&msg);
            if known.contains(&vec![outcome, detail]) {
                assert!(got.is_ok(), "{outcome} {detail}");
                decoded += 1;
            } else {
                assert_eq!(got, Err(BAD_MESSAGE), "{outcome} {detail}");
            }
        }
    }
    assert_eq!(decoded, 17);
}

/// A short or long body, another ordinal, a flag, or a status other than `OK` is refused.
#[test]
fn malformed_answers_are_refused() {
    let msg = encoded(StorageReport::Stopped(StopCause::Damaged));
    for end in 0..msg.len() {
        assert_eq!(
            StorageReport::decode(&msg[..end]),
            Err(BAD_MESSAGE),
            "{end}"
        );
    }
    let mut long = msg.clone();
    long.push(0);
    assert_eq!(StorageReport::decode(&long), Err(BAD_MESSAGE));
    // The request and the answer do not decode as each other.
    assert_eq!(StartupState::decode(&msg), Err(BAD_MESSAGE));
    let mut buf = [0u8; 64];
    let n = StartupState.encode(&mut buf).unwrap();
    assert_eq!(StorageReport::decode(&buf[..n]), Err(BAD_MESSAGE));
    // The header: ordinal (bytes 4..8), status (8..12) and flags (12..16).
    let mut other = msg.clone();
    other[4..8].copy_from_slice(&crate::storage::OPEN_STORAGE.to_le_bytes());
    assert_eq!(StorageReport::decode(&other), Err(BAD_MESSAGE));
    let mut refused = msg.clone();
    refused[8..12].copy_from_slice(&crate::IO.to_le_bytes());
    assert_eq!(StorageReport::decode(&refused), Err(BAD_MESSAGE));
    let mut flagged = msg;
    flagged[12] = 1;
    assert_eq!(StorageReport::decode(&flagged), Err(BAD_MESSAGE));
}

/// Each class and cause has its own words for the log.
#[test]
fn words_are_distinct() {
    let mut words: Vec<&str> = ALL_NO_POOL.iter().map(|c| c.word()).collect();
    words.extend(ALL_STOPPED.iter().map(|c| c.word()));
    words.extend(ALL_MOUNTED.iter().map(|m| m.word()));
    let mut sorted = words.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), words.len(), "{words:?}");
}
