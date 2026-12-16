//! Shared UTF-8 document with per-view state. The application owns the mapping
//! from verified document identities to buffers. All offsets are byte offsets.
//! Keep original bytes (including mixed LF/CRLF) until explicitly edited.
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

pub const MAX_TEXT: usize = 8 << 20;
pub mod syntax;
mod tabs;
pub use tabs::Tabs;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ViewId(pub u64);

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct View {
    pub anchor: usize,
    pub caret: usize,
    pub first_line: usize,
    pub first_column: usize,
    goal: Option<usize>,
}

impl View {
    pub fn selection(self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Start,
    Finish,
}

struct Change {
    start: usize,
    old: String,
    new: String,
    before: View,
    from: u64,
    to: u64,
}

impl Change {
    fn cost(&self) -> usize {
        self.old.len() + self.new.len()
    }
}

pub struct Buffer {
    limit: usize,
    text: String,
    starts: Vec<usize>,
    views: BTreeMap<ViewId, View>,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    undo_bytes: usize,
    revision: u64,
    saved: u64,
    next: u64,
    newline: &'static str,
}

impl Buffer {
    pub fn new(text: String) -> Self {
        let newline = if text
            .split_once('\n')
            .is_some_and(|(s, _)| s.ends_with('\r'))
        {
            "\r\n"
        } else {
            "\n"
        };
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self {
            limit: MAX_TEXT,
            text,
            starts,
            views: BTreeMap::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            revision: 0,
            saved: 0,
            next: 1,
            newline,
        }
    }

    pub fn with_limit(mut self, bytes: usize) -> Self {
        self.limit = bytes.min(MAX_TEXT);
        self
    }
    pub fn read_only(&self) -> bool {
        self.text.len() > self.limit
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Pass the revision captured with the bytes after successful publication.
    /// Further edits made during the save remain dirty.
    pub fn mark_saved(&mut self, revision: u64) {
        self.saved = revision;
    }
    pub fn dirty(&self) -> bool {
        self.saved != self.revision
    }
    pub fn view(&self, id: ViewId) -> View {
        self.views.get(&id).copied().unwrap_or_default()
    }
    pub fn detach(&mut self, id: ViewId) {
        self.views.remove(&id);
    }
    pub fn scroll(&mut self, id: ViewId, line: usize, column: usize) {
        let v = self.views.entry(id).or_default();
        v.first_line = line.min(self.starts.len() - 1);
        v.first_column = column;
    }
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }
    pub fn line_start(&self, row: usize) -> Option<usize> {
        self.starts.get(row).copied()
    }
    pub fn line(&self, row: usize) -> Option<&str> {
        let start = self.line_start(row)?;
        let Some(end) = self.line_start(row + 1) else {
            return Some(&self.text[start..]);
        };
        let line = &self.text[start..end - 1];
        Some(line.strip_suffix('\r').unwrap_or(line))
    }
    pub fn position(&self, id: ViewId) -> (usize, usize) {
        let pos = self.view(id).caret;
        let row = self.starts.partition_point(|&i| i <= pos) - 1;
        (
            row,
            self.text[self.starts[row]..pos].graphemes(true).count(),
        )
    }
    pub fn offset(&self, row: usize, column: usize) -> Option<usize> {
        let line = self.line(row)?;
        Some(
            self.starts[row]
                + line
                    .grapheme_indices(true)
                    .nth(column)
                    .map_or(line.len(), |(i, _)| i),
        )
    }
    pub fn selected(&self, id: ViewId) -> &str {
        &self.text[self.view(id).selection()]
    }
    pub fn select(&mut self, id: ViewId, anchor: usize, caret: usize) -> bool {
        if !boundary(&self.text, anchor) || !boundary(&self.text, caret) {
            return false;
        }
        let v = self.views.entry(id).or_default();
        v.anchor = anchor;
        v.caret = caret;
        v.goal = None;
        true
    }
    pub fn select_all(&mut self, id: ViewId) {
        self.select(id, 0, self.text.len());
    }

    pub fn navigate(&mut self, id: ViewId, motion: Motion, extend: bool) {
        use Motion::*;
        let v = self.view(id);
        let mut goal = None;
        let pos = match motion {
            Left | Right if !extend && v.anchor != v.caret => {
                if motion == Left {
                    v.selection().start
                } else {
                    v.selection().end
                }
            }
            Left => previous(&self.text, v.caret),
            Right => next(&self.text, v.caret),
            Start => 0,
            Finish => self.text.len(),
            Home | End | Up | Down => {
                let (row, col) = self.position(id);
                match motion {
                    Home => self.starts[row],
                    End => self.starts[row] + self.line(row).unwrap().len(),
                    _ => {
                        let col = v.goal.unwrap_or(col);
                        goal = Some(col);
                        let row = if motion == Up {
                            row.saturating_sub(1)
                        } else {
                            (row + 1).min(self.line_count() - 1)
                        };
                        self.offset(row, col).unwrap()
                    }
                }
            }
        };
        let view = self.views.entry(id).or_default();
        view.goal = goal;
        view.caret = pos;
        if !extend {
            view.anchor = pos;
        }
    }

    pub fn insert(&mut self, id: ViewId, text: &str) -> bool {
        self.replace(id, self.view(id).selection(), text)
    }
    pub fn enter(&mut self, id: ViewId) -> bool {
        self.insert(id, self.newline)
    }
    pub fn delete(&mut self, id: ViewId, backward: bool) -> bool {
        let mut range = self.view(id).selection();
        if range.is_empty() {
            if backward {
                range.start = previous(&self.text, range.start)
            } else {
                range.end = next(&self.text, range.end)
            }
        }
        self.replace(id, range, "")
    }

    /// Literal, case-sensitive, wrapping search. Never select half a CRLF.
    pub fn find(&mut self, id: ViewId, term: &str) -> bool {
        if term.is_empty() {
            return false;
        }
        let start = self.view(id).selection().end;
        let valid = |&i: &usize| boundary(&self.text, i) && boundary(&self.text, i + term.len());
        let hit = self.text[start..]
            .match_indices(term)
            .map(|(i, _)| start + i)
            .find(valid)
            .or_else(|| {
                self.text
                    .match_indices(term)
                    .map(|(i, _)| i)
                    .take_while(|&i| i < start)
                    .find(valid)
            });
        hit.is_some_and(|i| self.select(id, i, i + term.len()))
    }
    pub fn replace_all(&mut self, id: ViewId, term: &str, value: &str) -> Option<usize> {
        if self.read_only() {
            return None;
        }
        if term.is_empty() || term == value {
            return Some(0);
        }
        let mut size = self.text.len();
        let mut count = 0;
        let mut changed = String::new();
        let mut start = 0;
        let mut cursor = 0;
        for (i, _) in self.text.match_indices(term) {
            if !boundary(&self.text, i) || !boundary(&self.text, i + term.len()) {
                continue;
            }
            size = (size - term.len()).checked_add(value.len())?;
            if size > self.limit {
                return None;
            }
            if count == 0 {
                start = i;
            } else {
                changed.push_str(&self.text[cursor..i]);
            }
            changed.push_str(value);
            cursor = i + term.len();
            count += 1;
        }
        if count > 0 {
            self.replace(id, start..cursor, &changed);
        }
        Some(count)
    }

    fn replace(&mut self, id: ViewId, range: Range<usize>, value: &str) -> bool {
        if self.read_only()
            || (self.text.len() - range.len()).saturating_add(value.len()) > self.limit
            || &self.text[range.clone()] == value
        {
            return false;
        }
        let change = Change {
            start: range.start,
            old: self.text[range].to_owned(),
            new: value.into(),
            before: self.view(id),
            from: self.revision,
            to: self.next,
        };
        self.next += 1;
        self.redo.clear();
        self.apply(id, &change, false);
        self.remember(change);
        true
    }

    fn remember(&mut self, change: Change) {
        // Retain at least the last operation even for a whole-file replacement.
        self.undo_bytes += change.cost();
        self.undo.push_back(change);
        while self.undo.len() > 1 && (self.undo.len() > 2048 || self.undo_bytes > 8 << 20) {
            self.undo_bytes -= self.undo.pop_front().unwrap().cost();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo(&mut self, id: ViewId) -> bool {
        let Some(change) = self.undo.pop_back() else {
            return false;
        };
        self.undo_bytes -= change.cost();
        self.apply(id, &change, true);
        self.redo.push(change);
        true
    }
    pub fn redo(&mut self, id: ViewId) -> bool {
        let Some(change) = self.redo.pop() else {
            return false;
        };
        self.apply(id, &change, false);
        self.remember(change);
        true
    }

    fn apply(&mut self, id: ViewId, change: &Change, reverse: bool) {
        let start = change.start;
        let (old, new, revision) = if reverse {
            (&change.new, &change.old, change.from)
        } else {
            (&change.old, &change.new, change.to)
        };
        let end = start + old.len();
        self.text.replace_range(start..end, new);
        self.revision = revision;
        // Only reindex inserted text. Ordinary same-length edits leave later rows alone.
        let first = self.starts.partition_point(|&i| i <= start);
        let last = self.starts.partition_point(|&i| i <= end);
        if new.len() != old.len() {
            for offset in &mut self.starts[last..] {
                *offset = *offset - old.len() + new.len();
            }
        }
        self.starts.splice(
            first..last,
            new.match_indices('\n').map(|(i, _)| start + i + 1),
        );
        let shift = |pos: usize| {
            let p = if pos < start {
                pos
            } else if pos <= end {
                start + new.len()
            } else {
                pos - old.len() + new.len()
            };
            // A splice can join adjacent graphemes.
            if boundary(&self.text, p) {
                p
            } else {
                next(&self.text, p)
            }
        };
        self.views.entry(id).or_default();
        for (&key, v) in &mut self.views {
            v.goal = None;
            if key == id && reverse {
                v.anchor = change.before.anchor;
                v.caret = change.before.caret;
            } else if key == id {
                v.anchor = shift(start);
                v.caret = v.anchor;
            } else {
                v.anchor = shift(v.anchor);
                v.caret = shift(v.caret);
            }
            v.first_line = v.first_line.min(self.starts.len() - 1);
        }
    }
}

// A complete chunk lets the cursor inspect context on either side of the
// edit, even for combining marks and regional indicator pairs.
fn boundary(text: &str, p: usize) -> bool {
    text.is_char_boundary(p)
        && GraphemeCursor::new(p, text.len(), true)
            .is_boundary(text, 0)
            .unwrap()
}
fn previous(text: &str, p: usize) -> usize {
    GraphemeCursor::new(p, text.len(), true)
        .prev_boundary(text, 0)
        .unwrap()
        .unwrap_or(0)
}
fn next(text: &str, p: usize) -> usize {
    GraphemeCursor::new(p, text.len(), true)
        .next_boundary(text, 0)
        .unwrap()
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests;
