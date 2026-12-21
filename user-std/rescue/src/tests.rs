//! Exercise the real key routes, including one explicit prompt per
//! protected read, cancellation, stale replies and public-only workers.
//! A fake pool checks the wire requests and their transport separately.

use super::*;
use std::sync::atomic::AtomicBool;

use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::kura::rescue::RewindAsk;
use sumi_proto::kura::{self, Op, Page, PoolState, Request, Row};
use sumi_proto::{BAD_MESSAGE, BUSY, CANCELLED, IO, NOT_FOUND, Status, UNAVAILABLE};
use sumi_rescue::{CONSOLE_ACCESS, preview_gate};

use link::Link;

const ACCESSES: [Access; 7] = Access::ALL;

fn root(commit: u64) -> RootRef {
    RootRef {
        commit,
        digest: [commit as u8; 32],
    }
}

fn list() -> RewindView {
    RewindView {
        roots: vec![(root(9), false), (root(8), true), (root(7), true)],
        text: "Pool X, now at commit 10 (saved t).\nEarlier states kept, newest first:\n  \
               commit 9 (t, root 09090909): not offered: too new\n  \
               commit 8 (t, root 08080808): eligible\n  \
               commit 7 (t, root 07070707): eligible"
            .into(),
    }
}

/// Without the local rescan route only a protected list is offered.
fn open_rewind(app: &mut App) -> Job {
    focus(app, Action::Rewind);
    assert!(!app.menu().focused().enabled());
    app.key(Key::Enter)
}

/// Focus `action` in the menu screen (the test must be on it).
fn focus(app: &mut App, action: Action) {
    assert!(matches!(app.screen, Screen::Menu), "{:?}", app.screen);
    for _ in 0..Action::ALL.len() {
        if app.menu().focused().action == action {
            return;
        }
        app.key(Key::Down);
    }
    panic!("{action:?} not found");
}

#[test]
fn local_controls_require_a_live_route_and_explicit_choice() {
    for (action, status) in [
        (Action::Rescan, 11),
        (Action::Restart, 12),
        (Action::ShutDown, 13),
    ] {
        for access in Access::ALL {
            let mut app = App::new(Cause::NoDevice, access);
            assert!(!app.menu().item(action).enabled());
            app = App::console(Cause::NoDevice, access, true, false);
            assert!(app.menu().item(action).enabled());
            focus(&mut app, action);
            assert_eq!(app.key(Key::Enter), Job::None);
            assert!(app.render(80, 25).join("\n").contains("> Cancel"));
            assert!(!app.can_choose(None));
            assert!(!app.can_choose(Some((20, 12))));
            assert!(!app.can_choose(Some((80, 3))));
            assert!(app.can_choose(Some((24, 12))));
            assert_eq!(app.key(Key::Enter), Job::None);
            assert!(matches!(app.screen, Screen::Menu));
            for key in [Key::Enter, Key::Down, Key::Escape, Key::Enter, Key::Down] {
                assert_eq!(app.key(key), Job::None);
            }
            assert_eq!(app.key(Key::Enter), Job::Exit(status));
        }
    }
}

#[test]
fn the_smallest_confirmation_always_shows_what_will_happen() {
    for (action, warning) in [
        (Action::Rescan, "clear /tmp"),
        (Action::Restart, "restart Sumi"),
        (Action::ShutDown, "shut down"),
    ] {
        let mut app = App::console(Cause::BadSystemConfig, Access::Admitted, true, false);
        focus(&mut app, action);
        for key in [Key::Enter, Key::Down] {
            assert_eq!(app.key(key), Job::None);
            let lines = app.render(24, 12);
            assert!(lines.len() <= 12);
            let screen = lines.join(" ");
            assert!(screen.contains(warning), "{screen}");
            assert!(!screen.contains("Nothing is changed"));
            assert!(screen.contains("Cancel"));
            assert!(screen.contains(action.label()));
            let choice = if key == Key::Enter {
                "Cancel"
            } else {
                action.label()
            };
            assert!(screen.contains(&format!("> {choice}")));
        }
    }
}

#[test]
fn a_missing_view_does_not_promise_browsing_or_start_a_read() {
    let mut app = App::console(Cause::NoSystem, Access::Admitted, true, true);
    assert_eq!(app.menu().cause(), Cause::NoSystem);
    assert_eq!(app.start(), Job::None);
    for action in [
        Action::Browse,
        Action::Inspect,
        Action::Check,
        Action::Rewind,
    ] {
        focus(&mut app, action);
        assert!(!app.menu().focused().enabled());
        assert_eq!(app.key(Key::Enter), Job::None);
        assert!(matches!(app.screen, Screen::Menu));
    }
    assert!(app.render(80, 25).join("\n").contains("No pool view"));
}

#[test]
fn the_arguments_name_a_cause_and_an_access() {
    assert_eq!(
        parse(["NoSystem", "Admitted"].into_iter()),
        Ok((Cause::NoSystem, Access::Admitted))
    );
    for bad in [
        &[][..],
        &["NoSystem"],
        &["NoSystem", "Admitted", "x"],
        &["nosystem", "Admitted"],
        &["NoSystem", "-"],
    ] {
        assert!(parse(bad.iter().copied()).is_err(), "{bad:?}");
    }
    assert_eq!(install(), Install::Established);
}

#[test]
fn keys_are_arrows_enter_and_a_lone_escape() {
    let mut d = Decoder::default();
    let keys = |d: &mut Decoder, bytes: &[u8]| -> Vec<Key> {
        bytes.iter().flat_map(|b| d.byte(*b)).collect()
    };
    assert_eq!(
        keys(&mut d, b"\x1b[A\x1b[B\x1bOA\x1bOB"),
        [Key::Up, Key::Down, Key::Up, Key::Down]
    );
    assert_eq!(keys(&mut d, b"\r\n"), [Key::Enter, Key::Enter]);
    assert_eq!(keys(&mut d, b"xyq 3\x03"), []);
    // Other sequences are swallowed whole, never read as keys.
    assert_eq!(keys(&mut d, b"\x1b[C\x1b[5~\x1b[1;5A"), []);
    assert!(!d.pending());
    // A lone Escape waits for the timeout.
    assert_eq!(d.byte(27), []);
    assert!(d.pending());
    assert_eq!(d.timeout(), Some(Key::Escape));
    assert!(!d.pending());
    // A cut sequence is nothing.
    assert_eq!(keys(&mut d, b"\x1b["), []);
    assert_eq!(d.timeout(), None);
    assert_eq!(d.timeout(), None);
    // Escape then a byte that starts no sequence: the Escape counts, and so does the byte.
    assert_eq!(keys(&mut d, b"\x1bxA"), [Key::Escape]);
    assert_eq!(keys(&mut d, b"\x1b\r"), [Key::Escape, Key::Enter]);
    assert_eq!(keys(&mut d, b"\x1b\x1b"), [Key::Escape]);
    assert!(d.pending());
    assert_eq!(d.timeout(), Some(Key::Escape));
    // An Escape inside a sequence starts its own.
    assert_eq!(keys(&mut d, b"\x1b[\x1b[A"), [Key::Up]);
    assert_eq!(keys(&mut d, b"\x1b[1\x1b\n"), [Key::Escape, Key::Enter]);
    assert!(!d.pending());
}

/// Every action is on the menu screen, under its group, disabled ones marked, the focused
/// disabled one's reason below; later actions and the ones with no route here say Q3's
/// reason.
#[test]
fn every_action_shows_with_its_reason() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut app = App::new(cause, access);
            let menu = app.menu().clone();
            let text = app.render(80, 60).join("\n");
            for item in menu.items() {
                let off = if item.enabled() {
                    ""
                } else if item.action == Action::Rewind && preview_gate(cause, access).is_none() {
                    " (preview only)"
                } else {
                    " (unavailable)"
                };
                assert!(
                    text.contains(&format!("{}{off}", item.action.label())),
                    "{cause:?} {access:?} {item:?}"
                );
            }
            for g in ["Storage", "System", "Advanced", "Power"] {
                assert!(text.contains(g), "{g}");
            }
            assert!(text.contains(cause.explain()) || text.contains(&cause.explain()[..20]));
            for item in menu.items() {
                focus(&mut app, item.action);
                let text = app.render(200, 60).join("\n");
                match item.reason {
                    Some(why) if item.action == Action::Rewind && app.reads() => {
                        assert!(
                            text.contains(&format!("Rewind is disabled. {why}")),
                            "{text}"
                        );
                        assert!(!text.contains("Rewind the pool (unavailable)"), "{text}");
                    }
                    Some(why) => assert!(text.contains(&format!("Unavailable: {why}")), "{text}"),
                    None => assert!(!text.contains("Unavailable: "), "{text}"),
                }
            }
        }
    }
    let app = App::new(Cause::Asked, Access::Admitted);
    for action in [
        Action::Repair,
        Action::Format,
        Action::EraseInstall,
        Action::Rescan,
        Action::History,
        Action::Restart,
        Action::ShutDown,
    ] {
        assert_eq!(
            app.menu().item(action).reason,
            Some(NOT_IN_THIS_VERSION),
            "{action:?}"
        );
    }
    for action in [Action::Trial, Action::Rewind, Action::Reinstall] {
        assert_eq!(
            app.menu().item(action).reason,
            Some(sumi_rescue::LOCAL_ONLY)
        );
    }
}

/// Enter can ask the operator for an export only on a readable pool.
/// Without control there is no rescan route after a source action.
#[test]
fn without_local_control_only_the_second_disk_can_be_offered_for_writes() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let probe = App::new(cause, access);
            let reads = probe.menu().access().no_read().is_none();
            assert_eq!(probe.reads(), reads);
            assert_eq!(
                probe.start() == Job::Start(STATUS_JOB, Work::Status),
                reads,
                "{cause:?} {access:?}"
            );
            for i in 0..probe.menu().items().len() {
                let mut app = probe.clone();
                for _ in 0..i {
                    app.key(Key::Down);
                }
                let action = app.menu().focused().action;
                let job = app.key(Key::Enter);
                match (reads, action, job) {
                    (true, Action::Export, Job::Export(id)) => {
                        assert_eq!(id, app.job);
                        app.update(id, Update::Done(vec!["Cancelled.".into()]));
                        assert!(app.render(80, 25).join(" ").contains("Cancelled."));
                        assert_eq!(app.key(Key::Escape), Job::None);
                        assert_eq!(app.menu().focused().action, action);
                    }
                    (true, Action::Export, _) => panic!("missing export flow"),
                    (true, Action::Inspect, Job::Prompt(_, Protected::Inspect)) => {}
                    (true, Action::Check, Job::Start(_, Work::Check)) => {}
                    (true, Action::Rewind, Job::Prompt(_, Protected::Rewind(None))) => {
                        assert_eq!(preview_gate(cause, access), None);
                    }
                    (true, Action::Inspect | Action::Check | Action::Rewind, _) => {
                        panic!("missing read for {cause:?} {access:?} {action:?}")
                    }
                    (_, _, Job::None) => {}
                    _ => panic!("{cause:?} {access:?} {action:?}: {job:?}"),
                }
                // A source writer runs nothing. Rewind at most previews.
                if action.writes() && !matches!(action, Action::Rewind | Action::Export) {
                    assert_eq!(job, Job::None, "{action:?}");
                    assert!(matches!(app.screen, Screen::Menu));
                }
            }
        }
    }
}

/// The public scan, protected report and protected list are reachable from
/// the real menu. The disabled write keeps its safety reason on ReadOnly.
#[test]
fn a_read_only_pool_reads_but_never_writes() {
    for access in [Access::ReadOnly, Access::Admitted] {
        let mut app = App::new(Cause::Asked, access);
        assert_eq!(app.menu().focused().action, Action::Browse);
        focus(&mut app, Action::Inspect);
        assert!(app.render(80, 25).join(" ").contains("administrator"));
        assert!(matches!(
            app.key(Key::Enter),
            Job::Prompt(_, Protected::Inspect)
        ));
        assert_eq!(app.key(Key::Escape), Job::Cancel);
        focus(&mut app, Action::Check);
        assert!(app.render(80, 25).join(" ").contains("No password needed."));
        assert!(matches!(app.key(Key::Enter), Job::Start(_, Work::Check)));
        assert_eq!(app.key(Key::Escape), Job::Cancel);
        focus(&mut app, Action::Rewind);
        let text = app.render(80, 25).join(" ");
        assert!(
            text.contains("earlier states") && text.contains("administrator"),
            "{text}"
        );
        assert!(matches!(
            open_rewind(&mut app),
            Job::Prompt(_, Protected::Rewind(None))
        ));
        let text = app.render(200, 60).join("\n");
        let why = app.menu().item(Action::Rewind).reason.unwrap();
        assert!(
            text.contains(&format!("The rewind itself: {why}")),
            "{text}"
        );
        if access == Access::ReadOnly {
            assert_eq!(Some(why), Access::ReadOnly.no_write());
        }
        assert_eq!(app.key(Key::Escape), Job::None);
        for action in [Action::Trial, Action::Repair, Action::Reinstall] {
            focus(&mut app, action);
            assert_eq!(app.key(Key::Enter), Job::None, "{access:?} {action:?}");
        }
    }
}

/// The shell and browsing say what the console can read first; Enter asks `rescued` for the
/// shell, Escape goes back.
#[test]
fn the_shell_and_browsing_say_what_the_console_reads() {
    let mut app = App::new(Cause::Asked, Access::Admitted);
    for action in [Action::Browse, Action::Shell] {
        focus(&mut app, action);
        assert_eq!(app.key(Key::Enter), Job::None);
        let text = app.render(400, 60).join(" ");
        assert!(text.contains(CONSOLE_ACCESS), "{text}");
        assert_eq!(text.contains("/pool"), action == Action::Browse);
        assert_eq!(app.key(Key::Down), Job::None);
        assert_eq!(app.key(Key::Escape), Job::None);
        assert!(matches!(app.screen, Screen::Menu));
        app.key(Key::Enter);
        assert_eq!(app.key(Key::Enter), Job::Exit(MENU_EXIT_SHELL));
    }
    // A stopped disk: the shell alone, and no pool is asked.
    let mut stopped = App::new(Cause::ActiveGuard, Access::Admitted);
    assert_eq!(stopped.start(), Job::None);
    assert_eq!(stopped.menu().focused().action, Action::Shell);
    assert!(!stopped.render(80, 40).join("\n").contains("Pool"));
    assert_eq!(stopped.key(Key::Enter), Job::None);
    assert_eq!(stopped.key(Key::Enter), Job::Exit(MENU_EXIT_SHELL));
    assert_eq!(
        exit_status(Cause::ActiveGuard, Access::Admitted),
        MENU_EXIT_SHELL
    );
}

/// A job's page shows progress, then its result; Escape stops a running one (its later
/// updates are dropped) and leaves a finished one; the header's pool line comes from the
/// status job whenever it answers.
#[test]
fn jobs_update_their_page_and_stale_updates_are_dropped() {
    let mut app = App::new(Cause::Asked, Access::Admitted);
    assert!(app.render(80, 40).join("\n").contains("Pool: asking…"));
    focus(&mut app, Action::Check);
    let Job::Start(id, Work::Check) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(
        id,
        Update::Progress("Checking. Coverage incomplete.".into()),
    );
    let text = app.render(80, 40).join("\n");
    assert!(text.contains("Checking. Coverage incomplete."), "{text}");
    assert!(text.contains("Escape stops it"));
    // Keys other than Escape keep it running.
    assert_eq!(app.key(Key::Enter), Job::None);
    assert_eq!(app.key(Key::Escape), Job::Cancel);
    app.update(id, Update::Done(vec!["late".into()]));
    assert!(!app.render(80, 40).join("\n").contains("late"));
    assert!(matches!(app.screen, Screen::Menu));
    // A new check's page takes none of the stopped one's answers.
    let Job::Start(again, Work::Check) = app.key(Key::Enter) else {
        panic!()
    };
    assert_ne!(again, id);
    app.update(id, Update::Done(vec!["late".into()]));
    app.update(id, Update::Progress("stale".into()));
    let text = app.render(80, 40).join("\n");
    assert!(!text.contains("late") && !text.contains("stale"), "{text}");
    assert!(text.contains("Escape stops it"));
    assert_eq!(app.key(Key::Escape), Job::Cancel);
    app.update(STATUS_JOB, Update::Pool("Pool state: healthy.".into()));
    assert!(
        app.render(80, 40)
            .join("\n")
            .contains("Pool state: healthy.")
    );
    // A pool line from another job is not the header's.
    app.update(id, Update::Pool("wrong".into()));
    assert!(!app.render(80, 40).join("\n").contains("wrong"));
    // Inspect: done, then Enter goes back.
    focus(&mut app, Action::Inspect);
    let Job::Prompt(id, Protected::Inspect) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(
        id,
        Update::Done(vec!["Pool healthy.".into(), "Report.".into()]),
    );
    app.update(id, Update::Progress("stale".into()));
    app.update(id, Update::Done(vec!["late".into()]));
    let text = app.render(80, 40).join("\n");
    assert!(text.contains("Report.") && text.contains("Enter or Escape goes back"));
    assert_eq!(app.key(Key::Down), Job::None);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(matches!(app.screen, Screen::Menu));
    assert!(!app.render(80, 40).join(" ").contains("Report."));
    let Job::Prompt(fresh, Protected::Inspect) = app.key(Key::Enter) else {
        panic!()
    };
    assert_ne!(id, fresh);
    app.update(id, Update::Done(vec!["Report.".into()]));
    assert!(!app.render(80, 40).join(" ").contains("Report."));
}

/// The rewind list starts on the first eligible state; Enter on a refused one does nothing,
/// on an eligible one asks for its preview; the preview shows the export offer and the
/// rewind's reason, never a confirmation; Escape forgets the protected results.
#[test]
fn the_rewind_preview_is_read_only() {
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Prompt(id, Protected::Rewind(None)) = open_rewind(&mut app) else {
        panic!()
    };
    assert!(app.render(80, 40).join("\n").contains("Asking…"));
    app.update(id, Update::Rewind(Ok(list())));
    let text = app.render(80, 40).join("\n");
    assert!(
        text.contains("> commit 8 (t, root 08080808): eligible"),
        "{text}"
    );
    assert!(text.contains("  commit 9 (t, root 09090909): not offered: too new"));
    assert!(text.contains(PREVIEW_ONLY));
    app.key(Key::Up);
    assert!(app.render(80, 40).join("\n").contains("> commit 9"));
    assert!(app.render(32, 24).join(" ").contains("too new"));
    assert_eq!(app.key(Key::Enter), Job::None);
    app.key(Key::Down);
    app.key(Key::Down);
    assert!(app.render(80, 40).join("\n").contains("> commit 7"));
    let Job::Prompt(pid, Protected::Rewind(Some(r))) = app.key(Key::Enter) else {
        panic!()
    };
    assert_eq!(r, root(7));
    // The list's late answer is dropped.
    app.update(id, Update::Rewind(Ok(list())));
    app.update(
        pid,
        Update::Rewind(Ok(RewindView {
            roots: vec![],
            text: "Rewind preview. Nothing is changed.\nBack to commit 7.".into(),
        })),
    );
    let text = app.render(200, 40).join("\n");
    assert!(text.contains("Back to commit 7."), "{text}");
    assert!(text.contains(EXPORT_FIRST));
    let why = Access::ReadOnly.no_write().unwrap();
    assert!(text.contains(&format!("The rewind itself: {why}")));
    assert!(!text.contains("REWIND "), "{text}");
    assert_eq!(app.key(Key::Escape), Job::None);
    assert!(matches!(app.screen, Screen::Menu));
    assert!(!app.render(80, 40).join(" ").contains("commit"));
    // A denial offers no retry by itself.
    let Job::Prompt(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    app.update(id, Update::Rewind(Err("Access remains locked.".into())));
    assert!(
        app.render(80, 40)
            .join("\n")
            .contains("Access remains locked.")
    );
    assert_eq!(app.key(Key::Enter), Job::None);
    // A second answer must not replace the denial.
    app.update(id, Update::Rewind(Ok(list())));
    assert!(!app.render(80, 40).join(" ").contains("commit"));
    assert_eq!(app.key(Key::Escape), Job::None);
    let Job::Prompt(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    // A list whose lines were cut gets a line per state.
    let mut cut = list();
    cut.text = "Pool X.\n(more not shown)".into();
    app.update(id, Update::Rewind(Ok(cut)));
    assert!(
        app.render(80, 40)
            .join("\n")
            .contains("> commit 8: eligible")
    );
}

/// Only Enter on a visible eligible state can start its own preview.
/// Escape or a denial never redisplays a prior list or starts a new prompt.
#[test]
fn each_rewind_read_needs_an_explicit_choice_and_fresh_proof() {
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Prompt(first, Protected::Rewind(None)) = open_rewind(&mut app) else {
        panic!()
    };
    let hidden = |app: &App| {
        let screen = app.render(80, 40).join(" ");
        for private in ["commit", "Pool X", "08080808", "Preview text"] {
            assert!(!screen.contains(private), "{screen}");
        }
    };
    hidden(&app);
    // Waiting cannot start a second request. A late list is never adopted.
    assert_eq!(app.key(Key::Enter), Job::None);
    assert_eq!(app.key(Key::Escape), Job::None);
    let mut last = first;
    for selected in [8, 7, 8] {
        let Job::Prompt(id, Protected::Rewind(None)) = open_rewind(&mut app) else {
            panic!()
        };
        assert!(id > last);
        app.update(first, Update::Rewind(Ok(list())));
        hidden(&app);
        app.update(id, Update::Rewind(Ok(list())));
        let text = app.render(80, 40).join(" ");
        assert!(
            text.contains("> commit 8") && text.contains("administrator"),
            "{text}"
        );
        assert!(!text.contains("Preview text"), "{text}");
        if selected == 7 {
            assert_eq!(app.key(Key::Down), Job::None);
        }
        let Job::Prompt(pid, Protected::Rewind(Some(r))) = app.key(Key::Enter) else {
            panic!()
        };
        assert_eq!(r, root(selected));
        assert!(pid > id);
        // The list disappears even on a failed or cancelled preview.
        hidden(&app);
        assert_eq!(app.key(Key::Enter), Job::None);
        app.update(last, Update::Rewind(Ok(list())));
        hidden(&app);
        let preview = Update::Rewind(Ok(RewindView {
            roots: vec![],
            text: "Preview text".into(),
        }));
        if last == first {
            // Simulate cancellation before the answer.
            assert_eq!(app.key(Key::Escape), Job::None);
            app.update(pid, preview);
        } else {
            if selected == 7 {
                app.update(pid, Update::Rewind(Err("Access refused.".into())));
                app.update(pid, preview);
                hidden(&app);
            } else {
                app.update(pid, preview);
                assert!(app.render(80, 40).join(" ").contains("Preview text"));
            }
            assert_eq!(app.key(Key::Enter), Job::None);
            assert_eq!(app.key(Key::Escape), Job::None);
        }
        assert!(matches!(app.screen, Screen::Menu));
        hidden(&app);
        last = pid;
    }
}

#[test]
fn screens_fit_the_console() {
    for (cols, rows) in [(80, 25), (40, 12), (20, 5)] {
        let mut app = App::new(Cause::NoSystem, Access::Admitted);
        for _ in 0..Action::ALL.len() {
            let lines = app.render(cols, rows);
            assert!(lines.len() <= rows, "{cols}x{rows}");
            assert!(lines.iter().all(|l| l.chars().count() <= cols), "{lines:?}");
            let label = app.menu().focused().action.label();
            // The focused line: its text after "> " starts the label (cut at the width).
            let shown = |l: &String| {
                l.split_once(" > ").is_some_and(|(_, rest)| {
                    !rest.is_empty() && label.starts_with(rest.trim_end_matches(" (unavailable)"))
                        || rest_cut(rest, label)
                })
            };
            assert!(lines.iter().any(shown), "{cols}x{rows} {lines:?}");
            app.key(Key::Down);
        }
    }
    // The rewind's screens and a job's page fit a small console too, the focused state kept.
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Prompt(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    let fits = |app: &App, cols: usize, rows: usize| {
        let lines = app.render(cols, rows);
        assert!(lines.len() <= rows, "{cols}x{rows} {lines:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= cols), "{lines:?}");
        lines
    };
    fits(&app, 20, 5);
    app.update(id, Update::Rewind(Ok(list())));
    app.key(Key::Down);
    let lines = fits(&app, 20, 5);
    assert!(
        lines.iter().any(|l| l.starts_with("> commit 7")),
        "{lines:?}"
    );
    let Job::Prompt(pid, _) = app.key(Key::Enter) else {
        panic!()
    };
    fits(&app, 20, 5);
    let long = (0..40).map(|i| format!("line {i}")).collect::<Vec<_>>();
    app.update(
        pid,
        Update::Rewind(Ok(RewindView {
            roots: vec![],
            text: long.join("\n"),
        })),
    );
    fits(&app, 20, 5);
    app.key(Key::Escape);
    focus(&mut app, Action::Inspect);
    assert!(matches!(
        app.key(Key::Enter),
        Job::Prompt(_, Protected::Inspect)
    ));
    fits(&app, 20, 5);
    // Narrower than the menu can draw: it says so, within the console.
    for cols in [1, 5, MIN_COLS - 1] {
        let shown = fits(&app, cols, 3).concat().replace(' ', "");
        assert!(!shown.is_empty() && TOO_NARROW.replace(' ', "").starts_with(&shown));
    }
    assert_eq!(fits(&app, MIN_COLS - 1, 3).join(" "), TOO_NARROW);
    assert_eq!(wrap("a bb ccc", 4), ["a bb", "ccc"]);
    assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
    assert_eq!(wrap("", 3), [""]);
}

/// Whether `rest`, a focused line's text cut at the console's width, starts `label` followed
/// by its mark.
fn rest_cut(rest: &str, label: &str) -> bool {
    format!("{label} (unavailable)").starts_with(rest)
        || (label == Action::Rewind.label() && format!("{label} (preview only)").starts_with(rest))
}

/// A fake rescue pool: answers by ordinal, records every request's ordinal and `kura` op.
struct Fake {
    asked: Vec<(u32, Option<Op>)>,
    health: Result<Row, Status>,
    /// Answer with another ordinal than the one asked.
    wrong_ordinal: bool,
    report: Result<Row, Status>,
    /// Poll answers of a check, in order; then the final report.
    polls: Vec<Result<Row, Status>>,
    start: Result<Row, Status>,
    rewind: Result<RewindView, Status>,
}

impl Fake {
    fn new() -> Fake {
        Fake {
            asked: Vec::new(),
            health: Ok(Row::Health {
                state: PoolState::ReadOnly,
                read_only: true,
            }),
            wrong_ordinal: false,
            report: Ok(Row::Report {
                poll: 0,
                text: "Pool healthy. Writes are refused.".into(),
            }),
            polls: Vec::new(),
            start: Ok(Row::Report {
                poll: 5,
                text: "Check requested. Coverage incomplete.".into(),
            }),
            rewind: Ok(list()),
        }
    }
}

fn reply(h: &Header, reply: &mut [u8], body: Result<usize, Status>) -> Result<usize, Status> {
    match body {
        Ok(n) => Ok(n),
        Err(s) => {
            let mut e = Header::new(h.ordinal);
            e.status = s;
            e.encode(reply)?;
            Ok(HEADER_LEN)
        }
    }
}

impl Link for Fake {
    fn call(&mut self, msg: &[u8], out: &mut [u8]) -> Result<usize, Status> {
        let q = Request::decode(msg)?;
        assert!(matches!(q.op, Op::Health | Op::Check), "unprotected {q:?}");
        self.answer(msg, out)
    }
}

impl Fake {
    fn prove(&mut self, msg: &mut [u8], out: &mut [u8]) -> Result<usize, Status> {
        match Header::decode(msg)?.ordinal {
            kura::MANAGE => assert_eq!(Request::decode(msg)?, Request::new(Op::PoolStatus)),
            sumi_proto::kura::rescue::REWIND => {
                RewindAsk::decode(msg)?;
            }
            other => panic!("unexpected protected ordinal {other}"),
        }
        self.answer(msg, out)
    }

    fn answer(&mut self, msg: &[u8], out: &mut [u8]) -> Result<usize, Status> {
        let n = self.encode_answer(msg, out)?;
        if self.wrong_ordinal {
            let mut h = Header::decode(&out[..n])?;
            h.ordinal ^= 1;
            h.encode(out)?;
        }
        Ok(n)
    }

    fn encode_answer(&mut self, msg: &[u8], out: &mut [u8]) -> Result<usize, Status> {
        let h = Header::decode(msg)?;
        match h.ordinal {
            kura::MANAGE => {
                let q = Request::decode(msg)?;
                let mut expected = Request::new(q.op);
                expected.value = q.value;
                assert_eq!(q, expected, "only the poll token changes");
                self.asked.push((kura::MANAGE, Some(q.op)));
                let row = match q.op {
                    Op::Health => self.health.clone(),
                    Op::PoolStatus => self.report.clone(),
                    Op::Check if q.value == 0 => self.start.clone(),
                    Op::Check => {
                        assert_eq!(q.value, 5, "polls carry the token");
                        if self.polls.is_empty() {
                            Ok(Row::Report {
                                poll: 0,
                                text: "Check completed. No damage found. No repairs.".into(),
                            })
                        } else {
                            self.polls.remove(0)
                        }
                    }
                    op => panic!("the menu asked {op:?}"),
                };
                let revision = if q.op == Op::PoolStatus { 41 } else { 0 };
                let body = row.and_then(|row| {
                    Page {
                        revision,
                        next: 0,
                        row,
                    }
                    .encode(out)
                });
                reply(&h, out, body)
            }
            sumi_proto::kura::rescue::REWIND => {
                RewindAsk::decode(msg)?;
                self.asked.push((h.ordinal, None));
                let body = self.rewind.clone().and_then(|v| v.encode(out));
                reply(&h, out, body)
            }
            o => panic!("the menu sent ordinal {o:#x}"),
        }
    }
}

#[test]
fn the_jobs_ask_only_read_only_questions() {
    let mut f = Fake::new();
    // The header: the public state alone.
    assert_eq!(
        link::pool_line(&mut f),
        "Pool state: read-only. New writes are refused."
    );
    assert_eq!(f.asked, [(kura::MANAGE, Some(Op::Health))]);
    f.health = Ok(Row::Health {
        state: PoolState::Healthy,
        read_only: false,
    });
    assert_eq!(link::pool_line(&mut f), "Pool state: healthy.");
    f.health = Err(IO);
    assert_eq!(
        link::pool_line(&mut f),
        format!("Pool: {}", link::failed(IO))
    );
    f.health = Ok(Row::Report {
        poll: 0,
        text: "x".into(),
    });
    assert_eq!(
        link::pool_line(&mut f),
        format!("Pool: {}", link::failed(BAD_MESSAGE))
    );
    // An answer to another question is not read.
    f.health = Fake::new().health;
    f.wrong_ordinal = true;
    assert_eq!(
        link::pool_line(&mut f),
        format!("Pool: {}", link::failed(BAD_MESSAGE))
    );
    let mut wrong = Fake::new();
    wrong.wrong_ordinal = true;
    assert_eq!(
        link::rewind(|q, b| wrong.prove(q, b), None),
        Err(link::failed(BAD_MESSAGE))
    );
    // Even a refusal under another ordinal is not taken as this question's.
    f.health = Err(IO);
    assert_eq!(
        link::pool_line(&mut f),
        format!("Pool: {}", link::failed(BAD_MESSAGE))
    );
    f.health = Fake::new().health;
    f.wrong_ordinal = false;
    let mut private = Fake::new();
    let lines = link::inspect(&mut f, |q, b| private.prove(q, b));
    assert_eq!(lines[0], "Pool state: read-only. New writes are refused.");
    assert_eq!(lines[1], "Pool healthy. Writes are refused.");
    assert_eq!(private.asked, [(kura::MANAGE, Some(Op::PoolStatus))]);
    assert_eq!(f.asked.last(), Some(&(kura::MANAGE, Some(Op::Health))));
    private.report = Err(IO);
    assert_eq!(
        link::inspect(&mut f, |q, b| private.prove(q, b))[1],
        "Access remains locked."
    );
    assert!(link::failed(IO).contains("could not be read"));
    // A check: started, polled with its token, progress passed on, the result returned.
    f.polls = vec![
        Ok(Row::Report {
            poll: 5,
            text: "Checking. Coverage incomplete.".into(),
        }),
        Err(BUSY),
    ];
    let mut seen = Vec::new();
    let mut pauses = 0;
    let done = link::check(
        &mut f,
        &AtomicBool::new(false),
        |t| seen.push(t.to_string()),
        || pauses += 1,
    );
    assert_eq!(done, ["Check completed. No damage found. No repairs."]);
    assert_eq!(
        seen,
        [
            "Check requested. Coverage incomplete.",
            "Checking. Coverage incomplete."
        ]
    );
    assert_eq!(pauses, 3);
    // A check already running elsewhere; a stopped one sends nothing more.
    f.start = Err(BUSY);
    assert_eq!(
        link::check(&mut f, &AtomicBool::new(false), |_| {}, || {}),
        ["A check is already running."]
    );
    let before = f.asked.len();
    let stop = link::check(&mut f, &AtomicBool::new(true), |_| {}, || {});
    assert!(stop[0].starts_with("Stopped."));
    assert_eq!(f.asked.len(), before);
    // Cancelling progress never asks for the next page or reports clean.
    let cancel = AtomicBool::new(false);
    f.start = Fake::new().start;
    let stop = link::check(
        &mut f,
        &cancel,
        |_| cancel.store(true, std::sync::atomic::Ordering::Relaxed),
        || {},
    );
    assert!(stop[0].starts_with("Stopped."));
    assert_eq!(f.asked.len(), before + 1);
    // A poll that answers another token is refused.
    f.polls = vec![Ok(Row::Report {
        poll: 6,
        text: "Checking. Coverage incomplete.".into(),
    })];
    assert_eq!(
        link::check(&mut f, &AtomicBool::new(false), |_| {}, || {}),
        [link::failed(sumi_proto::BAD_MESSAGE)]
    );
    assert!(f.asked.iter().all(
        |(ordinal, op)| *ordinal == kura::MANAGE && matches!(op, Some(Op::Health | Op::Check))
    ));
    // Each rewind request reaches the private route exactly once, with
    // the selected digest intact. A preview must not contain a list.
    assert_eq!(link::rewind(|q, b| private.prove(q, b), None), Ok(list()));
    assert_eq!(
        link::rewind(|q, b| private.prove(q, b), Some(root(7))),
        Err(link::failed(BAD_MESSAGE))
    );
    let preview = RewindView {
        roots: vec![],
        text: "Preview".into(),
    };
    private.rewind = Ok(preview.clone());
    let ask = |q: &mut [u8], b: &mut [u8]| {
        assert_eq!(RewindAsk::decode(q)?.root, Some(root(7)));
        private.prove(q, b)
    };
    assert_eq!(link::rewind(ask, Some(root(7))), Ok(preview));
    private.rewind = Err(IO);
    assert_eq!(
        link::rewind(|q, b| private.prove(q, b), None),
        Err("Access remains locked.".into())
    );
    assert_eq!(private.asked.len(), 6);
}

#[test]
fn denial_is_generic_and_never_retries_or_uses_a_public_fallback() {
    let mut public = Fake::new();
    for status in [
        sumi_proto::screen::power::DENIED,
        NOT_FOUND,
        BUSY,
        IO,
        UNAVAILABLE,
        CANCELLED,
    ] {
        let message = if status == CANCELLED {
            "Request cancelled or timed out."
        } else {
            "Access remains locked."
        };
        let mut calls = 0;
        let mut refuse = |_: &mut [u8], _: &mut [u8]| {
            calls += 1;
            Err(status)
        };
        assert_eq!(link::inspect(&mut public, &mut refuse)[1], message);
        for root in [None, Some(root(7))] {
            assert_eq!(link::rewind(&mut refuse, root), Err(message.to_string()));
        }
        assert_eq!(calls, 3);
    }
    assert_eq!(public.asked, [(kura::MANAGE, Some(Op::Health)); 6]);
}

#[test]
fn public_checks_reject_detailed_pages_and_incomplete_verdicts() {
    let page = |poll, text: &str| Page {
        revision: 0,
        next: 0,
        row: Row::Report {
            poll,
            text: text.into(),
        },
    };
    let requested = "Check requested. Coverage incomplete.";
    let running = "Checking. Coverage incomplete.";
    let clean = "Check completed. No damage found. No repairs.";
    let damaged = "Check completed with findings. No repairs.";
    for text in [clean, damaged] {
        assert_eq!(link::check_page(page(0, text), 5), Ok((0, text.into())));
    }
    for (response, token) in [
        (
            Page {
                revision: 41,
                ..page(5, requested)
            },
            0,
        ),
        (
            Page {
                next: 1,
                ..page(0, clean)
            },
            5,
        ),
        (page(5, "commit 41"), 0),
        (page(5, "owner 77"), 5),
        (page(0, "Check of commit 41 clean."), 5),
        (page(0, clean), 0),
        (page(0, requested), 0),
        (page(0, running), 5),
        (page(6, running), 5),
        (page(5, clean), 5),
        (page(5, running), 0),
        (page(5, requested), 5),
    ] {
        assert_eq!(link::check_page(response, token), Err(BAD_MESSAGE));
    }
}

/// Only the local menu with both a readable mount and source admission
/// may offer changes. A retained entry's full digest must survive the
/// trip through the controls. Never retain the list behind a proposal.
#[test]
fn the_control_console_sends_only_an_eligible_target_for_review() {
    for access in ACCESSES {
        let mut app = App::console(Cause::Asked, access, true, false);
        focus(&mut app, Action::Reinstall);
        let reinstall = app.key(Key::Enter);
        if access == Access::Admitted {
            let Job::Review(id, change::Selection::Reinstall) = reinstall else {
                panic!("{reinstall:?}")
            };
            app.update(id, Update::Done(vec!["Cancelled.".into()]));
            assert_eq!(app.key(Key::Enter), Job::None);
        } else {
            assert_eq!(reinstall, Job::None);
        }
        focus(&mut app, Action::Trial);
        let trial = app.key(Key::Enter);
        if access == Access::Admitted {
            let Job::Review(id, change::Selection::Trial) = trial else {
                panic!("{trial:?}")
            };
            app.update(id, Update::Done(vec!["Cancelled.".into()]));
            assert_eq!(app.key(Key::Enter), Job::None);
        } else {
            assert_eq!(trial, Job::None);
        }
        focus(&mut app, Action::Rewind);
        let prompt = app.key(Key::Enter);
        if access.no_read().is_some() {
            assert_eq!(prompt, Job::None);
            continue;
        }
        let Job::Prompt(id, Protected::Rewind(None)) = prompt else {
            panic!("{prompt:?}")
        };
        app.update(id, Update::Rewind(Ok(list())));
        app.key(Key::Up);
        assert!(app.render(80, 40).join(" ").contains("> commit 9"));
        assert_eq!(app.key(Key::Enter), Job::None);
        app.key(Key::Down);
        app.key(Key::Down);
        let selected = app.key(Key::Enter);
        if access == Access::Admitted {
            assert!(
                matches!(selected, Job::Review(_, change::Selection::Rewind(r)) if r == root(7))
            );
        } else {
            assert!(matches!(selected, Job::Prompt(_, Protected::Rewind(Some(r))) if r == root(7)));
        }
        app.update(id, Update::Rewind(Ok(list())));
        assert!(!app.render(80, 40).join(" ").contains("commit 9"));
    }
}

#[test]
fn a_submitted_action_retires_the_mount_and_keeps_only_local_controls() {
    let mut app = App::console(Cause::Asked, Access::Admitted, true, false);
    focus(&mut app, Action::Rewind);
    let Job::Prompt(list_id, _) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(list_id, Update::Rewind(Ok(list())));
    let Job::Review(id, _) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(id, Update::Retired(vec!["Unknown result.".into()]));
    app.update(id, Update::Done(vec!["Replaced.".into()]));
    app.update(STATUS_JOB, Update::Pool("Stale pool.".into()));
    let text = app.render(80, 25).join(" ");
    assert!(text.contains("Unknown result.") && text.contains("Look for disks again"));
    assert!(!text.contains("Replaced.") && !text.contains("Stale pool."));
    assert_eq!(app.start(), Job::None);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert_eq!(app.menu().focused().action, Action::Rescan);
    for action in Action::ALL {
        let control = matches!(action, Action::Rescan | Action::ShutDown | Action::Restart);
        assert_eq!(app.menu().item(action).enabled(), control);
        if !control {
            focus(&mut app, action);
            assert_eq!(app.key(Key::Enter), Job::None);
            assert!(matches!(app.screen, Screen::Menu));
        }
    }
    focus(&mut app, Action::Rescan);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(app.render(80, 25).join(" ").contains("> Cancel"));
    assert_eq!(app.key(Key::Down), Job::None);
    assert_eq!(
        app.key(Key::Enter),
        Job::Exit(sumi_rescue::MENU_EXIT_RESCAN)
    );
}

#[test]
fn the_old_blank_report_is_not_shown_after_installation() {
    let mut app = App::console(Cause::Blank, Access::NoPool, true, false);
    focus(&mut app, Action::InstallBlank);
    let Job::InstallBlank(id) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(id, Update::Retired(vec!["Verified.".into()]));
    let text = app.render(80, 25).join(" ");
    assert!(text.contains("Verified."));
    assert!(!text.contains(Cause::Blank.explain()));
    assert!(!app.menu().item(Action::InstallBlank).enabled());
}
