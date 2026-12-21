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

mod rewind {
    //! The recovery menu's rewind view (6J-7): the question at 0x112A, a list (both fields
    //! zero) or a preview of one root; the answer's roots and text, strict.
    use super::*;
    use crate::kura::rescue::{
        REWIND, REWIND_MAX, ROOTS_MAX, RewindAsk, RewindView, RootRef, TEXT_MAX,
    };

    fn root(n: u8) -> RootRef {
        RootRef {
            commit: u64::from(n) * 7,
            digest: [n; 32],
        }
    }

    fn bytes_of(v: &RewindView) -> Vec<u8> {
        let mut buf = vec![0u8; REWIND_MAX];
        let n = v.encode(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    /// The question: its ordinal is the next after `STATUS`, a list has zero fields, a preview
    /// any root; every other kind byte and a list with a field set are refused.
    #[test]
    fn the_question_is_a_list_or_one_root() {
        assert_eq!(REWIND, STATUS + 1);
        for other in [
            MANAGE,
            PREPARE,
            VERSIONS,
            NOTICE,
            ALERT,
            integrity::INTEGRITY,
        ] {
            assert_ne!(REWIND, other);
        }
        let mut buf = [0u8; 128];
        for ask in [
            RewindAsk { root: None },
            RewindAsk {
                root: Some(root(3)),
            },
            RewindAsk {
                root: Some(RootRef {
                    commit: 0,
                    digest: [0; 32],
                }),
            },
        ] {
            let n = ask.encode(&mut buf).unwrap();
            assert_eq!(n, HEADER_LEN + 41);
            assert_eq!(RewindAsk::decode(&buf[..n]), Ok(ask));
            assert_eq!(RewindAsk::decode(&buf[..n - 1]), Err(BAD_MESSAGE));
        }
        let n = RewindAsk { root: None }.encode(&mut buf).unwrap();
        for at in HEADER_LEN..n {
            let mut b = buf[..n].to_vec();
            b[at] = 2;
            assert_eq!(RewindAsk::decode(&b), Err(BAD_MESSAGE), "{at}");
        }
        // Not the status's request, nor the status's answer.
        assert_eq!(GetStatus::decode(&buf[..n]), Err(BAD_MESSAGE));
        let m = GetStatus.encode(&mut buf).unwrap();
        assert_eq!(RewindAsk::decode(&buf[..m]), Err(BAD_MESSAGE));
    }

    /// The answer round-trips with its roots in order and its text; the most roots and the
    /// longest text fit [`REWIND_MAX`].
    #[test]
    fn the_answer_round_trips() {
        let v = RewindView {
            roots: vec![(root(1), true), (root(2), false)],
            text: "line one\nline two".into(),
        };
        let b = bytes_of(&v);
        assert_eq!(RewindView::decode(&b), Ok(v.clone()));
        assert_eq!(b[HEADER_LEN], 2);
        assert_eq!(&b[HEADER_LEN + 1..HEADER_LEN + 9], &7u64.to_le_bytes());
        assert_eq!(b[HEADER_LEN + 41], 1);
        assert_eq!(b[HEADER_LEN + 82], 0);
        let full = RewindView {
            roots: (1..=ROOTS_MAX as u8)
                .map(|n| (root(n), n % 2 == 0))
                .collect(),
            text: "x".repeat(TEXT_MAX),
        };
        let b = bytes_of(&full);
        assert_eq!(b.len(), REWIND_MAX);
        assert_eq!(RewindView::decode(&b), Ok(full));
        for end in [0, HEADER_LEN, HEADER_LEN + 5] {
            assert_eq!(RewindView::decode(&b[..end]), Err(BAD_MESSAGE));
        }
    }

    /// Too many roots, two with one digest, an empty text, a control character other than a
    /// line end, text past [`TEXT_MAX`], a bad eligible byte and a refusal status are all
    /// refused, on both sides.
    #[test]
    fn malformed_answers_are_refused() {
        let mut buf = vec![0u8; REWIND_MAX + 64];
        let ok = RewindView {
            roots: vec![(root(1), true)],
            text: "a".into(),
        };
        let bad = [
            RewindView {
                roots: (0..=ROOTS_MAX as u8).map(|n| (root(n), true)).collect(),
                ..ok.clone()
            },
            RewindView {
                roots: vec![(root(1), true), (root(1), false)],
                ..ok.clone()
            },
            RewindView {
                text: String::new(),
                ..ok.clone()
            },
            RewindView {
                text: "a\tb".into(),
                ..ok.clone()
            },
            RewindView {
                text: "a\rb".into(),
                ..ok.clone()
            },
            RewindView {
                text: "y".repeat(TEXT_MAX + 1),
                ..ok.clone()
            },
        ];
        for v in &bad {
            assert_eq!(v.encode(&mut buf), Err(BAD_MESSAGE), "{:?}", v.roots.len());
        }
        let good = bytes_of(&ok);
        let mut flag = good.clone();
        flag[HEADER_LEN + 41] = 2;
        assert_eq!(RewindView::decode(&flag), Err(BAD_MESSAGE));
        let mut count = good.clone();
        count[HEADER_LEN] = ROOTS_MAX as u8 + 1;
        assert_eq!(RewindView::decode(&count), Err(BAD_MESSAGE));
        let mut tab = good.clone();
        let last = tab.len() - 1;
        tab[last] = b'\t';
        assert_eq!(RewindView::decode(&tab), Err(BAD_MESSAGE));
        let mut refused = good.clone();
        let mut h = Header::decode(&refused).unwrap();
        h.status = crate::NOT_FOUND;
        h.encode(&mut refused).unwrap();
        assert_eq!(RewindView::decode(&refused), Err(BAD_MESSAGE));
        let mut longer = good;
        longer.push(0);
        assert_eq!(RewindView::decode(&longer), Err(BAD_MESSAGE));
    }
}

mod export {
    //! Export at 0x112B. Keep legacy planning (6K-6a) distinct from
    //! selection, confirmation and execution (7C), strict both ways.
    use super::*;
    use crate::kura::rescue::{
        ALIAS_MAX, CandidateView, EXPORT, EXPORT_ASK_MAX, EXPORT_MAX, EXPORT_REQUEST_MAX,
        ExportAccess, ExportAnswer, ExportAsk, ExportFormat, ExportRefusal, LINE_MAX, PlanView,
        REASON_MAX, REWIND, TARGET_MAX, TEXT_MAX, target_parts,
    };
    use alloc::string::String;

    fn ask_bytes(a: &ExportAsk) -> Vec<u8> {
        let mut buf = vec![0u8; EXPORT_REQUEST_MAX];
        let n = a.encode(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    fn answer_bytes(a: &ExportAnswer) -> Vec<u8> {
        let mut buf = vec![0u8; EXPORT_MAX];
        let n = a.encode(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    /// Only Plan gets the larger standalone envelope. Select must fit
    /// inside BeginRead with its complete header, even on a public call.
    #[test]
    fn export_requests_enforce_both_byte_limits_and_a_clean_status() {
        assert_eq!((EXPORT_REQUEST_MAX, EXPORT_ASK_MAX), (1044, 1024));
        let select = |target| ExportAsk::Select {
            owner: String::new(),
            path: String::new(),
            target,
            best_effort: false,
            skip_collisions: false,
            fresh: false,
        };
        let mut buf = [0; EXPORT_REQUEST_MAX + 1];
        for (request, limit, target_len) in [
            (plan(&"a".repeat(1024)), EXPORT_REQUEST_MAX, 1024u16),
            (select("é".repeat(500)), EXPORT_ASK_MAX, 1000u16),
        ] {
            let mut bytes = ask_bytes(&request);
            assert_eq!(bytes.len(), limit);
            assert_eq!(ExportAsk::decode(&bytes), Ok(request));
            let mut status = bytes.clone();
            Header::new(EXPORT)
                .reply(crate::NOT_FOUND)
                .encode(&mut status)
                .unwrap();
            assert_eq!(ExportAsk::decode(&status), Err(BAD_MESSAGE));

            // Increase the last string's declared length as well. A
            // trailing byte alone would test only the framing check.
            let at = limit - usize::from(target_len);
            bytes[at - 2..at].copy_from_slice(&(target_len + 1).to_le_bytes());
            bytes.push(b'x');
            assert_eq!(ExportAsk::decode(&bytes), Err(BAD_MESSAGE));
        }
        assert_eq!(select("x".repeat(1001)).encode(&mut buf), Err(BAD_MESSAGE));
    }

    #[test]
    fn reviewed_exports_require_an_exact_token_and_bounded_selection() {
        let token = [9; 16];
        let selection = |path: &str| ExportAsk::Select {
            owner: "owner".into(),
            path: path.into(),
            target: "backup".into(),
            best_effort: true,
            skip_collisions: false,
            fresh: true,
        };
        let mut buf = vec![0; EXPORT_MAX];
        for ask in [
            selection("letters"),
            ExportAsk::Run {
                token,
                privacy: true,
            },
            ExportAsk::Poll { token },
            ExportAsk::Cancel { token },
        ] {
            let mut bytes = ask_bytes(&ask);
            assert_eq!(ExportAsk::decode(&bytes), Ok(ask));
            for len in 0..bytes.len() {
                assert_eq!(ExportAsk::decode(&bytes[..len]), Err(BAD_MESSAGE));
            }
            bytes.push(0);
            assert_eq!(ExportAsk::decode(&bytes), Err(BAD_MESSAGE));
        }
        for path in ["..", "a/../b", "/etc", "a//b", "a\nb", &"a".repeat(1024)] {
            assert!(selection(path).encode(&mut buf).is_err());
        }
        let mut run = ask_bytes(&ExportAsk::Run {
            token,
            privacy: false,
        });
        run[HEADER_LEN + 17] = 2;
        assert_eq!(ExportAsk::decode(&run), Err(BAD_MESSAGE));
        run[HEADER_LEN + 1..].fill(0);
        assert_eq!(ExportAsk::decode(&run), Err(BAD_MESSAGE));
        let mut req = ask_bytes(&selection(""));
        req[HEADER_LEN + 1] |= 8;
        assert_eq!(ExportAsk::decode(&req), Err(BAD_MESSAGE));

        let plan = PlanView {
            text: "ready".into(),
            ..PlanView::default()
        };
        for answer in [
            ExportAnswer::Review { token, plan },
            ExportAnswer::Progress {
                done: false,
                text: "Checking".into(),
            },
        ] {
            let mut bytes = answer_bytes(&answer);
            assert_eq!(ExportAnswer::decode(&bytes), Ok(answer));
            bytes[HEADER_LEN] = 5; // Legacy plan payload cannot express approval.
            assert_eq!(ExportAnswer::decode(&bytes), Err(BAD_MESSAGE));
        }
    }

    fn plan(target: &str) -> ExportAsk {
        ExportAsk::Plan {
            target: target.into(),
            best_effort: false,
            skip_collisions: false,
        }
    }

    fn candidate() -> CandidateView {
        CandidateView {
            digest: [9; 32],
            format: ExportFormat::Fat32,
            access: ExportAccess::Write,
            alias: "7C42-A891".into(),
            line: "BACKUP, 64 MiB, /dev/blk1, MBR".into(),
            note: String::new(),
        }
    }

    /// The ordinal is the next after the rewind's and no other `kura` one; every request
    /// round-trips in its exact bytes, and a short one, an unknown tag, access or flag bit is
    /// refused.
    #[test]
    fn every_request_round_trips() {
        assert_eq!(EXPORT, REWIND + 1);
        for other in [
            MANAGE,
            PREPARE,
            VERSIONS,
            NOTICE,
            ALERT,
            STATUS,
            integrity::INTEGRITY,
        ] {
            assert_ne!(EXPORT, other);
        }
        let asks = [
            ExportAsk::Inspect,
            ExportAsk::Admit {
                digest: [7; 32],
                access: ExportAccess::Write,
            },
            ExportAsk::Admit {
                digest: [0; 32],
                access: ExportAccess::Check,
            },
            plan(""),
            ExportAsk::Plan {
                target: "Recovered/2026 12".into(),
                best_effort: true,
                skip_collisions: true,
            },
            ExportAsk::Plan {
                target: "é".repeat(TARGET_MAX / 2),
                best_effort: false,
                skip_collisions: true,
            },
            ExportAsk::End,
        ];
        for a in &asks {
            let b = ask_bytes(a);
            assert_eq!(ExportAsk::decode(&b).as_ref(), Ok(a));
            assert_eq!(ExportAsk::decode(&b[..b.len() - 1]), Err(BAD_MESSAGE));
            let mut longer = b.clone();
            longer.push(0);
            assert_eq!(ExportAsk::decode(&longer), Err(BAD_MESSAGE));
        }
        assert_eq!(ask_bytes(&ExportAsk::Inspect).len(), HEADER_LEN + 1);
        assert_eq!(ask_bytes(&asks[1]).len(), HEADER_LEN + 34);
        let p = ask_bytes(&asks[4]);
        assert_eq!(p[HEADER_LEN..HEADER_LEN + 2], [3, 3]);
        for (at, value) in [(0, 0), (0, 5), (0, 255)] {
            let mut b = ask_bytes(&ExportAsk::End);
            b[HEADER_LEN + at] = value;
            assert_eq!(ExportAsk::decode(&b), Err(BAD_MESSAGE), "{value}");
        }
        for access in [0, 3] {
            let mut b = ask_bytes(&asks[1]);
            b[HEADER_LEN + 33] = access;
            assert_eq!(ExportAsk::decode(&b), Err(BAD_MESSAGE));
        }
        for flags in [4, 0x80] {
            let mut b = ask_bytes(&plan("a"));
            b[HEADER_LEN + 1] = flags;
            assert_eq!(ExportAsk::decode(&b), Err(BAD_MESSAGE));
        }
    }

    /// A target is the root (empty) or names joined by `/`, none empty, `.` or `..`, with no
    /// control character, within [`TARGET_MAX`]; anything else is refused on both sides.
    #[test]
    fn a_target_is_a_relative_folder() {
        assert_eq!(target_parts(""), Some(vec![]));
        assert_eq!(target_parts("a/b c/.d"), Some(vec!["a", "b c", ".d"]));
        let long = "x".repeat(TARGET_MAX + 1);
        for bad in [
            "/a",
            "a/",
            "a//b",
            ".",
            "..",
            "a/../b",
            "a\tb",
            "a\nb",
            long.as_str(),
        ] {
            assert_eq!(target_parts(bad), None, "{bad:?}");
            let mut buf = vec![0u8; HEADER_LEN + 8 + 2 * TARGET_MAX];
            assert_eq!(plan(bad).encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
        }
        // A bad target written by hand is refused when read.
        let mut b = ask_bytes(&plan("ab"));
        let at = b.len() - 2;
        b[at] = b'/';
        assert_eq!(ExportAsk::decode(&b), Err(BAD_MESSAGE));
    }

    /// Every answer round-trips. A review with the longest text fills [`EXPORT_MAX`] exactly;
    /// a refusal status is no answer.
    #[test]
    fn every_answer_round_trips() {
        let full = PlanView {
            files: 1,
            bytes: 2,
            free: 3,
            kept: 4,
            lost: 5,
            refused: 6,
            renamed: 7,
            private: 8,
            skipped: 9,
            left: 10,
            other_owners: 11,
            damaged: true,
            unprotected: true,
            coarse_times: false,
            text: "y".repeat(TEXT_MAX),
        };
        let answers = [
            ExportAnswer::Candidate(candidate()),
            ExportAnswer::Candidate(CandidateView {
                format: ExportFormat::Kura,
                access: ExportAccess::Check,
                note: "dirty".into(),
                alias: "a".repeat(ALIAS_MAX),
                line: "l".repeat(LINE_MAX),
                ..candidate()
            }),
            ExportAnswer::NoDisk,
            ExportAnswer::Refused {
                reason: ExportRefusal::Changed,
                text: "r".repeat(REASON_MAX),
            },
            ExportAnswer::Admitted,
            ExportAnswer::Planned(PlanView {
                text: "two\nlines".into(),
                ..PlanView::default()
            }),
            ExportAnswer::Planned(full.clone()),
            ExportAnswer::Ended,
        ];
        for a in &answers {
            let b = answer_bytes(a);
            assert_eq!(ExportAnswer::decode(&b).as_ref(), Ok(a));
            assert_eq!(ExportAnswer::decode(&b[..b.len() - 1]), Err(BAD_MESSAGE));
        }
        let reviewed = ExportAnswer::Review {
            token: [1; 16],
            plan: full.clone(),
        };
        let bytes = answer_bytes(&reviewed);
        assert_eq!(bytes.len(), EXPORT_MAX);
        assert_eq!(ExportAnswer::decode(&bytes), Ok(reviewed));
        let b = answer_bytes(&ExportAnswer::Planned(full));
        assert_eq!(b.len(), EXPORT_MAX - 16);
        assert_eq!(&b[HEADER_LEN + 1..HEADER_LEN + 9], &1u64.to_le_bytes());
        assert_eq!(b[HEADER_LEN + 89..HEADER_LEN + 93], [1, 1, 0, 0]);
        for (i, reason) in [
            ExportRefusal::Disk,
            ExportRefusal::Changed,
            ExportRefusal::Busy,
            ExportRefusal::Order,
            ExportRefusal::Stale,
            ExportRefusal::Source,
            ExportRefusal::Stopped,
        ]
        .into_iter()
        .enumerate()
        {
            let b = answer_bytes(&ExportAnswer::Refused {
                reason,
                text: "x".into(),
            });
            assert_eq!(b[HEADER_LEN + 1], i as u8 + 1);
        }
        // A refusal status is a bare status, never an answer.
        let mut b = answer_bytes(&ExportAnswer::Ended);
        b[..HEADER_LEN].copy_from_slice(&{
            let mut h = [0u8; HEADER_LEN];
            let n = Header::new(EXPORT)
                .reply(BAD_MESSAGE)
                .encode(&mut h)
                .unwrap();
            assert_eq!(n, HEADER_LEN);
            h
        });
        assert_eq!(ExportAnswer::decode(&b), Err(BAD_MESSAGE));
    }

    /// Malformed answers are refused on both sides: a candidate with an empty alias or line,
    /// a note that does not match the access, a control character, texts past their bounds,
    /// a refusal with a line end or no text, a plan with no text or a tab, a bad tag, format,
    /// access, reason, flag or pad byte.
    #[test]
    fn malformed_answers_are_refused() {
        let mut buf = vec![0u8; EXPORT_MAX + 64];
        let bad = [
            ExportAnswer::Candidate(CandidateView {
                alias: String::new(),
                ..candidate()
            }),
            ExportAnswer::Candidate(CandidateView {
                line: String::new(),
                ..candidate()
            }),
            ExportAnswer::Candidate(CandidateView {
                note: "x".into(),
                ..candidate()
            }),
            ExportAnswer::Candidate(CandidateView {
                access: ExportAccess::Check,
                ..candidate()
            }),
            ExportAnswer::Candidate(CandidateView {
                line: "a\nb".into(),
                ..candidate()
            }),
            ExportAnswer::Candidate(CandidateView {
                alias: "a".repeat(ALIAS_MAX + 1),
                ..candidate()
            }),
            ExportAnswer::Refused {
                reason: ExportRefusal::Disk,
                text: String::new(),
            },
            ExportAnswer::Refused {
                reason: ExportRefusal::Disk,
                text: "a\nb".into(),
            },
            ExportAnswer::Refused {
                reason: ExportRefusal::Disk,
                text: "r".repeat(REASON_MAX + 1),
            },
            ExportAnswer::Planned(PlanView::default()),
            ExportAnswer::Planned(PlanView {
                text: "a\tb".into(),
                ..PlanView::default()
            }),
            ExportAnswer::Planned(PlanView {
                text: "y".repeat(TEXT_MAX + 1),
                ..PlanView::default()
            }),
        ];
        for a in &bad {
            assert_eq!(a.encode(&mut buf), Err(BAD_MESSAGE), "{a:?}");
        }
        let cand = answer_bytes(&ExportAnswer::Candidate(candidate()));
        for (at, value) in [(0, 0), (0, 7), (33, 0), (33, 3), (34, 0), (34, 3)] {
            let mut b = cand.clone();
            b[HEADER_LEN + at] = value;
            assert_eq!(ExportAnswer::decode(&b), Err(BAD_MESSAGE), "{at} {value}");
        }
        let refused = answer_bytes(&ExportAnswer::Refused {
            reason: ExportRefusal::Busy,
            text: "x".into(),
        });
        for value in [0, 8] {
            let mut b = refused.clone();
            b[HEADER_LEN + 1] = value;
            assert_eq!(ExportAnswer::decode(&b), Err(BAD_MESSAGE));
        }
        let planned = answer_bytes(&ExportAnswer::Planned(PlanView {
            text: "t".into(),
            ..PlanView::default()
        }));
        for at in [89, 90, 91, 92] {
            let mut b = planned.clone();
            b[HEADER_LEN + at] = 2;
            assert_eq!(ExportAnswer::decode(&b), Err(BAD_MESSAGE), "{at}");
        }
    }
}

mod actions {
    use super::*;
    use crate::kura::rescue::{
        ACTION, ACTION_MAX, ActionAsk, ActionReply, Change, EXPORT, RootRef, TEXT_MAX,
    };

    #[test]
    fn protected_actions_are_distinct_and_exact() {
        assert_eq!(ACTION, EXPORT + 1);
        let mut b = vec![0; ACTION_MAX + 1];
        let ticket = [3; 16];
        let root = RootRef {
            commit: 11,
            digest: [9; 32],
        };
        for ask in [
            ActionAsk::Review(Change::Keep),
            ActionAsk::Review(Change::Discard),
            ActionAsk::Review(Change::Reinstall),
            ActionAsk::Review(Change::Rewind(root)),
            ActionAsk::Apply {
                ticket,
                typed: String::new(),
            },
            ActionAsk::Apply {
                ticket,
                typed: "REWIND 1FA2-CA34".into(),
            },
        ] {
            let n = ask.encode(&mut b).unwrap();
            assert!(n <= crate::kura::MAX);
            if ask == ActionAsk::Review(Change::Reinstall) {
                assert_eq!(&b[crate::HEADER_LEN..n], &[5]);
            }
            assert_eq!(ActionAsk::decode(&b[..n]), Ok(ask));
            for end in [n - 1, n + 1] {
                assert_eq!(ActionAsk::decode(&b[..end]), Err(BAD_MESSAGE));
            }
            b[crate::HEADER_LEN] = 0xff;
            assert_eq!(ActionAsk::decode(&b[..n]), Err(BAD_MESSAGE));
        }
        for typed in [
            "rewind 1111-2222",
            "REWIND 1FAA-Ca12",
            "REWIND 1111-2222 ",
            " ",
        ] {
            assert!(
                ActionAsk::Apply {
                    ticket,
                    typed: typed.into()
                }
                .encode(&mut b)
                .is_err()
            );
        }
        assert!(
            ActionAsk::Apply {
                ticket: [0; 16],
                typed: String::new()
            }
            .encode(&mut b)
            .is_err()
        );
        assert!(
            ActionAsk::Review(Change::Rewind(RootRef {
                digest: [0; 32],
                ..root
            }))
            .encode(&mut b)
            .is_err()
        );
    }

    #[test]
    fn never_decode_a_refusal_or_lost_reply_as_success() {
        let mut b = vec![0; ACTION_MAX + 1];
        for reply in [
            ActionReply::Review {
                ticket: [1; 16],
                text: "a".repeat(TEXT_MAX),
                phrase: "REWIND AAAA-BBBB".into(),
            },
            ActionReply::Refused("No".into()),
            ActionReply::Verified("Kept".into()),
            ActionReply::Uncertain("Check again".into()),
        ] {
            let n = reply.encode(&mut b).unwrap();
            if matches!(reply, ActionReply::Review { .. }) {
                assert_eq!(n, ACTION_MAX);
            }
            assert_eq!(ActionReply::decode(&b[..n]), Ok(reply));
            for end in [n - 1, n + 1] {
                assert_eq!(ActionReply::decode(&b[..end]), Err(BAD_MESSAGE));
            }
            b[crate::HEADER_LEN] = 0;
            assert_eq!(ActionReply::decode(&b[..n]), Err(BAD_MESSAGE));
        }
        assert!(
            ActionReply::Verified("bad\x1b".into())
                .encode(&mut b)
                .is_err()
        );
        assert!(ActionReply::Verified(String::new()).encode(&mut b).is_err());
    }
}
