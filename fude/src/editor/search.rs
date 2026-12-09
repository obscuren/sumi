//! Ctrl+R: fuzzy history search over the whole line, favouring commands run in
//! the current folder. Up/down move, Enter takes the command into the line.

use std::sync::{Arc, Mutex};

use brush_interactive::ShellRef;

use super::with_shell;
use crate::history::History;

/// The menu's name.
pub const SEARCH_MENU: &str = "fude_history_search";

/// How many results to offer.
const LIMIT: usize = 50;

/// Feeds the search menu from Fude's history.
pub struct HistorySearch<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
    history: Arc<Mutex<History>>,
}

impl<SE: brush_core::ShellExtensions> HistorySearch<SE> {
    /// A search over `history`, for `shell`'s current folder.
    pub const fn new(shell: ShellRef<SE>, history: Arc<Mutex<History>>) -> Self {
        Self { shell, history }
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Completer for HistorySearch<SE> {
    fn complete(&mut self, line: &str, _pos: usize) -> reedline::CompletionResult {
        let folder = with_shell(&self.shell, |s| {
            s.working_dir().to_string_lossy().into_owned()
        });
        let found = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .search(line, &folder, LIMIT);
        let list: Vec<reedline::Suggestion> = found
            .into_iter()
            .map(|f| {
                let description = if f.folder == folder {
                    String::from("here")
                } else {
                    with_shell(&self.shell, |s| s.tilde_shorten(f.folder))
                };
                reedline::Suggestion {
                    value: f.command,
                    description: Some(description),
                    style: None,
                    extra: None,
                    // Replaces the whole line.
                    span: reedline::Span {
                        start: 0,
                        end: line.len(),
                    },
                    match_indices: None,
                    display_override: None,
                    append_whitespace: false,
                }
            })
            .collect();
        reedline::CompletionResult::fresh(list)
    }
}
