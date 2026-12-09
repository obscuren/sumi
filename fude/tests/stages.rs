//! Moving by pipeline stage, the stage highlight, and completion descriptions.

mod common;

use fude::editor::FudeHighlighter;
use fude::editor::complete::{FudeCompleter, parse_flags};
use fude::editor::stage_keys::stage_jump;
use fude::stages::{next_stage, previous_stage, stage_at, stages};
use reedline::{Completer as _, EditCommand, ReedlineEvent};

const LINE: &str = "ls -l | grep x && wc";

#[test]
fn a_line_splits_into_stages_with_word_spans() {
    let s = stages(LINE);
    assert_eq!(s.len(), 3);
    assert_eq!(s[0].words, ["ls", "-l"]);
    assert_eq!(s[1].range, 8..14);
    assert_eq!(s[1].spans, [8..12, 13..14]);
    assert_eq!(s[2].words, ["wc"]);
    assert_eq!(stage_at(LINE, 10).unwrap().words, ["grep", "x"]);
    assert_eq!(stage_at("ls | ", 5), None);
}

#[test]
fn alt_arrows_move_by_stage() {
    assert_eq!(next_stage(LINE, 0), 8);
    assert_eq!(next_stage(LINE, 8), 18);
    assert_eq!(next_stage(LINE, 18), LINE.len());
    assert_eq!(previous_stage(LINE, LINE.len()), 18);
    assert_eq!(previous_stage(LINE, 18), 8);
    assert_eq!(previous_stage(LINE, 10), 8);
    assert_eq!(previous_stage(LINE, 3), 0);
    assert_eq!(
        stage_jump(LINE, 0, true),
        ReedlineEvent::Edit(vec![EditCommand::MoveToPosition {
            position: 8,
            select: false
        }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stage_under_the_cursor_is_underlined_when_there_are_several() {
    let shell = common::shell().await;
    let hl = FudeHighlighter::new(shell);
    let underlined = |pieces: &[(nu_ansi_term::Style, String)]| -> String {
        pieces
            .iter()
            .filter(|(s, _)| s.is_underline)
            .map(|(_, t)| t.as_str())
            .collect()
    };
    assert_eq!(underlined(&hl.pieces(LINE, 10)), "grep x");
    assert_eq!(underlined(&hl.pieces(LINE, 0)), "ls -l");
    // A single stage is not underlined.
    assert_eq!(underlined(&hl.pieces("ls -l", 1)), "");
}

fn descriptions(list: &[reedline::Suggestion]) -> Vec<(String, Option<String>)> {
    list.iter()
        .map(|s| (s.value.clone(), s.description.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn command_completions_say_what_each_command_is() {
    let shell = common::shell().await;
    common::run(&shell, "fudefn_x() { :; }; alias fudeal_x='echo hi'").await;
    let mut c = FudeCompleter::new(shell);
    let d = descriptions(c.complete("fudefn_", 7).suggestions());
    assert_eq!(d, [("fudefn_x".to_owned(), Some("function".to_owned()))]);
    let d = descriptions(c.complete("fudeal_", 7).suggestions());
    assert_eq!(
        d,
        [("fudeal_x".to_owned(), Some("alias for echo hi".to_owned()))]
    );
    let d = descriptions(c.complete("ls | pus", 8).suggestions());
    let pushd = d
        .iter()
        .find(|(v, _)| v == "pushd")
        .unwrap_or_else(|| panic!("{d:?}"));
    let desc = pushd.1.as_deref().unwrap();
    assert!(
        !desc.is_empty() && !desc.starts_with("pushd - "),
        "{desc:?}"
    );
    // Command names after a separator replace just that word.
    let all = c.complete("ls && pus", 9).suggestions().to_vec();
    let s = all.iter().find(|s| s.value == "pushd").unwrap();
    assert_eq!((s.span.start, s.span.end), (6, 9));
    let d = descriptions(c.complete("whil", 4).suggestions());
    assert!(
        d.contains(&("while".to_owned(), Some("keyword".to_owned()))),
        "{d:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn flags_come_from_completion_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("frob"),
        "# frob's flags\n-v --verbose  say more\n--dry-run\tchange nothing\n-q\n",
    )
    .unwrap();
    let shell = common::shell().await;
    let mut c = FudeCompleter::new(shell).with_dir(dir.path().to_owned());
    let d = descriptions(
        c.complete("echo x | /usr/local/bin/frob --", 31)
            .suggestions(),
    );
    assert_eq!(
        d,
        [
            ("--verbose".to_owned(), Some("say more".to_owned())),
            ("--dry-run".to_owned(), Some("change nothing".to_owned())),
        ]
    );
    // The span replaces the flag being typed.
    let all = c.complete("frob --v", 8).suggestions().to_vec();
    let s = &all[0];
    assert_eq!(
        (s.value.as_str(), s.span.start, s.span.end),
        ("--verbose", 5, 8)
    );
    // Fude's own builtins describe their flags.
    let d = descriptions(c.complete("always -", 8).suggestions());
    assert!(
        d.contains(&(
            "-r".to_owned(),
            Some("remove the rules for these commands".to_owned())
        )),
        "{d:?}"
    );
    // Not a flag: nothing added.
    assert!(
        c.complete("frob x", 6)
            .suggestions()
            .iter()
            .all(|s| !s.value.starts_with('-'))
    );
}

/// Plan 7e Task 5: the user's completion files come first, then the system's (the tools' own,
/// in the image); a command's file in the user's folder wins over the system's whole.
#[tokio::test(flavor = "multi_thread")]
async fn user_completion_files_win_over_the_systems() {
    let user = tempfile::tempdir().unwrap();
    let system = tempfile::tempdir().unwrap();
    std::fs::write(
        system.path().join("frob"),
        "-a  the system's a\n-s  only the system's\n",
    )
    .unwrap();
    std::fs::write(
        system.path().join("grep"),
        "-c --count  count the lines instead\n",
    )
    .unwrap();
    std::fs::write(user.path().join("frob"), "-a  the user's a\n").unwrap();
    let shell = common::shell().await;
    let mut c =
        FudeCompleter::new(shell).with_dirs(vec![user.path().to_owned(), system.path().to_owned()]);
    let d = descriptions(c.complete("frob -", 6).suggestions());
    assert_eq!(d, [("-a".to_owned(), Some("the user's a".to_owned()))]);
    let d = descriptions(c.complete("grep --c", 8).suggestions());
    assert_eq!(
        d,
        [(
            "--count".to_owned(),
            Some("count the lines instead".to_owned())
        )]
    );
    // Fude looks in the system's folder last.
    let dirs = fude::config::completion_dirs();
    let system_dir = std::path::Path::new(fude::config::SYSTEM_COMPLETIONS);
    assert_eq!(
        dirs.last().map(std::path::PathBuf::as_path),
        Some(system_dir)
    );
    assert_eq!(
        fude::config::SYSTEM_COMPLETIONS,
        "/boot/share/fude/completions"
    );
}

#[test]
fn completion_files_parse() {
    assert_eq!(
        parse_flags("-a --all  everything\n  # note\n\n-b\n"),
        [
            ("-a".to_owned(), "everything".to_owned()),
            ("--all".to_owned(), "everything".to_owned()),
            ("-b".to_owned(), String::new()),
        ]
    );
}
