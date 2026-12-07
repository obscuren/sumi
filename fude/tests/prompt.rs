//! Fude's prompt and init file.

use brush_core::extensions::{DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl};
use fude::prompt::{PromptInfo, render_default};
use fude::{ShellOptions, build_shell};

type Host = ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher>;

fn strip(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        match (esc, c) {
            (false, '\x1b') => esc = true,
            (true, 'm') => esc = false,
            (true, _) => {}
            (false, c) => out.push(c),
        }
    }
    out
}

fn info() -> PromptInfo {
    PromptInfo {
        user: "jeff".into(),
        host: "sumi".into(),
        path: "~/src/sumi".into(),
        ..PromptInfo::default()
    }
}

#[test]
fn default_prompt_is_user_at_host_path_dollar() {
    let p = render_default(&info());
    assert_eq!(strip(&p), "jeff@sumi ~/src/sumi $ ");
    // User and host in the theme's blue (ANSI[4] = #8FAACC), the path dimmed (ANSI[8]).
    assert!(p.starts_with("\x1b[38;2;143;170;204mjeff@sumi\x1b[0m"), "{p:?}");
    assert!(p.contains("\x1b[38;2;133;133;127m~/src/sumi\x1b[0m"), "{p:?}");
}

#[test]
fn git_branch_and_status_are_off_by_default() {
    let p = render_default(&PromptInfo { status: 1, git_branch: None, ..info() });
    assert_eq!(strip(&p), "jeff@sumi ~/src/sumi $ ");
}

#[test]
fn options_add_branch_and_red_status() {
    let p = render_default(&PromptInfo {
        status: 2,
        show_status: true,
        git_branch: Some("main".into()),
        ..info()
    });
    assert_eq!(strip(&p), "jeff@sumi ~/src/sumi main 2 $ ");
    assert!(p.contains("\x1b[38;2;225;127;108m2\x1b[0m"), "status in red: {p:?}");
    // A zero status shows nothing even with the option on.
    let ok = render_default(&PromptInfo { show_status: true, ..info() });
    assert_eq!(strip(&ok), "jeff@sumi ~/src/sumi $ ");
}

#[test]
fn git_branch_is_read_from_head() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/fude\n").unwrap();
    std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
    assert_eq!(fude::prompt::git_branch(&dir.path().join("a/b")).as_deref(), Some("fude"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_function_in_init_replaces_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init");
    std::fs::write(&init, "greeting=hello\nprompt() { echo \"$greeting [$?]> \"; }\n").unwrap();

    let mut shell = build_shell::<Host>(&ShellOptions { interactive: true, ..Default::default() }, DefaultProcessLauncher)
        .await
        .unwrap();
    fude::config::load_init(&mut shell, &init).await;
    shell.set_last_exit_status(3);

    assert_eq!(fude::prompt::compose(&shell).await, "hello [3]> ");
    // Running the prompt doesn't touch the shell's own state.
    assert_eq!(shell.last_exit_status(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_prompt_function_the_default_is_used() {
    let shell = build_shell::<Host>(&ShellOptions { interactive: true, ..Default::default() }, DefaultProcessLauncher)
        .await
        .unwrap();
    let p = strip(&fude::prompt::compose(&shell).await);
    assert!(p.ends_with(" $ ") && p.contains('@'), "{p:?}");
}
