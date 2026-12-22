//! Fude's function files (`$FUDE_FUNCTIONS`, else `/sys/share/fude/functions`): read by an
//! interactive shell before the init file, which has the last word.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{Host, run, shell};
use fude::config::{is_shipped, load_startup};

type Shell = brush_interactive::ShellRef<Host>;

/// A folder with `files` (name, contents).
fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

/// A shell started with the function files of `functions` and the init file `init`.
async fn started(functions: &Path, init: &str) -> Shell {
    let home = folder(&[("init", init)]);
    let shell = shell().await;
    run(&shell, &format!("FUDE_FUNCTIONS='{}'", functions.display())).await;
    load_startup(&mut *shell.lock().await, Some(&home.path().join("init"))).await;
    shell
}

async fn var(shell: &Shell, name: &str) -> Option<String> {
    shell.lock().await.env_str(name).map(|v| v.into_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn functions_load_in_name_order_and_init_wins() {
    let dir = folder(&[("b", "X=$X-b"), ("a", "X=a; f() { X=shipped; }")]);
    let shell = started(dir.path(), "").await;
    assert_eq!(var(&shell, "X").await.as_deref(), Some("a-b"));
    run(&shell, "f").await;
    assert_eq!(var(&shell, "X").await.as_deref(), Some("shipped"));

    let shell = started(dir.path(), "f() { X=mine; }").await;
    run(&shell, "f").await;
    assert_eq!(var(&shell, "X").await.as_deref(), Some("mine"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_can_remove_one() {
    let dir = folder(&[("f", "f() { X=shipped; }")]);
    let shell = started(dir.path(), "").await;
    assert!(shell.lock().await.funcs().get("f").is_some());
    let shell = started(dir.path(), "unset -f f").await;
    assert!(shell.lock().await.funcs().get("f").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn leftovers_are_skipped() {
    let dir = folder(&[(".f.swp", "X=bad")]);
    std::fs::create_dir(dir.path().join("old")).unwrap();
    let shell = started(dir.path(), "Y=init").await;
    assert_eq!(var(&shell, "X").await, None);
    assert_eq!(var(&shell, "Y").await.as_deref(), Some("init"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_file_does_not_stop_the_rest() {
    let dir = folder(&[("a", "f() {"), ("b", "X=b")]);
    let shell = started(dir.path(), "Y=init").await;
    assert_eq!(var(&shell, "X").await.as_deref(), Some("b"));
    assert_eq!(var(&shell, "Y").await.as_deref(), Some("init"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_folder_is_fine() {
    let shell = started(Path::new("/nonexistent/functions"), "Y=init").await;
    assert_eq!(var(&shell, "Y").await.as_deref(), Some("init"));
}

#[test]
fn only_a_plain_name_with_a_file_is_shipped() {
    let dir = folder(&[("f", ""), (".f.swp", ""), ("-p", ""), ("--", "")]);
    std::fs::create_dir(dir.path().join("old")).unwrap();
    assert!(is_shipped(dir.path(), "f"));
    for name in [
        "g", ".f.swp", "-p", "--", "old", "", ".", "..", "./f", "old/../f",
    ] {
        assert!(!is_shipped(dir.path(), name), "{name}");
    }
}

/// `fude` with `args` and the function files of `functions`: its stdout, a pipe.
fn fude(functions: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_fude"))
        .args(args)
        .env("FUDE_FUNCTIONS", functions)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn scripts_load_none() {
    let dir = folder(&[("f", "f() { :; }"), ("script", "type f; echo done")]);
    let script = dir.path().join("script");
    assert_eq!(fude(dir.path(), &[script.to_str().unwrap()]), "done\n");
    assert_eq!(fude(dir.path(), &["-c", "type f; echo done"]), "done\n");
}

/// The wrapper Fude ships adds nothing in a pipe or a file.
#[test]
fn the_shipped_wrapper_is_plain_in_a_pipe() {
    let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("share/functions");
    let script = format!(
        ". '{}/ls'; type ls | head -n 1; ls -d /bin | cat; ls -d /bin",
        shipped.display()
    );
    assert_eq!(
        fude(&shipped, &["-c", &script]),
        "ls is a function\n/bin\n/bin\n"
    );
}
