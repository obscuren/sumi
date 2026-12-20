use super::*;
use sumi_proto::{UNAVAILABLE, from_error};

pub(super) fn page(revision: u64, row: Row) -> Page {
    Page {
        revision,
        row,
        next: 0,
    }
}

/// The texts the server sends (`begin_check`, `poll_check`): the start and a turn carry the
/// token, the result does not.
pub(super) fn report(poll: u64) -> Page {
    page(
        17,
        Row::Report {
            poll,
            text: match poll {
                0 => "Check of commit 17 clean. Verified 3 blocks.",
                99 => "Check requested. Coverage incomplete.",
                _ => "Checking. Coverage incomplete.",
            }
            .into(),
        },
    )
}

/// A later turn of the check started with token 99.
pub(super) fn turn() -> Page {
    page(
        17,
        Row::Report {
            poll: 99,
            text: "Checking. Coverage incomplete.".into(),
        },
    )
}

pub(super) fn failed(s: Status) -> Failure {
    Failure::Failed(s)
}

pub(super) fn never() {
    panic!("nothing to wait for");
}

#[test]
fn a_check_takes_one_approval_then_polls_with_its_token() {
    let denied = failed(from_error(sumi_abi::Error::AccessDenied));
    for end in [Ok(report(0)), Err(denied), Err(failed(UNAVAILABLE))] {
        let mut replies = [Ok(report(99)), Ok(turn()), end.clone()].into_iter();
        let mut calls = Vec::new();
        let result = run(
            Request::new(Op::Check),
            || panic!("a check changes nothing"),
            never,
            |route, q| {
                assert_eq!(q.op, Op::Check);
                assert_eq!((q.revision, q.nonce), (0, 0));
                calls.push((route, q.value));
                replies.next().unwrap()
            },
        );
        assert_eq!(result, end.map(|p| p.row));
        assert_eq!(
            calls,
            [(Route::Approval, 0), (Route::Poll, 99), (Route::Poll, 99)],
            "a failed poll is never approved again"
        );
    }
    // A different token mid-check is a broken reply.
    let mut replies = [report(1), report(2)].into_iter();
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |_, _| Ok(replies.next().unwrap()),
    );
    assert_eq!(result, Err(failed(BAD_MESSAGE)));
}

/// The server keeps a check whose first turn the scrub pin or an uncommitted pool turned
/// away (`BUSY`); once a poll was answered, a `BUSY` means the check was dropped.
#[test]
fn a_check_waits_out_a_busy_first_turn_only() {
    let busy = Err(failed(BUSY));
    let mut replies = [
        Ok(report(99)),
        busy.clone(),
        busy.clone(),
        Ok(turn()),
        Ok(report(0)),
    ]
    .into_iter();
    let mut polls = 0;
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |route, _| {
            polls += usize::from(route == Route::Poll);
            replies.next().unwrap()
        },
    );
    assert_eq!(result, Ok(report(0).row));
    assert_eq!(polls, 4);
    let mut replies = [Ok(report(99)), Ok(turn()), busy.clone()].into_iter();
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |_, _| replies.next().unwrap(),
    );
    assert_eq!(result, busy.map(|p: Page| p.row));
    // The first turn is waited out a bounded number of times.
    let mut calls = 0;
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |route, _| {
            calls += 1;
            if route == Route::Approval {
                Ok(report(99))
            } else {
                Err(failed(BUSY))
            }
        },
    );
    assert_eq!(result, Err(Failure::NotStarted(BUSY)));
    assert_eq!(calls, 1 + MAX_WAITS + 1);
    // A check whose start was turned away after its box never ran.
    let mut calls = 0;
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |_, _| {
            calls += 1;
            Err(failed(BUSY))
        },
    );
    assert_eq!((result, calls), (Err(Failure::NotStarted(BUSY)), 1));
}

#[test]
fn polls_are_bounded() {
    let mut calls = 0;
    let result = run(
        Request::new(Op::Check),
        || unreachable!(),
        never,
        |_, _| {
            calls += 1;
            Ok(report(5))
        },
    );
    assert_eq!(result, Err(failed(BUSY)));
    assert_eq!(calls, MAX_POLLS + 1, "one approval and the bounded polls");
}

#[test]
fn reads_never_start_work() {
    for q in [
        Request::new(Op::PoolStatus),
        parse("protect", &["home/me".into()]).unwrap(),
    ] {
        for reply in [report(0), report(3), page(17, Row::End)] {
            let mut count = 0;
            let result = run(
                q.clone(),
                || panic!("a read changes nothing"),
                never,
                |route, sent| {
                    count += 1;
                    assert_eq!(route, Route::Approval);
                    assert_eq!(sent, &q);
                    Ok(reply.clone())
                },
            );
            assert_eq!(count, 1);
            let expected = if reply == report(0) {
                Ok(reply.row)
            } else {
                Err(failed(BAD_MESSAGE))
            };
            assert_eq!(result, expected);
        }
    }
}

#[test]
fn a_change_binds_the_public_revision_and_never_retries_after_a_box() {
    let q = parse("protect", &["home/me".into(), "start".into()]).unwrap();
    let applied = page(
        18,
        Row::Applied {
            id: [3; 16],
            commit: 18,
        },
    );
    for reply in [
        Ok(applied.clone()),
        Err(failed(BUSY)),
        Err(Failure::Unprepared(UNAVAILABLE)),
        Err(failed(UNAVAILABLE)),
        Ok(report(0)),
    ] {
        let mut calls = Vec::new();
        let got = run(
            q.clone(),
            || Ok(88),
            never,
            |route, r| {
                calls.push((route, r.clone()));
                if route == Route::Revision {
                    Ok(page(17, Row::End))
                } else {
                    reply.clone()
                }
            },
        );
        let expected = if reply == Ok(report(0)) {
            Err(failed(BAD_MESSAGE))
        } else {
            reply.map(|p| p.row)
        };
        assert_eq!(got, expected);
        let bound = Request {
            revision: 17,
            nonce: 88,
            ..q.clone()
        };
        assert_eq!(
            calls,
            [
                (Route::Revision, Request::new(Op::PoolStatus)),
                (Route::Approval, bound)
            ]
        );
    }
    // A change never ends in a report, even one dated after the binding.
    let late = page(
        18,
        Row::Report {
            poll: 0,
            text: "done".into(),
        },
    );
    let mut replies = [page(17, Row::End), late].into_iter();
    assert_eq!(
        run(
            q.clone(),
            || Ok(1),
            never,
            |_, _| Ok(replies.next().unwrap())
        ),
        Err(failed(BAD_MESSAGE))
    );
    // The revision answer must be the bare revision, never a report.
    assert_eq!(
        run(q, || Ok(1), never, |_, _| Ok(report(0))),
        Err(failed(BAD_MESSAGE))
    );
}

/// The server refuses to prepare against a moved revision or an uncommitted pool. Before any
/// box, the command binds the new revision and asks again, with one nonce, a bounded number
/// of times.
#[test]
fn a_change_the_server_would_not_prepare_binds_the_new_revision_and_asks_again() {
    let q = parse("scrub", &["pause".into()]).unwrap();
    let mut revision = 16;
    let mut asked = Vec::new();
    let mut pauses = 0;
    let got = run(
        q.clone(),
        || Ok(5),
        || pauses += 1,
        |route, r| match route {
            Route::Revision => {
                revision += 1;
                Ok(page(revision, Row::End))
            }
            Route::Approval => {
                asked.push((r.revision, r.nonce));
                if r.revision < 19 {
                    Err(Failure::Unprepared(BUSY))
                } else {
                    Ok(page(
                        20,
                        Row::Applied {
                            id: [1; 16],
                            commit: 20,
                        },
                    ))
                }
            }
            Route::Poll => unreachable!(),
        },
    );
    assert!(matches!(got, Ok(Row::Applied { commit: 20, .. })));
    assert_eq!(asked, [(17, 5), (18, 5), (19, 5)]);
    assert_eq!(pauses, 2);
    // A read is asked again too, and the asking is bounded.
    let mut calls = 0;
    let got = run(
        Request::new(Op::Check),
        || unreachable!(),
        || {},
        |_, _| {
            calls += 1;
            Err(Failure::Unprepared(BUSY))
        },
    );
    assert_eq!(got, Err(Failure::Unprepared(BUSY)));
    assert_eq!(calls, MAX_PREPARES + 1);
}
