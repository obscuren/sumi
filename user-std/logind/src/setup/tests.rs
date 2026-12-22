use super::*;

const PW: &[u8] = b"sumi-setup-test";

/// The texts written, in order.
fn writes(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Write(s) => Some(s.as_str()),
            _ => None,
        })
        .collect()
}

/// The lines logged, in order.
fn logs(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Log(_, s) => Some(s.as_str()),
            _ => None,
        })
        .collect()
}

/// The wait an action list arms, if any.
fn wait_of(actions: &[Action]) -> Option<(u64, WaitKind)> {
    actions.iter().find_map(|a| match a {
        Action::Wait { id, kind, .. } => Some((*id, *kind)),
        _ => None,
    })
}

/// A dialogue of console 1 at the name question.
fn at_name() -> Setup {
    let mut s = Setup::new(1).with_password_idle(5);
    s.step(Input::Start);
    let a = s.step(Input::State(Some(SetupMode::Needed)));
    assert_eq!(writes(&a), [INTRO, NAME_PROMPT]);
    s
}

/// `at_name`, then `carol` and her full name: at the password, with its idle wait.
fn at_password() -> (Setup, u64) {
    let mut s = at_name();
    s.step(Input::Line(b"carol\n"));
    let a = s.step(Input::Line(b"Carol Example\n"));
    let (wait, kind) = wait_of(&a).unwrap();
    assert_eq!(kind, WaitKind::Idle);
    (s, wait)
}

/// `at_password`, then the password twice: at the confirmation.
fn at_confirm() -> (Setup, u64) {
    let (mut s, _) = at_password();
    s.step(Input::Line(PW));
    let a = s.step(Input::Line(PW));
    (s, wait_of(&a).unwrap().0)
}

/// `at_confirm`, then `yes`: creating, with the check number.
fn creating() -> (Setup, u64) {
    let (mut s, _) = at_confirm();
    let a = s.step(Input::Line(b"yes\n"));
    let check = a
        .iter()
        .find_map(|a| match a {
            Action::Create { check, .. } => Some(*check),
            _ => None,
        })
        .unwrap();
    (s, check)
}

/// The start marks the screen and asks the state; each state answered leads where it should.
#[test]
fn the_start_asks_the_state() {
    let mut s = Setup::new(2);
    assert!(!s.holds_input() && !s.wants_line());
    assert_eq!(
        s.step(Input::Start),
        [Action::Mark(Mark::Login), Action::NoUser, Action::Ask]
    );
    assert!(s.holds_input() && !s.wants_line());
    // Nothing typed is read while the state is asked.
    assert!(s.step(Input::Line(b"carol\n")).is_empty());
    assert_eq!(
        s.step(Input::State(Some(SetupMode::Established))),
        [Action::Login]
    );
    assert!(s.done() && !s.holds_input());
    // After the hand-over nothing changes it.
    assert!(s.step(Input::Start).is_empty());
    assert!(s.step(Input::State(Some(SetupMode::Needed))).is_empty());
    let mut s = Setup::new(2);
    s.step(Input::Start);
    let a = s.step(Input::State(Some(SetupMode::Needed)));
    assert_eq!(writes(&a), [INTRO, NAME_PROMPT]);
    assert!(s.wants_line());
}

/// `Creating` on another console, and no answer, print why once, wait and ask again.
#[test]
fn another_console_or_no_answer_waits_and_asks_again() {
    let mut s = Setup::new(1);
    s.step(Input::Start);
    let a = s.step(Input::State(Some(SetupMode::Creating)));
    assert_eq!(writes(&a), [OTHER_CREATING]);
    let (wait, kind) = wait_of(&a).unwrap();
    assert_eq!(kind, WaitKind::Retry);
    assert!(wait > WAIT_BASE);
    assert!(s.step(Input::Waited(wait - 1)).is_empty());
    assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
    // The same reason again is not printed again.
    let a = s.step(Input::State(Some(SetupMode::Creating)));
    assert!(writes(&a).is_empty());
    let wait = wait_of(&a).unwrap().0;
    assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
    let a = s.step(Input::State(None));
    assert_eq!(writes(&a), [WAITING]);
    let wait = wait_of(&a).unwrap().0;
    assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
    // Made meanwhile, by the console waited for: said so, and the login dialogue.
    assert_eq!(
        s.step(Input::State(Some(SetupMode::Established))),
        [Action::Write(OTHER_CREATED.into()), Action::Login]
    );
    // After a wait for no answer alone: an administrator exists now.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    let wait = wait_of(&s.step(Input::State(None))).unwrap().0;
    s.step(Input::Waited(wait));
    assert_eq!(
        s.step(Input::State(Some(SetupMode::Established))),
        [Action::Write(EXISTS_NOW.into()), Action::Login]
    );
    // `Needed` after a wait drops what was typed meanwhile before the first question.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    let wait = wait_of(&s.step(Input::State(None))).unwrap().0;
    s.step(Input::Waited(wait));
    let a = s.step(Input::State(Some(SetupMode::Needed)));
    assert_eq!(a.first(), Some(&Action::Flush));
    assert_eq!(writes(&a), [INTRO, NAME_PROMPT]);
}

/// Review of 6M-3b-2 (I1): a pause is never ended by a timer that fails (its kind is not one
/// `ends_if_timer_fails` ends), so an ask that fails at once cannot loop: the dialogue stays
/// in the pause, reading lines, and a line or Ctrl+C asks again, dropping what was typed.
#[test]
fn a_failed_timer_never_ends_a_pause() {
    let mut s = Setup::new(1);
    s.step(Input::Start);
    let a = s.step(Input::State(None));
    let wait = a.iter().find(|a| matches!(a, Action::Wait { .. })).unwrap();
    let Action::Wait { id, ns, kind } = wait else {
        unreachable!()
    };
    // The program would turn this into a `Waited` at once for a refusal's delay.
    let as_dialogue = crate::dialogue::Action::Wait {
        id: *id,
        ns: *ns,
        kind: *kind,
    };
    assert!(!crate::dialogue::ends_if_timer_fails(&as_dialogue));
    assert!(s.wants_line() && s.holds_input());
    // An ask that failed at once again: the same pause, nothing asked by itself.
    for _ in 0..3 {
        let a = s.step(Input::Line(b"\n"));
        assert_eq!(a, [Action::Flush, Action::Ask]);
        let a = s.step(Input::State(None));
        assert!(!a.contains(&Action::Ask));
        assert!(writes(&a).is_empty(), "the reason is printed once");
    }
    let a = s.step(Input::Interrupt);
    assert_eq!(a, [Action::Flush, Action::Ask]);
    // While asking, nothing typed asks again.
    assert!(s.step(Input::Line(b"\n")).is_empty());
}

/// Review of 6M-3b-2: a console asking a question or waiting when another console made the
/// administrator (`logind` feeds it `Established`) drops what was typed, turns echo back on,
/// says so and goes to the login dialogue; one creating is not touched.
#[test]
fn made_elsewhere_hands_the_console_on() {
    let established = || Input::State(Some(SetupMode::Established));
    let handed = |a: &[Action]| {
        assert_eq!(a.first(), Some(&Action::Flush));
        assert!(a.contains(&Action::Echo(true)));
        assert!(writes(a).contains(&OTHER_CREATED));
        assert_eq!(a.last(), Some(&Action::Login));
    };
    let mut s = at_name();
    handed(&s.step(established()));
    assert!(s.done());
    let mut s = at_name();
    s.step(Input::Line(b"carol\n"));
    handed(&s.step(established()));
    let (mut s, _) = at_password();
    handed(&s.step(established()));
    let (mut s, _) = at_password();
    s.step(Input::Line(PW));
    handed(&s.step(established()));
    let (mut s, _) = at_confirm();
    handed(&s.step(established()));
    // Waiting for another console's: said so.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    s.step(Input::State(Some(SetupMode::Creating)));
    assert_eq!(
        s.step(established()),
        [
            Action::Flush,
            Action::Write(OTHER_CREATED.into()),
            Action::Login
        ]
    );
    // Creating: its own answer decides.
    let (mut s, _) = creating();
    assert!(s.step(established()).is_empty());
    assert!(!s.done());
    // Not begun: nothing yet (its start asks).
    let mut s = Setup::new(1);
    assert!(s.step(established()).is_empty());
}

/// The questions in order, echo off for the passwords only, the confirmation naming the
/// administrator, and the request carrying exactly what was typed.
#[test]
fn the_questions_come_in_order() {
    let mut s = at_name();
    assert_eq!(
        writes(&s.step(Input::Line(b"carol\r\n"))),
        [FULL_NAME_PROMPT]
    );
    let a = s.step(Input::Line(b"Carol Example\n"));
    assert_eq!(a[0], Action::Echo(false));
    assert_eq!(writes(&a), [PASSWORD_PROMPT]);
    let a = s.step(Input::Line(PW));
    assert_eq!(writes(&a), ["\n", AGAIN_PROMPT]);
    assert!(!a.contains(&Action::Echo(true)));
    let a = s.step(Input::Line(PW));
    assert_eq!(a[1], Action::Echo(true));
    assert_eq!(
        writes(&a),
        [
            "\n",
            "Create administrator \"carol\" (Carol Example)? Type yes to create: "
        ]
    );
    let a = s.step(Input::Line(b"yes\n"));
    assert_eq!(writes(&a), [CREATING]);
    let Some(Action::Create {
        check,
        name,
        full_name,
        password,
    }) = a.last()
    else {
        panic!("{a:?}");
    };
    assert_eq!(*check, 1);
    assert_eq!(name.as_str(), "carol");
    assert_eq!(full_name.as_str(), "Carol Example");
    assert_eq!(password.0.as_slice(), PW);
    assert!(!s.wants_line() && s.holds_input());
    // An empty full name is taken, and the confirmation shows none.
    let mut s = at_name();
    s.step(Input::Line(b"carol\n"));
    s.step(Input::Line(b"\n"));
    s.step(Input::Line(PW));
    let a = s.step(Input::Line(PW));
    assert_eq!(
        writes(&a)[1],
        "Create administrator \"carol\"? Type yes to create: "
    );
}

/// Each refused answer says why and asks the same question again; nothing reaches
/// `accountd` and nothing is logged.
#[test]
fn refused_answers_ask_again() {
    let mut s = at_name();
    assert_eq!(writes(&s.step(Input::Line(b"\n"))), [NAME_PROMPT]);
    for bad in [
        &b"root\n"[..],
        b"admin\n",
        b"Carol\n",
        b"1carol\n",
        b"car ol\n",
        b"\xff\n",
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    ] {
        let a = s.step(Input::Line(bad));
        assert_eq!(writes(&a), [BAD_NAME, NAME_PROMPT], "{bad:?}");
        assert!(logs(&a).is_empty());
    }
    s.step(Input::Line(b"carol\n"));
    for bad in [&b"Carol: Example\n"[..], b"tab\there\n", b"\xff\n"] {
        let a = s.step(Input::Line(bad));
        assert_eq!(writes(&a), [BAD_FULL_NAME, FULL_NAME_PROMPT], "{bad:?}");
    }
    let long = vec![b'x'; 256];
    assert_eq!(
        writes(&s.step(Input::Line(&long))),
        [BAD_FULL_NAME, FULL_NAME_PROMPT]
    );
    s.step(Input::Line(b"Carol\n"));
    // A password `new_password_ok` refuses: empty, or past 256 bytes; echo stays off.
    for bad in [&b"\n"[..], &[b'p'; 257][..]] {
        let a = s.step(Input::Line(bad));
        assert_eq!(writes(&a), ["\n", BAD_PASSWORD, PASSWORD_PROMPT]);
        assert!(!a.contains(&Action::Echo(true)));
        assert_eq!(wait_of(&a).unwrap().1, WaitKind::Idle);
    }
    s.step(Input::Line(&[b'p'; 256]));
    // Two passwords that differ: the password again, echo still off.
    let a = s.step(Input::Line(b"other\n"));
    assert_eq!(writes(&a), ["\n", MISMATCH, PASSWORD_PROMPT]);
    assert!(!a.contains(&Action::Echo(true)));
    s.step(Input::Line(PW));
    let a = s.step(Input::Line(PW));
    assert!(writes(&a)[1].starts_with("Create administrator \"carol\" (Carol)?"));
}

/// The password and its confirmation must reach the setup request
/// byte-for-byte, including a full-width UTF-8 input. Never accept a
/// confirmation by truncating it to the length of the first answer.
#[test]
fn setup_keeps_both_password_boundaries_intact() {
    use sumi_proto::accounts::CreateFirstAdmin;

    let longest = "é".repeat(128);
    for value in ["x", longest.as_str()] {
        let (mut s, _) = at_password();
        let line = format!("{value}\r\n");
        assert_eq!(
            writes(&s.step(Input::Line(line.as_bytes()))),
            ["\n", AGAIN_PROMPT]
        );
        s.step(Input::Line(value.as_bytes()));
        let actions = s.step(Input::Line(b"yes\n"));
        let Some(Action::Create {
            name,
            full_name,
            password,
            ..
        }) = actions.last()
        else {
            panic!("missing creation request");
        };
        let request = CreateFirstAdmin {
            name,
            full_name,
            password: &password.0,
        };
        let mut bytes = Zeroizing::new([0; 1024]);
        let n = request.encode(&mut bytes[..]).unwrap();
        let decoded = CreateFirstAdmin::decode(&bytes[..n]).unwrap();
        assert!(decoded.password == value.as_bytes());
        assert!(!actions.contains(&Action::Login));
    }

    let (mut s, _) = at_password();
    s.step(Input::Line(longest.as_bytes()));
    let over = format!("{longest}x\n");
    let retry = s.step(Input::Line(over.as_bytes()));
    assert_eq!(writes(&retry), ["\n", MISMATCH, PASSWORD_PROMPT]);
    assert!(!retry.contains(&Action::Echo(true)));
}

/// Only `yes` creates; anything else starts again at the name.
#[test]
fn only_yes_creates() {
    for answer in [&b"no\n"[..], b"y\n", b"YES\n", b"yes please\n", b"\n"] {
        let (mut s, _) = at_confirm();
        let a = s.step(Input::Line(answer));
        assert_eq!(writes(&a), [NOT_CREATED, INTRO, NAME_PROMPT], "{answer:?}");
        assert!(!a.iter().any(|a| matches!(a, Action::Create { .. })));
        assert!(s.wants_line());
    }
}

/// Each answer to the request: made, made elsewhere, busy, refused, failed.
#[test]
fn the_answer_decides_what_follows() {
    let (mut s, check) = creating();
    // An old check's answer, or a line, changes nothing.
    assert!(
        s.step(Input::Answered {
            check: check + 1,
            outcome: Outcome::Created
        })
        .is_empty()
    );
    assert!(s.step(Input::Line(b"x\n")).is_empty());
    assert!(s.step(Input::Interrupt).is_empty());
    let a = s.step(Input::Answered {
        check,
        outcome: Outcome::Created,
    });
    assert_eq!(
        writes(&a),
        ["Administrator carol created. Log in with it now.\n"]
    );
    assert_eq!(logs(&a), ["first administrator created on console 1"]);
    assert_eq!(a.last(), Some(&Action::Login));
    assert!(s.done());

    let (mut s, check) = creating();
    let a = s.step(Input::Answered {
        check,
        outcome: Outcome::Exists,
    });
    assert_eq!(writes(&a), [OTHER_CREATED]);
    assert_eq!(a.last(), Some(&Action::Login));

    let (mut s, check) = creating();
    let a = s.step(Input::Answered {
        check,
        outcome: Outcome::Busy,
    });
    assert_eq!(writes(&a), [OTHER_CREATING]);
    let wait = wait_of(&a).unwrap().0;
    assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
    // Then made there: said so (note §3).
    assert_eq!(
        s.step(Input::State(Some(SetupMode::Established))),
        [Action::Write(OTHER_CREATED.into()), Action::Login]
    );

    let (mut s, check) = creating();
    let a = s.step(Input::Answered {
        check,
        outcome: Outcome::Refused,
    });
    assert_eq!(writes(&a), [NOT_CREATED_REFUSED, INTRO, NAME_PROMPT]);
    assert!(s.wants_line());

    let (mut s, check) = creating();
    let a = s.step(Input::Answered {
        check,
        outcome: Outcome::Failed("IO".into()),
    });
    assert_eq!(writes(&a), [NOT_CREATED_FAILED]);
    assert_eq!(logs(&a), ["cannot create the first administrator on 1: IO"]);
    let wait = wait_of(&a).unwrap().0;
    assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
    // Saved after all (`accountd` restarted): the login dialogue; not saved: from the start.
    assert_eq!(
        s.step(Input::State(Some(SetupMode::Established))),
        [Action::Write(EXISTS_NOW.into()), Action::Login]
    );
    let (mut s, check) = creating();
    let wait = wait_of(&s.step(Input::Answered {
        check,
        outcome: Outcome::Failed("closed".into()),
    }))
    .unwrap()
    .0;
    s.step(Input::Waited(wait));
    let a = s.step(Input::State(Some(SetupMode::Needed)));
    assert_eq!(writes(&a), [INTRO, NAME_PROMPT]);
    assert_eq!(a.first(), Some(&Action::Flush));
    // A second creation from the same console is a new check.
    s.step(Input::Line(b"dave\n"));
    s.step(Input::Line(b"\n"));
    s.step(Input::Line(PW));
    s.step(Input::Line(PW));
    let a = s.step(Input::Line(b"yes\n"));
    assert!(
        a.iter()
            .any(|a| matches!(a, Action::Create { check: 2, .. }))
    );
}

/// Ctrl+C at any question starts again from a cleared screen, echo back on after a password
/// prompt; while asking or creating it changes nothing, while waiting it asks again.
#[test]
fn ctrl_c_starts_again() {
    let mut s = at_name();
    assert_eq!(
        writes(&s.step(Input::Interrupt)),
        [CLEAR, INTRO, NAME_PROMPT]
    );
    s.step(Input::Line(b"carol\n"));
    let a = s.step(Input::Interrupt);
    assert_eq!(writes(&a), [CLEAR, INTRO, NAME_PROMPT]);
    assert!(!a.contains(&Action::Echo(true)));
    let (mut s, _) = at_password();
    let a = s.step(Input::Interrupt);
    assert_eq!(a[0], Action::Echo(true));
    assert_eq!(writes(&a), [CLEAR, INTRO, NAME_PROMPT]);
    let (mut s, _) = at_password();
    s.step(Input::Line(PW));
    let a = s.step(Input::Interrupt);
    assert_eq!(a[0], Action::Echo(true));
    let (mut s, _) = at_confirm();
    assert_eq!(
        writes(&s.step(Input::Interrupt)),
        [CLEAR, INTRO, NAME_PROMPT]
    );
    // Asking: nothing; waiting: asks again now.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    assert!(s.step(Input::Interrupt).is_empty());
    s.step(Input::State(None));
    assert_eq!(s.step(Input::Interrupt), [Action::Flush, Action::Ask]);
}

/// Idle with the password held (at the password, again, or the confirmation): dropped, echo
/// on, cleared, logged without a name, from the start. A stale wait changes nothing.
#[test]
fn idle_drops_the_password() {
    let (mut s, wait) = at_password();
    assert!(s.step(Input::Waited(wait + 1)).is_empty());
    let a = s.step(Input::Waited(wait));
    assert_eq!(a[0], Action::Flush);
    assert_eq!(logs(&a), ["first administrator setup idle on 1"]);
    assert!(a.contains(&Action::Echo(true)));
    assert_eq!(writes(&a), [CLEAR, INTRO, NAME_PROMPT]);
    assert!(s.wants_line());
    let (mut s, _) = at_password();
    let a = s.step(Input::Line(PW));
    let wait = wait_of(&a).unwrap().0;
    assert_eq!(
        writes(&s.step(Input::Waited(wait))),
        [CLEAR, INTRO, NAME_PROMPT]
    );
    let (mut s, wait) = at_confirm();
    assert_eq!(
        writes(&s.step(Input::Waited(wait))),
        [CLEAR, INTRO, NAME_PROMPT]
    );
    // A line just before the wait wins; the old wait is then stale.
    let (mut s, wait) = at_password();
    s.step(Input::Line(PW));
    assert!(s.step(Input::Waited(wait)).is_empty());
    // The idle wait is the console's.
    let (_, idle) = {
        let mut s = Setup::new(1).with_password_idle(9);
        s.step(Input::Start);
        s.step(Input::State(Some(SetupMode::Needed)));
        s.step(Input::Line(b"carol\n"));
        let a = s.step(Input::Line(b"\n"));
        let ns = a
            .iter()
            .find_map(|a| match a {
                Action::Wait { ns, .. } => Some(*ns),
                _ => None,
            })
            .unwrap();
        (s, ns)
    };
    assert_eq!(idle, 9);
    let mut s = Setup::new(1);
    s.step(Input::Start);
    s.step(Input::State(Some(SetupMode::Needed)));
    s.step(Input::Line(b"carol\n"));
    let a = s.step(Input::Line(b"\n"));
    assert!(a.contains(&Action::Wait {
        id: WAIT_BASE + 1,
        ns: PASSWORD_IDLE_NS,
        kind: WaitKind::Idle
    }));
}

/// Nothing typed is ever logged, whatever path the dialogue takes, and the password is never
/// shown by `Debug`.
#[test]
fn nothing_typed_is_logged() {
    let secret = "sumi-setup-test";
    let mut all = Vec::new();
    let (mut s, check) = creating();
    all.extend(s.step(Input::Answered {
        check,
        outcome: Outcome::Failed("IO".into()),
    }));
    let (mut s, wait) = at_confirm();
    all.extend(s.step(Input::Waited(wait)));
    let (mut s, check) = creating();
    all.extend(s.step(Input::Answered {
        check,
        outcome: Outcome::Created,
    }));
    for line in logs(&all) {
        assert!(!line.contains("carol") && !line.contains("Carol"), "{line}");
        assert!(!line.contains(secret), "{line}");
    }
    let (mut s, _) = at_confirm();
    let a = s.step(Input::Line(b"yes\n"));
    let shown = format!("{a:?} {s:?}");
    assert!(!shown.contains(secret), "{shown}");
}

/// Review of 6M-3b-2 round 2 (surviving mutants R7, B7, O3): which line `Established` prints
/// after a wait depends on what was waited for, however the wait ended.
#[test]
fn established_after_a_wait_says_what_was_waited_for() {
    let established = || Input::State(Some(SetupMode::Established));
    // R7: a pause ended by a typed line, then `Established`: an administrator exists now.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    s.step(Input::State(None));
    assert_eq!(s.step(Input::Line(b"\n")), [Action::Flush, Action::Ask]);
    assert_eq!(
        s.step(established()),
        [Action::Write(EXISTS_NOW.into()), Action::Login]
    );
    // B7: told while in a pause for no answer, or after a failed creation: the same.
    let mut s = Setup::new(1);
    s.step(Input::Start);
    s.step(Input::State(None));
    assert_eq!(
        s.step(established()),
        [
            Action::Flush,
            Action::Write(EXISTS_NOW.into()),
            Action::Login
        ]
    );
    let (mut s, check) = creating();
    s.step(Input::Answered {
        check,
        outcome: Outcome::Failed("IO".into()),
    });
    assert_eq!(
        s.step(established()),
        [
            Action::Flush,
            Action::Write(EXISTS_NOW.into()),
            Action::Login
        ]
    );
    // O3: a wait for another console's, then the questions again (its creation failed), then
    // this console's own creation failing: no longer "another console".
    let mut s = Setup::new(1);
    s.step(Input::Start);
    let wait = wait_of(&s.step(Input::State(Some(SetupMode::Creating))))
        .unwrap()
        .0;
    s.step(Input::Waited(wait));
    s.step(Input::State(Some(SetupMode::Needed)));
    s.step(Input::Line(b"carol\n"));
    s.step(Input::Line(b"\n"));
    s.step(Input::Line(PW));
    s.step(Input::Line(PW));
    let a = s.step(Input::Line(b"yes\n"));
    let check = a
        .iter()
        .find_map(|a| match a {
            Action::Create { check, .. } => Some(*check),
            _ => None,
        })
        .unwrap();
    let wait = wait_of(&s.step(Input::Answered {
        check,
        outcome: Outcome::Failed("IO".into()),
    }))
    .unwrap()
    .0;
    s.step(Input::Waited(wait));
    assert_eq!(
        s.step(established()),
        [Action::Write(EXISTS_NOW.into()), Action::Login]
    );
}

/// The normal image's line the first-boot boots wait for: logged when the first question is
/// asked, naming only the console.
#[test]
fn the_first_question_is_logged() {
    let mut s = Setup::new(3);
    s.step(Input::Start);
    let a = s.step(Input::State(Some(SetupMode::Needed)));
    assert_eq!(logs(&a), ["first administrator asked for on console 3"]);
    // `Established` logs nothing.
    let mut s = Setup::new(3);
    s.step(Input::Start);
    assert!(logs(&s.step(Input::State(Some(SetupMode::Established)))).is_empty());
}

/// A retry must discard stale input before the boot can observe the name prompt.
#[test]
fn the_first_question_after_a_pause_is_logged_after_the_flush() {
    for reason in [None, Some(SetupMode::Creating)] {
        let mut s = Setup::new(1);
        s.step(Input::Start);
        let paused = s.step(Input::State(reason));
        assert!(logs(&paused).is_empty());
        let (wait, _) = wait_of(&paused).unwrap();
        assert_eq!(s.step(Input::Waited(wait)), [Action::Ask]);
        assert_eq!(
            s.step(Input::State(Some(SetupMode::Needed))),
            [
                Action::Flush,
                Action::Log(
                    Level::Info,
                    "first administrator asked for on console 1".into()
                ),
                write(INTRO),
                write(NAME_PROMPT),
            ]
        );
        assert!(s.wants_line());
    }
}
