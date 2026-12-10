//! The editor's trace: what it suggested, how it coloured a command and what a peek showed,
//! one line each, appended to the file the shell variable `FUDE_EDITOR_TRACE` names.
//!
//! It is how a test that cannot see the screen (Sumi's `fude-editor` boot, phase 7.5b Task 7)
//! checks that the editor works: `FUDE_EDITOR_TRACE=/tmp/editor.out` typed at the prompt turns
//! it on from the next line, an empty value or `unset` turns it off. The variable is the
//! shell's own, read each time a line is read; one that is exported (as any that came with
//! the process's environment is) is not read ([`file`]).
//!
//! A line is written only when what it says changed, not at every repaint (pre-flight A10):
//!
//! - `hint <suggestion>`: the suggestion shown after the cursor, when it is another than the
//!   last one shown (its first line, if it has several);
//! - `highlight <word> <style>`: a command word and the colour it is drawn in (`red` for a
//!   command that names nothing), when the word or its colour is new since the last repaint;
//! - `peek <n> lines`: a peek (Alt+Enter) showed `n` lines of output.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// The shell variable that names the trace's file.
pub const TRACE_VAR: &str = "FUDE_EDITOR_TRACE";

/// Where the trace goes for the line about to be read: the file `shell`'s variable
/// [`TRACE_VAR`] names, if it is set, not empty, and **not exported**. A value that came with
/// the process's environment is exported, and such a one is never read (review of Task 7,
/// m-4): `privd` hands a `sudo fude` its asker's environment, and the root shell must not
/// append to a file the asker named there. Typed at the prompt (`FUDE_EDITOR_TRACE=<file>`),
/// the variable is the shell's own.
#[must_use]
pub fn file(shell: &brush_core::Shell<impl brush_core::ShellExtensions>) -> Option<PathBuf> {
    if shell.env_var(TRACE_VAR)?.is_exported() {
        return None;
    }
    let file = shell.env_str(TRACE_VAR)?;
    (!file.is_empty()).then(|| PathBuf::from(file.as_ref()))
}

/// The trace's line for a suggestion.
#[must_use]
pub fn hint_line(suggestion: &str) -> String {
    format!("hint {}", suggestion.lines().next().unwrap_or_default())
}

/// The trace's line for a command word drawn in the colour `style`.
#[must_use]
pub fn highlight_line(word: &str, style: &str) -> String {
    format!("highlight {word} {style}")
}

/// The trace's line for a peek that showed `lines` lines of output.
#[must_use]
pub fn peek_line(lines: usize) -> String {
    format!("peek {lines} lines")
}

/// The trace, shared by the editor's parts (clones share their state). Off until a file is
/// set.
#[derive(Clone, Debug, Default)]
pub struct Trace(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// Where the lines go; `None`: nowhere.
    file: Option<PathBuf>,
    /// The suggestion shown last.
    hint: String,
    /// The command words drawn last, each with its colour.
    words: Vec<(String, &'static str)>,
}

impl Trace {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets where the lines go from now on (`None`: nowhere). A new line being read starts
    /// from nothing shown, so its first suggestion and words are traced.
    pub fn start_line(&self, file: Option<PathBuf>) {
        let mut state = self.lock();
        state.file = file;
        state.hint.clear();
        state.words.clear();
    }

    /// The editor shows `suggestion` (empty: none).
    pub fn hint(&self, suggestion: &str) {
        let mut state = self.lock();
        if state.file.is_none() || state.hint == suggestion {
            return;
        }
        suggestion.clone_into(&mut state.hint);
        if !suggestion.is_empty() {
            state.append(&hint_line(suggestion));
        }
    }

    /// The editor drew the command words `words`, each in its colour.
    pub fn highlight(&self, words: Vec<(String, &'static str)>) {
        let mut state = self.lock();
        if state.file.is_none() {
            return;
        }
        for pair in &words {
            if !state.words.contains(pair) {
                state.append(&highlight_line(&pair.0, pair.1));
            }
        }
        state.words = words;
    }

    /// A peek showed `lines` lines of output.
    pub fn peek(&self, lines: usize) {
        self.lock().append(&peek_line(lines));
    }
}

impl State {
    /// Appends `line` to the file, if there is one. A file that cannot be written is no
    /// reason to disturb the editor: the line is lost.
    fn append(&self, line: &str) {
        let Some(file) = &self.file else { return };
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}
