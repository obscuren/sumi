//! Tab completion, from brush's completion engine.

use brush_interactive::ShellRef;
use nu_ansi_term::Style;

use super::with_shell;
use crate::style::term::BLUE;

/// Turns brush's completions for `line` into reedline suggestions.
#[must_use]
pub fn suggestions(line: &str, completions: brush_core::completion::Completions) -> Vec<reedline::Suggestion> {
    let filenames = completions.options.treat_as_filenames;
    completions
        .candidates
        .into_iter()
        .map(|mut value| {
            let mut start = completions.insertion_index;
            let mut delete = completions.delete_count;
            let mut style = Style::new();
            if filenames {
                if value.ends_with('/') {
                    style = style.fg(BLUE);
                }
                // Show and insert only the last path component.
                if let Some(removed) = line.get(start..start + delete)
                    && let Some(sep) = removed.rfind('/')
                    && value.starts_with(removed)
                {
                    value = value.split_off(sep + 1);
                    start += sep + 1;
                    delete -= sep + 1;
                }
            }
            let append_whitespace = value.ends_with(' ');
            if append_whitespace {
                value.pop();
            }
            reedline::Suggestion {
                value,
                description: None,
                style: Some(style),
                extra: None,
                span: reedline::Span { start, end: start + delete },
                match_indices: None,
                display_override: None,
                append_whitespace,
            }
        })
        .collect()
}

/// Fude's completer.
pub struct FudeCompleter<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
}

impl<SE: brush_core::ShellExtensions> FudeCompleter<SE> {
    /// A completer for `shell`.
    pub const fn new(shell: ShellRef<SE>) -> Self {
        Self { shell }
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Completer for FudeCompleter<SE> {
    fn complete(&mut self, line: &str, pos: usize) -> reedline::CompletionResult {
        let completions = with_shell(&self.shell, |shell| {
            tokio::runtime::Handle::current().block_on(shell.complete(line, pos))
        });
        let list = completions.map(|c| suggestions(line, c)).unwrap_or_default();
        reedline::CompletionResult::fresh(list)
    }
}
