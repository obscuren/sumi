//! Host tests of the jobs and their input (invariants D9, D10).

use sumi_term::discipline::SessionEvent;
use sumi_term::modes::Modes;
use sumi_term::screen::Terminal;

use super::*;

/// The bytes `job` got through `target`, in `outs`.
fn got(outs: &[Out], job: u32, target: Target) -> Vec<u8> {
    outs.iter()
        .filter_map(|o| match o {
            Out::Input {
                job: j,
                target: t,
                bytes,
            } if *j == job && *t == target => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Every input in `outs`, to anyone.
fn inputs(outs: &[Out]) -> usize {
    outs.iter()
        .filter(|o| matches!(o, Out::Input { .. }))
        .count()
}

/// Types `text` (one key per character) and returns everything that came out.
fn type_text(jobs: &mut Jobs, text: &str) -> Vec<Out> {
    let mut outs = Vec::new();
    for c in text.chars() {
        let mut b = [0u8; 4];
        outs.extend(jobs.key(c.encode_utf8(&mut b).as_bytes()));
    }
    outs
}

#[test]
fn jobs_are_numbered_from_one_and_capped() {
    let mut jobs = Jobs::new();
    let ids: Vec<u32> = (0..MAX_JOBS).map(|_| jobs.open().unwrap()).collect();
    assert_eq!(ids[0], 1);
    assert!(!ids.contains(&0));
    assert_eq!(jobs.open(), Err(Refused::Full));
    // A job that ended makes room; numbers are not reused at once.
    assert!(jobs.ended(3).is_empty());
    let next = jobs.open().unwrap();
    assert!(!ids.contains(&next) && next != 0, "{next}");
    assert_eq!(jobs.ids().len(), MAX_JOBS);
    assert_eq!(jobs.set_front(999), Err(Refused::NoSuchJob));
    assert_eq!(jobs.job_modes(1), Some(Modes::COOKED));
}

/// Invariant D9: keys reach only the job in front; with an `OpenInput` stream open, there and
/// not its stdin.
#[test]
fn input_goes_only_to_the_foreground() {
    let mut jobs = Jobs::new();
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(a).unwrap();
    let outs = type_text(&mut jobs, "ls\r");
    assert_eq!(got(&outs, a, Target::Stdin), b"ls\n");
    assert_eq!(got(&outs, b, Target::Stdin), b"");
    assert_eq!(got(&outs, b, Target::OpenInput), b"");
    // Echoed: the typed text and the line's end.
    let echo: Vec<u8> = outs
        .iter()
        .filter_map(|o| match o {
            Out::Echo(e) => Some(e.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(echo, b"ls\r\n");

    // B in front, raw, with an `OpenInput` stream: keys go there, not to its stdin, and never
    // to A.
    jobs.set_front(b).unwrap();
    jobs.set_modes(b, Modes::RAW).unwrap();
    jobs.open_input(b).unwrap();
    let outs = type_text(&mut jobs, "q");
    assert_eq!(got(&outs, b, Target::OpenInput), b"q");
    assert_eq!(got(&outs, b, Target::Stdin), b"");
    assert_eq!(got(&outs, a, Target::Stdin), b"");
    // The stream closed: its stdin again.
    jobs.input_closed(b);
    let outs = type_text(&mut jobs, "r");
    assert_eq!(got(&outs, b, Target::Stdin), b"r");
    // The terminal's replies go the same way, past the discipline.
    let outs = jobs.replies(b"\x1b[3;5R");
    assert_eq!(got(&outs, b, Target::Stdin), b"\x1b[3;5R");
    assert_eq!(inputs(&outs), 1);
}

/// A background job that reads just waits: nothing is written to it, and its own input waits
/// until it is in front (D9).
#[test]
fn background_reader_waits() {
    let mut jobs = Jobs::new();
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(a).unwrap();
    for c in ["x", "\r", "\x03", "\x04"] {
        let outs = jobs.key(c.as_bytes());
        assert!(
            got(&outs, b, Target::Stdin).is_empty(),
            "{c:?} reached the background job"
        );
        assert!(
            !outs.contains(&Out::CloseStdin { job: b }),
            "{c:?} closed the background job's stdin"
        );
    }
    // A background job's replies are dropped too (they go to the front job only).
    jobs.set_front(0).unwrap();
    assert!(jobs.replies(b"\x1b[?6c").is_empty());
    // Once in front it reads what is typed from then on.
    jobs.set_front(b).unwrap();
    let outs = type_text(&mut jobs, "y\r");
    assert_eq!(got(&outs, b, Target::Stdin), b"y\n");
    assert!(got(&outs, a, Target::Stdin).is_empty());
}

/// Plan 7e ruling L13: a line half typed in canonical mode goes to the job's input when the
/// job turns raw (as Linux does when `ICANON` is cleared), not dropped: keys typed before a
/// shell's editor starts reach the editor. The other way, and a switch that keeps the mode,
/// hands nothing on.
#[test]
fn raw_switch_keeps_typed_line() {
    let mut jobs = Jobs::new();
    let job = jobs.open().unwrap();
    jobs.set_front(job).unwrap();
    let outs = type_text(&mut jobs, "echo hi");
    assert!(got(&outs, job, Target::Stdin).is_empty(), "cooked: not yet");
    let outs = jobs.set_modes(job, Modes::RAW).unwrap();
    assert_eq!(got(&outs, job, Target::Stdin), b"echo hi");
    assert_eq!(inputs(&outs), 1);
    // Raw: each key goes on as it comes, after the line.
    let outs = type_text(&mut jobs, "!");
    assert_eq!(got(&outs, job, Target::Stdin), b"!");
    // Raw to cooked, and cooked to cooked: nothing to hand on.
    assert_eq!(jobs.set_modes(job, Modes::COOKED), Ok(Vec::new()));
    let outs = type_text(&mut jobs, "ab");
    assert!(got(&outs, job, Target::Stdin).is_empty());
    let echo_off = Modes {
        echo: false,
        ..Modes::COOKED
    };
    assert_eq!(jobs.set_modes(job, echo_off), Ok(Vec::new()));
    // The line is still there, and goes with the next switch to raw: to the job's
    // `OpenInput` stream once it has one.
    jobs.open_input(job).unwrap();
    let outs = jobs.set_modes(job, Modes::RAW).unwrap();
    assert_eq!(got(&outs, job, Target::OpenInput), b"ab");
    assert!(got(&outs, job, Target::Stdin).is_empty());
    // A refused switch keeps the line for the job in front.
    let other = jobs.open().unwrap();
    jobs.set_modes(job, Modes::COOKED).unwrap();
    type_text(&mut jobs, "z");
    assert_eq!(jobs.set_modes(other, Modes::RAW), Err(Refused::NotInFront));
    let outs = jobs.set_modes(job, Modes::RAW).unwrap();
    assert_eq!(got(&outs, job, Target::OpenInput), b"z");
}

/// Plan 7e Task 3: a line half typed while one job is in front stays when the front moves
/// (one terminal, one line being typed, as Unix's one input queue): the shell puts a
/// command's job in front a moment after the user pressed Return, and the keys typed in that
/// moment reach the command. A cooked job in front goes on editing the line; a raw one gets it
/// as input (as on a switch to raw, L13); with nothing in front it waits there.
#[test]
fn front_change_keeps_typed_line() {
    let mut jobs = Jobs::new();
    let (shell, command) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(shell).unwrap();
    type_text(&mut jobs, "hel");
    let outs = jobs.set_front(command).unwrap();
    assert_eq!(inputs(&outs), 0, "cooked: still being typed");
    let outs = type_text(&mut jobs, "lo\r");
    assert_eq!(got(&outs, command, Target::Stdin), b"hello\n");
    assert!(got(&outs, shell, Target::Stdin).is_empty());

    // Nothing in front: the line waits, then goes on in the next job.
    type_text(&mut jobs, "ab");
    jobs.set_front(0).unwrap();
    type_text(&mut jobs, "c");
    jobs.set_front(shell).unwrap();
    let outs = type_text(&mut jobs, "\r");
    assert_eq!(got(&outs, shell, Target::Stdin), b"abc\n");

    // A raw job put in front gets the line typed so far at once.
    jobs.set_front(command).unwrap();
    jobs.set_modes(command, Modes::RAW).unwrap();
    jobs.set_front(shell).unwrap();
    type_text(&mut jobs, "xy");
    let outs = jobs.set_front(command).unwrap();
    assert_eq!(got(&outs, command, Target::Stdin), b"xy");
    let outs = type_text(&mut jobs, "z");
    assert_eq!(got(&outs, command, Target::Stdin), b"z");
}

/// Plan 7e Task 3c (the fude boot's step after the deep substitution): a line half typed
/// while a command's job is in front stays when that job ends (as Unix's tty keeps its input
/// queue when a program exits): the shell closes the command line's console job a moment
/// after its last output, and the keys typed for the next line in that moment reach the
/// shell's editor, not nothing. The terminal is still restored (D10). A line typed unseen
/// (echo off: a password, say) goes with the job that asked for it.
#[test]
fn front_job_end_keeps_typed_line() {
    let mut jobs = Jobs::new();
    let (shell, command) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(command).unwrap();
    // The first key of the next command line, typed while the last one's job is in front.
    let outs = type_text(&mut jobs, "e");
    assert_eq!(outs, vec![Out::Echo(b"e".to_vec())]);
    assert_eq!(jobs.ended(command), vec![Out::Restore { job: command }]);
    assert_eq!(jobs.front(), None);
    assert_eq!(jobs.modes(), Modes::COOKED);
    // The shell's own job comes in front (cooked), and its editor turns raw: it gets the key,
    // then the rest of the line as it is typed.
    assert_eq!(inputs(&jobs.set_front(shell).unwrap()), 0);
    let outs = jobs.set_modes(shell, Modes::RAW).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"e");
    let outs = type_text(&mut jobs, "cho\r");
    assert_eq!(got(&outs, shell, Target::Stdin), b"cho\r");

    // A line typed with echo off is dropped with the job it was typed for.
    jobs.set_modes(shell, Modes::COOKED).unwrap();
    let asking = jobs.open().unwrap();
    jobs.set_front(asking).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(asking, unseen).unwrap();
    assert!(
        type_text(&mut jobs, "secr")
            .iter()
            .all(|o| !matches!(o, Out::Echo(_)))
    );
    assert_eq!(jobs.ended(asking), vec![Out::Restore { job: asking }]);
    jobs.set_front(shell).unwrap();
    assert_eq!(inputs(&jobs.set_modes(shell, Modes::RAW).unwrap()), 0);
}

/// Ruling T3c-I1: a line in which any key was typed with echo off is dropped when its job
/// ends, even if the job turned echo back on first (as `passwd` does on its way out): the next
/// job in front never gets it. Since the final review the unseen part goes when echo comes back
/// on (`unseen_line_dropped_when_echo_comes_back_on`): only what is typed seen after it is
/// handed on, as any seen line is.
#[test]
fn unseen_line_dropped_when_job_ends_with_echo_restored() {
    let mut jobs = Jobs::new();
    let (shell, asking) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(asking).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(asking, unseen).unwrap();
    type_text(&mut jobs, "secr");
    jobs.set_modes(asking, Modes::COOKED).unwrap();
    assert_eq!(type_text(&mut jobs, "e"), vec![Out::Echo(b"e".to_vec())]);
    assert_eq!(jobs.ended(asking), vec![Out::Restore { job: asking }]);
    jobs.set_front(shell).unwrap();
    assert_eq!(
        got(
            &jobs.set_modes(shell, Modes::RAW).unwrap(),
            shell,
            Target::Stdin
        ),
        b"e"
    );
    // A job that ends with echo still off: its unseen line is dropped.
    let asking = jobs.open().unwrap();
    jobs.set_front(asking).unwrap();
    jobs.set_modes(asking, unseen).unwrap();
    type_text(&mut jobs, "secr");
    jobs.ended(asking);
    jobs.set_front(shell).unwrap();
    assert_eq!(inputs(&jobs.set_modes(shell, Modes::COOKED).unwrap()), 0);
    assert_eq!(inputs(&jobs.set_modes(shell, Modes::RAW).unwrap()), 0);
    // The next line is the shell's as it is typed.
    let outs = type_text(&mut jobs, "ls\r");
    assert_eq!(got(&outs, shell, Target::Stdin), b"ls\r");
}

/// Final review (Task 3c re-review O1): a line typed unseen is dropped when its job turns echo
/// back on, the boundary a program sets itself: in `passwd; cat` one console job runs both, and
/// what was half typed at the password prompt never reaches `cat`. A line typed with echo on
/// stays across echo going off and on again.
#[test]
fn unseen_line_dropped_when_echo_comes_back_on() {
    let mut jobs = Jobs::new();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(run, unseen).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(inputs(&jobs.set_modes(run, Modes::COOKED).unwrap()), 0);
    let outs = type_text(&mut jobs, "ok\r");
    assert_eq!(got(&outs, run, Target::Stdin), b"ok\n");
    // Seen, then echo off and on with nothing typed meanwhile: kept.
    type_text(&mut jobs, "ab");
    jobs.set_modes(run, unseen).unwrap();
    jobs.set_modes(run, Modes::COOKED).unwrap();
    let outs = type_text(&mut jobs, "c\r");
    assert_eq!(got(&outs, run, Target::Stdin), b"abc\n");
}

/// Ruling T3c-I1: when the front moves away from a live job that has echo off, the line typed
/// unseen is dropped, not handed to the new front job.
#[test]
fn unseen_line_dropped_when_front_moves() {
    let mut jobs = Jobs::new();
    let (shell, asking) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(asking).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(asking, unseen).unwrap();
    type_text(&mut jobs, "secr");
    // To a cooked job (whose editor turns raw later) and to a raw one alike.
    assert_eq!(inputs(&jobs.set_front(shell).unwrap()), 0);
    assert_eq!(inputs(&jobs.set_modes(shell, Modes::RAW).unwrap()), 0);
    jobs.set_front(asking).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(inputs(&jobs.set_front(shell).unwrap()), 0);
    // A line erased to nothing and typed again with echo on is seen, and handed on.
    jobs.set_front(asking).unwrap();
    type_text(&mut jobs, "x\u{15}");
    jobs.set_modes(asking, Modes::COOKED).unwrap();
    type_text(&mut jobs, "ok");
    let outs = jobs.set_front(shell).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"ok");
}

/// Mode changes and `OpenInput` from a job not in front are refused (spec §12.2); reading
/// the modes is not.
#[test]
fn mode_change_refused_from_background() {
    let mut jobs = Jobs::new();
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    assert_eq!(jobs.set_modes(a, Modes::RAW), Err(Refused::NotInFront));
    jobs.set_front(a).unwrap();
    assert_eq!(jobs.set_modes(b, Modes::RAW), Err(Refused::NotInFront));
    assert_eq!(jobs.open_input(b), Err(Refused::NotInFront));
    assert_eq!(jobs.job_modes(b), Some(Modes::COOKED));
    assert_eq!(jobs.set_modes(a, Modes::RAW), Ok(Vec::new()));
    assert_eq!(jobs.modes(), Modes::RAW);
    assert_eq!(jobs.set_modes(99, Modes::RAW), Err(Refused::NoSuchJob));
    // A job's modes stay its own when another is put in front.
    jobs.set_front(b).unwrap();
    assert_eq!(jobs.modes(), Modes::COOKED);
    assert_eq!(jobs.job_modes(a), Some(Modes::RAW));
}

/// Review Focus 3 and invariant D10: a raw-mode program on the alternate screen with the
/// cursor hidden ends (a crash): the terminal is restored, cooked, on the main screen, with the
/// cursor shown, and nothing is in front.
#[test]
fn restore_on_foreground_end() {
    let mut term = Terminal::new(40, 10, 100);
    let mut jobs = Jobs::new();
    let job = jobs.open().unwrap();
    jobs.set_front(job).unwrap();
    jobs.set_modes(job, Modes::RAW).unwrap();
    term.feed(b"\x1b[?1049h\x1b[?25lrawcrash  ready");
    assert!(term.modes().alt_screen);
    assert!(term.cursor().is_none());
    // Raw: Ctrl+C is a byte for the program, not an event.
    let outs = jobs.key(b"\x03");
    assert_eq!(got(&outs, job, Target::Stdin), b"\x03");
    assert!(!outs.iter().any(|o| matches!(o, Out::Event(_))));

    let outs = jobs.ended(job);
    assert_eq!(outs, vec![Out::Restore { job }]);
    for o in &outs {
        if let Out::Restore { .. } = o {
            term.reset();
        }
    }
    assert!(!term.modes().alt_screen, "back on the main screen");
    assert!(term.cursor().is_some(), "the cursor is shown");
    assert_eq!(jobs.modes(), Modes::COOKED);
    assert_eq!(jobs.front(), None);
    // Cooked again: Ctrl+C is an event for the shell.
    let outs = jobs.key(b"\x03");
    assert_eq!(outs, vec![Out::Event(SessionEvent::Interrupt)]);

    // A job that ends in the background restores nothing.
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    jobs.set_front(a).unwrap();
    assert!(jobs.ended(b).is_empty());
    assert_eq!(jobs.front(), Some(a));
}

/// With no job in front, at most [`TYPEAHEAD_MAX`] bytes wait (a whole line at the
/// discipline's cap with its newline: 4096 + 1), the rest are dropped, and the next job put
/// in front gets them first.
#[test]
fn typeahead_kept_for_next_job() {
    let mut jobs = Jobs::new();
    // A line at the cap, then more lines that do not fit.
    let long = "a".repeat(LINE_MAX + 100);
    let mut outs = type_text(&mut jobs, &long);
    outs.extend(type_text(&mut jobs, "\rsecond\r"));
    assert_eq!(inputs(&outs), 0, "nothing is in front");
    assert_eq!(jobs.typeahead().len(), TYPEAHEAD_MAX);
    assert_eq!(jobs.typeahead().len(), 4097);
    assert_eq!(jobs.typeahead().last(), Some(&b'\n'));
    let job = jobs.open().unwrap();
    let outs = jobs.set_front(job).unwrap();
    let mut want = "a".repeat(LINE_MAX).into_bytes();
    want.push(b'\n');
    assert_eq!(got(&outs, job, Target::Stdin), want);
    assert!(jobs.typeahead().is_empty());
    // Short lines are kept byte for byte, up to the cap.
    jobs.set_front(0).unwrap();
    for _ in 0..3000 {
        type_text(&mut jobs, "ab\r");
    }
    assert_eq!(jobs.typeahead().len(), TYPEAHEAD_MAX);
    assert!(jobs.typeahead().starts_with(b"ab\nab\n"));
    // A hang-up drops it.
    assert_eq!(jobs.hang_up(), vec![job]);
    assert!(jobs.typeahead().is_empty());
    assert!(jobs.ids().is_empty());
}

/// Ctrl+D on an empty line closes the front job's stdin; after that its input is dropped
/// (nobody reads it), and Ctrl+D with nothing in front does nothing.
#[test]
fn end_of_input_closes_only_the_front_stdin() {
    let mut jobs = Jobs::new();
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    assert!(jobs.key(b"\x04").is_empty());
    jobs.set_front(a).unwrap();
    assert_eq!(jobs.key(b"\x04"), vec![Out::CloseStdin { job: a }]);
    jobs.stdin_closed(a);
    assert_eq!(inputs(&type_text(&mut jobs, "z\r")), 0);
    jobs.set_front(b).unwrap();
    assert_eq!(got(&type_text(&mut jobs, "w\r"), b, Target::Stdin), b"w\n");
}

#[test]
fn newlines_mapped() {
    assert_eq!(map_newlines(b"a\nb\n"), b"a\r\nb\r\n");
    assert_eq!(map_newlines(b""), b"");
    assert_eq!(map_newlines(b"\r\n"), b"\r\r\n");
}

/// Arbitrary key bytes and requests in any order never panic, and keep the invariants: input
/// only to the front job, the type-ahead bounded.
#[test]
fn random_sequences_hold_the_rules() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    let mut jobs = Jobs::new();
    for _ in 0..10_000 {
        let job = (next() % 6) as u32;
        let outs = match next() % 9 {
            0 => jobs.open().map(|_| Vec::new()).unwrap_or_default(),
            1 => jobs.set_front(job).unwrap_or_default(),
            2 => {
                let m = next();
                let modes = Modes {
                    canonical: m & 1 != 0,
                    echo: m & 2 != 0,
                    keys_as_events: m & 4 != 0,
                    map_newline: m & 8 != 0,
                };
                jobs.set_modes(job, modes).unwrap_or_default()
            }
            3 => {
                let _ = jobs.open_input(job);
                Vec::new()
            }
            4 => jobs.ended(job),
            5 => {
                jobs.input_closed(job);
                jobs.stdin_closed(job);
                Vec::new()
            }
            6 => jobs.replies(&[next() as u8]),
            _ => {
                let len = (next() % 5) as usize;
                let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
                jobs.key(&bytes)
            }
        };
        for o in &outs {
            if let Out::Input { job, .. } = o {
                assert_eq!(Some(*job), jobs.front(), "input to a job not in front");
            }
        }
        assert!(jobs.typeahead().len() <= TYPEAHEAD_MAX);
        assert!(jobs.ids().len() <= MAX_JOBS);
    }
}

/// Spec §9.2: only the job in front may borrow the screen; the borrow is its until it ends
/// (the borrow ends with it, §12.5) or the screen is taken back (its session gets an
/// interrupt, §9.5).
#[test]
fn borrow_refused_from_background() {
    let mut jobs = Jobs::new();
    let a = jobs.open().unwrap();
    let b = jobs.open().unwrap();
    assert_eq!(jobs.borrow(a), Err(Refused::NotInFront));
    jobs.set_front(a).unwrap();
    assert_eq!(jobs.borrow(b), Err(Refused::NotInFront));
    assert_eq!(jobs.borrow(99), Err(Refused::NoSuchJob));
    assert_eq!(jobs.borrow(a), Ok(()));
    assert_eq!(jobs.borrower(), None, "not until dispd says so");
    jobs.borrowed(a);
    assert_eq!(jobs.borrower(), Some(a));

    // Taken back: the session is interrupted, and nothing is borrowed.
    assert_eq!(jobs.taken_back(), [Out::Event(SessionEvent::Interrupt)]);
    assert_eq!(jobs.borrower(), None);
    // Nothing was borrowed: a second take-back is nothing.
    assert_eq!(jobs.taken_back(), []);
    // The take-back is for good (spec §9.5, §16.5; T7-M3): the job never borrows again, nor
    // gets an answer to a `BORROW` sent before it; another job in front may.
    assert_eq!(jobs.borrow(a), Err(Refused::TakenBack));
    assert!(!jobs.borrowed(a));
    assert_eq!(jobs.borrower(), None);

    // A borrower that ends gives the screen back before the terminal is restored.
    let g = jobs.open().unwrap();
    jobs.set_front(g).unwrap();
    assert_eq!(jobs.borrow(g), Ok(()));
    assert!(jobs.borrowed(g));
    assert_eq!(jobs.ended(b), []);
    assert_eq!(jobs.borrower(), Some(g));
    assert_eq!(jobs.ended(g), [Out::EndBorrow, Out::Restore { job: g }]);
    assert_eq!(jobs.borrower(), None);
    assert_eq!(jobs.ended(a), []);

    // A job that is gone by the time dispd answers never borrows.
    let c = jobs.open().unwrap();
    jobs.set_front(c).unwrap();
    jobs.ended(c);
    jobs.borrowed(c);
    assert_eq!(jobs.borrower(), None);

    // Review I2: a borrow ends when its job leaves the front (spec §12.2, D9): another job
    // put in front, or none.
    let e = jobs.open().unwrap();
    let f = jobs.open().unwrap();
    jobs.set_front(e).unwrap();
    assert!(jobs.borrowed(e));
    assert_eq!(
        jobs.set_front(e).unwrap(),
        [],
        "staying in front changes nothing"
    );
    assert_eq!(jobs.borrower(), Some(e));
    assert_eq!(jobs.set_front(f).unwrap(), [Out::EndBorrow]);
    assert_eq!(jobs.borrower(), None);
    jobs.set_front(e).unwrap();
    assert!(jobs.borrowed(e));
    assert_eq!(jobs.set_front(0).unwrap(), [Out::EndBorrow]);
    assert_eq!(jobs.borrower(), None);
    // `dispd`'s answer comes after the job left the front: it is not the job's.
    jobs.set_front(f).unwrap();
    assert!(!jobs.borrowed(e));
    assert_eq!(jobs.borrower(), None);
    assert_eq!(jobs.ended(e), []);
    assert_eq!(jobs.ended(f), [Out::Restore { job: f }]);

    // Hanging up ends a borrow too.
    let d = jobs.open().unwrap();
    jobs.set_front(d).unwrap();
    jobs.borrowed(d);
    assert_eq!(jobs.hang_up(), [d]);
    assert_eq!(jobs.borrower(), None);
}
