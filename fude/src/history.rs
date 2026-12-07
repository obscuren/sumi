//! Fude's command history: each entry remembers the folder it was run in, so
//! suggestions and search can favour commands run here.
//!
//! [proposal] Stored in `$XDG_DATA_HOME/fude/history` (default
//! `~/.local/share/fude/history`), one entry per line: `folder<TAB>command`,
//! with `\`, tab and newline escaped.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// One command run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The command line as entered.
    pub command: String,
    /// The working directory it was run in.
    pub folder: String,
}

/// The history, oldest first, optionally backed by a file.
#[derive(Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    file: Option<PathBuf>,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Where the history file lives by default.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|x| !x.is_empty()) {
        return Some(Path::new(&x).join("fude/history"));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share/fude/history"))
}

impl History {
    /// An empty history kept in memory only.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads the history from `path` (missing is fine) and appends to it from now on.
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (folder, command) = l.split_once('\t')?;
                Some(Entry { command: unescape(command), folder: unescape(folder) })
            })
            .collect();
        Self { entries, file: Some(path) }
    }

    /// All entries, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Records a command run in `folder`. Blank lines and an exact repeat of
    /// the previous entry are skipped.
    pub fn add(&mut self, command: &str, folder: &str) {
        let command = command.trim_end_matches('\n');
        if command.trim().is_empty() {
            return;
        }
        if self.entries.last().is_some_and(|e| e.command == command && e.folder == folder) {
            return;
        }
        let entry = Entry { command: command.to_owned(), folder: folder.to_owned() };
        if let Some(path) = &self.file {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{}\t{}", escape(&entry.folder), escape(&entry.command));
            }
        }
        self.entries.push(entry);
    }

    /// The suggestion for what's typed so far: the newest command that starts
    /// with `prefix` (and is longer), preferring one run in `folder`.
    #[must_use]
    pub fn suggest(&self, prefix: &str, folder: &str) -> Option<&str> {
        if prefix.is_empty() {
            return None;
        }
        let candidates = || {
            self.entries
                .iter()
                .rev()
                .filter(|e| e.command.len() > prefix.len() && e.command.starts_with(prefix))
        };
        candidates()
            .find(|e| e.folder == folder)
            .or_else(|| candidates().next())
            .map(|e| e.command.as_str())
    }
}
