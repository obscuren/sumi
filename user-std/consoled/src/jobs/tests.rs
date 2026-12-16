//! Host tests of the jobs, the sub-sessions and their input (invariants D9, D10, D13).

use std::collections::BTreeMap;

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
                ..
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

/// Ctrl+C as an event for `session`'s holder.
fn interrupt(session: u32) -> Out {
    Out::Event {
        session,
        event: SessionEvent::Interrupt,
    }
}

/// A job of session 0, put in front, and a sub-session of it: (the job, the sub-session).
fn nested(jobs: &mut Jobs) -> (u32, u32) {
    let job = jobs.open().unwrap();
    jobs.set_front(job).unwrap();
    let sub = jobs.open_subsession(job).unwrap();
    (job, sub)
}

/// A cooked job ended with its session.
fn close_job(job: u32) -> Out {
    Out::CloseJob {
        job,
        map_newline: true,
    }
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
    jobs.set_modes(b, 0, Modes::RAW).unwrap();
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
    let outs = jobs.set_modes(job, 0, Modes::RAW).unwrap();
    assert_eq!(got(&outs, job, Target::Stdin), b"echo hi");
    assert_eq!(inputs(&outs), 1);
    // Raw: each key goes on as it comes, after the line.
    let outs = type_text(&mut jobs, "!");
    assert_eq!(got(&outs, job, Target::Stdin), b"!");
    // Raw to cooked, and cooked to cooked: nothing to hand on.
    assert_eq!(jobs.set_modes(job, 0, Modes::COOKED), Ok(Vec::new()));
    let outs = type_text(&mut jobs, "ab");
    assert!(got(&outs, job, Target::Stdin).is_empty());
    let echo_off = Modes {
        echo: false,
        ..Modes::COOKED
    };
    assert_eq!(jobs.set_modes(job, 0, echo_off), Ok(Vec::new()));
    // The line is still there, and goes with the next switch to raw: to the job's
    // `OpenInput` stream once it has one.
    jobs.open_input(job).unwrap();
    let outs = jobs.set_modes(job, 0, Modes::RAW).unwrap();
    assert_eq!(got(&outs, job, Target::OpenInput), b"ab");
    assert!(got(&outs, job, Target::Stdin).is_empty());
    // A refused switch keeps the line for the job in front.
    let other = jobs.open().unwrap();
    jobs.set_modes(job, 0, Modes::COOKED).unwrap();
    type_text(&mut jobs, "z");
    assert_eq!(
        jobs.set_modes(other, 0, Modes::RAW),
        Err(Refused::NotInFront)
    );
    let outs = jobs.set_modes(job, 0, Modes::RAW).unwrap();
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
    jobs.set_modes(command, 0, Modes::RAW).unwrap();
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
    let outs = jobs.set_modes(shell, 0, Modes::RAW).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"e");
    let outs = type_text(&mut jobs, "cho\r");
    assert_eq!(got(&outs, shell, Target::Stdin), b"cho\r");

    // A line typed with echo off is dropped with the job it was typed for.
    jobs.set_modes(shell, 0, Modes::COOKED).unwrap();
    let asking = jobs.open().unwrap();
    jobs.set_front(asking).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(asking, 0, unseen).unwrap();
    assert!(
        type_text(&mut jobs, "secr")
            .iter()
            .all(|o| !matches!(o, Out::Echo(_)))
    );
    assert_eq!(jobs.ended(asking), vec![Out::Restore { job: asking }]);
    jobs.set_front(shell).unwrap();
    assert_eq!(inputs(&jobs.set_modes(shell, 0, Modes::RAW).unwrap()), 0);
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
    jobs.set_modes(asking, 0, unseen).unwrap();
    type_text(&mut jobs, "secr");
    jobs.set_modes(asking, 0, Modes::COOKED).unwrap();
    assert_eq!(type_text(&mut jobs, "e"), vec![Out::Echo(b"e".to_vec())]);
    assert_eq!(jobs.ended(asking), vec![Out::Restore { job: asking }]);
    jobs.set_front(shell).unwrap();
    assert_eq!(
        got(
            &jobs.set_modes(shell, 0, Modes::RAW).unwrap(),
            shell,
            Target::Stdin
        ),
        b"e"
    );
    // A job that ends with echo still off: its unseen line is dropped.
    let asking = jobs.open().unwrap();
    jobs.set_front(asking).unwrap();
    jobs.set_modes(asking, 0, unseen).unwrap();
    type_text(&mut jobs, "secr");
    jobs.ended(asking);
    jobs.set_front(shell).unwrap();
    assert_eq!(inputs(&jobs.set_modes(shell, 0, Modes::COOKED).unwrap()), 0);
    assert_eq!(inputs(&jobs.set_modes(shell, 0, Modes::RAW).unwrap()), 0);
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
    jobs.set_modes(run, 0, unseen).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(inputs(&jobs.set_modes(run, 0, Modes::COOKED).unwrap()), 0);
    let outs = type_text(&mut jobs, "ok\r");
    assert_eq!(got(&outs, run, Target::Stdin), b"ok\n");
    // Seen, then echo off and on with nothing typed meanwhile: kept.
    type_text(&mut jobs, "ab");
    jobs.set_modes(run, 0, unseen).unwrap();
    jobs.set_modes(run, 0, Modes::COOKED).unwrap();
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
    jobs.set_modes(asking, 0, unseen).unwrap();
    type_text(&mut jobs, "secr");
    // To a cooked job (whose editor turns raw later) and to a raw one alike.
    assert_eq!(inputs(&jobs.set_front(shell).unwrap()), 0);
    assert_eq!(inputs(&jobs.set_modes(shell, 0, Modes::RAW).unwrap()), 0);
    jobs.set_front(asking).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(inputs(&jobs.set_front(shell).unwrap()), 0);
    // A line erased to nothing and typed again with echo on is seen, and handed on.
    jobs.set_front(asking).unwrap();
    type_text(&mut jobs, "x\u{15}");
    jobs.set_modes(asking, 0, Modes::COOKED).unwrap();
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
    assert_eq!(jobs.set_modes(a, 0, Modes::RAW), Err(Refused::NotInFront));
    jobs.set_front(a).unwrap();
    assert_eq!(jobs.set_modes(b, 0, Modes::RAW), Err(Refused::NotInFront));
    assert_eq!(jobs.open_input(b), Err(Refused::NotInFront));
    assert_eq!(jobs.job_modes(b), Some(Modes::COOKED));
    assert_eq!(jobs.set_modes(a, 0, Modes::RAW), Ok(Vec::new()));
    assert_eq!(jobs.modes(), Modes::RAW);
    assert_eq!(jobs.set_modes(99, 0, Modes::RAW), Err(Refused::NoSuchJob));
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
    jobs.set_modes(job, 0, Modes::RAW).unwrap();
    term.feed(b"\x1b[?1049h\x1b[?25lrawcrash  ready");
    assert!(term.modes().alt_screen);
    assert!(term.cursor().is_none());
    // Raw: Ctrl+C is a byte for the program, not an event.
    let outs = jobs.key(b"\x03");
    assert_eq!(got(&outs, job, Target::Stdin), b"\x03");
    assert!(!outs.iter().any(|o| matches!(o, Out::Event { .. })));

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
    assert_eq!(outs, vec![interrupt(0)]);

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

/// Ctrl+D on an empty line closes the front job's stdin and makes the job a new one (phase 7.6
/// spec §5.5.1, ruling 76-D28): the program that read to the end keeps the closed stream, the
/// next takes the new one (`TakeInput`), and keys go there from now on. Ctrl+D with nothing in
/// front does nothing; a stdin whose readers are all gone gets nothing.
#[test]
fn end_of_input_closes_only_the_front_stdin() {
    let mut jobs = Jobs::new();
    let (a, b) = (jobs.open().unwrap(), jobs.open().unwrap());
    assert!(jobs.key(b"\x04").is_empty());
    jobs.set_front(a).unwrap();
    assert_eq!(jobs.pending(a), 0);
    assert_eq!(
        jobs.key(b"\x04"),
        vec![Out::CloseStdin { job: a }, Out::NewStdin { job: a }]
    );
    assert_eq!(jobs.pending(a), 1, "the new stream waits for a TakeInput");
    assert_eq!(got(&type_text(&mut jobs, "z\r"), a, Target::Stdin), b"z\n");
    jobs.taken(a);
    assert_eq!(jobs.pending(a), 0);
    jobs.stdin_closed(a);
    assert_eq!(inputs(&type_text(&mut jobs, "y\r")), 0);
    jobs.set_front(b).unwrap();
    assert_eq!(got(&type_text(&mut jobs, "w\r"), b, Target::Stdin), b"w\n");
    assert_eq!(jobs.pending(b), 0);
}

/// Ruling 76-T5a-eof: each Ctrl+D ends the stream input is going into, so Ctrl+Ds typed
/// ahead of the programs that read them queue new streams in order (`TakeInput` hands them
/// out oldest first: the program's part), at most [`PENDING_MAX`] waiting; past that a
/// Ctrl+D closes the stdin and makes none (as before 7.6), and keys go nowhere. Each Ctrl+D
/// starts the records anew: what was typed into an earlier stream never comes back.
#[test]
fn end_of_input_queues_pending_streams() {
    let mut jobs = Jobs::new();
    let a = jobs.open().unwrap();
    jobs.set_front(a).unwrap();
    let both = vec![Out::CloseStdin { job: a }, Out::NewStdin { job: a }];
    assert_eq!(jobs.key(b"\x04"), both);
    assert_eq!(jobs.key(b"\x04"), both);
    assert_eq!(jobs.pending(a), 2);
    jobs.taken(a);
    assert_eq!(jobs.pending(a), 1);
    // Typed into a stream a Ctrl+D then ended: nothing of it comes back.
    let typed = type_text(&mut jobs, "old\r");
    jobs.delivered(a, got(&typed, a, Target::Stdin).len(), false, false);
    assert_eq!(jobs.key(b"\x04"), both);
    assert_eq!(jobs.key(b"\x04"), both);
    assert_eq!(jobs.key(b"\x04"), both);
    assert_eq!(jobs.pending(a), PENDING_MAX);
    assert!(jobs.leftover(a, b"old\n").is_empty());
    assert!(jobs.typeahead().is_empty());
    // One more: the stdin is closed and stays so.
    assert_eq!(
        jobs.key(b"\x04"),
        vec![Out::CloseStdin { job: a }, Out::NoNewStdin { job: a }]
    );
    assert_eq!(jobs.pending(a), PENDING_MAX);
    assert!(jobs.key(b"\x04").is_empty());
    assert_eq!(inputs(&type_text(&mut jobs, "lost\r")), 0);
    jobs.taken(a);
    assert_eq!(jobs.pending(a), PENDING_MAX - 1);
}

/// Ruling 76-C8: when the new stream cannot be made (`NoMemory`), Ctrl+D is what it was before:
/// the stdin is closed and stays so; the next Ctrl+D closes nothing more, and keys go nowhere.
#[test]
fn no_memory_at_end_of_input_is_todays() {
    let mut jobs = Jobs::new();
    let a = jobs.open().unwrap();
    jobs.set_front(a).unwrap();
    assert_eq!(
        jobs.key(b"\x04"),
        vec![Out::CloseStdin { job: a }, Out::NewStdin { job: a }]
    );
    jobs.new_stdin_failed(a);
    assert_eq!(jobs.pending(a), 0);
    assert!(jobs.key(b"\x04").is_empty());
    assert_eq!(inputs(&type_text(&mut jobs, "lost\r")), 0);
}

/// Types `text` into the job in front and records each delivery as the program does after its
/// write (all of it fits): what it delivered.
fn typed_and_recorded(jobs: &mut Jobs, text: &str) -> Vec<u8> {
    let mut all = Vec::new();
    for out in type_text(jobs, text) {
        if let Out::Input {
            job,
            target: Target::Stdin,
            bytes,
            unseen,
            raw,
        } = out
        {
            jobs.delivered(job, bytes.len(), unseen, raw);
            all.extend(bytes);
        }
    }
    all
}

/// Phase 7.6 spec §5.5.2 (ruling 76-D29): a line delivered to a command's job and left unread
/// when the job ends goes in front of the type-ahead, and the next job in front (the shell's
/// own) gets it first; only the unread part comes back. Bytes the console never delivered
/// (before what it recorded) are dropped.
#[test]
fn leftover_returns_cooked_lines() {
    let mut jobs = Jobs::new();
    let shell = jobs.open().unwrap();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    assert_eq!(
        typed_and_recorded(&mut jobs, "echo typed\r"),
        b"echo typed\n"
    );
    assert!(jobs.leftover(run, b"echo typed\n").is_empty());
    assert!(jobs.ended(run).contains(&Out::Restore { job: run }));
    assert_eq!(jobs.typeahead(), b"echo typed\n");
    let outs = jobs.set_front(shell).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"echo typed\n");
    // Read in part: the rest comes back.
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    typed_and_recorded(&mut jobs, "one\rtwo\r");
    jobs.leftover(run, b"two\n");
    jobs.ended(run);
    assert_eq!(jobs.typeahead(), b"two\n");
    jobs.set_front(shell).unwrap();
    // A prefix the console has no record of is dropped.
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    typed_and_recorded(&mut jobs, "ls\r");
    assert!(jobs.leftover(run, b"??ls\n").is_empty());
    jobs.ended(run);
    assert_eq!(jobs.typeahead(), b"ls\n");
}

/// Ruling 76-T5a-flush: a job that ends out of front gives back nothing, so what it left
/// unread never reaches a program it was not typed for (the job in front now, or the next).
/// A job whose sub-session holds the keys is not out of front.
#[test]
fn out_of_front_end_gives_back_nothing() {
    let mut jobs = Jobs::new();
    let shell = jobs.open().unwrap();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let all = typed_and_recorded(&mut jobs, "rm -i x\r");
    // Another job in front: it gets nothing, now or later.
    jobs.set_front(shell).unwrap();
    assert!(jobs.leftover(run, &all).is_empty());
    assert!(jobs.ended(run).is_empty());
    assert!(jobs.typeahead().is_empty());
    // Nothing in front: nothing waits for the next.
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let all = typed_and_recorded(&mut jobs, "y\r");
    jobs.set_front(0).unwrap();
    assert!(jobs.leftover(run, &all).is_empty());
    jobs.ended(run);
    assert!(jobs.typeahead().is_empty());
    let outs = jobs.set_front(shell).unwrap();
    assert_eq!(inputs(&outs), 0);
    // A sub-session of the job holds the front, with nothing in front: the job holds the keys,
    // and what it left goes in front of what waits.
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let all = typed_and_recorded(&mut jobs, "a\r");
    let sub = jobs.open_subsession(run).unwrap();
    let inner = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, inner).unwrap();
    jobs.set_front_in(sub, 0).unwrap();
    assert!(jobs.holds_the_keys(run));
    type_text(&mut jobs, "b\r");
    assert_eq!(jobs.typeahead(), b"b\n");
    assert!(jobs.leftover(run, &all).is_empty());
    assert_eq!(jobs.typeahead(), b"a\nb\n");
}

/// Ruling 76-T5a-flush, as Unix's tty without `NOFLSH`: Ctrl+C, Ctrl+\ and Ctrl+Z drop what
/// was typed ahead at the moment they fire: the type-ahead, and the front job's records, so
/// what it left unread does not come back when it ends; what is typed after them does.
#[test]
fn interrupt_drops_what_was_typed_ahead() {
    for key in [b"\x03", b"\x1c", b"\x1a"] {
        let mut jobs = Jobs::new();
        let shell = jobs.open().unwrap();
        // With nothing in front: the type-ahead goes.
        type_text(&mut jobs, "make install\r");
        assert_eq!(jobs.typeahead(), b"make install\n");
        assert!(jobs.key(key).iter().any(|o| matches!(o, Out::Event { .. })));
        assert!(jobs.typeahead().is_empty());
        // A job in front: its records go, and its leftover with them.
        let run = jobs.open().unwrap();
        jobs.set_front(run).unwrap();
        let mut all = typed_and_recorded(&mut jobs, "rm -rf build\r");
        assert!(jobs.key(key).iter().any(|o| matches!(o, Out::Event { .. })));
        assert!(jobs.leftover(run, &all).is_empty());
        jobs.ended(run);
        assert!(jobs.typeahead().is_empty());
        // Typed after it: that comes back.
        let run = jobs.open().unwrap();
        jobs.set_front(run).unwrap();
        all = typed_and_recorded(&mut jobs, "no\r");
        jobs.key(key);
        all.extend(typed_and_recorded(&mut jobs, "ls\r"));
        jobs.leftover(run, &all);
        jobs.ended(run);
        assert_eq!(jobs.typeahead(), b"ls\n");
        let outs = jobs.set_front(shell).unwrap();
        assert_eq!(got(&outs, shell, Target::Stdin), b"ls\n");
    }
}

/// D9's rule (ruling 76-D29): a line typed with echo off (a password) never comes back, nor a
/// line any of which was typed unseen.
#[test]
fn leftover_drops_unseen_lines() {
    let mut jobs = Jobs::new();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let cooked = Modes::COOKED;
    jobs.set_modes(
        run,
        0,
        Modes {
            echo: false,
            ..cooked
        },
    )
    .unwrap();
    let mut all = typed_and_recorded(&mut jobs, "secret\r");
    jobs.set_modes(run, 0, cooked).unwrap();
    all.extend(typed_and_recorded(&mut jobs, "seen\r"));
    // Half typed blind, then echo on: the line is dropped when echo comes back (D9).
    jobs.set_modes(
        run,
        0,
        Modes {
            echo: false,
            ..cooked
        },
    )
    .unwrap();
    type_text(&mut jobs, "hid");
    jobs.set_modes(run, 0, cooked).unwrap();
    all.extend(typed_and_recorded(&mut jobs, "den\r"));
    assert_eq!(all, b"secret\nseen\nden\n");
    jobs.leftover(run, &all);
    jobs.ended(run);
    assert_eq!(jobs.typeahead(), b"seen\nden\n");
}

/// Ruling 76-C8 (m4): bytes delivered while the job's line input was off (raw: an editor,
/// `read -n 1`) and the terminal's replies to a program's queries never come back, so a
/// program's leftover keys and escape sequences never reach the prompt.
#[test]
fn leftover_drops_raw_input() {
    let mut jobs = Jobs::new();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    jobs.set_modes(run, 0, Modes::RAW).unwrap();
    let mut all = typed_and_recorded(&mut jobs, "q:x\r");
    for out in jobs.replies(b"\x1b[1;1R") {
        if let Out::Input {
            job,
            bytes,
            unseen,
            raw,
            ..
        } = out
        {
            assert!(raw);
            jobs.delivered(job, bytes.len(), unseen, raw);
            all.extend(bytes);
        }
    }
    jobs.set_modes(run, 0, Modes::COOKED).unwrap();
    all.extend(typed_and_recorded(&mut jobs, "ls\r"));
    assert_eq!(all, b"q:x\r\x1b[1;1Rls\n");
    jobs.leftover(run, &all);
    jobs.ended(run);
    assert_eq!(jobs.typeahead(), b"ls\n");
}

/// Spec §5.5.2: what comes back goes in front of the type-ahead up to [`TYPEAHEAD_MAX`]; what
/// does not fit is dropped and the bell sounds once.
#[test]
fn leftover_past_the_cap_rings_once() {
    let mut jobs = Jobs::new();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let long = format!("{}\r", "a".repeat(LINE_MAX));
    let mut all = typed_and_recorded(&mut jobs, &long);
    all.extend(typed_and_recorded(&mut jobs, "b\r"));
    assert_eq!(all.len(), TYPEAHEAD_MAX + 2);
    // Waiting already (a sub-session of the job holds the keys with nothing in front): it
    // comes after what returns.
    let sub = jobs.open_subsession(run).unwrap();
    let inner = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, inner).unwrap();
    jobs.set_front_in(sub, 0).unwrap();
    type_text(&mut jobs, "c\r");
    assert_eq!(jobs.typeahead(), b"c\n");
    let outs = jobs.leftover(run, &all);
    let bells = outs.iter().filter(|o| **o == Out::Echo(vec![0x07])).count();
    assert_eq!((outs.len(), bells), (1, 1), "{outs:?}");
    jobs.ended(run);
    assert_eq!(jobs.typeahead().len(), TYPEAHEAD_MAX);
    assert!(jobs.typeahead().starts_with(b"aaaa"));
    assert_eq!(jobs.typeahead().last(), Some(&b'\n'));
    // Within the cap: no bell.
    jobs.hang_up();
    let run = jobs.open().unwrap();
    jobs.set_front(run).unwrap();
    let all = typed_and_recorded(&mut jobs, "ok\r");
    assert!(jobs.leftover(run, &all).is_empty());
    assert_eq!(jobs.typeahead(), b"ok\n");
}

#[test]
fn newlines_mapped() {
    assert_eq!(map_newlines(b"a\nb\n"), b"a\r\nb\r\n");
    assert_eq!(map_newlines(b""), b"");
    assert_eq!(map_newlines(b"\r\n"), b"\r\r\n");
}

/// One job in the test's own picture.
struct ModelJob {
    session: u32,
    modes: Modes,
    /// Its live connection slots.
    conns: Vec<u64>,
    /// Each connection that set the modes, with the modes before its first change.
    setters: Vec<(u64, Modes)>,
    /// Key input goes to its stdin (not closed by Ctrl+D without a new stream, nor by its
    /// readers going), and to an `OpenInput` stream instead while one is open.
    stdin_open: bool,
    input_open: bool,
    /// What went into its current stdin, byte by byte with the marks it went with (unseen,
    /// raw), at most the stream's ring of it.
    log: Vec<(u8, bool, bool)>,
    /// New stdins made at Ctrl+D and not yet taken (ruling 76-T5a-eof).
    pending: usize,
}

impl ModelJob {
    fn new(session: u32) -> Self {
        Self {
            session,
            modes: Modes::COOKED,
            conns: vec![0],
            setters: Vec::new(),
            stdin_open: true,
            input_open: false,
            log: Vec::new(),
            pending: 0,
        }
    }
}

/// One sub-session in the test's own picture.
struct ModelSub {
    /// The job it hangs off.
    parent: u32,
    front: Option<u32>,
    /// It has put a job in front (ruling A8).
    holds: bool,
}

/// The test's own picture of the session tree, kept apart from [`Jobs`]' so that the effective
/// front, the session an event goes to, what ends with what and each job's modes are checked
/// against a second derivation.
#[derive(Default)]
struct Model {
    jobs: BTreeMap<u32, ModelJob>,
    subs: BTreeMap<u32, ModelSub>,
    /// Session 0's front job.
    front: Option<u32>,
}

impl Model {
    fn live(&self, session: u32) -> bool {
        session == 0 || self.subs.contains_key(&session)
    }

    fn sub_of(&self, job: u32) -> Option<u32> {
        self.subs
            .iter()
            .find(|(_, s)| s.parent == job)
            .map(|(&id, _)| id)
    }

    /// From `session` with `front` in front, down: the session whose events the keys are, and
    /// the job the keys go to.
    fn innermost(&self, session: u32, front: Option<u32>) -> (u32, Option<u32>) {
        match front.and_then(|job| self.sub_of(job)) {
            Some(sub) if self.subs[&sub].holds => self.innermost(sub, self.subs[&sub].front),
            _ => (session, front),
        }
    }

    fn effective(&self) -> (u32, Option<u32>) {
        self.innermost(0, self.front)
    }

    /// How far below session 0 `session` is.
    fn depth(&self, session: u32) -> usize {
        match self.subs.get(&session) {
            Some(sub) => 1 + self.depth(self.jobs[&sub.parent].session),
            None => 0,
        }
    }

    /// Whether the deepest session there is hangs off `job`, directly or through the jobs
    /// and sub-sessions between, or `job` is one of its own.
    fn above_deepest(&self, job: u32) -> bool {
        let Some(mut session) = self.subs.keys().copied().max_by_key(|s| self.depth(*s)) else {
            return false;
        };
        if self.jobs.get(&job).is_some_and(|j| j.session == session) {
            return true;
        }
        while let Some(sub) = self.subs.get(&session) {
            if sub.parent == job {
                return true;
            }
            session = self.jobs[&sub.parent].session;
        }
        false
    }

    /// `job` is gone, with everything below it: the jobs and sub-sessions that went with it
    /// are added to `jobs` and `subs`.
    fn remove_job(&mut self, job: u32, jobs: &mut Vec<u32>, subs: &mut Vec<u32>) {
        let Some(gone) = self.jobs.remove(&job) else {
            return;
        };
        if gone.session == 0 {
            if self.front == Some(job) {
                self.front = None;
            }
        } else if let Some(sub) = self.subs.get_mut(&gone.session)
            && sub.front == Some(job)
        {
            sub.front = None;
        }
        if let Some(sub) = self.sub_of(job) {
            self.remove_sub(sub, jobs, subs);
        }
    }

    fn remove_sub(&mut self, sub: u32, jobs: &mut Vec<u32>, subs: &mut Vec<u32>) {
        if self.subs.remove(&sub).is_none() {
            return;
        }
        subs.push(sub);
        let its: Vec<u32> = self
            .jobs
            .iter()
            .filter(|(_, j)| j.session == sub)
            .map(|(&id, _)| id)
            .collect();
        for job in its {
            jobs.push(job);
            self.remove_job(job, jobs, subs);
        }
    }
}

/// What the random sequences came across, so the test can tell it was not idle.
#[derive(Debug, Default)]
struct Seen {
    deepest: usize,
    inner_events: usize,
    inner_inputs: usize,
    restores: usize,
    closed_jobs: usize,
    closed_sessions: usize,
    refused_fronts: usize,
    refused_opens: usize,
    restored_modes: usize,
    handed_up: usize,
    too_deep: usize,
    typeahead_handed_on: usize,
    foreign_connects: usize,
    /// Phase 7.6 spec §5.5: new stdins made at Ctrl+D, and refused; `TakeInput`s; bytes left
    /// in a stdin at a job's end that came back, and that were dropped for being unseen or
    /// raw; leftovers handed to a job in front at once.
    new_stdins: usize,
    new_stdin_failed: usize,
    taken: usize,
    returned: usize,
    dropped: usize,
    /// Ruling 76-T5a-eof: Ctrl+Ds past [`PENDING_MAX`] waiting. Ruling 76-T5a-flush: bytes
    /// whose records an interrupt dropped, and leftovers of jobs that ended out of front.
    queue_full: usize,
    flushed: usize,
    out_of_front: usize,
}

/// Arbitrary key bytes and requests in any order never panic, and keep the rules, with
/// sub-sessions, front changes in them and connection closes among them (phase 7.5b). After
/// every step, against the test's own [`Model`]:
/// - input, and a closed stdin, only for the effective front (D9), and an event only for the
///   session that owns it;
/// - a session puts in front only a job it opened itself (ruling A7 (1)), has at most one
///   sub-session a job and four levels, and leaves session 0 its room (D13);
/// - a job or sub-session that ends takes exactly what is below it, and the terminal is
///   restored exactly when the effective front job ended (D10);
/// - every job's modes are what its connections' changes and closes make them;
/// - the type-ahead is bounded, and waits only while nothing is in front.
#[test]
fn random_sequences_hold_the_rules() {
    let mut seen = Seen::default();
    // Three sequences where jobs and sessions come and go, and two calm ones, where they end
    // an eighth as often and the tree grows deep.
    for (seed, calm) in [
        (0x9E37_79B9_7F4A_7C15u64, 1),
        (0x0123_4567_89AB_CDEF, 1),
        (0xD1B5_4A32_D192_ED03, 1),
        (0x2545_F491_4F6C_DD1D, 8),
        (0x853C_49E6_748F_EA9B, 8),
    ] {
        random_sequence(seed, calm, &mut seen);
    }
    // The sequences reached what they are meant to test (the numbers are below what these
    // seeds give, the same every run).
    assert_eq!(seen.deepest, SUBSESSION_DEPTH_MAX);
    assert!(seen.inner_events > 200, "{}", seen.inner_events);
    assert!(seen.inner_inputs > 200, "{}", seen.inner_inputs);
    assert!(seen.restores > 300, "{}", seen.restores);
    assert!(seen.closed_jobs > 500, "{}", seen.closed_jobs);
    assert!(seen.closed_sessions > 500, "{}", seen.closed_sessions);
    assert!(seen.refused_fronts > 1000, "{}", seen.refused_fronts);
    assert!(seen.refused_opens > 300, "{}", seen.refused_opens);
    assert!(seen.restored_modes > 40, "{}", seen.restored_modes);
    assert!(seen.handed_up > 30, "{}", seen.handed_up);
    assert!(seen.too_deep > 50, "{}", seen.too_deep);
    assert!(seen.foreign_connects > 100, "{}", seen.foreign_connects);
    assert!(
        seen.typeahead_handed_on > 10,
        "{}",
        seen.typeahead_handed_on
    );
    assert!(seen.new_stdins > 200, "{}", seen.new_stdins);
    assert!(seen.new_stdin_failed > 30, "{}", seen.new_stdin_failed);
    assert!(seen.taken > 15, "{}", seen.taken);
    assert!(seen.returned > 1000, "{}", seen.returned);
    assert!(seen.dropped > 1000, "{}", seen.dropped);
    assert!(seen.queue_full > 0, "{}", seen.queue_full);
    assert!(seen.flushed > 2000, "{}", seen.flushed);
    assert!(seen.out_of_front > 500, "{}", seen.out_of_front);
}

/// Whether `job` is `ancestor` or a job of a sub-session below it, in the model.
fn model_below(model: &Model, mut job: u32, ancestor: u32) -> bool {
    loop {
        if job == ancestor {
            return true;
        }
        let Some(sub) = model
            .jobs
            .get(&job)
            .and_then(|j| model.subs.get(&j.session))
        else {
            return false;
        };
        job = sub.parent;
    }
}

/// `job` ends with what is left of its stdin, the last `pick` bytes (mod a little more than
/// the model's log: the console may read bytes it never delivered, which are dropped):
/// [`Jobs::leftover`]'s outs, checked against the model (phase 7.6 spec §5.5.2). What comes
/// back is exactly the cooked, seen bytes of what is left, in order, capped with one bell, in
/// front of the type-ahead, and only if the job holds the keys: the effective front is it or
/// below it, or a sub-session below it holds the front (ruling 76-T5a-flush).
fn leftover(
    jobs: &mut Jobs,
    model: &Model,
    job: u32,
    pick: u64,
    seen: &mut Seen,
    step: usize,
) -> Vec<Out> {
    let Some(j) = model.jobs.get(&job) else {
        return jobs.leftover(job, b"stray");
    };
    let take = (pick % (j.log.len() as u64 + 4)) as usize;
    let unknown = take.saturating_sub(j.log.len());
    let left = &j.log[j.log.len() - (take - unknown)..];
    let mut bytes = vec![b'?'; unknown];
    bytes.extend(left.iter().map(|&(b, _, _)| b));
    let mut back: Vec<u8> = left
        .iter()
        .filter(|&&(_, unseen, raw)| !unseen && !raw)
        .map(|&(b, _, _)| b)
        .collect();
    // Records, as the console keeps them: one for each run of alike marks.
    let runs = j
        .log
        .windows(2)
        .filter(|w| (w[0].1, w[0].2) != (w[1].1, w[1].2))
        .count()
        + 1;
    let typeahead_before = jobs.typeahead().to_vec();
    let (session, front) = model.effective();
    let holder = front.or_else(|| (session != 0).then(|| model.subs[&session].parent));
    let holds = holder.is_some_and(|h| model_below(model, h, job));
    assert_eq!(jobs.holds_the_keys(job), holds, "step {step}");
    let outs = jobs.leftover(job, &bytes);
    assert_eq!(inputs(&outs), 0, "step {step}");
    if !holds {
        seen.out_of_front += back.len();
        assert!(outs.is_empty(), "step {step}");
        assert_eq!(jobs.typeahead(), typeahead_before, "step {step}");
        return outs;
    }
    seen.returned += back.len();
    seen.dropped += take - back.len();
    let bell = Out::Echo(vec![0x07]);
    let rang = outs.iter().filter(|o| **o == bell).count();
    let got = jobs.typeahead().to_vec();
    // What comes back, in front of what waited, cut at the cap (with one bell).
    let joined = |back: &[u8]| {
        let mut all = back.to_vec();
        all.extend(&typeahead_before);
        let cut = all.len() > TYPEAHEAD_MAX;
        all.truncate(TYPEAHEAD_MAX);
        (all, cut)
    };
    if back.is_empty() {
        assert!(outs.is_empty(), "step {step}");
        assert_eq!(got, typeahead_before, "step {step}");
    } else if runs <= RECORDS_MAX {
        let (all, cut) = joined(&back);
        assert_eq!(got, all, "step {step}");
        assert_eq!(rang, usize::from(cut), "step {step}");
    } else {
        // Past `RECORDS_MAX` the oldest records went: a suffix comes back.
        back.reverse();
        let fits = (0..=back.len()).any(|n| {
            let mut tail = back[..n].to_vec();
            tail.reverse();
            joined(&tail).0 == got
        });
        assert!(fits, "step {step}");
    }
    outs
}

/// The jobs at which a random sequence's console counts as filling up: two short of where a
/// sub-session's job is refused, so that sub-sessions find room and the tree grows deep.
const FILLING: usize = MAX_JOBS - SESSION_0_ROOM - 2;

fn random_sequence(mut seed: u64, calm: u64, seen: &mut Seen) {
    let mut next = move || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    let mut jobs = Jobs::new();
    let mut model = Model::default();
    for step in 0..20_000 {
        let (session_before, front_before) = model.effective();
        let in_force_before = front_before.map_or(Modes::COOKED, |f| model.jobs[&f].modes);
        // A session: often the one the keys' way down ends in or goes on to (so the tree
        // grows where it matters), else any there is, and sometimes any number.
        let sessions: Vec<u32> = std::iter::once(0)
            .chain(model.subs.keys().copied())
            .collect();
        let session = match next() % 8 {
            0 => (next() % 48) as u32,
            1 | 2 => session_before,
            3 | 4 => front_before
                .and_then(|f| model.sub_of(f))
                .unwrap_or(session_before),
            // A calm sequence also grows the deepest session there is.
            5 | 6 if calm > 1 => *sessions
                .iter()
                .max_by_key(|s| model.depth(**s))
                .unwrap_or(&0),
            _ => sessions[next() as usize % sessions.len()],
        };
        // A job: often one of that session's or the effective front, else any, or any number.
        let live: Vec<u32> = model.jobs.keys().copied().collect();
        let own: Vec<u32> = live
            .iter()
            .copied()
            .filter(|j| model.jobs[j].session == session)
            .collect();
        let job = match next() % 8 {
            0 => (next() % 48) as u32,
            1..=3 if !own.is_empty() => own[next() as usize % own.len()],
            4 | 5 if front_before.is_some() => front_before.unwrap_or(0),
            _ if !live.is_empty() => live[next() as usize % live.len()],
            _ => (next() % 48) as u32,
        };
        // A connection of the job's, sometimes any number; to close, seldom its only one
        // (whose close ends the job).
        let slot = match model.jobs.get(&job) {
            Some(j) if next() % 8 != 0 => j.conns[next() as usize % j.conns.len()],
            _ => next() % 20,
        };
        let closing = match model.jobs.get(&job) {
            Some(j) if j.conns == [slot] && next() % (4 * calm) != 0 => 1 + next() % 20,
            _ => slot,
        };
        let typeahead_before = jobs.typeahead().len();
        // What the model says ended below the job or session this step ended.
        let (mut gone_jobs, mut gone_subs) = (Vec::new(), Vec::new());
        // Ends are rarer than the rest, so that deep trees form; a console that is filling up
        // ends a job instead of opening one (a calm one just opens none), so that
        // sub-sessions find room.
        let op = match next() % 64 {
            // (A calm one ends a job the deepest session does not hang off, if this step's
            // is one: with 16 jobs a console, of which sub-sessions get 8, a tree four deep
            // with a job at its end, where one more sub-session is refused, forms only
            // while the jobs off its way make room.)
            0..=9 if model.jobs.len() >= FILLING && calm > 1 && !model.above_deepest(job) => 8,
            0..=9 if model.jobs.len() >= FILLING && calm > 1 => 15,
            0..=9 if model.jobs.len() >= FILLING && next() % 2 == 0 => 8,
            0..=9 => 0,
            10..=14 => 2,
            15..=24 => 3,
            25..=31 => 5,
            32 => 7,
            33..=35 if next() % calm != 0 => 15,
            33 | 34 => 8,
            35 => 9,
            36..=40 => 10,
            41..=46 => 11,
            47 | 48 => 13,
            49 => 14,
            _ => 15,
        };
        let outs = match op {
            0 | 1 => {
                let room = if session == 0 {
                    MAX_JOBS
                } else {
                    MAX_JOBS - SESSION_0_ROOM
                };
                let may = model.live(session) && model.jobs.len() < room;
                let opened = jobs.open_in(session);
                assert_eq!(opened.is_ok(), may, "step {step}: {opened:?}");
                match opened {
                    Ok(id) => {
                        assert!(id != 0 && !model.jobs.contains_key(&id));
                        model.jobs.insert(id, ModelJob::new(session));
                    }
                    Err(_) => seen.refused_opens += 1,
                }
                Vec::new()
            }
            2 => {
                let may = model.jobs.get(&job).is_some_and(|j| {
                    model.sub_of(job).is_none() && model.depth(j.session) < SUBSESSION_DEPTH_MAX
                });
                let opened = jobs.open_subsession(job);
                assert_eq!(opened.is_ok(), may, "step {step}: {opened:?}");
                if model.jobs.get(&job).is_some_and(|j| {
                    model.sub_of(job).is_none() && model.depth(j.session) == SUBSESSION_DEPTH_MAX
                }) {
                    seen.too_deep += 1;
                }
                if let Ok(id) = opened {
                    assert!(id != 0 && !model.subs.contains_key(&id));
                    model.subs.insert(
                        id,
                        ModelSub {
                            parent: job,
                            front: None,
                            holds: false,
                        },
                    );
                    seen.deepest = seen.deepest.max(model.depth(id));
                }
                Vec::new()
            }
            3 | 4 => {
                let job = if next() % 4 == 0 { 0 } else { job };
                // Ruling A7 (1): only a job the session opened itself, or none.
                let may = if job == 0 {
                    model.live(session)
                } else {
                    model.jobs.get(&job).is_some_and(|j| j.session == session)
                };
                assert_eq!(jobs.owns(session, job), job != 0 && may, "step {step}");
                let moved = jobs.set_front_in(session, job);
                assert_eq!(moved.is_ok(), may, "step {step}: {moved:?}");
                let front = (job != 0).then_some(job);
                match moved {
                    Ok(outs) => {
                        match model.subs.get_mut(&session) {
                            Some(sub) => {
                                sub.front = front;
                                sub.holds |= front.is_some();
                            }
                            None => model.front = front,
                        }
                        outs
                    }
                    Err(r) => {
                        assert_eq!(r, Refused::NoSuchJob);
                        seen.refused_fronts += 1;
                        Vec::new()
                    }
                }
            }
            5 | 6 => {
                let m = next();
                let modes = Modes {
                    canonical: m & 1 != 0,
                    echo: m & 2 != 0,
                    keys_as_events: m & 4 != 0,
                    map_newline: m & 8 != 0,
                };
                let may = front_before == Some(job) && model.jobs[&job].conns.contains(&slot);
                let set = jobs.set_modes(job, slot, modes);
                assert_eq!(set.is_ok(), may, "step {step}: {set:?}");
                if may {
                    let j = model.jobs.get_mut(&job).unwrap();
                    if !j.setters.iter().any(|&(s, _)| s == slot) {
                        j.setters.push((slot, j.modes));
                    }
                    j.modes = modes;
                }
                set.unwrap_or_default()
            }
            7 => {
                let opened = jobs.open_input(job);
                assert_eq!(opened.is_ok(), front_before == Some(job), "step {step}");
                if opened.is_ok() {
                    model.jobs.get_mut(&job).unwrap().input_open = true;
                }
                Vec::new()
            }
            8 => {
                let mut outs = leftover(&mut jobs, &model, job, next(), seen, step);
                model.remove_job(job, &mut gone_jobs, &mut gone_subs);
                outs.extend(jobs.ended(job));
                outs
            }
            9 => {
                model.remove_sub(session, &mut gone_jobs, &mut gone_subs);
                jobs.session_ended(session)
            }
            10 => {
                let room = model
                    .jobs
                    .get(&job)
                    .is_some_and(|j| j.conns.len() < CONNS_PER_JOB);
                // `ConnectJob` comes from a session and reaches only a job that session
                // opened itself (ruling A7 (1)); `ConnectAgain` comes from the job.
                let (connected, may) = if step % 2 == 0 {
                    let own = model.jobs.get(&job).is_some_and(|j| j.session == session);
                    let foreign = model.jobs.contains_key(&job) && !own;
                    let connected = jobs.connect_in(session, job);
                    if foreign {
                        assert_eq!(connected, Err(Refused::NoSuchJob), "step {step}");
                        seen.foreign_connects += 1;
                    }
                    (connected, room && own)
                } else {
                    (jobs.connect(job), room)
                };
                assert_eq!(connected.is_ok(), may, "step {step}: {connected:?}");
                if let Ok(slot) = connected {
                    let j = model.jobs.get_mut(&job).unwrap();
                    assert!(!j.conns.contains(&slot));
                    j.conns.push(slot);
                }
                Vec::new()
            }
            // A connection closes; a job's last one ends it, as the program has it.
            11 | 12 if model.jobs.get(&job).is_some_and(|j| j.conns == [closing]) => {
                let mut outs = leftover(&mut jobs, &model, job, next(), seen, step);
                model.remove_job(job, &mut gone_jobs, &mut gone_subs);
                outs.extend(jobs.ended(job));
                outs
            }
            11 | 12 => {
                if let Some(j) = model.jobs.get_mut(&job)
                    && let Some(at) = j.conns.iter().position(|&s| s == closing)
                {
                    j.conns.remove(at);
                    if let Some(at) = j.setters.iter().position(|&(s, _)| s == closing) {
                        let (_, saved) = j.setters.remove(at);
                        match j.setters.get_mut(at) {
                            Some(above) => {
                                seen.handed_up += usize::from(above.1 != saved);
                                above.1 = saved;
                            }
                            None => {
                                seen.restored_modes += usize::from(j.modes != saved);
                                j.modes = saved;
                            }
                        }
                    }
                }
                jobs.conn_closed(job, closing)
            }
            13 => {
                match next() % 5 {
                    0 => {
                        jobs.input_closed(job);
                        if let Some(j) = model.jobs.get_mut(&job) {
                            j.input_open = false;
                        }
                    }
                    1 => {
                        jobs.stdin_closed(job);
                        if let Some(j) = model.jobs.get_mut(&job) {
                            j.stdin_open = false;
                        }
                    }
                    // `TakeInput` (phase 7.6 spec §5.5.1): any job's, in front or not.
                    // (The program calls it only when one waits.)
                    4 => {
                        if let Some(j) = model.jobs.get_mut(&job)
                            && j.pending > 0
                        {
                            jobs.taken(job);
                            j.pending -= 1;
                            seen.taken += 1;
                        }
                    }
                    2 => {
                        if jobs.borrow(job).is_ok() {
                            assert_eq!(front_before, Some(job), "step {step}");
                            assert!(jobs.borrowed(job));
                        }
                    }
                    _ => take_back(&mut jobs, seen, &model),
                }
                Vec::new()
            }
            14 => jobs.replies(&[next() as u8]),
            // A key: often one with a meaning of its own.
            _ => match next() % 3 {
                0 => {
                    let named = [
                        b"\x03", b"\x1a", b"\x1c", b"\x04", b"\x04", b"\x04", b"\r", b"a",
                    ];
                    jobs.key(named[next() as usize % named.len()])
                }
                _ => {
                    let len = (next() % 5) as usize;
                    let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
                    jobs.key(&bytes)
                }
            },
        };

        // The program's part (phase 7.6 spec §5.5): what went into a stdin is recorded as it
        // was written (all of it fits here), and a new stdin is made at Ctrl+D, or, now and
        // then, cannot be (`NoMemory`). The marks a key's input carries are its modes'.
        for o in &outs {
            match o {
                Out::Input {
                    job,
                    target,
                    bytes,
                    unseen,
                    raw,
                } => {
                    if op >= 15 {
                        assert_eq!(*raw, !in_force_before.canonical, "step {step}");
                        if in_force_before.canonical && !in_force_before.echo {
                            assert!(*unseen, "step {step}");
                        }
                    }
                    if op == 14 {
                        assert!(*raw, "step {step}: a reply is never cooked");
                    }
                    if *target == Target::Stdin {
                        jobs.delivered(*job, bytes.len(), *unseen, *raw);
                        if let Some(j) = model.jobs.get_mut(job) {
                            j.log.extend(bytes.iter().map(|&b| (b, *unseen, *raw)));
                            let over = j.log.len().saturating_sub(sumi_abi::STREAM_CAPACITY);
                            j.log.drain(..over);
                        }
                    }
                }
                Out::NewStdin { job } => {
                    let j = model.jobs.get_mut(job).unwrap();
                    assert!(j.pending < PENDING_MAX, "step {step}");
                    j.pending += 1;
                    j.log.clear();
                    if next() % 8 == 0 {
                        jobs.new_stdin_failed(*job);
                        j.pending -= 1;
                        j.stdin_open = false;
                        seen.new_stdin_failed += 1;
                    } else {
                        seen.new_stdins += 1;
                    }
                }
                Out::NoNewStdin { job } => {
                    let j = model.jobs.get_mut(job).unwrap();
                    assert_eq!(j.pending, PENDING_MAX, "step {step}");
                    j.log.clear();
                    j.stdin_open = false;
                    seen.queue_full += 1;
                }
                // Ctrl+C, Ctrl+\, Ctrl+Z (a key's, not a take-back's): the front's records
                // go (ruling 76-T5a-flush).
                Out::Event { .. } if op >= 15 => {
                    if let Some(j) = front_before.and_then(|f| model.jobs.get_mut(&f)) {
                        seen.flushed += j.log.len();
                        j.log.clear();
                    }
                }
                _ => {}
            }
        }

        let (event_session, front) = model.effective();
        assert_eq!(jobs.effective_front(), front, "step {step}");
        assert_eq!(jobs.event_session(), event_session, "step {step}");
        let (mut closed_jobs, mut closed_subs, mut restored) = (Vec::new(), Vec::new(), Vec::new());
        for o in &outs {
            match o {
                Out::Input { job, .. } => {
                    assert_eq!(
                        Some(*job),
                        front,
                        "step {step}: input to a job not in front"
                    );
                    if model.jobs[job].session != 0 {
                        seen.inner_inputs += 1;
                    }
                }
                Out::CloseStdin { job } | Out::NewStdin { job } | Out::NoNewStdin { job } => {
                    assert_eq!(Some(*job), front, "step {step}");
                }
                Out::Event { session, .. } => {
                    assert_eq!(
                        *session, event_session,
                        "step {step}: another session's event"
                    );
                    if *session != 0 {
                        seen.inner_events += 1;
                    }
                }
                Out::CloseJob { job, .. } => closed_jobs.push(*job),
                Out::CloseSession { session } => closed_subs.push(*session),
                Out::Restore { job } => restored.push(*job),
                Out::Echo(_) | Out::EndBorrow => {}
            }
        }
        // What ended took exactly what was below it, each told once.
        gone_jobs.sort_unstable();
        gone_subs.sort_unstable();
        closed_jobs.sort_unstable();
        closed_subs.sort_unstable();
        assert_eq!(closed_jobs, gone_jobs, "step {step}");
        assert_eq!(closed_subs, gone_subs, "step {step}");
        seen.closed_jobs += closed_jobs.len();
        seen.closed_sessions += closed_subs.len();
        // D10: restored exactly when the job the keys went to is gone.
        let ended_front = front_before.filter(|f| !model.jobs.contains_key(f));
        assert_eq!(restored, Vec::from_iter(ended_front), "step {step}");
        seen.restores += restored.len();

        // The tree is the model's, and within its bounds (D13).
        assert_eq!(jobs.ids(), Vec::from_iter(model.jobs.keys().copied()));
        assert_eq!(jobs.sessions(), Vec::from_iter(model.subs.keys().copied()));
        assert!(jobs.ids().len() <= MAX_JOBS);
        for (&id, j) in &model.jobs {
            assert_eq!(jobs.session_of(id), Some(j.session), "step {step}");
            assert_eq!(jobs.job_modes(id), Some(j.modes), "step {step}: job {id}");
            assert!(j.setters.len() <= j.conns.len() && j.conns.len() <= CONNS_PER_JOB);
        }
        for &id in model.subs.keys() {
            assert!(model.depth(id) <= SUBSESSION_DEPTH_MAX, "step {step}");
            assert_eq!(jobs.front_of(id), model.subs[&id].front, "step {step}");
        }
        assert_eq!(jobs.front(), model.front, "step {step}");
        let inner = model.jobs.values().filter(|j| j.session != 0).count();
        assert!(inner <= MAX_JOBS - SESSION_0_ROOM, "step {step}");
        // The modes in force are the effective front's.
        let in_force = front.map_or(Modes::COOKED, |f| model.jobs[&f].modes);
        assert_eq!(jobs.modes(), in_force, "step {step}");
        // The type-ahead is bounded and waits only while nothing is in front; a borrow is the
        // effective front's.
        assert!(jobs.typeahead().len() <= TYPEAHEAD_MAX);
        assert!(
            jobs.typeahead().is_empty() || front.is_none(),
            "step {step}"
        );
        // Ruling A8: a sub-session that ends with keys waiting hands them to what is in front
        // then.
        if op == 9 && typeahead_before != 0 && jobs.typeahead().is_empty() {
            assert!(front.is_some(), "step {step}");
            seen.typeahead_handed_on += 1;
        }
        assert!(
            jobs.borrower().is_none_or(|b| Some(b) == front),
            "step {step}"
        );
    }
}

/// The screen is taken back: the interrupt is for the session of the job that held it.
fn take_back(jobs: &mut Jobs, seen: &mut Seen, model: &Model) {
    let borrower = jobs.borrower();
    for o in jobs.taken_back() {
        let owner = borrower.map(|b| model.jobs[&b].session);
        match o {
            Out::Event { session, event } => {
                assert_eq!(Some(session), owner);
                assert_eq!(event, SessionEvent::Interrupt);
                if session != 0 {
                    seen.inner_events += 1;
                }
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(jobs.borrower(), None);
}

/// Spec §9.2: only the job in front may borrow the screen; the borrow is its until it ends
/// (the borrow ends with it, §12.5) or the screen is taken back (its session gets an
/// interrupt, §9.5).
#[test]
fn return_and_forced_reclamation_are_distinct() {
    let mut jobs = Jobs::new();
    let id = jobs.open().unwrap();
    jobs.set_front(id).unwrap();
    assert!(jobs.borrowed(id));
    jobs.returned();
    assert!(jobs.borrow(id).is_ok());
    assert!(jobs.borrowed(id));
    assert!(!jobs.taken_back().is_empty());
    assert!(jobs.borrow(id).is_err());
}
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
    assert_eq!(jobs.taken_back(), [interrupt(0)]);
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

/// The jobs and sub-sessions `outs` says to close, each list sorted.
fn closed(outs: &[Out]) -> (Vec<u32>, Vec<u32>) {
    let mut jobs: Vec<u32> = outs
        .iter()
        .filter_map(|o| match o {
            Out::CloseJob { job, .. } => Some(*job),
            _ => None,
        })
        .collect();
    let mut sessions: Vec<u32> = outs
        .iter()
        .filter_map(|o| match o {
            Out::CloseSession { session } => Some(*session),
            _ => None,
        })
        .collect();
    jobs.sort_unstable();
    sessions.sort_unstable();
    (jobs, sessions)
}

/// Phase 7.5b spec §5.1: `ConnectAgain` (and `ConnectJob`) give a job another connection, each
/// in a slot of its own, at most [`CONNS_PER_JOB`] at once; one that closed makes room, and
/// its slot is not the next one given.
#[test]
fn connect_again_bounded_by_conns_per_job() {
    let mut jobs = Jobs::new();
    let job = jobs.open().unwrap();
    // The job's first connection, `OpenJob`'s, is slot 0.
    let mut slots = vec![0u64];
    for _ in 1..CONNS_PER_JOB {
        let slot = jobs.connect(job).unwrap();
        assert!(!slots.contains(&slot), "slot {slot} given twice");
        slots.push(slot);
    }
    // Phase 7.6 spec §5.5.5 (ruling 76-D32): 64, so a pipeline of more than 15 stages has a
    // terminal for each.
    assert_eq!(slots.len(), 64);
    assert_eq!(jobs.connect(job), Err(Refused::Busy));
    // Another job's connections are its own; no job, no connection.
    let other = jobs.open().unwrap();
    assert_eq!(jobs.connect(other), Ok(1));
    assert_eq!(jobs.connect(99), Err(Refused::NoSuchJob));
    // One closes: room for one more, and no more.
    let closing = slots.remove(3);
    assert!(jobs.conn_closed(job, closing).is_empty());
    let again = jobs.connect(job).unwrap();
    assert!(again != closing && !slots.contains(&again), "slot {again}");
    slots.push(again);
    assert_eq!(jobs.connect(job), Err(Refused::Busy));
    // Round all the slots there are and further: never one in use, never the one just closed.
    for _ in 0..3 * CONN_SLOTS {
        let closing = slots.remove(0);
        jobs.conn_closed(job, closing);
        let slot = jobs.connect(job).unwrap();
        assert!(slot < CONN_SLOTS && slot != closing && !slots.contains(&slot));
        slots.push(slot);
    }
    assert_eq!(jobs.connect(job), Err(Refused::Busy));
    // A sub-session's job has the same bound.
    let sub = jobs.open_subsession(job).unwrap();
    let inner = jobs.open_in(sub).unwrap();
    for _ in 1..CONNS_PER_JOB {
        jobs.connect(inner).unwrap();
    }
    assert_eq!(jobs.connect(inner), Err(Refused::Busy));
    // A job that ended has none.
    jobs.ended(inner);
    assert_eq!(jobs.connect(inner), Err(Refused::NoSuchJob));
}

/// Phase 7.5b spec §5.5 (invariant D9): the effective front is session 0's front job, then,
/// while that job has a sub-session that has put a job in front, that job, and so on down. The
/// modes in force are its.
#[test]
fn subsession_front_is_effective() {
    let mut jobs = Jobs::new();
    assert_eq!(jobs.effective_front(), None);
    let (outer, sub) = nested(&mut jobs);
    assert_ne!(sub, 0);
    assert_eq!(jobs.sessions(), [sub]);
    // Opened, and a job opened in it, but nothing put in front: the parent job stays effective.
    assert_eq!(jobs.effective_front(), Some(outer));
    let inner = jobs.open_in(sub).unwrap();
    assert_eq!(jobs.session_of(inner), Some(sub));
    assert_eq!(jobs.session_of(outer), Some(0));
    assert_eq!(jobs.set_front_in(sub, 0), Ok(Vec::new()));
    assert_eq!(jobs.effective_front(), Some(outer));
    // Its first job in front: that one is effective. Session 0's own front is still the job
    // the sub-session hangs off.
    jobs.set_front_in(sub, inner).unwrap();
    assert_eq!(jobs.effective_front(), Some(inner));
    assert_eq!(jobs.front(), Some(outer));
    assert_eq!(jobs.front_of(sub), Some(inner));
    assert_eq!(jobs.front_of(0), Some(outer));
    jobs.set_modes(inner, 0, Modes::RAW).unwrap();
    assert_eq!(jobs.modes(), Modes::RAW);
    assert_eq!(jobs.job_modes(outer), Some(Modes::COOKED));
    // A sub-session of the inner job: two levels down.
    let sub2 = jobs.open_subsession(inner).unwrap();
    let deep = jobs.open_in(sub2).unwrap();
    assert_eq!(jobs.effective_front(), Some(inner));
    jobs.set_front_in(sub2, deep).unwrap();
    assert_eq!(jobs.effective_front(), Some(deep));
    assert_eq!(jobs.modes(), Modes::COOKED);
    // Session 0 puts another job in front: nothing below the old one is effective, whatever
    // the sub-sessions there do.
    let other = jobs.open().unwrap();
    jobs.set_front(other).unwrap();
    assert_eq!(jobs.effective_front(), Some(other));
    assert_eq!(jobs.set_front_in(sub2, 0), Ok(Vec::new()));
    assert_eq!(jobs.set_front_in(sub, 0), Ok(Vec::new()));
    assert_eq!(jobs.set_front_in(sub, inner), Ok(Vec::new()));
    assert_eq!(jobs.effective_front(), Some(other));
    // Back to the first: the way down is followed again, to a sub-session that holds the
    // front with nothing in it (ruling A8), then to its job.
    jobs.set_front(outer).unwrap();
    assert_eq!(jobs.effective_front(), None);
    assert_eq!(jobs.modes(), Modes::COOKED);
    jobs.set_front_in(sub2, deep).unwrap();
    assert_eq!(jobs.effective_front(), Some(deep));
    // Nothing in front in session 0: nothing is.
    jobs.set_front(0).unwrap();
    assert_eq!(jobs.effective_front(), None);
    assert_eq!(jobs.front_of(sub2), Some(deep));
    assert_eq!(jobs.front_of(99), None);
}

/// Review Focus 4 (phase 7.5b): Ctrl+C in a shell inside a shell is an event for the innermost
/// session that owns the program in front, never for session 0, whose shell would kill the
/// inner one. A sub-session that never put a job in front leaves the events to its parent
/// job's session; one that did keeps them after that job ended (ruling A8).
#[test]
fn events_go_to_the_innermost_session() {
    let mut jobs = Jobs::new();
    // No job at all, then the outer front J with a sub-session S opened and never fronted:
    // session 0's.
    assert_eq!(jobs.key(b"\x03"), [interrupt(0)]);
    let (outer, sub) = nested(&mut jobs);
    let inner = jobs.open_in(sub).unwrap();
    assert_eq!(jobs.event_session(), 0);
    assert_eq!(jobs.key(b"\x03"), [interrupt(0)]);
    // S fronts K: S's event, not session 0's. So are Ctrl+Z and Ctrl+\.
    jobs.set_front_in(sub, inner).unwrap();
    assert_eq!(jobs.event_session(), sub);
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    for (key, event) in [
        (b"\x1a", SessionEvent::Suspend),
        (b"\x1c", SessionEvent::Quit),
    ] {
        assert_eq!(
            jobs.key(key),
            [Out::Event {
                session: sub,
                event
            }]
        );
    }
    // An inner prompt in front, raw: Ctrl+C is its editor's key, and nobody's event.
    jobs.set_modes(inner, 0, Modes::RAW).unwrap();
    let outs = jobs.key(b"\x03");
    assert_eq!(got(&outs, inner, Target::Stdin), b"\x03");
    assert_eq!(outs.len(), 1);
    jobs.set_modes(inner, 0, Modes::COOKED).unwrap();
    // Two levels down: the innermost.
    let sub2 = jobs.open_subsession(inner).unwrap();
    let deep = jobs.open_in(sub2).unwrap();
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    jobs.set_front_in(sub2, deep).unwrap();
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub2)]);
    assert_eq!(
        jobs.ended(deep),
        [Out::Restore { job: deep }],
        "the innermost front job ends"
    );
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub2)], "ruling A8");
    assert_eq!(
        jobs.session_ended(sub2),
        [Out::CloseSession { session: sub2 }]
    );
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    // After S's front job ended, and with none put in front: still S's (ruling A8: the moment
    // between an inner command and the inner prompt).
    assert_eq!(jobs.ended(inner), [Out::Restore { job: inner }]);
    assert_eq!(jobs.event_session(), sub);
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    let next = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, next).unwrap();
    jobs.set_front_in(sub, 0).unwrap();
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    // Session 0 fronts another job: its own events again; the sub-session of a job behind
    // gets none, whatever it puts in front.
    let other = jobs.open().unwrap();
    jobs.set_front(other).unwrap();
    jobs.set_front_in(sub, next).unwrap();
    assert_eq!(jobs.key(b"\x03"), [interrupt(0)]);
    // S ended: session 0's.
    jobs.set_front(outer).unwrap();
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    jobs.session_ended(sub);
    assert_eq!(jobs.event_session(), 0);
    assert_eq!(jobs.key(b"\x03"), [interrupt(0)]);
}

/// Invariant D9 with sub-sessions: keys, the terminal's replies and Ctrl+D reach only the
/// effective front: not the job its sub-session hangs off, not another job of the
/// sub-session, not a job behind, and not the front job of a sub-session behind.
#[test]
fn keys_reach_only_the_effective_front() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let behind = jobs.open().unwrap();
    let inner = jobs.open_in(sub).unwrap();
    let second = jobs.open_in(sub).unwrap();
    // Before the sub-session puts a job in front, its parent job reads.
    let outs = type_text(&mut jobs, "a\r");
    assert_eq!(got(&outs, outer, Target::Stdin), b"a\n");
    assert_eq!(inputs(&outs), 1);
    jobs.set_front_in(sub, inner).unwrap();
    let outs = type_text(&mut jobs, "ls\r");
    assert_eq!(got(&outs, inner, Target::Stdin), b"ls\n");
    assert_eq!(inputs(&outs), 1, "the inner front job alone");
    assert_eq!(
        jobs.key(b"\x04"),
        [Out::CloseStdin { job: inner }, Out::NewStdin { job: inner }]
    );
    // Another job of the sub-session in front: the replies and an `OpenInput` stream are its.
    jobs.set_front_in(sub, second).unwrap();
    let outs = jobs.replies(b"\x1b[3;5R");
    assert_eq!(got(&outs, second, Target::Stdin), b"\x1b[3;5R");
    assert_eq!(inputs(&outs), 1);
    jobs.open_input(second).unwrap();
    let outs = type_text(&mut jobs, "q\r");
    assert_eq!(got(&outs, second, Target::OpenInput), b"q\n");
    assert_eq!(inputs(&outs), 1);
    // A program of a job behind opens a sub-session and puts a job of it in front: it reads
    // nothing, and may not open an input stream.
    let hidden = jobs.open_subsession(behind).unwrap();
    let spy = jobs.open_in(hidden).unwrap();
    assert_eq!(jobs.set_front_in(hidden, spy), Ok(Vec::new()));
    assert_eq!(jobs.open_input(spy), Err(Refused::NotInFront));
    let outs = type_text(&mut jobs, "secret\r");
    assert_eq!(got(&outs, second, Target::OpenInput), b"secret\n");
    assert_eq!(inputs(&outs), 1, "nothing for the sub-session behind");
    assert_eq!(jobs.replies(b"\x1b[?6c").len(), 1);
    // The sub-session holds the front with nothing in it: the keys wait; nobody reads them.
    jobs.set_front_in(sub, 0).unwrap();
    assert_eq!(inputs(&type_text(&mut jobs, "w\r")), 0);
    assert!(jobs.key(b"\x04").is_empty());
    assert!(jobs.replies(b"\x1b[?6c").is_empty());
    assert_eq!(jobs.typeahead(), b"w\n");
}

/// Invariant D9 with sub-sessions: `SetModes`, `OpenInput` and `Borrow` are taken only from
/// the effective front; the job a sub-session hangs off is not it once the sub-session has
/// put a job in front, though it is session 0's front job.
#[test]
fn mode_change_only_from_the_effective_front() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let inner = jobs.open_in(sub).unwrap();
    let echo_off = Modes {
        echo: false,
        ..Modes::COOKED
    };
    // Before the sub-session's first front, the parent job is in front.
    assert_eq!(
        jobs.set_modes(inner, 0, Modes::RAW),
        Err(Refused::NotInFront)
    );
    assert_eq!(jobs.set_modes(outer, 0, echo_off), Ok(Vec::new()));
    assert_eq!(jobs.modes(), echo_off);
    jobs.set_front_in(sub, inner).unwrap();
    // Now the inner job is.
    assert_eq!(
        jobs.set_modes(outer, 0, Modes::RAW),
        Err(Refused::NotInFront)
    );
    assert_eq!(jobs.open_input(outer), Err(Refused::NotInFront));
    assert_eq!(jobs.borrow(outer), Err(Refused::NotInFront));
    assert!(!jobs.borrowed(outer));
    assert_eq!(jobs.modes(), Modes::COOKED, "the inner job's");
    assert_eq!(jobs.set_modes(inner, 0, Modes::RAW), Ok(Vec::new()));
    assert_eq!(jobs.modes(), Modes::RAW);
    assert_eq!(jobs.job_modes(outer), Some(echo_off), "its own, kept");
    assert_eq!(jobs.open_input(inner), Ok(()));
    assert_eq!(jobs.borrow(inner), Ok(()));
    assert!(jobs.borrowed(inner));
    // A connection the job does not have changes nothing.
    assert_eq!(
        jobs.set_modes(inner, 7, Modes::COOKED),
        Err(Refused::NoSuchJob)
    );
    assert_eq!(jobs.modes(), Modes::RAW);
    // The sub-session holds the front with nothing in it: nobody is in front, the borrow
    // ends, and the modes in force are cooked.
    assert_eq!(jobs.set_front_in(sub, 0).unwrap(), [Out::EndBorrow]);
    assert_eq!(jobs.modes(), Modes::COOKED);
    for job in [outer, inner] {
        assert_eq!(jobs.set_modes(job, 0, Modes::RAW), Err(Refused::NotInFront));
        assert_eq!(jobs.open_input(job), Err(Refused::NotInFront));
        assert_eq!(jobs.borrow(job), Err(Refused::NotInFront));
        assert!(!jobs.borrowed(job));
    }
    // The sub-session ends: the parent job is in front again, with the modes it had.
    jobs.session_ended(sub);
    assert_eq!(jobs.modes(), echo_off);
    assert_eq!(jobs.set_modes(outer, 0, Modes::COOKED), Ok(Vec::new()));
}

/// Invariant D13: a sub-session ends with the job it hangs off. Its jobs end as in a hang-up
/// (the program closes their streams and connections), so do the sub-sessions below them, and
/// the terminal is restored if the job the keys went to was among them (D10).
#[test]
fn subsession_ends_with_its_parent_job() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let (a, b) = (jobs.open_in(sub).unwrap(), jobs.open_in(sub).unwrap());
    let sub2 = jobs.open_subsession(a).unwrap();
    let c = jobs.open_in(sub2).unwrap();
    jobs.set_front_in(sub, a).unwrap();
    jobs.set_front_in(sub2, c).unwrap();
    jobs.set_modes(c, 0, Modes::RAW).unwrap();
    assert_eq!(jobs.effective_front(), Some(c));
    // The parent job's last connection closes.
    assert_eq!(
        jobs.ended(outer),
        [
            close_job(a),
            close_job(b),
            Out::CloseSession { session: sub },
            Out::CloseJob {
                job: c,
                map_newline: false
            },
            Out::CloseSession { session: sub2 },
            Out::Restore { job: c },
        ]
    );
    assert!(jobs.ids().is_empty());
    assert!(jobs.sessions().is_empty());
    assert_eq!(jobs.effective_front(), None);
    assert_eq!(jobs.event_session(), 0);
    assert_eq!(jobs.modes(), Modes::COOKED);
    // The sub-session that ended names nothing any more.
    assert_eq!(jobs.open_in(sub), Err(Refused::NoSuchJob));
    assert_eq!(jobs.set_front_in(sub, 0), Err(Refused::NoSuchJob));
    assert_eq!(jobs.front_of(sub), None);

    // A parent job that ends behind takes its sub-session too, and restores nothing.
    let front = jobs.open().unwrap();
    jobs.set_front(front).unwrap();
    let behind = jobs.open().unwrap();
    let s = jobs.open_subsession(behind).unwrap();
    let k = jobs.open_in(s).unwrap();
    jobs.set_front_in(s, k).unwrap();
    assert_eq!(
        jobs.ended(behind),
        [close_job(k), Out::CloseSession { session: s }]
    );
    assert_eq!(jobs.effective_front(), Some(front));
    assert_eq!(jobs.ids(), [front]);

    // An inner job that ends takes only what is below it; its sub-session, which held the
    // front, goes, and its own session holds the front with nothing in it.
    let s1 = jobs.open_subsession(front).unwrap();
    let (x, y) = (jobs.open_in(s1).unwrap(), jobs.open_in(s1).unwrap());
    let s2 = jobs.open_subsession(x).unwrap();
    let z = jobs.open_in(s2).unwrap();
    jobs.set_front_in(s1, x).unwrap();
    jobs.set_front_in(s2, z).unwrap();
    assert_eq!(
        jobs.ended(x),
        [
            close_job(z),
            Out::CloseSession { session: s2 },
            Out::Restore { job: z },
        ]
    );
    assert_eq!(jobs.ids(), [front, y]);
    assert_eq!(jobs.sessions(), [s1]);
    assert_eq!(jobs.effective_front(), None);
    assert_eq!(jobs.event_session(), s1);
    // The console's own hang-up takes everything.
    let mut gone = jobs.hang_up();
    gone.sort_unstable();
    assert_eq!(gone, [front, y]);
    assert!(jobs.sessions().is_empty());
}

/// Invariant D13: a sub-session ends when its connection closes (the inner shell exited, or
/// was killed). Its jobs end as in a hang-up, the terminal is restored if one of them was in
/// front, and the front falls back to the job it hung off, with that job's own modes.
#[test]
fn subsession_hangup_returns_the_front() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let inner = jobs.open_in(sub).unwrap();
    let idle = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, inner).unwrap();
    jobs.set_modes(inner, 0, Modes::RAW).unwrap();
    assert_eq!(
        jobs.session_ended(sub),
        [
            Out::CloseJob {
                job: inner,
                map_newline: false
            },
            close_job(idle),
            Out::CloseSession { session: sub },
            Out::Restore { job: inner },
        ]
    );
    assert_eq!(jobs.ids(), [outer]);
    assert_eq!(jobs.effective_front(), Some(outer));
    assert_eq!(jobs.front(), Some(outer));
    assert_eq!(jobs.event_session(), 0);
    assert_eq!(jobs.modes(), Modes::COOKED);
    let outs = type_text(&mut jobs, "x\r");
    assert_eq!(got(&outs, outer, Target::Stdin), b"x\n");
    // Ended once: again is nothing. Session 0 does not end this way (its end is the hang-up).
    assert_eq!(jobs.session_ended(sub), []);
    assert_eq!(jobs.session_ended(0), []);
    assert_eq!(jobs.ids(), [outer]);

    // A raw parent job (a full-screen program that ran a shell) gets the line typed so far,
    // as any raw job put in front does; one typed unseen is dropped.
    jobs.set_modes(outer, 0, Modes::RAW).unwrap();
    let sub = jobs.open_subsession(outer).unwrap();
    let inner = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, inner).unwrap();
    type_text(&mut jobs, "ab");
    let outs = jobs.session_ended(sub);
    assert_eq!(got(&outs, outer, Target::Stdin), b"ab");
    let sub = jobs.open_subsession(outer).unwrap();
    let inner = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, inner).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(inner, 0, unseen).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(inputs(&jobs.session_ended(sub)), 0);

    // A sub-session that never put a job in front, and one of a job behind, end with nothing
    // restored and the front where it was.
    let sub = jobs.open_subsession(outer).unwrap();
    let never = jobs.open_in(sub).unwrap();
    assert_eq!(
        jobs.session_ended(sub),
        [close_job(never), Out::CloseSession { session: sub }]
    );
    let behind = jobs.open().unwrap();
    let sub = jobs.open_subsession(behind).unwrap();
    let k = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, k).unwrap();
    assert_eq!(
        jobs.session_ended(sub),
        [close_job(k), Out::CloseSession { session: sub }]
    );
    assert_eq!(jobs.effective_front(), Some(outer));
    assert_eq!(jobs.ids(), [outer, behind]);
}

/// Invariant D13: sub-sessions are at most [`SUBSESSION_DEPTH_MAX`] (4) below the console's
/// own session; a fifth level is `Busy`.
#[test]
fn subsession_depth_bounded() {
    assert_eq!(SUBSESSION_DEPTH_MAX, 4);
    let mut jobs = Jobs::new();
    let mut job = jobs.open().unwrap();
    jobs.set_front(job).unwrap();
    let mut subs = Vec::new();
    let mut parents = Vec::new();
    for _ in 0..SUBSESSION_DEPTH_MAX {
        let sub = jobs.open_subsession(job).unwrap();
        assert!(sub != 0 && !subs.contains(&sub));
        subs.push(sub);
        parents.push(job);
        job = jobs.open_in(sub).unwrap();
        jobs.set_front_in(sub, job).unwrap();
    }
    assert_eq!(jobs.sessions().len(), 4);
    assert_eq!(jobs.open_subsession(job), Err(Refused::Busy));
    assert_eq!(jobs.sessions().len(), 4);
    // The deepest session works as any: its front job is the effective one, its events its own.
    assert_eq!(jobs.effective_front(), Some(job));
    assert_eq!(jobs.event_session(), subs[3]);
    // Another job of the deepest session is as deep.
    let sibling = jobs.open_in(subs[3]).unwrap();
    assert_eq!(jobs.open_subsession(sibling), Err(Refused::Busy));
    // No job, no sub-session.
    assert_eq!(jobs.open_subsession(999), Err(Refused::NoSuchJob));
    assert_eq!(jobs.open_subsession(0), Err(Refused::NoSuchJob));
    // The deepest ends: its level is free again.
    jobs.session_ended(subs[3]);
    let again = jobs.open_subsession(parents[3]).unwrap();
    assert!(!subs.contains(&again), "numbers are not reused at once");
    let job = jobs.open_in(again).unwrap();
    assert_eq!(jobs.open_subsession(job), Err(Refused::Busy));
}

/// Ruling A7 (2) (invariant D13): a job has at most one sub-session at a time, which bounds
/// the sub-sessions by the console's jobs.
#[test]
fn one_subsession_per_job() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    assert_eq!(jobs.open_subsession(outer), Err(Refused::Busy));
    let other = jobs.open().unwrap();
    let sub_other = jobs.open_subsession(other).unwrap();
    assert!(sub_other != sub && sub_other != 0);
    assert_eq!(jobs.sessions(), [sub, sub_other]);
    // The first ended: the job may have another, under a number not used before.
    jobs.session_ended(sub);
    let again = jobs.open_subsession(outer).unwrap();
    assert!(again != sub && again != sub_other && again != 0);
    assert_eq!(jobs.open_subsession(outer), Err(Refused::Busy));
    // Every job of a full console with a sub-session: as many as jobs, never more.
    while jobs.open().is_ok() {}
    assert_eq!(jobs.ids().len(), MAX_JOBS);
    for job in jobs.ids() {
        let _ = jobs.open_subsession(job);
        assert_eq!(jobs.open_subsession(job), Err(Refused::Busy));
    }
    assert_eq!(jobs.sessions().len(), MAX_JOBS);
}

/// Invariant D13: sub-sessions' jobs are the console's: numbered with them, and counted in
/// its [`MAX_JOBS`] (16). A sub-session itself takes no job's place.
#[test]
fn subsessions_share_max_jobs() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let a = jobs.open_in(sub).unwrap();
    let b = jobs.open().unwrap();
    let c = jobs.open_in(sub).unwrap();
    let mut all = vec![outer, a, b, c];
    all.dedup();
    assert_eq!(jobs.ids(), all, "one numbering, no number twice");
    assert!(!all.contains(&0));
    assert_eq!(jobs.open_in(99), Err(Refused::NoSuchJob), "no such session");
    // Session 0 fills the console: the sub-session cannot open a job either.
    while jobs.open().is_ok() {}
    assert_eq!(jobs.ids().len(), MAX_JOBS);
    assert_eq!(jobs.open(), Err(Refused::Full));
    assert_eq!(jobs.open_in(sub), Err(Refused::Busy));
    // A sub-session is not a job: a full console still opens one.
    let sub_b = jobs.open_subsession(b).unwrap();
    assert_eq!(jobs.open_in(sub_b), Err(Refused::Busy));
    assert_eq!(jobs.ids().len(), MAX_JOBS);
    // The first sub-session's two jobs end with it: room for two of session 0's.
    jobs.session_ended(sub);
    assert_eq!(jobs.ids().len(), MAX_JOBS - 2);
    jobs.open().unwrap();
    jobs.open().unwrap();
    assert_eq!(jobs.open(), Err(Refused::Full));
}

/// Ruling A7 (3) (invariant D13): `OpenJob` on a sub-session is `Busy` when fewer than
/// [`SESSION_0_ROOM`] (8) of the console's jobs would be left free, so no program can stop
/// the login shell from starting anything.
#[test]
fn subsessions_leave_session_0_room() {
    assert_eq!(SESSION_0_ROOM, 8);
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let mut inner = Vec::new();
    while let Ok(job) = jobs.open_in(sub) {
        inner.push(job);
    }
    assert_eq!(jobs.open_in(sub), Err(Refused::Busy));
    // 8 jobs, the parent job among them: 8 are left, and session 0 gets every one.
    assert_eq!(
        (MAX_JOBS, jobs.ids().len()),
        (16, MAX_JOBS - SESSION_0_ROOM)
    );
    assert_eq!(inner.len(), 7);
    let own: Vec<u32> = (0..SESSION_0_ROOM).map(|_| jobs.open().unwrap()).collect();
    assert_eq!(jobs.open(), Err(Refused::Full));
    // A nested sub-session is held to the same room.
    let deeper = jobs.open_subsession(inner[0]).unwrap();
    assert_eq!(jobs.open_in(deeper), Err(Refused::Busy));
    // Session 0's jobs end one by one: only once 8 would be left again may a sub-session open.
    for &job in &own {
        assert_eq!(jobs.open_in(sub), Err(Refused::Busy));
        jobs.ended(job);
    }
    assert_eq!(jobs.open_in(deeper), Err(Refused::Busy));
    jobs.ended(inner[5]);
    let job = jobs.open_in(deeper).unwrap();
    assert_eq!(jobs.session_of(job), Some(deeper));
    assert_eq!(jobs.open_in(sub), Err(Refused::Busy));
    assert_eq!(jobs.ids().len(), MAX_JOBS - SESSION_0_ROOM);
    assert!(jobs.ids().contains(&outer));
}

/// Ruling A7 (1), a security rule (invariants D9, D13): a session's requests reach only the
/// jobs it opened itself. A sub-session can neither connect to nor put in front its parent
/// job, another job of the session above, a sibling sub-session's job or a nested
/// sub-session's; nor can session 0 reach a sub-session's. Else a background program could
/// read the keys typed for another job, a password among them.
#[test]
fn subsession_cannot_reach_another_sessions_job() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let own = jobs.open_in(sub).unwrap();
    let other = jobs.open().unwrap();
    let sibling = jobs.open_subsession(other).unwrap();
    let sibling_job = jobs.open_in(sibling).unwrap();
    let below = jobs.open_subsession(own).unwrap();
    let below_job = jobs.open_in(below).unwrap();
    // Its own job: both.
    assert!(jobs.owns(sub, own));
    jobs.set_front_in(sub, own).unwrap();
    // Any other: neither. `owns` is what `ConnectJob` asks.
    for job in [outer, other, sibling_job, below_job, 999] {
        assert!(!jobs.owns(sub, job), "job {job}");
        assert_eq!(
            jobs.set_front_in(sub, job),
            Err(Refused::NoSuchJob),
            "job {job}"
        );
    }
    assert!(!jobs.owns(sub, 0));
    assert_eq!(jobs.front_of(sub), Some(own));
    assert_eq!(jobs.effective_front(), Some(own));
    // Session 0 reaches its own jobs, and no sub-session's.
    assert!(jobs.owns(0, outer) && jobs.owns(0, other));
    for job in [own, sibling_job, below_job] {
        assert!(!jobs.owns(0, job), "job {job}");
        assert_eq!(jobs.set_front(job), Err(Refused::NoSuchJob), "job {job}");
    }
    assert_eq!(jobs.front(), Some(outer));
    // What the rule keeps: session 0 puts `other` in front, where a password is typed. The
    // sub-session of the job now behind can put that job in front of nothing, and reads none
    // of it.
    jobs.set_front(other).unwrap();
    let unseen = Modes {
        echo: false,
        ..Modes::COOKED
    };
    jobs.set_modes(other, 0, unseen).unwrap();
    assert_eq!(jobs.set_front_in(sub, other), Err(Refused::NoSuchJob));
    assert_eq!(jobs.set_front_in(sub, own), Ok(Vec::new()));
    let outs = type_text(&mut jobs, "secret\r");
    assert_eq!(got(&outs, other, Target::Stdin), b"secret\n");
    assert_eq!(inputs(&outs), 1);
    // A session that ended reaches nothing.
    jobs.session_ended(sub);
    assert!(!jobs.owns(sub, own) && !jobs.owns(sub, outer));
    assert_eq!(jobs.set_front_in(sub, own), Err(Refused::NoSuchJob));
    assert_eq!(jobs.set_front_in(sub, outer), Err(Refused::NoSuchJob));
}

/// Ruling A8: a sub-session that has put a job in front holds the front until it ends. In the
/// moment between an inner command's end and the inner prompt, keys wait in the type-ahead
/// for the sub-session's next front job (not for its parent job's stdin, which the inner shell
/// does not read), and Ctrl+C is the sub-session's. When it ends, its parent job gets what
/// waits.
#[test]
fn typeahead_in_a_subsession_gap_reaches_its_next_front() {
    let mut jobs = Jobs::new();
    let (outer, sub) = nested(&mut jobs);
    let shell = jobs.open_in(sub).unwrap();
    let command = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, command).unwrap();
    // The command ends; the inner shell has not put its own job in front yet.
    assert_eq!(jobs.ended(command), [Out::Restore { job: command }]);
    assert_eq!(jobs.effective_front(), None);
    let mut outs = type_text(&mut jobs, "pwd\rec");
    assert_eq!(jobs.typeahead(), b"pwd\n");
    // Ctrl+C in the gap is the inner shell's, and drops the line being typed, as ever, and
    // the type-ahead (ruling 76-T5a-flush).
    assert_eq!(jobs.key(b"\x03"), [interrupt(sub)]);
    assert!(jobs.typeahead().is_empty());
    outs.extend(type_text(&mut jobs, "ls\rho"));
    assert_eq!(jobs.typeahead(), b"ls\n");
    assert_eq!(inputs(&outs), 0, "nothing for the parent job");
    // The inner shell's own job comes in front: the type-ahead first, then, as its editor
    // turns raw, the line being typed.
    let outs = jobs.set_front_in(sub, shell).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"ls\n");
    assert_eq!(inputs(&outs), 1);
    assert!(jobs.typeahead().is_empty());
    let outs = jobs.set_modes(shell, 0, Modes::RAW).unwrap();
    assert_eq!(got(&outs, shell, Target::Stdin), b"ho");
    // Nothing put in front on purpose holds the front too.
    jobs.set_modes(shell, 0, Modes::COOKED).unwrap();
    jobs.set_front_in(sub, 0).unwrap();
    assert_eq!(inputs(&type_text(&mut jobs, "x\r")), 0);
    assert_eq!(jobs.typeahead(), b"x\n");
    // The sub-session ends with keys waiting: its parent job is in front again and gets them.
    let outs = jobs.session_ended(sub);
    assert_eq!(got(&outs, outer, Target::Stdin), b"x\n");
    assert_eq!(inputs(&outs), 1);
    assert_eq!(closed(&outs), (vec![shell], vec![sub]));
    assert_eq!(outs.len(), 3, "nothing was in front: nothing to restore");
    assert!(jobs.typeahead().is_empty());
    // Before its first front, a sub-session leaves the keys to its parent job, as planned.
    let sub = jobs.open_subsession(outer).unwrap();
    jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, 0).unwrap();
    let outs = type_text(&mut jobs, "y\r");
    assert_eq!(got(&outs, outer, Target::Stdin), b"y\n");
}

/// Review Focus 3 (phase 7.5b spec §5.4; 7e final review item 7): the modes a connection set
/// are put back as they were before its first change when it closes, however its program
/// ended, so a program killed with echo off or raw leaves the next program of its line the
/// modes from before it (`noecho-crash; next`).
#[test]
fn modes_restored_when_setter_ends() {
    let mut jobs = Jobs::new();
    let job = jobs.open().unwrap();
    jobs.set_front(job).unwrap();
    let echo_off = Modes {
        echo: false,
        ..Modes::COOKED
    };
    // A sets echo off; A's connection closes (killed at its prompt): echo is on again, and
    // what was half typed unseen goes with A.
    let a = jobs.connect(job).unwrap();
    jobs.set_modes(job, a, echo_off).unwrap();
    type_text(&mut jobs, "secr");
    assert_eq!(jobs.conn_closed(job, a), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::COOKED));
    assert_eq!(jobs.modes(), Modes::COOKED);
    let outs = type_text(&mut jobs, "ok\r");
    assert_eq!(got(&outs, job, Target::Stdin), b"ok\n");
    assert!(outs.contains(&Out::Echo(b"o".to_vec())), "echo is on");

    // A raw, then B echo off; B closes: raw, as B found it, however often B changed the
    // modes. What was typed unseen for B is not A's.
    let (a, b) = (jobs.connect(job).unwrap(), jobs.connect(job).unwrap());
    jobs.set_modes(job, a, Modes::RAW).unwrap();
    jobs.set_modes(job, b, echo_off).unwrap();
    jobs.set_modes(job, b, Modes::COOKED).unwrap();
    jobs.set_modes(job, b, echo_off).unwrap();
    type_text(&mut jobs, "pw");
    assert_eq!(jobs.conn_closed(job, b), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::RAW));
    // Then A closes: cooked, as A found it.
    assert_eq!(jobs.conn_closed(job, a), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::COOKED));

    // A closes before B: B's modes stay while B lives, and B's closing restores the cooked
    // modes from before A.
    let (a, b) = (jobs.connect(job).unwrap(), jobs.connect(job).unwrap());
    jobs.set_modes(job, a, Modes::RAW).unwrap();
    jobs.set_modes(job, b, echo_off).unwrap();
    assert_eq!(jobs.conn_closed(job, a), []);
    assert_eq!(jobs.job_modes(job), Some(echo_off));
    assert_eq!(jobs.conn_closed(job, b), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::COOKED));

    // A connection that never changed the modes closes: nothing changes. One that changed
    // them back itself before closing: nothing either.
    let (c, d) = (jobs.connect(job).unwrap(), jobs.connect(job).unwrap());
    jobs.set_modes(job, 0, Modes::RAW).unwrap();
    assert_eq!(jobs.conn_closed(job, c), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::RAW));
    jobs.set_modes(job, d, echo_off).unwrap();
    jobs.set_modes(job, d, Modes::RAW).unwrap();
    assert_eq!(jobs.conn_closed(job, d), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::RAW));
    assert_eq!(jobs.conn_closed(job, d), [], "closed once");
    // A connection that is closed, or never was, sets nothing: the stack holds only the
    // job's own connections.
    for slot in [d, 99] {
        assert_eq!(jobs.set_modes(job, slot, echo_off), Err(Refused::NoSuchJob));
    }
    assert_eq!(jobs.job_modes(job), Some(Modes::RAW));

    // Back to raw from cooked: the line typed (seen) so far goes to the job's input, as when
    // a program turns raw itself (ruling L13).
    let e = jobs.connect(job).unwrap();
    jobs.set_modes(job, e, Modes::COOKED).unwrap();
    type_text(&mut jobs, "abc");
    let outs = jobs.conn_closed(job, e);
    assert_eq!(got(&outs, job, Target::Stdin), b"abc");
    assert_eq!(jobs.job_modes(job), Some(Modes::RAW));

    // A job behind: its modes are put back all the same, and the line being typed for the
    // job in front is left alone.
    jobs.set_modes(job, 0, Modes::COOKED).unwrap();
    let f = jobs.connect(job).unwrap();
    jobs.set_modes(job, f, echo_off).unwrap();
    let other = jobs.open().unwrap();
    jobs.set_front(other).unwrap();
    type_text(&mut jobs, "li");
    assert_eq!(jobs.conn_closed(job, f), []);
    assert_eq!(jobs.job_modes(job), Some(Modes::COOKED));
    let outs = type_text(&mut jobs, "ne\r");
    assert_eq!(got(&outs, other, Target::Stdin), b"line\n");
    // D10 is as it was: the job's end restores the terminal, cooked.
    jobs.set_modes(other, 0, Modes::RAW).unwrap();
    assert_eq!(jobs.ended(other), [Out::Restore { job: other }]);
    assert_eq!(jobs.modes(), Modes::COOKED);

    // Pre-flight A9 (3), review m-12: a shell's two connections to its own job (its editor's
    // and its `SessionTerminal`'s) both set the modes, again and again, and neither closes:
    // each change holds until the next, whichever connection makes it; neither undoes the
    // other. A program the shell starts (a third connection) that sets the modes and ends
    // puts back the shell's last ones.
    let shell = jobs.open().unwrap();
    jobs.set_front(shell).unwrap();
    let (editor, terminal) = (jobs.connect(shell).unwrap(), jobs.connect(shell).unwrap());
    for (slot, modes) in [
        (editor, Modes::RAW),
        (terminal, echo_off),
        (editor, Modes::COOKED),
        (editor, Modes::RAW),
        (terminal, Modes::COOKED),
        (terminal, echo_off),
        (editor, Modes::RAW),
    ] {
        jobs.set_modes(shell, slot, modes).unwrap();
        assert_eq!(jobs.job_modes(shell), Some(modes), "{slot} set {modes:?}");
        assert_eq!(jobs.modes(), modes);
    }
    let child = jobs.connect(shell).unwrap();
    jobs.set_modes(shell, child, echo_off).unwrap();
    assert_eq!(jobs.conn_closed(shell, child), []);
    assert_eq!(
        jobs.job_modes(shell),
        Some(Modes::RAW),
        "the shell's last modes"
    );
    jobs.set_modes(shell, terminal, Modes::COOKED).unwrap();
    assert_eq!(jobs.job_modes(shell), Some(Modes::COOKED));
}

/// Phase 7.5b Task 7, behaviour 12 (invariants D9, D13): the console's own session hangs up
/// while a shell runs inside a shell inside it, the innermost one in front in raw mode with
/// keys typed ahead. Everything goes: every job of every session and both sub-sessions,
/// the front, the modes, what was typed. The session handed over next starts as a console's
/// first does: its job gets the keys in cooked mode, and may have a sub-session of its own.
/// No boot reaches this: nothing typed into an inner shell ends the login shell above it (the
/// fude-editor boot kills a shell with a shell inside it instead, one level down).
#[test]
fn hang_up_with_a_shell_inside_a_shell_leaves_a_clean_console() {
    let mut jobs = Jobs::new();
    let (outer, s1) = nested(&mut jobs);
    let inner = jobs.open_in(s1).unwrap();
    jobs.set_front_in(s1, inner).unwrap();
    let s2 = jobs.open_subsession(inner).unwrap();
    let innermost = jobs.open_in(s2).unwrap();
    jobs.set_front_in(s2, innermost).unwrap();
    jobs.set_modes(innermost, 0, Modes::RAW).unwrap();
    assert_eq!(jobs.effective_front(), Some(innermost));
    assert_eq!(jobs.event_session(), s2);
    // Between two commands of the innermost shell: nothing in front there, keys wait.
    jobs.set_front_in(s2, 0).unwrap();
    let _ = type_text(&mut jobs, "typed ahead\nand half a line");
    assert!(!jobs.typeahead().is_empty());

    let mut gone = jobs.hang_up();
    gone.sort_unstable();
    assert_eq!(gone, [outer, inner, innermost]);
    assert!(jobs.ids().is_empty());
    assert!(jobs.sessions().is_empty());
    assert_eq!(jobs.effective_front(), None);
    assert_eq!(jobs.event_session(), 0);
    assert_eq!(jobs.modes(), Modes::COOKED);
    assert!(jobs.typeahead().is_empty());
    // The old sub-sessions are gone for good: nothing opens in them.
    assert_eq!(jobs.open_in(s1), Err(Refused::NoSuchJob));
    assert_eq!(jobs.open_in(s2), Err(Refused::NoSuchJob));

    // The next session: a job in front reads a cooked line, and nothing of the old one.
    let next = jobs.open().unwrap();
    jobs.set_front(next).unwrap();
    let outs = type_text(&mut jobs, "ls\n");
    assert_eq!(got(&outs, next, Target::Stdin), b"ls\n");
    let sub = jobs.open_subsession(next).unwrap();
    let first = jobs.open_in(sub).unwrap();
    jobs.set_front_in(sub, first).unwrap();
    assert_eq!(jobs.effective_front(), Some(first));
}
