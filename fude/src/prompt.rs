//! Fude's prompt: `user@host path $`, user and host in blue, the path dimmed.
//!
//! A `prompt` function in the init file replaces the default; its output is the
//! prompt. Two options, off by default: `FUDE_PROMPT_GIT=1` adds the git branch,
//! `FUDE_PROMPT_STATUS=1` adds a failed command's exit code in red.

use std::path::{Path, PathBuf};
use std::time::Duration;

use brush_core::ShellExtensions;

use crate::capture;
use crate::style::{RESET, blue, dim, red, teal};

/// What the default prompt shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptInfo {
    /// The user name.
    pub user: String,
    /// The host name.
    pub host: String,
    /// The working directory, already shortened with `~`.
    pub path: String,
    /// The last command's exit status.
    pub status: u8,
    /// The git branch, if asked for and inside a repository.
    pub git_branch: Option<String>,
    /// Whether to show a non-zero status.
    pub show_status: bool,
}

/// Renders the default prompt.
#[must_use]
pub fn render_default(info: &PromptInfo) -> String {
    let mut s = format!(
        "{}{}@{}{RESET} {}{}{RESET}",
        blue(),
        info.user,
        info.host,
        dim(),
        info.path
    );
    if let Some(branch) = &info.git_branch {
        s.push_str(&format!(" {}{branch}{RESET}", teal()));
    }
    if info.show_status && info.status != 0 {
        s.push_str(&format!(" {}{}{RESET}", red(), info.status));
    }
    s.push_str(" $ ");
    s
}

/// The default prompt as a bash `PS1`, for brush's own line editor (the fallback).
#[must_use]
pub fn default_ps1() -> String {
    format!(
        "\\[{}\\]\\u@\\h\\[{RESET}\\] \\[{}\\]\\w\\[{RESET}\\] \\$ ",
        blue(),
        dim()
    )
}

/// Finds the git branch for `dir` by reading `.git/HEAD` in it or a parent;
/// no `git` program needed. A detached head shows as its short hash.
#[must_use]
pub fn git_branch(dir: &Path) -> Option<String> {
    let mut d: Option<&Path> = Some(dir);
    while let Some(cur) = d {
        let dotgit = cur.join(".git");
        let head = if dotgit.is_dir() {
            std::fs::read_to_string(dotgit.join("HEAD")).ok()
        } else if dotgit.is_file() {
            // A worktree or submodule: `.git` names the real git dir.
            let text = std::fs::read_to_string(&dotgit).ok()?;
            let gitdir = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
            let gitdir = if gitdir.is_relative() {
                cur.join(gitdir)
            } else {
                gitdir
            };
            std::fs::read_to_string(gitdir.join("HEAD")).ok()
        } else {
            None
        };
        if let Some(head) = head {
            let head = head.trim();
            return Some(match head.strip_prefix("ref: refs/heads/") {
                Some(branch) => branch.to_owned(),
                None => head.chars().take(7).collect(),
            });
        }
        d = cur.parent();
    }
    None
}

fn var_on<SE: ShellExtensions>(shell: &brush_core::Shell<SE>, name: &str) -> bool {
    shell.env_str(name).is_some_and(|v| v == "1")
}

/// Gathers what the default prompt shows from the shell.
pub fn info<SE: ShellExtensions>(shell: &brush_core::Shell<SE>) -> PromptInfo {
    let user = shell
        .env_str("USER")
        .or_else(|| shell.env_str("LOGNAME"))
        .map_or_else(|| String::from("?"), |u| u.into_owned());
    let host = host_name(shell)
        .map(|h| h.split('.').next().unwrap_or_default().to_owned())
        .unwrap_or_else(|| String::from("?"));
    let cwd = shell.working_dir();
    PromptInfo {
        user,
        host,
        path: shell.tilde_shorten(cwd.to_string_lossy().into_owned()),
        status: shell.last_exit_status(),
        git_branch: if var_on(shell, "FUDE_PROMPT_GIT") {
            git_branch(cwd)
        } else {
            None
        },
        show_status: var_on(shell, "FUDE_PROMPT_STATUS"),
    }
}

/// The machine's name: the system's on the host; on Sumi, `HOSTNAME`, which brush sets from
/// the console's settings (`/boot/etc/console.conf`, brush's `sumi` platform).
#[cfg(not(target_os = "sumi"))]
fn host_name<SE: ShellExtensions>(_: &brush_core::Shell<SE>) -> Option<String> {
    hostname::get().ok().and_then(|h| h.into_string().ok())
}

#[cfg(target_os = "sumi")]
fn host_name<SE: ShellExtensions>(shell: &brush_core::Shell<SE>) -> Option<String> {
    shell
        .env_str("HOSTNAME")
        .map(|h| h.into_owned())
        .filter(|h| !h.is_empty())
}

/// Composes the prompt: the output of the user's `prompt` function if there is
/// one, else the default.
pub async fn compose<SE: ShellExtensions>(shell: &brush_core::Shell<SE>) -> String {
    if shell.funcs().get("prompt").is_some() {
        let out = capture::capture(shell, "prompt", 200, Duration::from_secs(2), false, None).await;
        return out.text.trim_end_matches('\n').to_owned();
    }
    render_default(&info(shell))
}
