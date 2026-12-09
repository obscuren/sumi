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
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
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
                Some(Entry {
                    command: unescape(command),
                    folder: unescape(folder),
                })
            })
            .collect();
        Self {
            entries,
            file: Some(path),
        }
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
        if self
            .entries
            .last()
            .is_some_and(|e| e.command == command && e.folder == folder)
        {
            return;
        }
        let entry = Entry {
            command: command.to_owned(),
            folder: folder.to_owned(),
        };
        if let Some(path) = &self.file {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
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

/// How well `query` matches `text`, fuzzily: every query character must
/// appear in order (case ignored). Runs of matching characters, matches at the
/// start of words and a whole-substring match score higher; gaps cost a little.
#[must_use]
pub fn fuzzy_score(query: &str, text: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut qi = 0;
    let mut score = 0i64;
    let mut last: Option<usize> = None;
    for (i, &c) in t.iter().enumerate() {
        if qi < q.len() && c == q[qi] {
            score += 10;
            match last {
                Some(l) if l + 1 == i => score += 15,
                Some(l) => score -= i64::try_from((i - l - 1).min(10)).unwrap_or(10),
                None => {}
            }
            let word_start = i == 0 || matches!(t[i - 1], ' ' | '/' | '-' | '_' | '.' | '|');
            if word_start {
                score += 10;
            }
            last = Some(i);
            qi += 1;
        }
    }
    if qi < q.len() {
        return None;
    }
    if text.to_lowercase().contains(&query.to_lowercase()) {
        score += 50;
    }
    Some(score)
}

/// A search result: a command and where it was last run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The command.
    pub command: String,
    /// The folder it was last run in.
    pub folder: String,
}

impl History {
    /// Fuzzy search (Ctrl+R): the best `limit` distinct commands matching
    /// `query`, favouring ones run in `folder`, then newer ones.
    #[must_use]
    pub fn search(&self, query: &str, folder: &str, limit: usize) -> Vec<Found> {
        let n = self.entries.len().max(1);
        let mut best: std::collections::HashMap<&str, (i64, usize, &str)> =
            std::collections::HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            let Some(s) = fuzzy_score(query.trim(), &e.command) else {
                continue;
            };
            let here = if e.folder == folder { 100 } else { 0 };
            // Up to 30 points for being recent.
            let recent = i64::try_from(i * 30 / n).unwrap_or(30);
            let total = s + here + recent;
            let slot = best
                .entry(e.command.as_str())
                .or_insert((total, i, e.folder.as_str()));
            if total > slot.0 || (total == slot.0 && i > slot.1) {
                *slot = (total, i, e.folder.as_str());
            }
        }
        let mut found: Vec<_> = best.into_iter().collect();
        found.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(b.1.1.cmp(&a.1.1)));
        found
            .into_iter()
            .take(limit)
            .map(|(c, (_, _, f))| Found {
                command: c.to_owned(),
                folder: f.to_owned(),
            })
            .collect()
    }
}
