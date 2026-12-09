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
    assert!(
        p.starts_with("\x1b[38;2;143;170;204mjeff@sumi\x1b[0m"),
        "{p:?}"
    );
    assert!(
        p.contains("\x1b[38;2;133;133;127m~/src/sumi\x1b[0m"),
        "{p:?}"
    );
}

#[test]
fn git_branch_and_status_are_off_by_default() {
    let p = render_default(&PromptInfo {
        status: 1,
        git_branch: None,
        ..info()
    });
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
    assert!(
        p.contains("\x1b[38;2;225;127;108m2\x1b[0m"),
        "status in red: {p:?}"
    );
    // A zero status shows nothing even with the option on.
    let ok = render_default(&PromptInfo {
        show_status: true,
        ..info()
    });
    assert_eq!(strip(&ok), "jeff@sumi ~/src/sumi $ ");
}

#[test]
fn git_branch_is_read_from_head() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/fude\n").unwrap();
    std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
    assert_eq!(
        fude::prompt::git_branch(&dir.path().join("a/b")).as_deref(),
        Some("fude")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_function_in_init_replaces_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init");
    std::fs::write(
        &init,
        "greeting=hello\nprompt() { echo \"$greeting [$?]> \"; }\n",
    )
    .unwrap();

    let mut shell = build_shell::<Host>(
        &ShellOptions {
            interactive: true,
            ..Default::default()
        },
        DefaultProcessLauncher,
    )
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
    let shell = build_shell::<Host>(
        &ShellOptions {
            interactive: true,
            ..Default::default()
        },
        DefaultProcessLauncher,
    )
    .await
    .unwrap();
    let p = strip(&fude::prompt::compose(&shell).await);
    assert!(p.ends_with(" $ ") && p.contains('@'), "{p:?}");
}

/// Plan 7e Task 3: Fude's backend calls its line hooks around each read (on Sumi the launcher's
/// runs): `before_read` once the prompt is composed and before the editor reads, `after_read`
/// when a line (or a bound command) came, never at the input's end.
#[test]
fn line_hooks_run_around_each_read() {
    use std::sync::{Arc, Mutex};

    use brush_interactive::{InputBackend, InteractivePrompt, ReadResult, ShellError, ShellRef};
    use fude::backend::{FudeBackend, LineHooks};

    struct Lines(Vec<ReadResult>, Arc<Mutex<Vec<&'static str>>>);

    impl InputBackend for Lines {
        async fn read_line(
            &mut self,
            _: &ShellRef<impl brush_core::ShellExtensions>,
            _: InteractivePrompt,
        ) -> Result<ReadResult, ShellError> {
            self.1.lock().unwrap().push("read");
            Ok(self.0.remove(0))
        }
    }

    struct Hooks(Arc<Mutex<Vec<&'static str>>>);

    impl LineHooks for Hooks {
        fn before_read(&self) {
            self.0.lock().unwrap().push("before");
        }

        fn after_read(&self) {
            self.0.lock().unwrap().push("after");
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let lines = Lines(
        vec![
            ReadResult::Input("x".into()),
            ReadResult::BoundCommand("y".into()),
            ReadResult::Eof,
        ],
        Arc::clone(&log),
    );
    let mut backend = FudeBackend::new(lines).with_hooks(Arc::new(Hooks(Arc::clone(&log))));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let shell = build_shell::<Host>(&ShellOptions::default(), DefaultProcessLauncher)
            .await
            .unwrap();
        let shell = Arc::new(tokio::sync::Mutex::new(shell));
        for _ in 0..3 {
            let _ = backend
                .read_line(&shell, InteractivePrompt::default())
                .await
                .unwrap();
        }
    });
    assert_eq!(
        *log.lock().unwrap(),
        [
            "before", "read", "after", "before", "read", "after", "before", "read"
        ]
    );
}
