use super::*;
use crate::{HEADER_LEN, kura::MAX};
use alloc::vec;

// Evidence that contradicts itself, beside the bound checks below.
mod consistency;

fn page() -> Page {
    Page {
        binding: Binding {
            volume: [1; 16],
            object: 2,
            data_gen: 0,
            length: 64,
            revision: 4,
        },
        cursor: 0,
        more: false,
        state: State::Verified,
        replicas: Replicas::Healthy,
        expected_copies: 2,
        verified_bytes: 64,
        verified: Verified::ClockInvalid,
        repair: Repair::None,
        incomplete: false,
        details: Vec::new(),
    }
}

fn round_trip(page: &Page) {
    let mut buf = [0; MAX];
    let n = page.encode(&mut buf).unwrap();
    assert_eq!(Page::decode(&buf[..n]).as_ref(), Ok(page));
    assert_eq!(Request::decode(&buf[..n]), Err(BAD_MESSAGE));
}

#[test]
fn coverage_and_replica_health_are_distinct() {
    let mut p = page();
    round_trip(&p);
    p.replicas = Replicas::Degraded;
    p.repair = Repair::Pending;
    p.details.push(Detail::Range {
        offset: 32,
        length: 32,
        issue: Issue::Degraded,
    });
    round_trip(&p);
    p.replicas = Replicas::Healthy;
    p.repair = Repair::Verified;
    p.state = State::RepairedAndVerified;
    p.verified = Verified::At(8);
    p.details[0] = Detail::Range {
        offset: 32,
        length: 32,
        issue: Issue::Repaired,
    };
    round_trip(&p);
    p.repair = Repair::Failed;
    p.state = State::Damaged;
    p.replicas = Replicas::Unavailable;
    p.verified_bytes = 32;
    p.details[0] = Detail::Range {
        offset: 32,
        length: 32,
        issue: Issue::Damaged,
    };
    round_trip(&p);
    p.details.clear();
    p.repair = Repair::None;
    p.verified = Verified::Absent;
    p.replicas = Replicas::Unknown;
    p.state = State::PartiallyVerified;
    round_trip(&p);
    p.state = State::NeverVerified;
    p.verified_bytes = 0;
    p.binding.length = 0;
    round_trip(&p);
    p.state = State::Unknown;
    p.incomplete = true;
    round_trip(&p);
}

#[test]
fn pagination_binds_even_the_final_page() {
    let mut p = page();
    p.repair = Repair::Verified;
    p.state = State::RepairedAndVerified;
    p.verified = Verified::At(12);
    p.details = (0..PAGE_ROWS as u64)
        .map(|offset| Detail::Range {
            offset,
            length: 1,
            issue: Issue::Repaired,
        })
        .collect();
    p.more = true;
    round_trip(&p);
    let first = Request::default();
    let next = p.next(&first).unwrap().unwrap();
    assert_eq!(next.cursor as usize, PAGE_ROWS);
    assert_eq!(next.binding, Some(p.binding));
    let mut buf = [0; MAX];
    for q in [first, next] {
        let n = q.encode(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Ok(q));
        for len in 0..n {
            assert_eq!(Request::decode(&buf[..len]), Err(BAD_MESSAGE));
        }
        assert_eq!(Request::decode(&buf[..=n]), Err(BAD_MESSAGE));
        for pos in [4, 8, 12, HEADER_LEN] {
            let mut bad = buf;
            bad[pos] ^= 0xff;
            assert_eq!(Request::decode(&bad[..n]), Err(BAD_MESSAGE));
        }
    }
    p.details = vec![Detail::Candidate { snapshot: [7; 16] }];
    p.cursor = next.cursor;
    p.more = false;
    round_trip(&p);
    assert_eq!(p.next(&next), Ok(None));
    assert_eq!(p.next(&first), Err(BAD_MESSAGE));
    let b = p.binding;
    for changed in [
        Binding {
            volume: [2; 16],
            ..b
        },
        Binding { object: 3, ..b },
        Binding { data_gen: 1, ..b },
        Binding { length: 65, ..b },
        Binding { revision: 5, ..b },
    ] {
        let stale = Request {
            binding: Some(changed),
            ..next
        };
        assert_eq!(p.next(&stale), Err(BAD_MESSAGE));
    }
}

#[test]
fn cursors_require_a_valid_matching_binding() {
    let mut buf = [0; MAX];
    let b = page().binding;
    for (cursor, binding) in [
        (0, Some(b)),
        (1, None),
        (u16::MAX, Some(b)),
        (
            1,
            Some(Binding {
                volume: [0; 16],
                ..b
            }),
        ),
        (1, Some(Binding { object: 1, ..b })),
    ] {
        assert_eq!(
            Request { cursor, binding }.encode(&mut buf),
            Err(BAD_MESSAGE)
        );
    }
    let q = Request {
        cursor: 1,
        binding: Some(b),
    };
    let n = q.encode(&mut buf).unwrap();
    for cursor in [0u16, u16::MAX] {
        let mut bad = buf;
        bad[HEADER_LEN + 1..HEADER_LEN + 3].copy_from_slice(&cursor.to_le_bytes());
        assert_eq!(Request::decode(&bad[..n]), Err(BAD_MESSAGE));
    }
    buf[HEADER_LEN + 3..HEADER_LEN + 19].fill(0);
    assert_eq!(Request::decode(&buf[..n]), Err(BAD_MESSAGE));
}

#[test]
fn malformed_pages_do_not_decode() {
    let mut buf = [0; MAX];
    let mut p = page();
    p.replicas = Replicas::Degraded;
    p.details.push(Detail::Range {
        offset: 0,
        length: 4,
        issue: Issue::Degraded,
    });
    let n = p.encode(&mut buf).unwrap();
    for len in 0..n {
        assert_eq!(Page::decode(&buf[..len]), Err(BAD_MESSAGE));
    }
    assert_eq!(Page::decode(&buf[..=n]), Err(BAD_MESSAGE));
    // v1 follows the header, cursor and binding with summary and rows.
    let summary = HEADER_LEN + 1 + 2 + 48;
    let repair = summary + 4 + 8;
    let count = repair + 3;
    for pos in [4, 8, 12, HEADER_LEN]
        .into_iter()
        .chain(summary..=summary + 4)
        .chain(repair..=count + 2)
    {
        let mut bad = buf;
        bad[pos] = 0xff;
        assert_eq!(Page::decode(&bad[..n]), Err(BAD_MESSAGE), "byte {pos}");
    }
    buf[count + 2] = Issue::Damaged as u8;
    assert_eq!(Page::decode(&buf[..n]), Err(BAD_MESSAGE));
}

#[test]
fn inconsistent_evidence_and_unbounded_rows_do_not_encode() {
    fn reject(change: fn(&mut Page)) {
        let mut bad = page();
        change(&mut bad);
        assert_eq!(bad.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{bad:?}");
    }
    reject(|p| p.more = true);
    reject(|p| p.cursor = 1);
    reject(|p| p.verified_bytes = 65);
    reject(|p| p.verified_bytes = 63);
    reject(|p| p.incomplete = true);
    reject(|p| p.state = State::RepairedAndVerified);
    reject(|p| p.state = State::PartiallyVerified);
    reject(|p| p.state = State::Damaged);
    reject(|p| p.expected_copies = 0);
    reject(|p| p.details.push(Detail::Candidate { snapshot: [0; 16] }));
    let mut p = page();
    let mut buf = [0; MAX];
    let row = Detail::Candidate { snapshot: [1; 16] };
    p.details = vec![row; PAGE_ROWS + 1];
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    p.details = vec![row];
    p.cursor = u16::MAX;
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    p.cursor -= 1;
    p.more = true;
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    p.more = false;
    p.replicas = Replicas::Degraded;
    round_trip(&p);
    for (offset, length) in [(0, 0), (64, 1), (u64::MAX, 1)] {
        p.details[0] = Detail::Range {
            offset,
            length,
            issue: Issue::Degraded,
        };
        assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    }
}

#[test]
fn missing_history_and_an_invalid_clock_stay_distinct() {
    let mut buf = [0; MAX];
    let mut p = page();
    p.replicas = Replicas::Unavailable;
    p.repair = Repair::Failed;
    p.state = State::Damaged;
    p.verified_bytes = 0;
    let mut sizes = Vec::new();
    for verified in [
        Verified::Absent,
        Verified::At(1),
        Verified::At(u64::MAX - 1),
        Verified::ClockInvalid,
    ] {
        p.verified = verified;
        let n = p.encode(&mut buf).unwrap();
        let back = Page::decode(&buf[..n]).unwrap();
        assert_eq!(back.verified, verified);
        sizes.push(n);
    }
    assert_eq!(sizes, [sizes[0], sizes[0] + 8, sizes[0] + 8, sizes[0]]);
    // Absent and ClockInvalid differ on the wire, not only in memory.
    p.verified = Verified::Absent;
    let n = p.encode(&mut buf).unwrap();
    let tag = n - 2; // the time tag precedes the row count
    assert_eq!((buf[tag], buf[n - 1]), (0, 0));
    for (value, expect) in [(2, Ok(Verified::ClockInvalid)), (3, Err(BAD_MESSAGE))] {
        let mut bad = buf;
        bad[tag] = value;
        assert_eq!(Page::decode(&bad[..n]).map(|p| p.verified), expect);
    }
    // A valid tag with its time cut short.
    let mut bad = buf;
    bad[tag] = 1;
    assert_eq!(Page::decode(&bad[..n]), Err(BAD_MESSAGE));
    // The sentinel times are not valid times.
    for ns in [0, u64::MAX] {
        p.verified = Verified::At(ns);
        assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    }
}

#[test]
fn time_validity_matches_the_file_state() {
    let mut buf = [0; MAX];
    // Full coverage always completed at some time, valid or not.
    let mut p = page();
    for verified in [Verified::At(5), Verified::ClockInvalid] {
        p.verified = verified;
        round_trip(&p);
    }
    p.verified = Verified::Absent;
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    p.repair = Repair::Verified;
    p.state = State::RepairedAndVerified;
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    // No time can be claimed without coverage.
    p = page();
    p.verified_bytes = 0;
    p.replicas = Replicas::Unknown;
    for state in [State::Unknown, State::NeverVerified] {
        p.state = state;
        p.verified = Verified::Absent;
        round_trip(&p);
        for verified in [Verified::At(5), Verified::ClockInvalid] {
            p.verified = verified;
            assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE), "{p:?}");
        }
    }
}

#[test]
fn damage_on_one_page_cannot_exceed_the_unverified_bytes() {
    let mut buf = [0; MAX];
    let mut p = page();
    p.replicas = Replicas::Unavailable;
    p.repair = Repair::Failed;
    p.state = State::Damaged;
    p.verified_bytes = 32;
    let range = |offset| Detail::Range {
        offset,
        length: 32,
        issue: Issue::Damaged,
    };
    p.details = vec![range(32)];
    round_trip(&p);
    // Each row fits alone, but together they claim 64 unreadable bytes
    // of a file with 32 verified out of 64.
    p.details = vec![range(0), range(32)];
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
    p.verified_bytes = 0;
    round_trip(&p);
    p.details.push(Detail::Range {
        offset: 0,
        length: 1,
        issue: Issue::Damaged,
    });
    assert_eq!(p.encode(&mut buf), Err(BAD_MESSAGE));
}

#[test]
fn the_largest_page_fits_and_wrong_versions_fail() {
    let mut buf = [0; MAX];
    let mut p = page();
    p.repair = Repair::Verified;
    p.state = State::RepairedAndVerified;
    p.verified = Verified::At(u64::MAX - 1);
    p.details = vec![
        Detail::Range {
            offset: u64::MAX - 64,
            length: 64,
            issue: Issue::Repaired,
        };
        PAGE_ROWS
    ];
    p.binding.length = u64::MAX;
    p.verified_bytes = u64::MAX;
    p.cursor = u16::MAX - 1 - PAGE_ROWS as u16;
    p.more = true;
    let n = p.encode(&mut buf).unwrap();
    assert_eq!(n, PAGE_MAX);
    const { assert!(PAGE_MAX <= MAX) };
    assert_eq!(Page::decode(&buf[..n]), Ok(p.clone()));
    for version in [0, 2, u8::MAX] {
        let mut bad = buf;
        bad[HEADER_LEN] = version;
        assert_eq!(Page::decode(&bad[..n]), Err(BAD_MESSAGE));
    }
    // A row count above the page size fails before any row is read.
    let count = n - PAGE_ROWS * 18 - 1;
    assert_eq!(usize::from(buf[count]), PAGE_ROWS);
    buf[count] = PAGE_ROWS as u8 + 1;
    assert_eq!(Page::decode(&buf[..n]), Err(BAD_MESSAGE));
    let q = Request::default();
    let n = q.encode(&mut buf).unwrap();
    for version in [0, 2, u8::MAX] {
        buf[HEADER_LEN] = version;
        assert_eq!(Request::decode(&buf[..n]), Err(BAD_MESSAGE));
    }
}

#[test]
fn restart_is_distinct_from_every_other_answer_of_the_service() {
    use sumi_abi::Error;
    for other in [
        OK,
        BAD_MESSAGE,
        crate::from_error(Error::AccessDenied),
        crate::from_error(Error::Busy),
        crate::from_error(Error::Invalid),
        crate::IO,
        crate::NOT_FOUND,
    ] {
        assert_ne!(RESTART, other);
    }
}
