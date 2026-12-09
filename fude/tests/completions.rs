//! The tools' completion files in brush's own completion, which Fude's editor on Sumi uses
//! (plan 7e Task 5, ruling T5-I1).

mod common;

use brush_core::completion::SpecName;

/// The candidates for `line`, completed at its end, sorted.
async fn candidates(shell: &mut brush_core::Shell<common::Host>, line: &str) -> Vec<String> {
    let mut got = shell.complete(line, line.len()).await.unwrap().candidates;
    got.sort();
    got
}

/// Tab after `ls -` offers the flags of `ls`'s completion file, read on the first Tab; a word
/// that is not a flag still completes file names, and a command without a file is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn tab_offers_a_commands_flags_from_its_completion_file() {
    let files = tempfile::tempdir().unwrap();
    std::fs::write(
        files.path().join("ls"),
        "-a --all  show the names that start with a dot\n-l  one line each, with details\n--help  show this help\n",
    )
    .unwrap();
    let shell = common::shell().await;
    let mut s = shell.lock().await;
    let folder = files.path().to_string_lossy().into_owned();
    s.set_env_global("FUDE_COMPLETIONS", brush_core::ShellVariable::new(folder))
        .unwrap();
    fude::completions::register(&mut s).unwrap();

    assert_eq!(
        candidates(&mut s, "ls -").await,
        ["--all", "--help", "-a", "-l"]
    );
    assert_eq!(candidates(&mut s, "ls --a").await, ["--all"]);
    assert_eq!(candidates(&mut s, "/boot/bin/ls -l").await, ["-l"]);
    // Read on the first Tab: a changed file is not read again.
    std::fs::write(files.path().join("ls"), "-z  changed\n").unwrap();
    assert_eq!(
        candidates(&mut s, "ls -").await,
        ["--all", "--help", "-a", "-l"]
    );

    // Not a flag: file names, as before (the tests run in Fude's folder).
    let names = candidates(&mut s, "ls Cargo.t").await;
    assert_eq!(names, ["Cargo.toml"]);
    let names = candidates(&mut s, "ls ").await;
    assert!(
        names.iter().any(|n| n == "Cargo.toml") && names.iter().all(|n| !n.starts_with('-')),
        "{names:?}"
    );

    // Only commands with a file get a spec.
    assert!(s.completion_config().get(SpecName::Command("ls")).is_some());
    assert!(
        s.completion_config()
            .get(SpecName::Command("frob"))
            .is_none()
    );
}
