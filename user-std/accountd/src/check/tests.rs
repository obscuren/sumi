//! Exercise the private record and proof boundary with synthetic data.
use super::input;
use sumi_accounts::files::RECORD_BYTES_MAX;
use sumi_proto::Stamp;
use sumi_proto::accounts::Verify;
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID, VerifyRead};

const REQUEST: VerifyRead = VerifyRead {
    pid: 7,
    app: 9,
    deadline: 100,
    sizes: [2, 1, 3, 0],
};

fn sender() -> Stamp {
    Stamp {
        pid: REQUEST.pid,
        app: REQUEST.app,
        uid: RESCUE_UID,
        gid: RESCUE_GID,
        ..Stamp::default()
    }
}

#[test]
fn the_password_belongs_to_the_exact_console_request() {
    let request = Verify {
        name: "sam",
        password: &[0, 0xff, 42],
    };
    let mut bytes = [0; 512];
    let n = request.encode(&mut bytes).unwrap();
    let msg = &mut bytes[..n];
    let valid = sender();
    for stamp in [
        Stamp {
            pid: valid.pid + 1,
            ..valid
        },
        Stamp {
            app: valid.app + 1,
            ..valid
        },
        Stamp { uid: 0, ..valid },
        Stamp { gid: 0, ..valid },
        Stamp {
            ngroups: 1,
            ..valid
        },
        {
            let mut other = valid;
            other.groups[0] = 1;
            other
        },
    ] {
        assert!(input::proof(&REQUEST, stamp, msg).is_none());
    }
    let (name, password) = input::proof(&REQUEST, valid, msg).unwrap();
    assert_eq!(*name, request.name);
    assert_eq!(password, request.password);
    password.fill(0);
    // The worker clears its input in place, including a non-UTF-8 secret.
    assert_eq!(Verify::decode(msg).unwrap().password, [0; 3]);
}

#[test]
fn proof_must_be_one_complete_verify_event() {
    let mut buf = [0; 512];
    let n = Verify {
        name: "sam",
        password: b"one",
    }
    .encode(&mut buf)
    .unwrap();
    for len in (0..n).chain([n + 1]) {
        assert!(input::proof(&REQUEST, sender(), &mut buf[..len]).is_none());
    }
    for i in [0, 4, 8, 12] {
        buf[i] ^= 1;
        assert!(input::proof(&REQUEST, sender(), &mut buf[..n]).is_none());
        buf[i] ^= 1;
    }
}

#[test]
fn four_fields_are_contiguous_and_can_end_in_an_empty_retired_file() {
    let mut next = 0;
    let input = input::record(REQUEST.sizes, |offset, buf| {
        assert_eq!(offset, next as u64);
        buf.copy_from_slice(&b"abC123"[next..next + buf.len()]);
        next += buf.len();
        Some(())
    })
    .unwrap();
    assert_eq!(next, 6);
    assert_eq!(input.0.passwd, "ab");
    assert_eq!(input.0.group, "C");
    assert_eq!(*input.0.hashes, "123");
    assert!(input.0.retired.is_empty());
}

#[test]
fn each_invalid_or_failed_field_invalidates_the_entire_record() {
    for fail_at in 0..4 {
        for malformed in [false, true] {
            let mut calls = 0;
            let input = input::record([2; 4], |off, bytes| {
                calls += 1;
                bytes[0] = b'a';
                if off == fail_at * 2 {
                    if !malformed {
                        return None; // A failure after a partial read.
                    }
                    bytes[1] = 0xff;
                }
                Some(())
            });
            assert!(input.is_none());
            assert_eq!(calls, fail_at + 1);
        }
    }
}

#[test]
fn the_shared_limit_is_checked_before_allocating_or_reading_any_field() {
    for lengths in [[1, 0, RECORD_BYTES_MAX, 0], [1, 0, 0, u64::MAX]] {
        assert!(input::record(lengths, |_, _| panic!("over budget")).is_none());
    }
    // Stop immediately after passing preflight, without a large allocation.
    let mut reached = false;
    assert!(
        input::record([1, 0, RECORD_BYTES_MAX - 1, 0], |_, _| {
            reached = true;
            None
        })
        .is_none()
    );
    assert!(reached);
}
