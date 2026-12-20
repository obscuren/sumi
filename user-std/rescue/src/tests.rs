//! The menu program (6J-7): arguments, keys, the screens and their jobs, the gating by access
//! (nothing that writes ever runs; ReadOnly and other read-only accesses still preview the
//! rewind; Inspect and Check wait for the owner's recovery read, `ADMIN_READS`), the disabled
//! entries with their reasons, and the jobs' questions over a fake link (only read-only
//! requests are ever sent).

use super::*;
use std::sync::atomic::AtomicBool;

use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::kura::rescue::RewindAsk;
use sumi_proto::kura::{self, Op, Page, PoolState, Request, Row};
use sumi_proto::{BAD_MESSAGE, BUSY, IO, OK, Status};
use sumi_rescue::{ADMIN_READS, CONSOLE_ACCESS, NO_RECOVERY_READ, preview_gate};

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

/// Enter on the rewind from the menu screen. While the administrator's reads are off it is
/// disabled (Enter does nothing, with the recovery read's reason or a safety one), so the list
/// screen is opened as Enter would open it with them on: the screens behind it are what the
/// owner's "yes" enables.
fn open_rewind(app: &mut App) -> Job {
    focus(app, Action::Rewind);
    let why = app.menu().focused().reason.expect("the rewind never runs");
    if ADMIN_READS {
        return app.key(Key::Enter);
    }
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(matches!(app.screen, Screen::Menu));
    assert_eq!(
        preview_gate(app.menu().cause(), app.menu().access()),
        app.menu().access().no_read().or(Some(NO_RECOVERY_READ))
    );
    app.roots(why)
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
                let off = if item.enabled() { "" } else { " (unavailable)" };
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
                    Some(why) => assert!(text.contains(&format!("Unavailable: {why}")), "{text}"),
                    None => assert!(!text.contains("Unavailable: "), "{text}"),
                }
            }
        }
    }
    let app = App::new(Cause::Asked, Access::Admitted);
    for action in [
        Action::Repair,
        Action::Export,
        Action::Trial,
        Action::Reinstall,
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
    let rewind = app.menu().item(Action::Rewind).reason;
    if ADMIN_READS {
        assert_eq!(rewind, Some(NOT_IN_THIS_VERSION));
    } else {
        assert_eq!(rewind, Some(NO_RECOVERY_READ));
    }
}

/// Under every cause and access, Enter on every item starts only read-only work, shows the
/// console notice, or exits for the shell; nothing that writes runs or asks to confirm, and
/// a pool is asked only when it may be read.
#[test]
fn nothing_that_writes_ever_runs() {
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
                match job {
                    Job::None => {}
                    // Only with the owner's recovery read.
                    Job::Start(_, Work::Inspect) if ADMIN_READS => {
                        assert_eq!(action, Action::Inspect)
                    }
                    Job::Start(_, Work::Check) if ADMIN_READS => assert_eq!(action, Action::Check),
                    Job::Start(_, Work::Rewind(None)) => {
                        assert_eq!(action, Action::Rewind);
                        assert_eq!(preview_gate(cause, access), None);
                    }
                    other => panic!("{cause:?} {access:?} {action:?}: {other:?}"),
                }
                if matches!(job, Job::Start(..)) {
                    assert!(reads, "{cause:?} {access:?} {action:?}");
                }
                // A writer runs nothing; the rewind at most previews, read-only.
                if action.writes() && action != Action::Rewind {
                    assert_eq!(job, Job::None, "{action:?}");
                    assert!(matches!(app.screen, Screen::Menu));
                }
            }
        }
    }
}

/// A ReadOnly pool (and a degraded one, which the boot admits as Admitted) previews the
/// rewind; the rewind's reason on ReadOnly is the safety one, not the version's. Inspect and
/// Check say the recovery read is not built, and run nothing (with `ADMIN_READS` on, they run).
#[test]
fn a_read_only_pool_reads_but_never_writes() {
    for access in [Access::ReadOnly, Access::Admitted] {
        let mut app = App::new(Cause::Asked, access);
        for (action, work) in [
            (Action::Inspect, Work::Inspect),
            (Action::Check, Work::Check),
        ] {
            focus(&mut app, action);
            let job = app.key(Key::Enter);
            if ADMIN_READS {
                assert!(matches!(job, Job::Start(_, w) if w == work), "{job:?}");
                app.key(Key::Escape);
                continue;
            }
            assert_eq!(job, Job::None, "{access:?} {action:?}");
            assert!(matches!(app.screen, Screen::Menu));
            let text = app.render(200, 60).join("\n");
            assert!(
                text.contains(&format!("Unavailable: {NO_RECOVERY_READ}")),
                "{text}"
            );
        }
        assert!(matches!(
            open_rewind(&mut app),
            Job::Start(_, Work::Rewind(None))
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
///
/// Inspect and Check are disabled while `ADMIN_READS` is off, so their pages are opened
/// directly here: the page logic is what the owner's "yes" would enable.
#[test]
fn jobs_update_their_page_and_stale_updates_are_dropped() {
    let mut app = App::new(Cause::Asked, Access::Admitted);
    assert!(app.render(80, 40).join("\n").contains("Pool: asking…"));
    let Job::Start(id, Work::Check) = app.page("Check", Work::Check) else {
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
    let Job::Start(again, Work::Check) = app.page("Check", Work::Check) else {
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
    let Job::Start(id, Work::Inspect) = app.page("Inspect", Work::Inspect) else {
        panic!()
    };
    app.update(
        id,
        Update::Done(vec!["Pool healthy.".into(), "Report.".into()]),
    );
    let text = app.render(80, 40).join("\n");
    assert!(text.contains("Report.") && text.contains("Enter or Escape goes back"));
    assert_eq!(app.key(Key::Down), Job::None);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(matches!(app.screen, Screen::Menu));
}

/// The rewind list starts on the first eligible state; Enter on a refused one does nothing,
/// on an eligible one asks for its preview; the preview shows the export offer and the
/// rewind's reason, never a confirmation; Escape goes back to the list, then the menu.
#[test]
fn the_rewind_preview_is_read_only() {
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Start(id, Work::Rewind(None)) = open_rewind(&mut app) else {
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
    assert_eq!(app.key(Key::Enter), Job::None);
    app.key(Key::Down);
    app.key(Key::Down);
    assert!(app.render(80, 40).join("\n").contains("> commit 7"));
    let Job::Start(pid, Work::Rewind(Some(r))) = app.key(Key::Enter) else {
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
    assert!(app.render(80, 40).join("\n").contains("> commit 7"));
    assert_eq!(app.key(Key::Escape), Job::None);
    assert!(matches!(app.screen, Screen::Menu));
    // A refusal is text (a new menu: this one keeps the list it read).
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Start(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    app.update(
        id,
        Update::Rewind(Err("No answer: the disk could not be read (-105).".into())),
    );
    assert!(app.render(80, 40).join("\n").contains("could not be read"));
    assert_eq!(app.key(Key::Enter), Job::None);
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

/// One rewind question at a time: leaving the list while it is asked and coming back adopts
/// the same job; once read, the list is shown again without asking; a preview asked while
/// another is answered asks nothing and says so; a late preview after Escape changes nothing
/// on the list, and still ends its question.
#[test]
fn rewind_questions_are_asked_once() {
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Start(id, Work::Rewind(None)) = open_rewind(&mut app) else {
        panic!()
    };
    assert_eq!(app.key(Key::Escape), Job::None);
    // Back while the list is still asked: the same job, no new worker.
    assert_eq!(open_rewind(&mut app), Job::None);
    assert!(matches!(app.screen, Screen::Roots { view: None, .. }));
    app.update(id, Update::Rewind(Ok(list())));
    assert!(app.render(80, 40).join("\n").contains("> commit 8"));
    assert_eq!(app.key(Key::Escape), Job::None);
    // Once read, shown again without asking.
    assert_eq!(open_rewind(&mut app), Job::None);
    assert!(app.render(80, 40).join("\n").contains("> commit 8"));
    // A preview; Escape before it comes; its late answer changes nothing on the list.
    let Job::Start(p8, Work::Rewind(Some(r))) = app.key(Key::Enter) else {
        panic!()
    };
    assert_eq!(r, root(8));
    assert_eq!(app.key(Key::Escape), Job::None);
    let before = app.clone();
    // Another state while the first preview is answered: nothing asked, and the reason shown.
    app.key(Key::Down);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(matches!(app.screen, Screen::Roots { .. }));
    assert!(app.render(200, 40).join("\n").contains(STILL_ASKING));
    // The same state again adopts its question.
    app.key(Key::Up);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(matches!(app.screen, Screen::Preview { text: None, .. }));
    assert_eq!(app.key(Key::Escape), Job::None);
    app.update(
        p8,
        Update::Rewind(Ok(RewindView {
            roots: vec![],
            text: "late preview".into(),
        })),
    );
    let text = app.render(200, 40).join("\n");
    assert!(!text.contains("late preview"), "{text}");
    assert_eq!(app.screen, before.screen);
    // The question ended: another state now asks.
    app.key(Key::Down);
    assert!(matches!(
        app.key(Key::Enter),
        Job::Start(_, Work::Rewind(Some(r))) if r == root(7)
    ));
    // Another job's answer does not end that question.
    app.key(Key::Escape);
    app.update(p8, Update::Rewind(Ok(list())));
    app.key(Key::Up);
    assert_eq!(app.key(Key::Enter), Job::None);
    assert!(app.render(200, 40).join("\n").contains(STILL_ASKING));
    // A list that failed is asked again.
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Start(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    app.update(id, Update::Rewind(Err("No answer.".into())));
    app.key(Key::Escape);
    assert!(matches!(
        open_rewind(&mut app),
        Job::Start(_, Work::Rewind(None))
    ));
    // A preview's answer is not kept as the list.
    let mut app = App::new(Cause::Asked, Access::ReadOnly);
    let Job::Start(id, _) = open_rewind(&mut app) else {
        panic!()
    };
    app.update(id, Update::Rewind(Ok(list())));
    let Job::Start(pid, Work::Rewind(Some(_))) = app.key(Key::Enter) else {
        panic!()
    };
    app.update(
        pid,
        Update::Rewind(Ok(RewindView {
            roots: vec![],
            text: "Preview text 42".into(),
        })),
    );
    app.key(Key::Escape);
    app.key(Key::Escape);
    assert_eq!(open_rewind(&mut app), Job::None);
    let text = app.render(80, 40).join("\n");
    assert!(
        text.contains("> commit 8") && !text.contains("Preview text 42"),
        "{text}"
    );
}

#[test]
fn screens_fit_the_console() {
    for (cols, rows) in [(80, 25), (40, 12), (20, 5)] {
        let mut app = App::new(Cause::NoSystem, Access::Admitted);
        for _ in 0..16 {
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
    let Job::Start(id, _) = open_rewind(&mut app) else {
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
    let Job::Start(pid, _) = app.key(Key::Enter) else {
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
    app.key(Key::Escape);
    app.page("A job", Work::Inspect);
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
        let n = self.answer(msg, out)?;
        if self.wrong_ordinal {
            let mut h = Header::decode(&out[..n])?;
            h.ordinal ^= 1;
            h.encode(out)?;
        }
        Ok(n)
    }
}

impl Fake {
    fn answer(&mut self, msg: &[u8], out: &mut [u8]) -> Result<usize, Status> {
        let h = Header::decode(msg)?;
        let page = |row: Row, out: &mut [u8]| {
            Page {
                revision: if matches!(row, Row::Health { .. }) {
                    0
                } else {
                    41
                },
                next: 0,
                row,
            }
            .encode(out)
        };
        match h.ordinal {
            kura::MANAGE => {
                let q = Request::decode(msg)?;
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
                                text: "Check of commit 41 clean.".into(),
                            })
                        } else {
                            self.polls.remove(0)
                        }
                    }
                    op => panic!("the menu asked {op:?}"),
                };
                let body = row.and_then(|r| page(r, out));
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
    assert_eq!(link::rewind(&mut f, None), Err(link::failed(BAD_MESSAGE)));
    // Even a refusal under another ordinal is not taken as this question's.
    f.health = Err(IO);
    assert_eq!(
        link::pool_line(&mut f),
        format!("Pool: {}", link::failed(BAD_MESSAGE))
    );
    f.health = Fake::new().health;
    f.wrong_ordinal = false;
    let lines = link::inspect(&mut f);
    assert_eq!(lines[1], "Pool healthy. Writes are refused.");
    f.report = Err(IO);
    assert_eq!(link::inspect(&mut f)[1], link::failed(IO));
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
    assert_eq!(done, ["Check of commit 41 clean."]);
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
    // A poll that answers another token is refused.
    f.start = Ok(Row::Report {
        poll: 5,
        text: "Checking.".into(),
    });
    f.polls = vec![Ok(Row::Report {
        poll: 6,
        text: "Checking.".into(),
    })];
    assert_eq!(
        link::check(&mut f, &AtomicBool::new(false), |_| {}, || {}),
        [link::failed(sumi_proto::BAD_MESSAGE)]
    );
    // The rewind view.
    assert_eq!(link::rewind(&mut f, None), Ok(list()));
    assert_eq!(link::rewind(&mut f, Some(root(7))), Ok(list()));
    f.rewind = Err(IO);
    assert_eq!(link::rewind(&mut f, None), Err(link::failed(IO)));
    // Only these questions were ever sent.
    for (ordinal, op) in &f.asked {
        assert!(
            matches!(
                (*ordinal, op),
                (kura::MANAGE, Some(Op::Health | Op::PoolStatus | Op::Check))
                    | (sumi_proto::kura::rescue::REWIND, None)
            ),
            "{ordinal:#x} {op:?}"
        );
    }
    let _ = OK;
}
