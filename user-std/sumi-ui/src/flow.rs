//! Texts of any length, in lines as wide as their place.
use super::{texts::Style, *};
use std::borrow::Cow;
use sumi_exchange::semantics::VALUE;
use sumi_gfx::text::{self, Face, Line, MAX_LINE, OPEN_LINES};
use unicode_segmentation::GraphemeCursor;

/// How many bytes of a text are shown. An answer of the assistant can be as long.
pub(super) const LIMIT: usize = 256 * 1024;
/// A label up to this length is told whole as soon as any of it is in view.
const SHORT: usize = 256;

/// The lines of one text in one width.
#[derive(Clone)]
pub(super) struct Flow {
    text: Rc<str>,
    /// Where the text is cut, if it is too long to be shown. A line `…` stands for the rest.
    cut: Option<usize>,
    /// In pixels of the screen.
    pub(super) width: u32,
    lines: Vec<Range<usize>>,
}
impl Flow {
    /// `before` has the lines of the text that this window had until now, in the same width.
    /// Returns how many lines were wrapped, too.
    pub(super) fn new(
        text: Rc<str>,
        width: u32,
        style: Style,
        before: Option<Rc<Flow>>,
    ) -> (Self, usize) {
        let cut = cut(&text);
        let end = cut.unwrap_or(text.len());
        // An answer comes in pieces. What stands above its end stays as it is.
        let grown = before.filter(|old| text[..end].starts_with(&old.text[..old.end()]));
        let mut lines = grown.map_or_else(Vec::new, |old| Rc::unwrap_or_clone(old).lines);
        let open = lines.len().saturating_sub(OPEN_LINES);
        let start = lines.get(open).map_or(0, |line| line.start);
        lines.truncate(open);
        let more = wrap(&text[start..end], width, style).into_iter();
        lines.extend(more.map(|line| line.start + start..line.end + start));
        let new = lines.len() - open;
        let flow = Self {
            text,
            cut,
            width,
            lines,
        };
        (flow, new)
    }
    pub(super) fn is_of(&self, text: &Rc<str>) -> bool {
        Rc::ptr_eq(&self.text, text) || self.text == *text
    }
    fn end(&self) -> usize {
        self.cut.unwrap_or(self.text.len())
    }
    pub(super) fn len(&self) -> usize {
        self.lines.len() + usize::from(self.cut.is_some())
    }
    /// A line as it is drawn, without the spaces at its end.
    pub(super) fn line(&self, at: usize) -> String {
        self.lines.get(at).map_or("…".into(), |line| {
            texts::clean(&self.text[line.clone()], usize::MAX)
                .0
                .trim_end()
                .to_owned()
        })
    }
    /// The part of the text in these lines, with the line breaks between them. The first line begins
    /// with the text, and the last one ends with what is shown of it.
    fn part(&self, lines: Range<usize>) -> Range<usize> {
        let start = |at: usize| self.lines.get(at).map_or(self.end(), |line| line.start);
        let end = if lines.end >= self.lines.len() {
            self.end()
        } else {
            self.lines[..lines.end].last().map_or(0, |line| line.end)
        };
        start(lines.start)..end
    }
}
/// Where a text over the limit is cut, which is between two letters.
fn cut(text: &str) -> Option<usize> {
    if text.len() <= LIMIT {
        return None;
    }
    let at = text.floor_char_boundary(LIMIT);
    let mut letter = GraphemeCursor::new(at, text.len(), true);
    if letter.is_boundary(text, 0) == Ok(true) {
        return Some(at);
    }
    let start = letter.prev_boundary(text, 0).ok().flatten();
    // One that is longer than a line is cut there as well.
    Some(start.filter(|start| at - start <= MAX_LINE).unwrap_or(at))
}
/// Where the lines of a text are, with whatever is in it. Its odd characters are as wide as the `�`
/// that is drawn for them.
fn wrap(text: &str, width: u32, style: Style) -> Vec<Range<usize>> {
    let drawn = clean_lines(text);
    let lines = text::wrap(&drawn, Face::Ui, style.ui, style.scale, width);
    // The odd characters are gone, and `measure` has refused a size that cannot be.
    let lines = lines.unwrap_or_default();
    if matches!(drawn, Cow::Borrowed(_)) {
        return lines;
    }
    // A character stands for each one, but the places differ, as a `�` can be longer.
    let both = drawn.char_indices().zip(text.char_indices());
    let mut both = both.map(|((drawn, _), (at, _))| (drawn, at));
    let (mut now, end) = ((0, 0), (drawn.len(), text.len()));
    let mut back = |place| {
        while now.0 < place {
            now = both.next().unwrap_or(end)
        }
        now.1
    };
    let lines = lines.into_iter();
    lines.map(|line| back(line.start)..back(line.end)).collect()
}
/// As [`texts::clean`], but a line break stays.
fn clean_lines(text: &str) -> Cow<'_, str> {
    let odd = |(at, c): (usize, char)| match c {
        '\n' => false,
        '\r' => !text[at + 1..].starts_with('\n'),
        _ => texts::is_odd(c),
    };
    if !text.char_indices().any(odd) {
        return text.into();
    }
    let drawn = |at| if odd(at) { '\u{fffd}' } else { at.1 };
    text.char_indices().map(drawn).collect()
}
/// Which letters of a line are in view, also those that are only partly. `x` is where it starts.
/// `view` is what is on screen of its place. Both are in points. The box of a letter counts, not its
/// ink.
pub(super) fn letters_in_view(
    line: &Line,
    text: &str,
    x: i32,
    view: Rect,
    scale: u32,
) -> Range<usize> {
    let pixels = |to: i64| ((to - i64::from(x)).max(0) as u32).saturating_mul(scale);
    let from = pixels(view.x.into());
    let to = pixels(i64::from(view.x) + i64::from(view.w));
    // The letter where the view starts is behind all that end before it, and the one where it ends
    // is the first that does not end in it.
    let last = line.prefix(to.saturating_sub(1));
    // At an edge of the text that is not cut off there can be letters without width.
    let start = if from == 0 { 0 } else { line.prefix(from) };
    let end = if to >= line.width() {
        text.len()
    } else {
        edit::boundary(text, last + 1)
    };
    start..end
}
impl Node {
    /// Where a line of a label or a paragraph starts, if it is so wide.
    pub(super) fn text_x(&self, wide: u32, rtl: bool) -> i32 {
        let r = self.rect;
        if rtl && !matches!(self.kind, Kind::Status(_)) {
            layout::place(i64::from(r.x) + i64::from(r.w.saturating_sub(wide)))
        } else {
            r.x
        }
    }
    /// The lines of a paragraph that are in view, also those that are only partly, if there are so
    /// many. The painter, the description and whoever looks for a line under the pointer have to go
    /// by this.
    pub(super) fn lines_in_view(&self, count: usize) -> Range<usize> {
        if self.clip.w == 0 {
            return 0..0;
        }
        let down = (i64::from(self.clip.y) - i64::from(self.rect.y)) as u64;
        let line = u64::from(self.line_height);
        let end = (down + u64::from(self.clip.h)).div_ceil(line);
        let end = count.min(end as usize);
        end.min((down / line) as usize)..end
    }
}
impl Tree {
    /// The lines of a paragraph in a place that is so many points wide.
    pub(super) fn flow(&self, id: Id, width: u32) -> Rc<Flow> {
        let text = self.nodes[&id].text.clone().unwrap_or_default();
        let mut texts = self.texts.borrow_mut();
        if let Some(basis) = self.basis {
            texts.style(basis.style)
        }
        texts.flow(id, &text, width)
    }
    /// The part of a paragraph in view: whole lines, also if one is only partly in view, but of
    /// those that are cut off at a side only the letters in view. That is never the side where they
    /// stand, so there are some of each. A sign stands for the missing ones, and one in front for the
    /// lines above, as what is left can say the opposite. Also returns how many bytes of the text
    /// these are, without the signs. None if no line is in view.
    pub(crate) fn paragraph_in_view(&self, id: Id) -> Option<(String, usize)> {
        let n = &self.nodes[&id];
        // One that is hidden has no place, so its lines would be wrapped anew.
        if n.clip.w == 0 {
            return None;
        }
        let flow = self.flow(id, n.rect.w);
        let lines = n.lines_in_view(flow.len());
        if lines.is_empty() {
            return None;
        }
        let text = n.text.as_deref().unwrap_or_default();
        let all = flow.part(lines.clone());
        let scale = u32::from(self.snapshot?.2);
        let mut texts = self.texts.borrow_mut();
        let (mut told, mut signs) = (String::new(), Vec::new());
        let mut sign = |told: &mut String| {
            signs.push(told.len());
            told.push('…')
        };
        if all.start > 0 {
            sign(&mut told)
        }
        if n.clip.w == n.rect.w {
            told += &text[all]
        } else {
            for at in lines.clone() {
                let drawn = flow.line(at);
                let line = texts.look(Face::Ui, &drawn).ok()?;
                let x = n.text_x(line.width().div_ceil(scale), self.rtl());
                let seen = letters_in_view(&line, &drawn, x, n.clip, scale);
                let start = |at| flow.part(at..at + 1).start;
                let next = if at + 1 < lines.end {
                    start(at + 1)
                } else {
                    all.end
                };
                let part = &text[start(at)..next];
                // A character is drawn for each one, but a `�` can be longer than what it stands
                // for.
                let place = |drawn: &str| {
                    let mut places = part.char_indices().map(|(i, _)| i);
                    places.nth(drawn.chars().count()).unwrap_or(part.len())
                };
                // The lines above have one already.
                if seen.start > 0 && (at > lines.start || all.start == 0) {
                    sign(&mut told)
                }
                told += &part[place(&drawn[..seen.start])..place(&drawn[..seen.end])];
                if seen.end < drawn.len() {
                    sign(&mut told)
                }
                // The spaces and the line break behind it. Without them the last word in view would
                // go on with the first of the next line.
                told += &part[place(&drawn)..];
            }
        }
        // A longer one is cut anyway, but who cuts it does not know what is a sign.
        told.truncate(told.floor_char_boundary(VALUE));
        let signs = signs.iter().filter(|at| **at < told.len()).count();
        let len = told.len() - signs * '…'.len_utf8();
        Some((told, len))
    }
    /// The part of a label that is told: all of a short one that is at least partly in view, and
    /// otherwise the letters in view. None if none of it is.
    pub(crate) fn label_in_view(&self, id: Id) -> Option<Range<usize>> {
        let n = &self.nodes[&id];
        let text = &*n.label;
        // There can be thousands out of sight.
        if n.clip.w == 0 {
            return None;
        }
        if text.len() <= SHORT {
            return Some(0..text.len());
        }
        let (basis, scale) = (self.basis?, u32::from(self.snapshot?.2));
        let mut texts = self.texts.borrow_mut();
        texts.style(basis.style);
        let line = texts.look(Face::Ui, text).ok()?;
        let (wide, high) = (line.width(), line.height());
        let (wide, high) = (wide.div_ceil(scale), high.div_ceil(scale));
        let view = layout::clip(
            n.clip,
            Rect::new(n.rect.x, edit::middle(n.rect, high), n.rect.w, high),
        );
        if view.w == 0 {
            return None;
        }
        let x = n.text_x(wide, self.rtl());
        Some(letters_in_view(&line, text, x, view, scale))
    }
}
