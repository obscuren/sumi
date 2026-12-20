//! The public, redacted pool state (owner ruling 2026-12-18). Policy is
//! the service's. The wire only has to carry the state without details.
use super::*;

const STATES: [PoolState; 5] = [
    PoolState::Healthy,
    PoolState::Degraded,
    PoolState::ReadOnly,
    PoolState::Stopped,
    PoolState::Unavailable,
];

fn health(state: PoolState, read_only: bool) -> Page {
    Page {
        revision: 0,
        next: 0,
        row: Row::Health { state, read_only },
    }
}

#[test]
fn health_is_a_public_versioned_request_never_approved() {
    let q = Request::new(Op::Health);
    assert!(q.op.public() && !q.op.maintenance() && !q.op.changes());
    let mut b = [0; MAX];
    let n = q.encode(&mut b).unwrap();
    assert_eq!(n, HEADER_LEN + 4 + 5 * 8);
    assert_eq!(b[HEADER_LEN..HEADER_LEN + 2], [Op::Health as u8, 1]);
    assert_eq!(Request::decode(&b[..n]), Ok(q.clone()));
    for end in 0..n {
        assert_eq!(Request::decode(&b[..end]), Err(BAD_MESSAGE));
    }
    assert_eq!(Request::decode(&b[..=n]), Err(BAD_MESSAGE));
    for version in [0, 2, u8::MAX] {
        let mut bad = b;
        bad[HEADER_LEN + 1] = version;
        assert_eq!(Request::decode(&bad[..n]), Err(BAD_MESSAGE));
    }
    // privd can neither parse nor prepare it under any action.
    for action in ["kura.health", "kura.maintenance", "kura.usage"] {
        assert_eq!(Request::from_target(action, &q.target()), Err(BAD_MESSAGE));
    }
    let p = Prepare {
        uid: 1000,
        app: 9,
        pid: 11,
        request: q,
    };
    assert_eq!(p.encode(&mut b), Err(BAD_MESSAGE));
    let status = Prepare {
        request: Request::new(Op::PoolStatus),
        ..p
    };
    let n = status.encode(&mut b).unwrap();
    assert_eq!(Prepare::decode(&b[..n]), Ok(status));
    b[HEADER_LEN + 4 + 8 + 8] = Op::Health as u8;
    assert_eq!(Prepare::decode(&b[..n]), Err(BAD_MESSAGE));
}

#[test]
fn health_requests_carry_no_spare_fields() {
    let base = Request::new(Op::Health);
    for q in [
        Request {
            volume: "home/test".into(),
            ..base.clone()
        },
        Request {
            label: "x".into(),
            ..base.clone()
        },
        Request {
            value: 1,
            ..base.clone()
        },
        Request {
            warning: 1,
            ..base.clone()
        },
        Request {
            revision: 1,
            ..base.clone()
        },
        Request {
            nonce: 1,
            revision: 1,
            ..base.clone()
        },
        Request {
            cursor: 1,
            revision: 1,
            ..base.clone()
        },
    ] {
        assert_eq!(q.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{q:?}");
    }
    // The same bytes with a nonzero field fail on decode too.
    let mut b = [0; MAX];
    let n = base.encode(&mut b).unwrap();
    for pos in (HEADER_LEN + 4..n).step_by(8) {
        let mut bad = b;
        bad[pos] = 1;
        assert_eq!(Request::decode(&bad[..n]), Err(BAD_MESSAGE), "byte {pos}");
    }
}

#[test]
fn health_rows_hold_only_the_state_and_warning() {
    let mut b = [0; MAX];
    for state in STATES {
        for read_only in [false, true] {
            let page = health(state, read_only);
            let refuses = !matches!(state, PoolState::Healthy | PoolState::Degraded);
            if refuses && !read_only {
                assert_eq!(page.encode(&mut b), Err(BAD_MESSAGE), "{page:?}");
                continue;
            }
            let n = page.encode(&mut b).unwrap();
            // Fixed size: revision, next, tag, version, state, warning.
            // No string or count can ride along.
            assert_eq!(n, HEADER_LEN + 8 + 8 + 4);
            assert_eq!(Page::decode(&b[..n]), Ok(page.clone()));
            for end in 0..n {
                assert_eq!(Page::decode(&b[..end]), Err(BAD_MESSAGE));
            }
            assert_eq!(Page::decode(&b[..=n]), Err(BAD_MESSAGE));
        }
    }
}

#[test]
fn malformed_health_rows_do_not_decode() {
    let mut b = [0; MAX];
    let page = health(PoolState::ReadOnly, true);
    let n = page.encode(&mut b).unwrap();
    let (version, state, warning) = (HEADER_LEN + 17, HEADER_LEN + 18, HEADER_LEN + 19);
    for (pos, value) in [
        (version, 0),
        (version, 2),
        (state, 0),
        (state, 6),
        (state, u8::MAX),
        (warning, 0), // a read-only pool without the warning
        (warning, 2),
        (HEADER_LEN + 8, 1), // a nonzero next cursor
        (HEADER_LEN, 1),     // a nonzero revision
        (HEADER_LEN + 7, 0x80),
    ] {
        let mut bad = b;
        bad[pos] = value;
        assert_eq!(
            Page::decode(&bad[..n]),
            Err(BAD_MESSAGE),
            "byte {pos}={value}"
        );
    }
    for (revision, next) in [(0, 1), (1, 0), (u64::MAX, 0)] {
        let bad = Page {
            revision,
            next,
            ..page.clone()
        };
        assert_eq!(bad.encode(&mut b), Err(BAD_MESSAGE), "{bad:?}");
    }
    // Management replies only, never a version listing.
    assert_eq!(VersionPage(page.clone()).encode(&mut b), Err(BAD_MESSAGE));
    page.encode(&mut b).unwrap();
    Header::new(VERSIONS).encode(&mut b).unwrap();
    assert_eq!(VersionPage::decode(&b[..n]), Err(BAD_MESSAGE));
    // Unknown row tags after the Stage 6 rows stay malformed.
    let mut bad = [0; MAX];
    page.encode(&mut bad).unwrap();
    bad[HEADER_LEN + 16] = 8;
    assert_eq!(Page::decode(&bad[..n]), Err(BAD_MESSAGE));
}

#[test]
fn state_words_say_read_only_once() {
    let words: Vec<_> = STATES.iter().map(|s| s.word()).collect();
    assert_eq!(
        words,
        ["healthy", "degraded", "read-only", "stopped", "unavailable"]
    );
}
