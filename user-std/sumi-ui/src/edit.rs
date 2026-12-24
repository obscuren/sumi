use super::*;
use std::{mem::discriminant, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
const LIMIT: usize = 4096;
pub enum Direction {
    Home,
    End,
    Left,
    Right,
}
pub enum Edit<'a> {
    Insert(&'a str),
    Preedit(&'a str),
    Move(Direction, bool),
    SelectAll,
    Delete,
    Backspace,
}
#[derive(Default, Clone)]
pub(super) struct Field {
    text: String,
    anchor: usize,
    caret: usize,
    composition: String,
}
pub(super) struct Display {
    pub text: String,
    pub caret: usize,
    pub range: Range<usize>,
    pub composing: bool,
    masked: bool,
}
impl Display {
    // At most LIMIT graphemes can become three-byte bullets. Split only
    // masked text, at an even cell count so 2x scaling rounds exactly.
    pub(super) fn runs(&self) -> impl Iterator<Item = &str> {
        const SPLIT: usize = LIMIT / 2 * "•".len();
        const {
            assert!(SPLIT <= sumi_gfx::text::MAX_LINE);
        }
        let split = if self.masked {
            self.text.len().min(SPLIT)
        } else {
            self.text.len()
        };
        let (first, last) = self.text.split_at(split);
        [first, last].into_iter().filter(|s| !s.is_empty())
    }
    /// How far `end` is from the start of the text. `width` measures in pixels of the screen.
    pub(super) fn across(
        &self,
        end: usize,
        scale: u8,
        width: impl FnOnce(&str) -> Result<u32, Error>,
    ) -> Result<i32, Error> {
        let (text, count) = if self.masked {
            ("•", end / "•".len())
        } else {
            (&self.text[..end], 1)
        };
        Ok((width(text)? * count as u32).div_ceil(scale as u32) as i32)
    }
    /// The same between two paints. A click tries many ends, so none of them is kept.
    fn width(&self, end: usize, s: &Snapshot, scale: u8) -> Result<i32, Error> {
        use sumi_gfx::text::{Face, layout};
        self.across(end, scale, |text| {
            let line =
                layout(text, Face::Mono, s.theme.mono_size, scale).map_err(|_| Error::Text)?;
            Ok(line.width())
        })
    }
}
fn boundary(text: &str, at: usize) -> usize {
    text.grapheme_indices(true)
        .find(|(i, _)| *i >= at)
        .map_or(text.len(), |(i, _)| i)
}
impl Field {
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn left(&self) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i < self.caret)
            .last()
            .unwrap_or(0)
    }
    fn right(&self) -> usize {
        boundary(&self.text, self.caret + 1)
    }
    fn apply(&mut self, e: Edit<'_>) -> Result<(), Error> {
        let mut r = self.range();
        let insertion = match e {
            Edit::Insert(s) | Edit::Preedit(s) => {
                if s.len() > LIMIT - (self.text.len() - r.len()) || s.chars().any(char::is_control)
                {
                    return Err(Error::Text);
                }
                if matches!(e, Edit::Preedit(_)) {
                    self.composition = s.to_owned();
                    return Ok(());
                }
                Some(s)
            }
            Edit::Move(d, extend) => {
                self.caret = match d {
                    Direction::Home => 0,
                    Direction::End => self.text.len(),
                    Direction::Left if !extend && !r.is_empty() => r.start,
                    Direction::Right if !extend && !r.is_empty() => r.end,
                    Direction::Left => self.left(),
                    Direction::Right => self.right(),
                };
                if !extend {
                    self.anchor = self.caret
                }
                None
            }
            Edit::SelectAll => {
                self.anchor = 0;
                self.caret = self.text.len();
                None
            }
            Edit::Delete => {
                if r.is_empty() {
                    r.end = self.right()
                }
                Some("")
            }
            Edit::Backspace => {
                if r.is_empty() {
                    r.start = self.left()
                }
                Some("")
            }
        };
        self.composition.clear();
        if let Some(s) = insertion {
            let end = r.start + s.len();
            self.text.replace_range(r, s);
            // A replacement may join clusters on both sides.
            self.caret = boundary(&self.text, end);
            self.anchor = self.caret
        }
        Ok(())
    }
    pub(super) fn display(&self, secret: bool) -> Display {
        let mut text = self.text.clone();
        let mut range = self.range();
        let mut caret = self.caret;
        let composing = !self.composition.is_empty();
        if composing {
            text.replace_range(range.clone(), &self.composition);
            range.end = range.start + self.composition.len();
            caret = range.end;
        }
        if secret {
            let offset = |i| text[..i].graphemes(true).count();
            range = offset(range.start)..offset(range.end);
            caret = offset(caret);
            text = "•".repeat(text.graphemes(true).count().max(range.end).max(caret));
            // Display offsets index UTF-8 bytes, while one bullet covers one grapheme.
            range = range.start * "•".len()..range.end * "•".len();
            caret *= "•".len();
        }
        Display {
            text,
            caret,
            range,
            composing,
            masked: secret,
        }
    }
}
impl Tree {
    pub fn value(&self, id: Id) -> Option<&str> {
        let n = self.nodes.get(&id)?;
        (n.kind == Kind::Field).then_some(&n.field.text)
    }
    pub fn selection(&self, id: Id) -> Option<&str> {
        Some(&self.value(id)?[self.selected_range(id)?])
    }
    /// Where in a field the selection is, in bytes. None if nothing is selected.
    pub(crate) fn selected_range(&self, id: Id) -> Option<Range<usize>> {
        self.value(id)?;
        let r = self.nodes[&id].field.range();
        (!r.is_empty()).then_some(r)
    }
    /// Consuming access reserved for the owning application.
    pub fn take_secret(&mut self, id: Id) -> Result<String, Error> {
        let node = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if node.kind != Kind::Secret {
            return Err(Error::Invalid);
        }
        let text = std::mem::take(&mut node.field).text;
        self.mark(self.nodes[&id].clip);
        Ok(text)
    }
    /// Clear the focused field's composition without changing selection or pointer capture.
    pub fn cancel_preedit(&mut self) {
        if let Some(id) = self.focus
            && let Some(n) = self.nodes.get_mut(&id)
            && !n.field.composition.is_empty()
        {
            n.field.composition.clear();
            self.mark(self.nodes[&id].clip)
        }
    }
    pub fn edit(&mut self, e: Edit<'_>) -> Result<(), Error> {
        let id = self.focus.ok_or(Error::Inactive)?;
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Field | Kind::Secret) {
            return Err(Error::Invalid);
        }
        n.field.apply(e)?;
        self.mark(self.nodes[&id].clip);
        self.reveal(id);
        Ok(())
    }
}

impl Tree {
    /// Transfer only compatible state to a fresh validated tree. The owner
    /// allocates monotonically increasing IDs across all revisions.
    pub fn retain_controls(&mut self, old: &Self) {
        let mut drag = None;
        for (&id, n) in &mut self.nodes {
            // A split with another share is still the same one.
            let alike = |p: &&Node| discriminant(&p.kind) == discriminant(&n.kind);
            if let Some(prev) = old.nodes.get(&id).filter(alike) {
                n.scroll = prev.scroll;
                n.loose = prev.loose;
                n.follow_rows(&prev.rows, prev.list_rows_in_view());
                if let (Some(t), Some(old)) = (&mut n.table, &prev.table) {
                    n.scroll = t.follow(old, n.scroll)
                }
                // The next layout sets it. Until then it tells whether this takes the focus.
                n.bar = prev.bar;
                if old.dragging() == Some(id) {
                    drag = old.drag
                }
                n.chosen = prev.chosen.filter(|k| n.has_row(*k));
                if n.field.text == prev.field.text {
                    n.field = prev.field.clone();
                }
            }
        }
        self.modal = old
            .modal
            .filter(|id| self.nodes.get(id).is_some_and(|n| n.kind == Kind::Dialog));
        self.focus = old
            .focus
            .filter(|id| self.active(*id) && self.nodes[id].focusable());
        self.pictures = old.pictures.clone();
        self.pressed_row = old.pressed_row.filter(|press| {
            self.active(press.list)
                && matches!(self.nodes[&press.list].kind, Kind::List | Kind::Menu)
        });
        (self.last_list, self.last_field) = (old.last_list, old.last_field);
        self.field_later = old.field_later;
        self.remember_focus();
        self.drag = drag.filter(|drag| self.active(drag.id));
    }
    /// Reconcile a keyed password control within the same document. No
    /// value is exposed to the general binding, history or clipboard APIs.
    pub fn retain_secret(&mut self, old: &Self, id: Id) {
        if let Some(prev) = old.nodes.get(&id).filter(|n| n.kind == Kind::Secret)
            && let Some(n) = self.nodes.get_mut(&id).filter(|n| n.kind == Kind::Secret)
        {
            n.field = prev.field.clone();
        }
    }
    pub fn set_value(&mut self, id: Id, text: &str) -> Result<(), Error> {
        let node = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(node.kind, Kind::Field | Kind::Secret) {
            return Err(Error::Invalid);
        }
        if node.field.text != text {
            let mut field = Field::default();
            field.apply(Edit::Insert(text))?;
            node.field = field;
            self.mark(self.nodes[&id].clip);
        }
        Ok(())
    }
    /// Return the logical x coordinate of the insertion point, using
    /// the same scroll and glyph metrics as the field painter.
    pub fn caret_x(&self, id: Id, s: &Snapshot) -> Option<i32> {
        let n = self.nodes.get(&id)?;
        let d = n.field.display(n.kind == Kind::Secret);
        let gap = s.theme.spacing as i32;
        let scale = self.snapshot?.2;
        let w = d.width(d.caret, s, scale).ok()? as u32;
        let inside = w.min(n.rect.w.saturating_sub(2 * gap as u32 + 1)) as i32;
        Some(n.rect.x.saturating_add(gap + inside))
    }
    /// Secondary clicks inside a selection leave the range intact.
    pub fn place_caret(
        &mut self,
        id: Id,
        x: i32,
        keep_selection: bool,
        s: &Snapshot,
    ) -> Result<(), Error> {
        self.focus(id)?;
        let scale = self.snapshot.ok_or(Error::Invalid)?.2;
        let n = self.nodes.get_mut(&id).unwrap();
        if !matches!(n.kind, Kind::Field | Kind::Secret) {
            return Err(Error::Invalid);
        }
        let f = &mut n.field;
        f.composition.clear();
        let secret = n.kind == Kind::Secret;
        let d = f.display(secret);
        let width = |end| d.width(end, s, scale);
        let gap = s.theme.spacing as i32;
        let left = n.rect.x + gap
            - (width(d.caret)? + 1 - n.rect.w.saturating_sub(2 * gap as u32) as i32).max(0);
        let x = x.saturating_sub(left);
        if keep_selection && x >= width(d.range.start)? && x < width(d.range.end)? {
            return Ok(());
        }
        let mut stops: Vec<_> = f.text.grapheme_indices(true).map(|(i, _)| i).collect();
        stops.push(f.text.len());
        let at = |i: usize| width(if secret { i * "•".len() } else { stops[i] });
        let (mut lo, mut hi) = (0, stops.len() - 1);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if x < (at(mid)? + at(mid + 1)?) / 2 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        f.caret = stops[lo];
        f.anchor = f.caret;
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
}
