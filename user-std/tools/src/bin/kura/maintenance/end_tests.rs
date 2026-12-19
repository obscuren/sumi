//! How `kura` ends a maintenance command (plan 6I-6): lasting refusals,
//! applied commits, the public state and the plain lines.
use super::tests::{failed, never, page, report};
use super::*;
use sumi_proto::{UNAVAILABLE, from_error};

fn asked(s: &str) -> Request {
    let words: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    parse(&words[0], &words[1..]).unwrap()
}

#[test]
fn a_busy_end_says_what_happened() {
    let scrub = asked("scrub");
    let unprepared = Failure::Unprepared(BUSY).explain(&scrub).unwrap();
    assert!(
        unprepared.contains("nothing was asked or changed"),
        "{unprepared}"
    );
    let after = failed(BUSY).explain(&asked("set copies=2 docs")).unwrap();
    assert!(after.contains("after the approval"), "{after}");
    let check = asked("check");
    let interrupted = failed(BUSY).explain(&check).unwrap();
    assert!(interrupted.contains("kura check again"), "{interrupted}");
    let never = Failure::NotStarted(BUSY).explain(&check).unwrap();
    assert!(never.contains("could not start"), "{never}");
    assert!(!never.contains("interrupted"), "{never}");
    assert_eq!(
        failed(BUSY)
            .explain(&Request::new(Op::PoolStatus))
            .as_deref(),
        Some("The pool is busy. Try again.")
    );
    assert_eq!(failed(UNAVAILABLE).explain(&scrub), None);
}

/// A refusal that waiting does not clear (`EXISTS`, `NOT_FOUND`, `DAMAGED`, `UNSUPPORTED`,
/// access denied) is asked once and named in a plain line; only `BUSY` is asked again.
#[test]
fn a_lasting_refusal_is_asked_once_and_named() {
    let denied = from_error(sumi_abi::Error::AccessDenied);
    for (command, status, words) in [
        ("scrub", EXISTS, "already running or paused"),
        ("scrub pause", EXISTS, "already paused"),
        ("scrub pause", NOT_FOUND, "No scrub is running"),
        ("scrub cancel", NOT_FOUND, "No scrub is running"),
        (
            "set copies=2 docs",
            EXISTS,
            "data/docs already gets 2 copies",
        ),
        ("set copies=1 docs", NOT_FOUND, "no volume data/docs"),
        (
            "protect docs start",
            EXISTS,
            "Nothing to start in data/docs",
        ),
        ("protect docs pause", EXISTS, "already paused"),
        (
            "protect docs resume",
            NOT_FOUND,
            "No conversion is running for data/docs",
        ),
        (
            "protect docs start",
            DAMAGED,
            "Repair the damaged copies first",
        ),
        ("protect docs start", UNSUPPORTED, "does not support"),
        ("scrub", denied, "administrator's approval"),
    ] {
        let q = asked(command);
        for failure in [Failure::Unprepared(status), failed(status)] {
            let (mut revisions, mut approvals) = (0, 0);
            let got = run(
                q.clone(),
                || Ok(3),
                || panic!("{command}: a lasting refusal is not waited out"),
                |route, _| match route {
                    Route::Revision => {
                        revisions += 1;
                        Ok(page(17, Row::End))
                    }
                    Route::Approval => {
                        approvals += 1;
                        Err(failure)
                    }
                    Route::Poll => unreachable!(),
                },
            );
            assert_eq!(got, Err(failure), "{command}");
            assert_eq!(approvals, 1, "{command}: asked once");
            assert!(revisions <= 1, "{command}");
            let line = failure.explain(&q).unwrap();
            assert!(line.contains(words), "{command}: {line}");
            assert!(!line.contains("kept changing"), "{line}");
        }
    }
}

/// A change's answer is the applied commit, and that commit is the page's own revision,
/// after the one the request was bound to.
#[test]
fn an_applied_change_must_name_a_later_commit() {
    let q = asked("scrub pause");
    for (revision, commit, ok) in [
        (18, 18, true),
        (18, 19, false),
        (17, 17, false),
        (16, 16, false),
    ] {
        let mut replies = [
            page(17, Row::End),
            page(
                revision,
                Row::Applied {
                    id: [1; 16],
                    commit,
                },
            ),
        ]
        .into_iter();
        let got = run(
            q.clone(),
            || Ok(1),
            never,
            |_, _| Ok(replies.next().unwrap()),
        );
        if ok {
            assert!(
                matches!(got, Ok(Row::Applied { commit: 18, .. })),
                "{got:?}"
            );
        } else {
            assert_eq!(got, Err(failed(BAD_MESSAGE)), "{revision} {commit}");
        }
    }
}

#[test]
fn the_public_state_must_be_one_health_row() {
    let healthy = Row::Health {
        state: PoolState::Healthy,
        read_only: false,
    };
    assert_eq!(
        public_state(page(0, healthy.clone())),
        Ok(health(PoolState::Healthy, false))
    );
    assert_eq!(public_state(page(0, Row::End)), Err(BAD_MESSAGE));
    assert_eq!(public_state(report(0)), Err(BAD_MESSAGE));
    let more = Page {
        next: 1,
        ..page(0, healthy)
    };
    assert_eq!(public_state(more), Err(BAD_MESSAGE));
}

/// The `kura protect V start` hint follows a preview only when it has extents to convert.
#[test]
fn the_start_hint_needs_something_to_convert() {
    let text = |n: u64| {
        format!(
            "Protection at commit 4. New data copies=2. No conversion. Extents remaining {n}, excluded 0. Gross replacement data 0 B plus metadata."
        )
    };
    assert!(convertible(&text(3)));
    assert!(!convertible(&text(0)));
    assert!(!convertible("Protection at commit 4."));
}

#[test]
fn the_public_state_is_a_word_and_a_plain_line() {
    assert_eq!(
        health(PoolState::Healthy, false),
        ["Pool healthy. No known problems."]
    );
    assert_eq!(
        health(PoolState::ReadOnly, true),
        ["Pool read-only. Files can be read, but changes are refused."],
        "read-only is said once"
    );
    for state in [PoolState::Stopped, PoolState::Unavailable] {
        let out = health(state, true);
        assert_eq!(out.len(), 2);
        assert!(out[0].starts_with(&format!("Pool {}.", state.word())));
        assert_eq!(out[1], "Changes are refused right now.");
    }
    let degraded = health(PoolState::Degraded, false).join("\n");
    assert!(degraded.contains("kura status --details"), "{degraded}");
}

#[test]
fn completed_changes_say_what_happened() {
    let q = parse("set", &["copies=2".into(), "data/docs".into()]).unwrap();
    assert_eq!(
        done(&q, 9),
        "Done: new data in data/docs gets 2 copies; existing data stays as it is until kura protect data/docs start. Saved as commit 9."
    );
    let q = parse("scrub", &["pause".into()]).unwrap();
    assert!(
        done(&q, 4).starts_with("Done: pause pool scrub."),
        "{}",
        done(&q, 4)
    );
}

/// A check with findings ends like a clean one: the server's report, shown as sent. It says
/// the pool stays degraded until a clean scrub (owner ruling 2026-12-19); the command adds
/// nothing and asks for nothing more.
#[test]
fn a_check_with_findings_shows_the_servers_report() {
    let text = "Check of commit 17 completed with findings. Verified 3 blocks. Replica faults 1. Damaged items 0. Header fault no. Leaked 0, doubly used 0, object counters behind 0. Free blocks recorded 9, recomputed 9. Later changes excluded. No repairs. The pool stays degraded until a scrub completes clean.";
    let end = page(
        17,
        Row::Report {
            poll: 0,
            text: text.into(),
        },
    );
    let mut replies = [report(99), end.clone()].into_iter();
    let mut calls = 0;
    let got = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |_, _| {
            calls += 1;
            Ok(replies.next().unwrap())
        },
    );
    assert_eq!(got, Ok(end.row));
    assert_eq!(calls, 2, "one approval and one poll");
}
