//! Suggestions after the cursor: history first (favouring this folder), then
//! the first completion. Shown dimmed; → or End accepts.

use std::sync::{Arc, Mutex};

use brush_interactive::ShellRef;
use nu_ansi_term::Style;

use super::with_shell;
use crate::history::History;
use crate::narrow::{Policy, SharedPolicy};
use crate::style::term::{DIM, TEAL};

/// The suggestion a completion gives for `line`: the rest of the first
/// candidate, if it extends the word being completed.
#[must_use]
pub fn completion_hint(
    line: &str,
    completions: &brush_core::completion::Completions,
) -> Option<String> {
    let start = completions.insertion_index;
    let end = start.checked_add(completions.delete_count)?;
    let token = line.get(start..end)?;
    let candidate = completions.candidates.first()?;
    let candidate = candidate.trim_end_matches(' ');
    // Only at the end of the line, and only when it extends what's typed.
    if end != line.len() || !candidate.starts_with(token) || candidate.len() == token.len() {
        return None;
    }
    Some(candidate[token.len()..].to_owned())
}

/// Fude's hinter.
pub struct FudeHinter<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
    history: Arc<Mutex<History>>,
    policy: Option<SharedPolicy>,
    trace: Option<super::trace::Trace>,
    current: String,
}

/// The `◇` markers for the narrowed commands in `line` (by `only` or a rule),
/// e.g. `◇ .`; several are joined with `  `.
#[must_use]
pub fn markers(line: &str, policy: &Policy) -> String {
    crate::stages::stages(line)
        .iter()
        .filter_map(|st| {
            let words: Vec<&str> = st.words.iter().map(String::as_str).collect();
            policy.marker(&words)
        })
        .collect::<Vec<_>>()
        .join("  ")
}

impl<SE: brush_core::ShellExtensions> FudeHinter<SE> {
    /// A hinter for `shell`, suggesting from `history`.
    pub const fn new(shell: ShellRef<SE>, history: Arc<Mutex<History>>) -> Self {
        Self {
            shell,
            history,
            policy: None,
            trace: None,
            current: String::new(),
        }
    }

    /// Also shows the `◇` marker for narrowed commands, from `policy`.
    #[must_use]
    pub fn with_policy(mut self, policy: SharedPolicy) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Also writes each new suggestion to `trace`.
    #[must_use]
    pub fn with_trace(mut self, trace: super::trace::Trace) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Works out the suggestion for `line` with the cursor at `pos`.
    pub fn suggestion(&self, line: &str, pos: usize) -> String {
        if pos != line.len() || line.trim().is_empty() {
            return String::new();
        }
        let (folder, completions) = with_shell(&self.shell, |shell| {
            let folder = shell.working_dir().to_string_lossy().into_owned();
            let from_history = self
                .history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .suggest(line, &folder)
                .map(|s| s[line.len()..].to_owned());
            if let Some(h) = from_history {
                return (folder, Err(h));
            }
            let completions = super::block_on(shell.complete(line, pos));
            (folder, Ok(completions.ok()))
        });
        let _ = folder;
        match completions {
            Err(from_history) => from_history,
            Ok(Some(c)) => completion_hint(line, &c).unwrap_or_default(),
            Ok(None) => String::new(),
        }
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Hinter for FudeHinter<SE> {
    fn handle(
        &mut self,
        line: &str,
        pos: usize,
        _history: &dyn reedline::History,
        use_ansi_coloring: bool,
        _cwd: &str,
    ) -> String {
        self.current = self.suggestion(line, pos);
        if let Some(trace) = &self.trace {
            trace.hint(&self.current);
        }
        let marker = match &self.policy {
            Some(p) if pos == line.len() => markers(line, &crate::narrow::lock(p)),
            _ => String::new(),
        };
        let mut shown = if use_ansi_coloring && !self.current.is_empty() {
            Style::new().fg(DIM).paint(&self.current).to_string()
        } else {
            self.current.clone()
        };
        if !marker.is_empty() {
            let marker = format!("  {marker}");
            if use_ansi_coloring {
                shown.push_str(&Style::new().fg(TEAL).paint(marker).to_string());
            } else {
                shown.push_str(&marker);
            }
        }
        shown
    }

    fn complete_hint(&self) -> String {
        self.current.clone()
    }

    fn next_hint_token(&self) -> String {
        // The hint up to and including the next word.
        let s = &self.current;
        let start = s.len() - s.trim_start().len();
        let end = s[start..]
            .find(char::is_whitespace)
            .map_or(s.len(), |i| start + i);
        s[..end].to_owned()
    }
}
