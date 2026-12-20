use super::*;
use sumi_proto::{
    from_error,
    kura::integrity::{Binding, Issue, Repair, Replicas},
};

const NOW: u64 = 1_800_000_000_000_000_000;

fn first() -> Page {
    Page {
        binding: Binding {
            volume: [8; 16],
            object: 42,
            data_gen: 3,
            length: 8192,
            revision: 7,
        },
        cursor: 0,
        more: true,
        state: State::Verified,
        replicas: Replicas::Degraded,
        expected_copies: 2,
        verified_bytes: 8192,
        verified: Verified::At(NOW),
        repair: Repair::Pending,
        incomplete: false,
        details: vec![Detail::Range {
            offset: 4096,
            length: 4096,
            issue: Issue::Degraded,
        }],
    }
}
fn last() -> Page {
    Page {
        cursor: 1,
        more: false,
        details: vec![Detail::Candidate { snapshot: [1; 16] }],
        ..first()
    }
}
/// The same file after a write: a new generation and evidence revision.
fn changed() -> Page {
    Page {
        binding: Binding {
            data_gen: 4,
            revision: 8,
            ..first().binding
        },
        more: false,
        state: State::Unknown,
        verified_bytes: 0,
        verified: Verified::Absent,
        incomplete: true,
        replicas: Replicas::Unknown,
        repair: Repair::None,
        details: vec![],
        ..first()
    }
}
fn lines(report: Report, now: Option<u64>) -> String {
    lines_for("notes.txt", report, now)
}

fn lines_for(path: &str, report: Report, now: Option<u64>) -> String {
    let mut out = Vec::new();
    report.show(path, now, &sumi_tz::Rule::UTC, |s| out.push(s));
    out.join("\n")
}

#[test]
fn pages_join_only_under_one_binding() {
    let mut replies = [first(), last()].into_iter();
    let mut calls = Vec::new();
    let report = collect(|q| {
        calls.push(*q);
        Ok(replies.next().unwrap())
    })
    .unwrap();
    assert_eq!(
        calls,
        [
            Request::default(),
            Request {
                cursor: 1,
                binding: Some(first().binding)
            }
        ]
    );
    let out = lines(report, Some(NOW + 7 * SECOND));
    for expected in [
        "\"notes.txt\": verified. Every byte was read back and matched.",
        "Copies: 2 expected, at least one is damaged or missing.",
        "Repair: waiting to run.",
        ", 7 seconds ago.",
        "  bytes 4096 to 8192: one copy bad, still readable",
        "01010101010101010101010101010101 (see kura restore \"notes.txt\" --list)",
    ] {
        assert!(out.contains(expected), "{out}");
    }
    assert!(!out.contains("08080808"), "no volume identity");
}

#[test]
fn a_broken_or_mixed_reply_is_never_shown() {
    let denied = from_error(sumi_abi::Error::AccessDenied);
    for (next, expected) in [
        (Err(denied), denied),
        // A wrong cursor, another binding, a changed summary.
        (
            Ok(Page {
                cursor: 2,
                ..last()
            }),
            BAD_MESSAGE,
        ),
        (
            Ok(Page {
                more: false,
                ..changed()
            }),
            BAD_MESSAGE,
        ),
        (
            Ok(Page {
                expected_copies: 1,
                ..last()
            }),
            BAD_MESSAGE,
        ),
        (
            Ok(Page {
                repair: Repair::Failed,
                ..last()
            }),
            BAD_MESSAGE,
        ),
    ] {
        let mut replies = [Ok(first()), next].into_iter();
        assert_eq!(collect(|_| replies.next().unwrap()).err(), Some(expected));
    }
    // Busy on the first page is no restart: nothing is stale yet.
    let mut calls = 0;
    let first_busy = collect(|_| {
        calls += 1;
        Err(BUSY)
    });
    assert_eq!((first_busy.err(), calls), (Some(BUSY), 1));
}

#[test]
fn a_restart_discards_every_earlier_page() {
    let mut replies = [Ok(first()), Err(RESTART), Ok(changed())].into_iter();
    let mut cursors = Vec::new();
    let report = collect(|q| {
        cursors.push(q.cursor);
        replies.next().unwrap()
    })
    .unwrap();
    assert_eq!(cursors, [0, 1, 0]);
    assert!(report.details.is_empty(), "the old range is gone");
    let out = lines(report, Some(NOW));
    assert!(out.starts_with("\"notes.txt\": unknown."), "{out}");
    assert!(out.contains("Some evidence was lost."));
    assert!(out.contains("Last full check: none on record."));
    assert!(!out.contains("bytes 4096"));
}

#[test]
fn restarts_and_pages_are_bounded() {
    let mut calls = 0;
    let result = collect(|q| {
        calls += 1;
        if q.cursor == 0 {
            Ok(first())
        } else {
            Err(RESTART)
        }
    });
    assert_eq!(result.err(), Some(BUSY));
    assert_eq!(calls, 2 * (MAX_RESTARTS + 1));
    // A server that never ends a report.
    let mut calls = 0;
    let result = collect(|q| {
        calls += 1;
        Ok(Page {
            cursor: q.cursor,
            ..first()
        })
    });
    assert_eq!((result.err(), calls), (Some(BUSY), MAX_PAGES));
}

#[test]
fn time_is_shown_only_from_a_valid_clock() {
    let one = || {
        collect(|_| {
            Ok(Page {
                more: false,
                ..first()
            })
        })
        .unwrap()
    };
    for now in [None, Some(NOW - 1), Some(5)] {
        let out = lines(one(), now);
        assert!(out.contains(", age unknown."), "{out}");
    }
    // A recorded time before 2000 dates nothing, whatever the local clock says.
    let early = collect(|_| {
        Ok(Page {
            more: false,
            verified: Verified::At(1_000),
            ..first()
        })
    })
    .unwrap();
    assert!(lines(early, Some(NOW)).contains(", age unknown."));
    let out = lines(one(), Some(NOW + 3 * 3_600 * SECOND));
    assert!(out.contains(", 3 hours ago."), "{out}");
    let invalid = collect(|_| {
        Ok(Page {
            more: false,
            verified: Verified::ClockInvalid,
            ..first()
        })
    })
    .unwrap();
    let out = lines(invalid, Some(NOW));
    assert!(
        out.contains("Last full check: time unknown (the clock was not set)."),
        "{out}"
    );
    assert!(!out.contains("ago"));
}

/// A path is the caller's own text: shown escaped, so a control character
/// in a name cannot drive the terminal.
#[test]
fn the_path_is_printed_escaped() {
    let one = collect(|_| {
        Ok(Page {
            more: false,
            ..first()
        })
    })
    .unwrap();
    let out = lines_for("a\x1b[2Jb\n", one, None);
    assert!(out.starts_with("\"a\\u{1b}[2Jb\\n\": "), "{out}");
    assert!(!out.contains('\x1b'), "{out}");
}

/// A read-only pool's evidence is kept in memory only (6I-10): the public state, asked after
/// the report, adds one line for it, and nothing for any other state or answer.
#[test]
fn a_read_only_pool_says_the_evidence_is_not_saved() {
    use sumi_proto::kura::{Page as Public, PoolState, Row};
    let health = |state, read_only| Public {
        revision: 0,
        next: 0,
        row: Row::Health { state, read_only },
    };
    assert_eq!(
        unsaved(&health(PoolState::ReadOnly, true)),
        Some("The pool is read-only: this evidence is not saved.")
    );
    for state in [
        PoolState::Healthy,
        PoolState::Degraded,
        PoolState::Stopped,
        PoolState::Unavailable,
    ] {
        assert_eq!(unsaved(&health(state, true)), None, "{state:?}");
        assert_eq!(unsaved(&health(state, false)), None, "{state:?}");
    }
    let more = Public {
        next: 1,
        ..health(PoolState::ReadOnly, true)
    };
    assert_eq!(unsaved(&more), None, "a malformed answer adds nothing");
    let other = Public {
        row: Row::Report {
            text: "Pool read-only.".into(),
            poll: 0,
        },
        ..health(PoolState::ReadOnly, true)
    };
    assert_eq!(unsaved(&other), None);
}
