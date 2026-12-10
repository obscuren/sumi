//! Fude's line editor pieces: history, suggestions, colours, multi-line input.

mod common;

use std::sync::{Arc, Mutex};

use brush_interactive::highlighting::HighlightKind;
use fude::editor::{FudeHighlighter, FudeHinter, FudeValidator, complete_hint_for_test};
use fude::history::History;
use reedline::{Hinter as _, Validator as _};

#[test]
fn history_suggests_newest_match_preferring_this_folder() {
    let mut h = History::in_memory();
    h.add("git status", "/a");
    h.add("git stash", "/b");
    h.add("git switch main", "/c");
    assert_eq!(h.suggest("git st", "/a"), Some("git status"));
    assert_eq!(h.suggest("git st", "/elsewhere"), Some("git stash"));
    assert_eq!(h.suggest("git s", "/z"), Some("git switch main"));
    // Only longer matches; nothing for an empty line.
    assert_eq!(h.suggest("git status", "/a"), None);
    assert_eq!(h.suggest("", "/a"), None);
}

#[test]
fn history_skips_blanks_and_repeats_and_round_trips_through_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fude/history");
    let mut h = History::load(path.clone());
    h.add("   ", "/a");
    h.add("echo 'a\tb'\necho c\\d", "/with\ttab");
    h.add("echo 'a\tb'\necho c\\d", "/with\ttab");
    h.add("ls", "/a");
    assert_eq!(h.entries().len(), 2);

    let again = History::load(path);
    assert_eq!(again.entries(), h.entries());
    assert_eq!(again.entries()[0].command, "echo 'a\tb'\necho c\\d");
    assert_eq!(again.entries()[0].folder, "/with\ttab");
}

#[tokio::test(flavor = "multi_thread")]
async fn suggestions_come_from_history_first_then_completions() {
    let shell = common::shell().await;
    common::run(&shell, "zzfudecommand() { :; }").await;
    let history = Arc::new(Mutex::new(History::in_memory()));
    let hinter = FudeHinter::new(shell.clone(), history.clone());

    // Nothing in history: the completion of the command name.
    assert_eq!(hinter.suggestion("zzfude", 6), "command");

    // A history entry wins over the completion.
    let cwd = shell
        .lock()
        .await
        .working_dir()
        .to_string_lossy()
        .into_owned();
    history
        .lock()
        .unwrap()
        .add("zzfudecommand --from-history", &cwd);
    assert_eq!(hinter.suggestion("zzfude", 6), "command --from-history");

    // Only with the cursor at the end.
    assert_eq!(hinter.suggestion("zzfude", 3), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_a_suggestion_takes_the_plain_text() {
    let shell = common::shell().await;
    let history = Arc::new(Mutex::new(History::in_memory()));
    history.lock().unwrap().add("echo accepted", "/");
    let mut hinter = FudeHinter::new(shell, history);
    let shown = hinter.handle("ec", 2, &reedline::FileBackedHistory::default(), true, "/");
    assert_eq!(common::strip(&shown), "ho accepted");
    assert_ne!(shown, "ho accepted", "shown dimmed");
    assert_eq!(hinter.complete_hint(), "ho accepted");
    assert_eq!(hinter.next_hint_token(), "ho");
}

#[test]
fn completion_hint_extends_only_the_word_at_the_end() {
    assert_eq!(
        complete_hint_for_test("ls src/ma", 3, 6, &["src/main.rs"]),
        Some("in.rs".into())
    );
    assert_eq!(complete_hint_for_test("ls src/ma", 3, 6, &["other"]), None);
    assert_eq!(complete_hint_for_test("ls src", 3, 3, &["src"]), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_commands_are_red_even_while_typing() {
    let shell = common::shell().await;
    let hl = FudeHighlighter::new(shell);
    let red = fude::editor::style_for(HighlightKind::NotFoundCommand);
    let command = fude::editor::style_for(HighlightKind::Builtin);
    assert_eq!(red.foreground, Some(fude::style::term::RED));

    // Cursor inside the unknown word: still red.
    let pieces = hl.pieces("nosuchcmdfude arg", 3);
    assert_eq!(pieces[0], (red, "nosuchcmdfude".to_owned()));
    // A known command is not.
    // (The cursor's stage, the second, is underlined.)
    let pieces = hl.pieces("echo hi | nosuchcmdfude", 23);
    assert_eq!(pieces[0], (command, "echo".to_owned()));
    assert!(
        pieces.contains(&(red.underline(), "nosuchcmdfude".to_owned())),
        "{pieces:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn incomplete_input_continues_on_a_new_line() {
    let shell = common::shell().await;
    let v = FudeValidator::new(shell);
    let incomplete = |s| matches!(v.validate(s), reedline::ValidationResult::Incomplete);
    assert!(incomplete("for i in 1 2; do"));
    assert!(incomplete("echo 'open"));
    assert!(incomplete("echo a |"));
    assert!(!incomplete("for i in 1 2; do echo $i; done"));
    assert!(!incomplete("echo done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trace_file_is_a_shell_variable_never_an_inherited_one() {
    use fude::editor::trace::file;
    let shell = common::shell().await;
    assert_eq!(file(&*shell.lock().await), None);
    // Typed at the prompt: the shell's own.
    common::run(&shell, "FUDE_EDITOR_TRACE=/tmp/own.out").await;
    assert_eq!(
        file(&*shell.lock().await),
        Some(std::path::PathBuf::from("/tmp/own.out"))
    );
    common::run(&shell, "FUDE_EDITOR_TRACE=").await;
    assert_eq!(file(&*shell.lock().await), None);
    // Exported, as every variable that came with the process's environment is (a `sudo
    // fude` gets its asker's): not read, so that shell appends to no file another named.
    common::run(&shell, "export FUDE_EDITOR_TRACE=/tmp/theirs.out").await;
    assert_eq!(file(&*shell.lock().await), None);
}

fn trace_lines(file: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn editor_trace_lines() {
    use fude::editor::trace::{Trace, highlight_line, hint_line, peek_line};

    // The three line forms.
    assert_eq!(hint_line("ho accepted"), "hint ho accepted");
    assert_eq!(hint_line("ho one\necho two"), "hint ho one");
    assert_eq!(
        highlight_line("nosuchcmd", "red"),
        "highlight nosuchcmd red"
    );
    assert_eq!(peek_line(3), "peek 3 lines");

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("editor.out");
    let trace = Trace::default();

    // Off until a file is set: nothing is written, nothing made.
    trace.hint("ho");
    trace.highlight(vec![("ls".to_owned(), "blue")]);
    trace.peek(1);
    assert!(!file.exists());

    // A line only when what it says changed, not at each repaint.
    trace.start_line(Some(file.clone()));
    trace.hint("ho accepted");
    trace.hint("ho accepted");
    trace.hint("");
    trace.hint("ho accepted");
    trace.highlight(vec![("nosuch".to_owned(), "red")]);
    trace.highlight(vec![("nosuch".to_owned(), "red")]);
    trace.highlight(vec![("nosuchcmd".to_owned(), "red")]);
    trace.highlight(vec![
        ("ls".to_owned(), "blue"),
        ("nosuchcmd".to_owned(), "red"),
    ]);
    trace.peek(3);
    assert_eq!(
        trace_lines(&file),
        [
            "hint ho accepted",
            "hint ho accepted",
            "highlight nosuch red",
            "highlight nosuchcmd red",
            "highlight ls blue",
            "peek 3 lines",
        ]
    );

    // A new line starts from nothing shown; no file, no lines.
    trace.start_line(Some(file.clone()));
    trace.hint("ho accepted");
    trace.start_line(None);
    trace.hint("other");
    trace.peek(9);
    assert_eq!(trace_lines(&file).len(), 7);
    assert_eq!(trace_lines(&file)[6], "hint ho accepted");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_editor_traces_its_hints_and_command_colours() {
    use fude::editor::trace::Trace;

    let shell = common::shell().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("editor.out");
    let trace = Trace::default();
    trace.start_line(Some(file.clone()));

    let history = Arc::new(Mutex::new(History::in_memory()));
    history.lock().unwrap().add("echo accepted", "/");
    let mut hinter = FudeHinter::new(shell.clone(), history).with_trace(trace.clone());
    let none = reedline::FileBackedHistory::default();
    let _ = hinter.handle("ec", 2, &none, true, "/");
    // A repaint with nothing changed.
    let _ = hinter.handle("ec", 2, &none, true, "/");

    let hl = FudeHighlighter::new(shell).with_trace(trace);
    let _ = reedline::Highlighter::highlight(&hl, "nosuchcmdfude", 13);
    let _ = reedline::Highlighter::highlight(&hl, "nosuchcmdfude", 13);
    let _ = reedline::Highlighter::highlight(&hl, "echo hi | nosuchcmdfude -x", 26);

    assert_eq!(
        trace_lines(&file),
        [
            "hint ho accepted",
            "highlight nosuchcmdfude red",
            "highlight echo blue",
        ]
    );
}
