use super::*;
use std::{mem::discriminant, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
/// How many bytes of a field are drawn. A longer text is cut there.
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
/// Where the text of a field can be seen, and where in points it starts. It is moved to the left so
/// that the caret, which is `cursor` points behind the start, is always in view.
pub(super) fn place(field: Rect, gap: i32, cursor: i32) -> (Rect, i32) {
    let inner = Rect::new(
        field.x.saturating_add(gap),
        field.y.saturating_add(1),
        field.w.saturating_sub(2 * gap as u32),
        field.h.saturating_sub(2),
    );
    (inner, inner.x - (cursor + 1 - inner.w as i32).max(0))
}
/// Where a line that is so high starts in an element.
pub(super) fn middle(r: Rect, high: u32) -> i32 {
    r.y + r.h.saturating_sub(high) as i32 / 2
}
/// How many bytes are drawn for a text.
fn drawn(text: &str) -> usize {
    texts::clean(text, usize::MAX).0.len()
}
/// Where the first letter starts that is not before `at`, or the end.
pub(super) fn boundary(text: &str, at: usize) -> usize {
    text.grapheme_indices(true)
        .find(|(i, _)| *i >= at)
        .map_or(text.len(), |(i, _)| i)
}
impl Field {
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    /// Whether the caret is before all of the text, and nothing is selected or composed.
    pub(super) fn is_at_start(&self) -> bool {
        self.caret == 0 && self.anchor == 0 && self.composition.is_empty()
    }
    /// Where the text is cut, if it is too long to be drawn.
    fn cut(&self) -> Option<usize> {
        let left_out = |limit| texts::clean(&*self.text, limit).1 as usize;
        (left_out(LIMIT) > 0).then(|| self.text.len() - left_out(LIMIT - '…'.len_utf8()))
    }
    /// Where the caret can be. The `…` of a cut text is one letter, and stands for all the rest.
    fn stops(&self) -> impl DoubleEndedIterator<Item = usize> {
        let end = self.text.len();
        let cut = self.cut();
        let shown = &self.text[..cut.unwrap_or(end)];
        let letters = shown.grapheme_indices(true).map(|(i, _)| i);
        letters.chain(cut).chain([end])
    }
    fn left(&self) -> usize {
        self.stops().rfind(|i| *i < self.caret).unwrap_or(0)
    }
    fn right(&self) -> usize {
        let next = self.stops().find(|i| *i > self.caret);
        next.unwrap_or(self.text.len())
    }
    fn apply(&mut self, e: Edit<'_>) -> Result<(), Error> {
        // Who changed a cut text would do so without seeing the rest.
        if !matches!(e, Edit::Move(..) | Edit::SelectAll) && self.cut().is_some() {
            return Err(Error::Text);
        }
        let mut r = self.range();
        let insertion = match e {
            Edit::Insert(s) | Edit::Preedit(s) => {
                let kept = drawn(&self.text) - drawn(&self.text[r.clone()]);
                if drawn(s) > LIMIT - kept || s.chars().any(char::is_control) {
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
    /// From the first to the last letter of the text that is drawn, at least in part, in these bytes
    /// of what [`display`](Self::display) gives. What is composed is no part of the text yet. If it
    /// stands in the place of selected letters, these can be in between.
    fn letters(&self, seen: Range<usize>) -> Option<Range<usize>> {
        let end = self.cut().unwrap_or(self.text.len());
        let hidden = if self.composition.is_empty() {
            0..0
        } else {
            self.range()
        };
        let composed = drawn(&self.composition);
        let mut letters: Option<Range<usize>> = None;
        let mut next = 0;
        for (i, letter) in self.text[..end].grapheme_indices(true) {
            if hidden.contains(&i) {
                continue;
            }
            let at = next + if i < hidden.end { 0 } else { composed };
            if at >= seen.end {
                break;
            }
            let long = drawn(letter);
            next += long;
            if at + long > seen.start {
                let first = letters.map_or(i, |letters| letters.start);
                letters = Some(first..i + letter.len())
            }
        }
        letters
    }
    pub(super) fn display(&self, secret: bool) -> Display {
        let end = self.cut().unwrap_or(self.text.len());
        let mut text = self.text[..end].to_owned();
        if end < self.text.len() {
            text.push('…')
        }
        let at = |i| if i > end { text.len() } else { i };
        let mut caret = at(self.caret);
        let mut range = self.range();
        range = at(range.start)..at(range.end);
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
        } else {
            let at = |i: usize| drawn(&text[..i]);
            (range, caret) = (at(range.start)..at(range.end), at(caret));
            text = texts::clean(text, usize::MAX).0.into_owned();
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
    /// The letters of a field that can be seen, also those that are only partly in view. None if a
    /// text is there and nothing of it can be seen. The places are those of the painter. What counts
    /// is the box of a letter and of the line, not its ink. So a letter is told too if only its
    /// empty edge is in view, or the caret lies over its first pixel.
    pub(crate) fn value_in_view(&self, id: Id) -> Option<Range<usize>> {
        use sumi_gfx::text::Face;
        let text = self.value(id)?;
        if text.is_empty() {
            return Some(0..0);
        }
        let n = &self.nodes[&id];
        // There can be thousands out of sight, with long texts.
        if n.clip.w == 0 {
            return None;
        }
        let (basis, scale) = (self.basis?, u32::from(self.snapshot?.2));
        let mut texts = self.texts.borrow_mut();
        texts.style(basis.style);
        let d = n.field.display(false);
        let before = texts.look(Face::Mono, &d.text[..d.caret]).ok()?;
        let line = texts.look(Face::Mono, &d.text).ok()?;
        let cursor = before.width();
        let at = n.text_place();
        let (inner, x) = place(at, basis.gap as i32, cursor.div_ceil(scale) as i32);
        let high = line.height().div_ceil(scale);
        let y = middle(at, high);
        let on_screen = layout::clip(n.text_clip(), inner);
        let view = layout::clip(on_screen, Rect::new(on_screen.x, y, on_screen.w, high));
        if view.w == 0 {
            return None;
        }
        let seen = flow::letters_in_view(&line, &d.text, x, view, scale);
        n.field.letters(seen)
    }
    /// Whether a field shows only the start of its text, as that is too long. It cannot be changed
    /// then, but selected and copied, all of it.
    pub fn is_cut(&self, id: Id) -> bool {
        let n = self.nodes.get(&id);
        n.is_some_and(|n| n.kind == Kind::Field && n.field.cut().is_some())
    }
    /// What is selected in a field or a paragraph.
    pub fn selection(&self, id: Id) -> Option<&str> {
        let text = self.value(id).or(self.nodes.get(&id)?.text.as_deref())?;
        text.get(self.selected_range(id)?)
    }
    /// Where in a field or a paragraph the selection is, in bytes. None if nothing is selected.
    pub(crate) fn selected_range(&self, id: Id) -> Option<Range<usize>> {
        let n = self.nodes.get(&id)?;
        let r = match n.kind {
            Kind::Field => n.field.range(),
            _ => n.selected?.range(),
        };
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
    /// All of the text in this field, whatever has the focus.
    pub fn select_field(&mut self, id: Id) {
        if let Some(n) = self.nodes.get_mut(&id).filter(|n| n.kind == Kind::Field)
            && n.field.apply(Edit::SelectAll).is_ok()
        {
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
                n.at_end = prev.at_end;
                // The app picks another row, and that has to come into view.
                n.loose = prev.loose && (!n.quiet || n.highlighted == prev.highlighted);
                n.follow_rows(&prev.rows, prev.list_rows_in_view());
                if let (Some(t), Some(old)) = (&mut n.table, &prev.table) {
                    n.scroll = t.follow(old, n.scroll)
                }
                // The next layout sets these. Until then they tell whether this takes the focus, and
                // where its handle is.
                (n.bar, n.overflow) = (prev.bar, prev.overflow);
                if old.dragging() == Some(id) {
                    drag = old.drag
                }
                n.chosen = prev.chosen.filter(|k| n.has_row(*k));
                if n.field.text == prev.field.text {
                    n.field = prev.field.clone();
                }
                if let (Some(new), Some(old), Some(selected)) = (&n.text, &prev.text, prev.selected)
                {
                    n.selected = selected.follow(old, new)
                }
            }
        }
        let selected = self.nodes.iter().filter(|(_, n)| n.selected.is_some());
        let lost: Vec<Id> = selected
            .map(|(id, _)| *id)
            .filter(|id| !self.is_selectable(*id))
            .collect();
        for id in lost {
            self.nodes.get_mut(&id).unwrap().selected = None
        }
        self.modal = old
            .modal
            .filter(|id| self.nodes.get(id).is_some_and(|n| n.kind == Kind::Dialog));
        // An area has its old bar until the next layout, which sees whether it still takes the keys.
        let keys = old.keys();
        self.focus = self.first_of(keys);
        self.before_text = self.focus.and(keys.before_text);
        self.column = old.column;
        self.pictures = old.pictures.clone();
        self.pressed = old.pressed.filter(|press| self.holds(press));
        let goes_on = |id: Id| self.active(id) && self.nodes[&id].selected.is_some();
        self.marking = old
            .marking
            .clone()
            .filter(|_| old.marking().is_some_and(goes_on));
        (self.last_list, self.last_field) = (old.last_list, old.last_field);
        self.field_later = old.field_later;
        self.last_typed = old.last_typed;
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
    /// A field takes every text and keeps it as it is, as it can come from anywhere. What cannot be
    /// drawn shows as [`one_line`] does it, and more than 4,096 bytes are cut, see
    /// [`is_cut`](Self::is_cut).
    pub fn set_value(&mut self, id: Id, text: &str) -> Result<(), Error> {
        let node = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(node.kind, Kind::Field | Kind::Secret) {
            return Err(Error::Invalid);
        }
        if node.field.text != text {
            node.field = Field {
                text: text.to_owned(),
                anchor: text.len(),
                caret: text.len(),
                composition: String::new(),
            };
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
        let cursor = d.width(d.caret, s, scale).ok()?;
        Some(place(n.text_place(), gap, cursor).1.saturating_add(cursor))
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
        let at = n.text_place();
        let f = &mut n.field;
        f.composition.clear();
        let secret = n.kind == Kind::Secret;
        let d = f.display(secret);
        let width = |end| d.width(end, s, scale);
        let gap = s.theme.spacing as i32;
        let (_, left) = place(at, gap, width(d.caret)?);
        let x = x.saturating_sub(left);
        if keep_selection && x >= width(d.range.start)? && x < width(d.range.end)? {
            return Ok(());
        }
        let stops: Vec<_> = f.stops().collect();
        let at = |i: usize| {
            width(if secret {
                i * "•".len()
            } else if i + 1 == stops.len() {
                d.text.len()
            } else {
                drawn(&f.text[..stops[i]])
            })
        };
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
