//! Shared test helpers.
#![allow(dead_code)]

use std::sync::Arc;

use brush_core::extensions::{DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl};
use fude::{ShellOptions, build_shell};

/// A shell with brush's own launcher.
pub type Host = ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher>;

/// An interactive Fude shell, ready for the editor.
pub async fn shell() -> brush_interactive::ShellRef<Host> {
    let shell = build_shell::<Host>(
        &ShellOptions {
            interactive: true,
            ..Default::default()
        },
        DefaultProcessLauncher,
    )
    .await
    .unwrap();
    Arc::new(tokio::sync::Mutex::new(shell))
}

/// Runs `script` in `shell`.
pub async fn run(shell: &brush_interactive::ShellRef<Host>, script: &str) {
    let mut s = shell.lock().await;
    let params = s.default_exec_params();
    let _ = s
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await
        .unwrap();
}

/// Removes ANSI colour escapes.
pub fn strip(s: &str) -> String {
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
