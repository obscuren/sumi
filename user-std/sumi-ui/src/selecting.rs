//! What a person selects in a paragraph, by the mouse and by keys.
//!
//! A place in the text is a number of bytes, and never one within a letter. A press counts for the
//! lines that were on the screen: they say which bytes they showed, and if the text has others there
//! by now, the press selects nothing.
use super::{flow::Flow, *};
use std::iter::successors;
use sumi_gfx::text::{Line, Set};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// How far a double click looks for the ends of a word, on either side.
const WORD: usize = 1024;
/// How much a selected line break shows, in points.
const BREAK: u32 = 4;

/// Where a key moves the end of a selection, see [`Tree::select_by`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
    /// The start of the line.
    Home,
    /// The end of the line.
    End,
    PageUp,
    PageDown,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Selected {
    anchor: usize,
    caret: usize,
    /// It belongs to what is before it. Where a line ends within a word the next one starts at the
    /// same place, and this tells the two apart.
    at_end: bool,
    /// How far from the side Up and Down go on, over lines that are shorter.
    column: Option<i32>,
}
impl Selected {
    fn new(anchor: usize, caret: usize) -> Self {
        Self {
            anchor,
            caret,
            at_end: false,
            column: None,
        }
    }
    /// The line in which the next key goes on.
    fn line(&self, flow: &Flow) -> usize {
        let line = flow.line_of(self.caret);
        let ends = |line: &usize| flow.bytes(*line).0.end == self.caret;
        let before = line.checked_sub(1).filter(|_| self.at_end);
        before.filter(ends).unwrap_or(line)
    }
    pub(super) fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    /// The same letters in the text that came in the place of `old`. None if that has others there.
    pub(super) fn follow(self, old: &Rc<str>, new: &Rc<str>) -> Option<Self> {
        let end = self.range().end;
        if !Rc::ptr_eq(old, new) && new.get(..end) != old.get(..end) {
            return None;
        }
        // What came behind the last letter can belong to it, as an accent does.
        Some(Self {
            anchor: letter_end(new, self.anchor),
            caret: letter_end(new, self.caret),
            ..self
        })
    }
}
/// The button is down, and what the pointer passes is selected.
#[derive(Clone)]
pub(super) struct Marking {
    id: Id,
    /// After a double click whole words are, and always this one.
    word: Option<Range<usize>>,
}
/// Whether two letters meet at this place, and the cursor there.
fn cursor(text: &str, at: usize) -> (usize, GraphemeCursor, bool) {
    let at = text.floor_char_boundary(at);
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    let between = cursor.is_boundary(text, 0) == Ok(true);
    (at, cursor, between)
}
/// Where the letter starts that this place is in.
fn letter_start(text: &str, at: usize) -> usize {
    match cursor(text, at) {
        (at, _, true) => at,
        (_, mut cursor, _) => cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0),
    }
}
/// Where the letter ends that this place is in.
fn letter_end(text: &str, at: usize) -> usize {
    match cursor(text, at) {
        (at, _, true) => at,
        _ => next(text, at),
    }
}
fn next(text: &str, at: usize) -> usize {
    let next = cursor(text, at).1.next_boundary(text, 0);
    next.ok().flatten().unwrap_or(text.len())
}
fn before(text: &str, at: usize) -> usize {
    let before = cursor(text, at).1.prev_boundary(text, 0);
    before.ok().flatten().unwrap_or(0)
}

/// A word is selected, and the keys go on from its end.
fn word_from(anchor: usize, caret: usize) -> Selected {
    Selected {
        at_end: true,
        ..Selected::new(anchor, caret)
    }
}

/// A line of a paragraph as it was shown.
pub(super) struct SeenLine {
    /// Where it starts in the window.
    x: i32,
    y: i32,
    /// Which bytes of the text it shows, and what they were.
    at: Range<usize>,
    text: Rc<str>,
    line: Rc<Line>,
    /// How its letters are set, if the text can have code. Then a tab shows as a space.
    sets: Option<Vec<(usize, Set)>>,
    /// It is the `…` for the rest of a text that is too long.
    rest: bool,
}
impl SeenLine {
    fn new(flow: &Flow, at: usize, line: Rc<Line>, (x, y): (i32, i32)) -> Self {
        let (bytes, rest) = flow.bytes(at);
        Self {
            x,
            y,
            text: if rest { "" } else { flow.of(bytes.clone()) }.into(),
            at: bytes,
            line,
            sets: flow.look.mixed.then(|| flow.sets(at)),
            rest,
        }
    }
    fn same(&self, other: &Self) -> bool {
        (self.x, self.y, self.rest) == (other.x, other.y, other.rest)
            && self.at == other.at
            && self.text == other.text
            && self.sets == other.sets
            && self.line.width() == other.line.width()
    }
    /// Whether this text has the same bytes there.
    fn stands_in(&self, text: &str) -> bool {
        if self.rest {
            flow::cut(text) == Some(self.at.start)
        } else {
            text.get(self.at.clone()) == Some(&*self.text)
        }
    }
    /// How long a character of the text is in what is drawn.
    fn long(&self, c: char) -> usize {
        let tab = c == '\t' && self.sets.is_some();
        let c = if texts::is_odd(c) && !tab {
            '\u{fffd}'
        } else {
            c
        };
        c.len_utf8()
    }
    /// How far a place of the text is from the start of the line, in pixels of the screen.
    fn across(&self, at: usize) -> u32 {
        let drawn = if self.rest {
            usize::from(at > self.at.start) * '…'.len_utf8()
        } else {
            let before = self
                .text
                .floor_char_boundary(at.saturating_sub(self.at.start));
            self.text[..before].chars().map(|c| self.long(c)).sum()
        };
        self.first(|prefix| prefix >= drawn)
    }
    /// The same for many places, in their order. This goes through the line only once.
    fn all_across(&self, places: impl Iterator<Item = usize>) -> Vec<u32> {
        let mut letters = self.text.char_indices().peekable();
        let mut drawn = 0;
        let places = places.map(|at| {
            let before = at.saturating_sub(self.at.start);
            while let Some((_, c)) = letters.next_if(|(at, c)| at + c.len_utf8() <= before) {
                drawn += self.long(c)
            }
            drawn
        });
        self.line.widths(places).collect()
    }
    /// The least width in which so much of the line has room, or all of it.
    fn first(&self, enough: impl Fn(usize) -> bool) -> u32 {
        let (mut low, mut high) = (0, self.line.width());
        while low < high {
            let middle = (low + high) / 2;
            if enough(self.line.prefix(middle)) {
                high = middle
            } else {
                low = middle + 1
            }
        }
        low
    }
    /// The place in the text behind so many bytes of what is drawn.
    fn behind(&self, drawn: usize) -> usize {
        let mut left = drawn;
        for (at, c) in self.text.char_indices() {
            if left == 0 {
                return self.at.start + at;
            }
            left = left.saturating_sub(self.long(c))
        }
        self.at.end
    }
    /// What is so many pixels from the start of the line.
    fn letter(self: &Rc<Self>, across: i64) -> Letter {
        let wide = self.line.width();
        let (gap, over) = match u32::try_from(across) {
            Err(_) => (self.at.start, None),
            Ok(x) if self.rest => {
                // `x` can be as large as it gets, for the end of a line.
                let all = if x < wide.div_ceil(2) {
                    self.at.start
                } else {
                    usize::MAX
                };
                (all, (x < wide).then_some(self.at.start))
            }
            Ok(x) if x >= wide => (self.behind(self.line.prefix(wide)), None),
            Ok(x) => {
                let drawn = self.line.prefix(x);
                let end = self.first(|prefix| prefix > drawn);
                let start = self.first(|prefix| prefix >= drawn);
                let on = self.behind(drawn);
                if 2 * x < start + end {
                    (on, Some(on))
                } else {
                    (self.behind(self.line.prefix(end)), Some(on))
                }
            }
        };
        Letter {
            line: self.clone(),
            gap,
            over,
        }
    }
}
/// The lines of a paragraph in a picture.
pub(super) struct SeenText {
    /// What could be seen of its place.
    view: Rect,
    high: u32,
    scale: u32,
    lines: Vec<Rc<SeenLine>>,
    /// None is left out. So a point beside them is for the nearest one.
    all: bool,
}
impl SeenText {
    /// What two pictures both show at the same place.
    pub(super) fn both(&self, other: &Self) -> Self {
        let in_other = |line: &&Rc<SeenLine>| other.lines.iter().any(|its| its.same(line));
        let lines: Vec<_> = self.lines.iter().filter(in_other).cloned().collect();
        let (high, scale) = (self.high, self.scale);
        let alike = (high, scale) == (other.high, other.scale);
        Self {
            view: layout::clip(self.view, other.view),
            all: self.all && other.all && lines.len() == self.lines.len().max(other.lines.len()),
            lines: if alike { lines } else { Vec::new() },
            high,
            scale,
        }
    }
    fn letter(&self, x: i32, y: i32) -> Option<Letter> {
        let down = |line: &Rc<SeenLine>| i64::from(y) - i64::from(line.y);
        let near = self.lines.iter().rfind(|line| down(line) >= 0);
        let near = near.or(self.lines.first())?;
        let on_it = (0..i64::from(self.high)).contains(&down(near));
        (on_it || self.all).then(|| self.on_line(near, x))
    }
    fn on_line(&self, line: &Rc<SeenLine>, x: i32) -> Letter {
        line.letter((i64::from(x) - i64::from(line.x)) * i64::from(self.scale))
    }
}
/// What a person saw of a paragraph at a point, see [`Tree::text_at`].
#[derive(Clone)]
pub struct Letter {
    line: Rc<SeenLine>,
    /// The nearest place between two letters.
    gap: usize,
    /// Where the letter starts that is at the point. None beside the line.
    over: Option<usize>,
}
impl Letter {
    #[cfg(test)]
    pub(super) fn is_over(&self, at: usize) -> bool {
        self.over == Some(at)
    }
    /// Where the line starts that takes the press.
    #[cfg(test)]
    pub(super) fn line_start(&self) -> usize {
        self.line.at.start
    }
    /// What is selected if it goes from there to here.
    fn from(&self, anchor: usize) -> Selected {
        Selected {
            at_end: self.gap == self.line.at.end,
            ..Selected::new(anchor, self.gap)
        }
    }
    /// The word there, or before it at the end of a line.
    fn word(&self, text: &str) -> Range<usize> {
        if self.line.rest {
            return self.line.at.start..text.len();
        }
        let gap = self.gap;
        let before = || (gap > self.line.at.start).then(|| before(text, gap));
        let Some(at) = self.over.or_else(before) else {
            return gap..gap;
        };
        let from = text.floor_char_boundary(at.saturating_sub(WORD));
        let to = text.floor_char_boundary(at.saturating_add(WORD));
        let words = text[from..to].split_word_bound_indices();
        let mut words = words.map(|(i, word)| from + i..from + i + word.len());
        let word = words.find(|word| word.contains(&at));
        let word = word.unwrap_or(at..at);
        letter_start(text, word.start)..letter_end(text, word.end)
    }
}
impl Tree {
    /// Whether a person can select something in this element: it is a paragraph with a text, not in a
    /// private part, and the app has not kept the presses for itself, see [`Node::selects`].
    pub fn is_selectable(&self, id: Id) -> bool {
        let selects = |n: &Node| {
            n.kind == Kind::Paragraph
                && n.selects
                && n.text.as_ref().is_some_and(|text| !text.is_empty())
        };
        self.nodes.get(&id).is_some_and(selects) && !self.in_private(id)
    }
    pub(super) fn in_private(&self, id: Id) -> bool {
        let mut around = successors(Some(id), |id| self.nodes[id].parent);
        around.any(|id| self.nodes[&id].private)
    }
    /// Whether an element can have the focus, if it is [active](Self::active).
    pub fn takes_focus(&self, id: Id) -> bool {
        self.nodes[&id].focusable() || self.is_selectable(id)
    }
    /// Whether Tab stops here. A label is no stop, as the arrows go to it from its field, and a row beside
    /// a field is none, as the keys stay there. At a text it
    /// does only if that is longer than its view. All of another one is there to be read, and a form of
    /// many would take too many keys.
    pub(super) fn is_stop(&self, id: Id) -> bool {
        let n = &self.nodes[&id];
        n.focusable() && n.kind != Kind::Chip && n.beside.is_none()
            || n.rect.w > 0 && self.is_selectable(id) && {
                let lines = self.flow(id, n.rect.w).len() as u64;
                lines * u64::from(n.line_height) > self.view_around(id).into()
            }
    }
    /// The innermost area around this element that has a bar.
    pub fn area_around(&self, id: Id) -> Option<Id> {
        let mut around = successors(Some(id), |id| self.nodes.get(id)?.parent);
        around.find(|id| {
            let n = self.nodes.get(id);
            n.is_some_and(|n| n.kind == Kind::Scroll && n.has_bar())
        })
    }
    /// How high the view is in which this element scrolls.
    fn view_around(&self, id: Id) -> u32 {
        let area = self.area_around(id).map(|id| self.nodes[&id].rect);
        area.unwrap_or(self.viewport).h
    }
    /// A line of a paragraph where it is by now.
    fn line_now(&self, id: Id, flow: &Flow, at: usize) -> Option<Rc<SeenLine>> {
        let (n, scale) = (&self.nodes[&id], u32::from(self.snapshot?.2));
        let line = self.texts.borrow_mut().look_line(flow, at).ok()?;
        let wide = line.width().div_ceil(scale);
        let (x, _) = n.line_x(flow, at, wide, self.rtl());
        let down = at as i64 * i64::from(n.line_height);
        let y = layout::place(i64::from(n.rect.y) + down);
        Some(SeenLine::new(flow, at, line, (x, y)).into())
    }
    /// The lines of a paragraph that can be seen, as they were last laid out.
    pub(super) fn text_seen(&self, id: Id) -> Option<Rc<SeenText>> {
        let n = self.nodes.get(&id)?;
        if n.clip.w == 0 || !self.is_selectable(id) {
            return None;
        }
        let flow = self.flow(id, n.rect.w);
        let lines = self.lines_in_view(id, &flow);
        let lines: Option<Vec<_>> = lines.map(|at| self.line_now(id, &flow, at)).collect();
        Some(Rc::new(SeenText {
            view: n.clip,
            high: n.line_height,
            scale: self.snapshot?.2.into(),
            lines: lines?,
            all: true,
        }))
    }
    /// The letter of a paragraph that a person sees at this point, or else the nearest one. As with
    /// the rows of a list, see [`row_at`](Self::row_at), that is the one in the last picture.
    ///
    /// `None` if no text could be selected there, or where a dropped picture and the one before
    /// differ.
    pub fn text_at(&self, id: Id, x: i32, y: i32) -> Option<Letter> {
        let seen = self.text_shown(id)?;
        contains(seen.view, x, y).then(|| seen.letter(x, y))?
    }
    /// The text of a paragraph that can be selected, unless a dialog is in front of it.
    fn text_of(&self, id: Id) -> Option<Rc<str>> {
        (self.active(id) && self.is_selectable(id)).then(|| self.nodes[&id].text.clone())?
    }
    /// The first button went down on a text where the person saw this. What it passes until the release
    /// is selected. With `extend` the selection goes on from where it began, and with `word` it is
    /// of whole words. A text that has something else there by now stays as it is.
    pub fn press_text(&mut self, id: Id, on: &Letter, extend: bool, word: bool) {
        let Some(text) = self.text_of(id).filter(|text| on.line.stands_in(text)) else {
            return;
        };
        let word = word.then(|| on.word(&text));
        let old = self.nodes[&id].selected;
        let selected = match (&word, old) {
            (Some(word), _) => word_from(word.start, word.end),
            (None, Some(old)) if extend => on.from(old.anchor),
            _ => on.from(on.gap),
        };
        self.select(id, &text, selected);
        self.marking = Some(Marking { id, word })
    }
    /// The second button went up on a text where the person saw this. What is selected there stays.
    pub fn menu_on_text(&mut self, id: Id, on: &Letter) -> Result<(), Error> {
        self.focus(id)?;
        let selected = self.selected_range(id);
        if let Some(text) = self.text_of(id).filter(|text| on.line.stands_in(text))
            && !(on.over.zip(selected)).is_some_and(|(at, selected)| selected.contains(&at))
        {
            self.select(id, &text, on.from(on.gap))
        }
        Ok(())
    }
    /// The paragraph in which the held button selects now.
    pub fn marking(&self) -> Option<Id> {
        self.marking.as_ref().map(|marking| marking.id)
    }
    /// The pointer moved with the button held, maybe outside the window. Above or below what can be seen
    /// of the text it selects further than that and scrolls there: the further away, the faster.
    pub fn drag_text(&mut self, x: i32, y: i32) {
        let Some(Marking { id, word }) = self.marking.clone() else {
            return;
        };
        let (Some(text), Some(seen)) = (self.text_of(id), self.text_shown(id)) else {
            return;
        };
        let (view, high) = (seen.view, i64::from(seen.high.max(1)));
        let (top, end) = (i64::from(view.y), i64::from(view.y) + i64::from(view.h));
        let beyond = match i64::from(y) {
            y if y < top => (y - top + 1) / high - 1,
            y if y >= end => (y - end) / high + 1,
            _ => 0,
        };
        let edge = layout::place(i64::from(y).clamp(top, (end - 1).max(top)));
        let on = seen.letter(x, edge);
        let Some(mut on) = on.filter(|on| on.line.stands_in(&text)) else {
            return;
        };
        if beyond != 0 {
            let flow = self.flow(id, self.nodes[&id].rect.w);
            let line = flow.line_of(on.line.at.start) as i64 + beyond;
            on = match usize::try_from(line) {
                Err(_) => Letter {
                    gap: 0,
                    over: None,
                    ..on
                },
                Ok(line) if line >= flow.len() => Letter {
                    gap: text.len(),
                    over: None,
                    ..on
                },
                Ok(line) => match self.line_now(id, &flow, line) {
                    Some(line) => seen.on_line(&line, x),
                    None => return,
                },
            }
        }
        let old = self.nodes[&id].selected;
        let selected = match word {
            None => on.from(old.map_or(on.gap, |old| old.anchor)),
            Some(first) => {
                let last = on.word(&text);
                if last.start < first.start {
                    Selected::new(first.end, last.start)
                } else {
                    word_from(first.start, last.end)
                }
            }
        };
        self.select(id, &text, selected);
        if beyond != 0 {
            self.reveal_caret(id)
        }
    }
    fn select(&mut self, id: Id, text: &str, selected: Selected) {
        let selected = Some(Selected {
            anchor: letter_start(text, selected.anchor),
            caret: letter_start(text, selected.caret),
            ..selected
        });
        let n = self.nodes.get_mut(&id).unwrap();
        if n.selected != selected {
            n.selected = selected;
            self.mark(self.nodes[&id].clip)
        }
        self.remember_focus()
    }
    /// Select all of a paragraph, also what is left out of a text that is too long to be shown.
    /// Returns whether there is something.
    pub fn select_text(&mut self, id: Id) -> bool {
        let Some(text) = self.text_of(id) else {
            return false;
        };
        self.select(id, &text, Selected::new(0, text.len()));
        true
    }
    /// Move the end of the selection in the paragraph that has the focus, or with `extend` as false
    /// the place where the next one begins. If neither a selection nor that place is in view, it
    /// begins at the first line in view. Returns whether a paragraph has the focus.
    pub fn select_by(&mut self, to: Toward, extend: bool) -> bool {
        let Some((id, text)) = self.focus.and_then(|id| Some((id, self.text_of(id)?))) else {
            return false;
        };
        let n = &self.nodes[&id];
        let (rect, high) = (n.rect, n.line_height.max(1));
        if rect.w == 0 {
            return true;
        }
        let flow = self.flow(id, rect.w);
        let seen = self.lines_in_view(id, &flow);
        // If none is in view, there is no better place than the last one.
        let goes_on = |old: &Selected| {
            old.anchor != old.caret || seen.is_empty() || seen.contains(&old.line(&flow))
        };
        let old = match n.selected.filter(goes_on) {
            Some(old) => old,
            None => {
                let first = if seen.is_empty() { 0 } else { seen.start };
                let start = flow.bytes(first).0.start;
                let start = Selected::new(start, start);
                if !extend {
                    self.select(id, &text, start);
                    return true;
                }
                start
            }
        };
        let (range, line) = (old.range(), old.line(&flow));
        let hidden = |at: usize| flow.cut().filter(|cut| at > *cut);
        let to_place = |caret| Selected::new(old.anchor, caret);
        let mut selected = match to {
            Toward::Left if !extend && !range.is_empty() => to_place(range.start),
            Toward::Right if !extend && !range.is_empty() => to_place(range.end),
            Toward::Left => {
                let before = || before(&text, old.caret);
                to_place(hidden(old.caret).unwrap_or_else(before))
            }
            Toward::Right => {
                let next = next(&text, old.caret);
                to_place(hidden(next).map_or(next, |_| text.len()))
            }
            Toward::Home => to_place(flow.bytes(line).0.start),
            Toward::End => match self.line_now(id, &flow, line) {
                Some(line) => line.letter(i64::from(u32::MAX)).from(old.anchor),
                None => return true,
            },
            Toward::Up | Toward::Down | Toward::PageUp | Toward::PageDown => {
                // A line of the page before stays, to read on from.
                let page = (self.view_around(id) / high).saturating_sub(1).max(1);
                let by = match to {
                    Toward::Up => -1,
                    Toward::Down => 1,
                    Toward::PageUp => -i64::from(page),
                    _ => page.into(),
                };
                let scale = self.snapshot.map_or(1, |s| s.2.into());
                let Some(from) = self.line_now(id, &flow, line) else {
                    return true;
                };
                let across = || from.x - rect.x + (from.across(old.caret) / scale) as i32;
                let across = old.column.unwrap_or_else(across);
                let there = match usize::try_from(line as i64 + by) {
                    Err(_) => to_place(0),
                    Ok(line) if line >= flow.len() => to_place(text.len()),
                    Ok(line) => match self.line_now(id, &flow, line) {
                        Some(line) => {
                            let x = i64::from(rect.x + across) - i64::from(line.x);
                            line.letter(x * i64::from(scale)).from(old.anchor)
                        }
                        None => return true,
                    },
                };
                Selected {
                    column: Some(across),
                    ..there
                }
            }
        };
        if !extend {
            selected.anchor = selected.caret
        }
        self.select(id, &text, selected);
        self.reveal_caret(id);
        true
    }
    fn reveal_caret(&mut self, id: Id) {
        let n = &self.nodes[&id];
        let Some(selected) = n.selected else { return };
        let line = selected.line(&self.flow(id, n.rect.w)) as i64;
        let top = i64::from(n.rect.y) + line * i64::from(n.line_height);
        let end = top + i64::from(n.line_height);
        self.bring_into_view(id, (top, end), false)
    }
    /// Gives how far a place of the text is from the start of the line that is painted, in points.
    pub(super) fn across(&self, flow: &Flow, at: usize, line: &Rc<Line>) -> impl Fn(usize) -> i32 {
        let scale = self.snapshot.map_or(1, |s| s.2.into());
        let line = SeenLine::new(flow, at, line.clone(), (0, 0));
        move |at| line.across(at).div_ceil(scale) as i32
    }
    /// Where the grounds of the blocks in a line are that is painted, from its start in points, see
    /// [`Flow::grounds`].
    pub(super) fn grounds(
        &self,
        flow: &Flow,
        at: usize,
        line: &Rc<Line>,
    ) -> Vec<(Option<i32>, Option<i32>)> {
        let grounds = flow.grounds(at);
        // Most lines have none that ends in them.
        let places = grounds.iter().flat_map(|ground| [ground.0, ground.1]);
        let places: Vec<_> = places.flatten().collect();
        if places.is_empty() {
            return grounds.iter().map(|_| (None, None)).collect();
        }
        let scale = self.snapshot.map_or(1, |s| s.2.into());
        let line = SeenLine::new(flow, at, line.clone(), (0, 0));
        let across = line.all_across(places.into_iter());
        let mut across = across.iter().map(|wide| wide.div_ceil(scale) as i32);
        let mut next = |place: Option<usize>| place.and_then(|_| across.next());
        let grounds = grounds.into_iter();
        grounds.map(|(from, to)| (next(from), next(to))).collect()
    }
    /// What of a line that is painted now is selected, from the start of the line in points, and
    /// where in it the next key goes on.
    pub(super) fn marked(
        &self,
        id: Id,
        flow: &Flow,
        at: usize,
        line: &Rc<Line>,
    ) -> (Range<u32>, Option<u32>) {
        let Some(selected) = self.nodes[&id].selected else {
            return (0..0, None);
        };
        let scale = self.snapshot.map_or(1, |s| s.2.into());
        let (range, its) = (selected.range(), flow.bytes(at).0);
        let line = SeenLine::new(flow, at, line.clone(), (0, 0));
        let across = |at| line.across(at).div_ceil(scale);
        let caret = (selected.line(flow) == at).then(|| across(selected.caret));
        // Where the next line starts. Between the two there can be a line break.
        let next = if at + 1 < flow.len() {
            flow.bytes(at + 1).0.start
        } else {
            its.end
        };
        let from = range.start.max(its.start);
        let to = range.end.min(its.end);
        if range.is_empty() || range.end <= its.start || from > its.end {
            return (0..0, caret);
        }
        let more = next > its.end && range.end > its.end;
        let end = across(to) + if more { BREAK } else { 0 };
        (across(from)..end, caret)
    }
}
