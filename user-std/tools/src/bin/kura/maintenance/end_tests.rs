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

/// KuraFS 6G-R: a change outside maintenance (clean, purge, quota, a volume, a snapshot) that
/// the server refused `BUSY` after the approval's box says the pool changed after the approval
/// and to run the command again, since `kura` asks no second password; before the box, for
/// another status, for a read, or for maintenance (whose own line `maintain` prints), nothing
/// is added there.
#[test]
fn a_change_refused_after_its_box_says_to_run_it_again() {
    let line =
        "The pool changed after the approval, so nothing was changed. Run the command again.";
    for (op, volume) in [
        (Op::Clean, "/home/carol/old"),
        (Op::Purge, "/home/carol/old"),
        (Op::Quota, "home/carol"),
        (Op::Create, "data/docs"),
        // A save or drop of a volume not the caller's own, which privd approves: an owner's
        // own goes only by their own connection, whose `BUSY` is never `Failed` (below).
        (Op::Save, "data/docs"),
        (Op::Drop, "data/docs"),
        (Op::Trim, "home/carol"),
    ] {
        let mut q = Request::new(op);
        q.volume = volume.into();
        assert_eq!(
            failed(BUSY).after_approval(&q).as_deref(),
            Some(line),
            "{op:?}"
        );
        assert_eq!(Failure::Unprepared(BUSY).after_approval(&q), None, "{op:?}");
        assert_eq!(failed(UNAVAILABLE).after_approval(&q), None, "{op:?}");
    }
    // A removal can be `BUSY` for good (saved versions, a membership change): no promise
    // that running it again helps.
    let mut remove = Request::new(Op::Remove);
    remove.volume = "data/docs".into();
    let said = failed(BUSY).after_approval(&remove).unwrap();
    assert_eq!(
        said,
        "Nothing was changed: the pool changed after the approval, or data/docs still has saved \
         versions or a change in progress."
    );
    assert!(!said.contains("again"), "{said}");
    assert_eq!(Failure::Unprepared(BUSY).after_approval(&remove), None);
    for op in [Op::Usage, Op::Info, Op::Points, Op::Volumes] {
        assert_eq!(
            failed(BUSY).after_approval(&Request::new(op)),
            None,
            "{op:?}"
        );
    }
    assert_eq!(
        failed(BUSY).after_approval(&asked("set copies=2 docs")),
        None
    );
}

/// KuraFS 6G-R: a request outside maintenance that the server would not prepare (privd
/// answered `BUSY` before any box) is asked again after a pause, a change bound to a fresh
/// revision each time, at most `MAX_PREPARES` times; a `BUSY` after a box and any other
/// end are not; a change's lost reply is asked once more unchanged, a read's not.
#[test]
fn an_ordinary_request_is_asked_again_only_before_any_box() {
    let applied = page(
        9,
        Row::Applied {
            id: [1; 16],
            commit: 9,
        },
    );
    let mut clean = Request::new(Op::Clean);
    clean.volume = "/home/carol/old".into();
    clean.nonce = 5;
    // Two refusals before any box, then the box and the change.
    let mut replies = [
        Err(Failure::Unprepared(BUSY)),
        Err(Failure::Unprepared(BUSY)),
        Ok(applied.clone()),
    ]
    .into_iter();
    let (mut pauses, mut revisions, mut sent) = (0, 6, Vec::new());
    let mut q = clean.clone();
    let got = ask_ordinary(
        &mut q,
        true,
        || pauses += 1,
        || {
            revisions += 1;
            Ok(revisions)
        },
        |q| {
            sent.push(q.revision);
            replies.next().unwrap()
        },
    );
    assert_eq!(got, Ok(applied.clone()));
    assert_eq!(pauses, 2);
    assert_eq!(sent, [7, 8, 9], "a fresh revision for each ask");
    // Refused before any box every time: asked `MAX_PREPARES` more times, then given up.
    let (mut pauses, mut sends) = (0, 0);
    let got = ask_ordinary(
        &mut clean.clone(),
        true,
        || pauses += 1,
        || Ok(7),
        |_| {
            sends += 1;
            Err(Failure::Unprepared(BUSY))
        },
    );
    assert_eq!(got, Err(Failure::Unprepared(BUSY)));
    assert_eq!((pauses, sends), (MAX_PREPARES, MAX_PREPARES + 1));
    // After a box, or any other refusal: asked once.
    for end in [
        failed(BUSY),
        Failure::Unprepared(NOT_FOUND),
        failed(from_error(sumi_abi::Error::AccessDenied)),
    ] {
        let mut sends = 0;
        let got = ask_ordinary(
            &mut clean.clone(),
            true,
            never,
            || Ok(7),
            |_| {
                sends += 1;
                Err(end)
            },
        );
        assert_eq!((got, sends), (Err(end), 1), "{end:?}");
    }
    // A change's lost reply: asked once more with the same revision, then its end stands.
    for second in [Ok(applied.clone()), Err(failed(UNAVAILABLE))] {
        let mut replies = [Err(failed(UNAVAILABLE)), second.clone()].into_iter();
        let mut sent = Vec::new();
        let mut revisions = 0;
        let got = ask_ordinary(
            &mut clean.clone(),
            true,
            never,
            || {
                revisions += 1;
                Ok(7)
            },
            |q| {
                sent.push(q.revision);
                replies.next().unwrap()
            },
        );
        assert_eq!(got, second);
        assert_eq!((sent, revisions), (vec![7, 7], 1));
    }
    // A revision that could not be read showed no box: `Unprepared`, asked again on `BUSY`,
    // and a lost one is not sent with a stale revision.
    let mut reads = [Err(BUSY), Ok(8)].into_iter();
    let mut sent = Vec::new();
    let got = ask_ordinary(
        &mut clean.clone(),
        true,
        || {},
        || reads.next().unwrap(),
        |q| {
            sent.push(q.revision);
            Ok(applied.clone())
        },
    );
    assert_eq!((got, sent), (Ok(applied.clone()), vec![8]));
    let got = ask_ordinary(
        &mut clean.clone(),
        true,
        never,
        || Err(UNAVAILABLE),
        |_| panic!("not sent without a revision"),
    );
    assert_eq!(got, Err(Failure::Unprepared(UNAVAILABLE)));
    // A read binds no revision and is asked again before a box too; its lost reply is not.
    let mut usage = Request::new(Op::Usage);
    usage.volume = "home/carol".into();
    let listed = page(3, Row::End);
    let mut replies = [Err(Failure::Unprepared(BUSY)), Ok(listed.clone())].into_iter();
    let mut pauses = 0;
    let got = ask_ordinary(
        &mut usage.clone(),
        false,
        || pauses += 1,
        || panic!("a read binds no revision"),
        |q| {
            assert_eq!(q.revision, 0);
            replies.next().unwrap()
        },
    );
    assert_eq!((got, pauses), (Ok(listed), 1));
    let mut sends = 0;
    let got = ask_ordinary(
        &mut usage.clone(),
        false,
        never,
        || Ok(0),
        |_| {
            sends += 1;
            Err(failed(UNAVAILABLE))
        },
    );
    assert_eq!((got, sends), (Err(failed(UNAVAILABLE)), 1));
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

/// KuraFS 6G-R: the caller's own connection is asked first and privd only when it denies
/// access. Its `BUSY` (an owner's own `kura snap save` or `drop` on a moved revision or a dirty
/// pool) showed no box: it is `Unprepared`, so it is asked again with a fresh revision, and
/// gets no after-box line.
#[test]
fn a_busy_on_the_own_connection_is_asked_again_with_no_box() {
    let denied = from_error(sumi_abi::Error::AccessDenied);
    let applied = page(
        9,
        Row::Applied {
            id: [1; 16],
            commit: 9,
        },
    );
    let own = |r: Result<Page, Status>| {
        let mut approvals = 0;
        let got = ask_own_then_approved(
            || r,
            denied,
            || {
                approvals += 1;
                Ok(applied.clone())
            },
        );
        (got, approvals)
    };
    assert_eq!(own(Err(BUSY)), (Err(Failure::Unprepared(BUSY)), 0));
    assert_eq!(own(Err(denied)), (Ok(applied.clone()), 1));
    assert_eq!(own(Ok(applied.clone())), (Ok(applied.clone()), 0));
    for s in [NOT_FOUND, UNAVAILABLE, EXISTS] {
        assert_eq!(own(Err(s)), (Err(failed(s)), 0), "{s}");
    }
    // privd's answer is the caller's as it came.
    for f in [Failure::Unprepared(BUSY), failed(BUSY)] {
        assert_eq!(
            ask_own_then_approved(|| Err(denied), denied, || Err(f)),
            Err(f)
        );
    }
    // An owner's own save: refused `BUSY` twice on the own connection, then saved, each
    // ask bound to a fresh revision, with no box and nothing printed.
    let mut save = Request::new(Op::Save);
    save.nonce = 5;
    let mut replies = [Err(BUSY), Err(BUSY), Ok(applied.clone())].into_iter();
    let (mut pauses, mut revisions, mut sent) = (0, 6, Vec::new());
    let got = ask_ordinary(
        &mut save,
        true,
        || pauses += 1,
        || {
            revisions += 1;
            Ok(revisions)
        },
        |q| {
            sent.push(q.revision);
            let r = replies.next().unwrap();
            ask_own_then_approved(|| r, denied, || panic!("no box for an owner's own save"))
        },
    );
    assert_eq!(got, Ok(applied));
    assert_eq!((pauses, sent), (2, vec![7, 8, 9]));
    // Still refused after every retry: the line before any box, not the after-box one.
    let line = Failure::Unprepared(BUSY).ordinary_line(&save).unwrap();
    assert_eq!(
        line,
        "The pool kept changing or another request was waiting, so nothing was asked or changed. Try again."
    );
    assert_eq!(Failure::Unprepared(BUSY).after_approval(&save), None);
}

/// KuraFS 6G-R: the line `kura` prints for a request outside maintenance it gave up on: the
/// after-box line after a box, the line maintenance gives once the retries before any box ran
/// out on `BUSY` (reads too: privd's limits and a purge's barrier can last), and none for any
/// other status or for maintenance, which `maintain` explains itself.
#[test]
fn an_ordinary_request_given_up_says_why() {
    let before = "The pool kept changing or another request was waiting, so nothing was asked or changed. Try again.";
    let after =
        "The pool changed after the approval, so nothing was changed. Run the command again.";
    let mut purge = Request::new(Op::Purge);
    purge.volume = "/home/carol/old".into();
    let mut usage = Request::new(Op::Usage);
    usage.volume = "home/carol".into();
    for q in [&purge, &usage] {
        assert_eq!(
            Failure::Unprepared(BUSY).ordinary_line(q).as_deref(),
            Some(before),
            "{:?}",
            q.op
        );
        for s in [NOT_FOUND, UNAVAILABLE] {
            assert_eq!(Failure::Unprepared(s).ordinary_line(q), None);
            assert_eq!(failed(s).ordinary_line(q), None);
        }
    }
    assert_eq!(failed(BUSY).ordinary_line(&purge).as_deref(), Some(after));
    assert_eq!(failed(BUSY).ordinary_line(&usage), None);
    assert_eq!(
        Failure::Unprepared(BUSY).ordinary_line(&asked("scrub")),
        None
    );
}
