//! Peek: runs the line on a copy of the shell and shows the first screenful.

mod common;

use std::time::{Duration, Instant};

use brush_core::extensions::DefaultProcessLauncher;
use fude::capture::capture;
use fude::editor::peek::{PEEK_COMMAND, binding, frame, lines_for, render};
use fude::launcher::{FudeLauncher, LaunchLog};
use reedline::{KeyCode, KeyModifiers, ReedlineEvent};

const T: Duration = Duration::from_secs(3);

#[test]
fn alt_enter_is_peek_and_nothing_else_runs_it() {
    let kb = fude::editor::key_bindings_for_test();
    assert_eq!(
        kb.find_binding(KeyModifiers::ALT, KeyCode::Enter),
        Some(binding())
    );
    // It closes an open completion menu first.
    assert_eq!(
        binding(),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Esc,
            ReedlineEvent::ExecuteHostCommand(PEEK_COMMAND.to_owned())
        ])
    );
    // Only that one key sends it.
    let peeks = kb
        .get_keybindings()
        .values()
        .filter(|e| **e == binding())
        .count();
    assert_eq!(peeks, 1);
}

#[test]
fn peek_clears_what_was_drawn_below_the_line_before_printing() {
    let c = fude::capture::Captured {
        text: String::from("Cargo.lock\n"),
        ..Default::default()
    };
    let f = frame(1, &c);
    assert!(f.starts_with("\n\r\n\x1b[J"), "{f:?}");
    assert!(f.ends_with(&render(&c)));
}

#[tokio::test(flavor = "multi_thread")]
async fn peek_shows_the_first_screenful() {
    let shell = common::shell().await;
    let shell = shell.lock().await;
    let n = lines_for(24);
    let c = capture(
        &shell,
        "i=0; while [ $i -lt 100 ]; do echo line$i; i=$((i+1)); done",
        n,
        T,
        true,
        None,
    )
    .await;
    assert_eq!(c.text.lines().count(), n);
    assert!(c.text.starts_with("line0\nline1\n"));
    assert!(c.truncated);
    assert!(common::strip(&render(&c)).contains("more output not shown"));
}

#[tokio::test(flavor = "multi_thread")]
async fn peek_runs_on_a_copy_and_leaves_the_shell_alone() {
    let shell = common::shell().await;
    let shell = shell.lock().await;
    let before = shell.working_dir().to_owned();
    let c = capture(&shell, "cd /; peeked=yes; pwd; false", 20, T, true, None).await;
    assert_eq!(c.text, "/\n");
    assert_eq!(c.status, Some(1));
    assert!(common::strip(&render(&c)).contains("exit 1"));
    assert_eq!(shell.working_dir(), before);
    assert!(shell.env_str("peeked").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn peek_shows_errors_reads_nothing_and_stops_slow_runs() {
    let shell = common::shell().await;
    let shell = shell.lock().await;

    let c = capture(&shell, "echo oops >&2", 20, T, true, None).await;
    assert_eq!(c.text, "oops\n");

    // Standard input is the null device: `cat` ends at once.
    let start = Instant::now();
    let c = capture(&shell, "cat; echo after", 20, T, true, None).await;
    assert_eq!(c.text, "after\n");
    assert!(start.elapsed() < Duration::from_secs(2));

    let start = Instant::now();
    let c = capture(
        &shell,
        "echo first; sleep 10",
        20,
        Duration::from_millis(500),
        true,
        None,
    )
    .await;
    assert!(c.timed_out);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(common::strip(&render(&c)).contains("still running"));
}

/// Whether a process with this command line is running (not a zombie).
fn running(pattern: &str) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-axo", "state=,command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|l| l.contains(pattern) && !l.trim_start().starts_with('Z'))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_peek_leaves_nothing_running() {
    let launcher = FudeLauncher::new(DefaultProcessLauncher, LaunchLog::default(), false);
    let shell =
        fude::build_shell::<fude::FudeExtensions>(&fude::ShellOptions::default(), launcher.clone())
            .await
            .unwrap();
    for script in [
        "sleep 31.7",
        "sleep 31.8 | cat",
        "yes | head -n 100000000 >/dev/null; sleep 31.9",
    ] {
        let c = capture(
            &shell,
            script,
            20,
            Duration::from_millis(300),
            true,
            Some(&launcher),
        )
        .await;
        assert!(c.timed_out, "{script}");
        let marker = &script[script.find("sleep").unwrap()..][..10];
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(marker) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            !running(marker),
            "{script} still running after the peek stopped"
        );
    }
    // Launches made for the peek are marked, and the marker never reaches the program.
    let records = launcher.log().records();
    assert!(!records.is_empty() && records.iter().all(|r| r.peek));
}
