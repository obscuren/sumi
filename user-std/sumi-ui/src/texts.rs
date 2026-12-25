//! What is known about the texts of a window, so that a change costs only the texts that are new.
use super::*;
use std::{borrow::Cow, mem};
use sumi_gfx::text::{self, Face, Line, Mixed, Set};
use unicode_segmentation::UnicodeSegmentation;

/// How many bytes of a text on one line are used.
const LINE: usize = 1024;
/// Not `char::is_control` alone: a mark for the direction would turn the text around it, so that a
/// name reads as another one, and a separator ends the line.
pub(super) fn is_odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
/// A text of at most `limit` bytes that can be drawn, and how many bytes were left out.
pub(super) fn clean<'a>(text: impl Into<Cow<'a, str>>, limit: usize) -> (Cow<'a, str>, u64) {
    let text = text.into();
    if text.len() <= limit && !text.chars().any(is_odd) {
        return (text, 0);
    }
    let mut out = String::new();
    for (at, c) in text.char_indices() {
        let c = if is_odd(c) { '\u{fffd}' } else { c };
        if out.len() + c.len_utf8() > limit {
            return (out.into(), (text.len() - at) as u64);
        }
        out.push(c)
    }
    (out.into(), 0)
}
/// A text as it is shown on one line. It can come from anywhere, such as the name of a file, so
/// there is one for every text: control characters and marks for the direction of text show as `�`,
/// and of more than 1,024 bytes the end is left out, with `…` in its place.
///
/// ```
/// assert_eq!(sumi_ui::one_line("a\nb"), "a\u{fffd}b");
/// ```
pub fn one_line(text: &str) -> Cow<'_, str> {
    let (all, 0) = clean(text, LINE) else {
        let (start, _) = clean(text, LINE - '…'.len_utf8());
        return (start.into_owned() + "…").into();
    };
    all
}
/// The sizes of text in the theme, and the scale of the screen.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Style {
    pub(super) ui: u8,
    mono: u8,
    /// Letters for reading.
    reading: u8,
    pub(super) scale: u8,
}
/// How a paragraph looks. By default it is a plain text in the usual size.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Look {
    /// It is set in two faces, so a part of it can be code. A line is high enough for both, whether or not
    /// there is any, so that nothing moves when the first code of an answer comes.
    pub(super) mixed: bool,
    pub(super) large: bool,
}
impl Style {
    pub fn new(s: &Snapshot, scale: u8) -> Self {
        Self {
            ui: s.theme.ui_size,
            mono: s.theme.mono_size,
            reading: s.theme.reading_size,
            scale,
        }
    }
    /// Every text of a face is equally high.
    pub fn line_height(self) -> u32 {
        text::layout("M", Face::Ui, self.ui, self.scale)
            .map_or(0, |line| line.height().div_ceil(self.scale.into()))
    }
    pub fn mixed(self, look: Look) -> Result<Mixed, text::Error> {
        let (ui, mono) = if look.large {
            // Code keeps its size next to words.
            let more = self.reading.saturating_sub(self.ui);
            (self.reading, self.mono.saturating_add(more).min(40))
        } else {
            (self.ui, self.mono)
        };
        Mixed::new(ui, mono, self.scale)
    }
    /// How high the letters of a paragraph are, in points. 0 if they can have no such size.
    fn letters_of(self, look: Look) -> u32 {
        let mixed = self.mixed(look);
        mixed.map_or(0, |mixed| mixed.height().div_ceil(self.scale.into()))
    }
    /// How high a line of a paragraph is, in points.
    pub fn line_of(self, look: Look) -> u32 {
        if look == Look::default() {
            return self.line_height();
        }
        let letters = self.letters_of(look);
        if !look.large || letters == 0 {
            return letters;
        }
        let high = f32::from(self.reading) * sumi_style::READING_LINE_HEIGHT;
        letters.max(high.round() as u32)
    }
    /// How much of a line that is so high is above its letters.
    pub fn above(self, look: Look, high: u32) -> u32 {
        if look.large {
            high.saturating_sub(self.letters_of(look)) / 2
        } else {
            0
        }
    }
    /// The width of so many letters in a field, where each is equally wide.
    pub fn letters(self, count: u32) -> u32 {
        text::layout("M", Face::Mono, self.mono, self.scale)
            .map_or(0, |line| (line.width() * count).div_ceil(self.scale.into()))
    }
}
#[derive(Default)]
struct Known {
    /// The sizes of the elements' texts. The elements hold the same copy of a text, which tells
    /// whether it is still in use.
    sizes: BTreeMap<Rc<str>, Size>,
    /// What the last paint used, glyph by glyph. That is much larger than a size, so it is not
    /// kept for texts that are out of sight.
    lines: BTreeMap<Rc<str>, Rc<Line>>,
    /// The lines of the paint before, while painting.
    before: BTreeMap<Rc<str>, Rc<Line>>,
}
/// A line in two faces: whether it is large, the text and how that is set.
pub(super) type Key = (bool, Rc<str>, Vec<(usize, Set)>);
#[derive(Default)]
pub(super) struct Texts {
    style: Style,
    ui: Known,
    /// In bold letters.
    title: Known,
    mono: Known,
    /// The lines in two faces that the last paint used, and while painting those of the one before.
    mixed: BTreeMap<Key, Rc<Line>>,
    mixed_before: BTreeMap<Key, Rc<Line>>,
    /// The lines of each paragraph, the width that was asked for last at the end. A text beside a
    /// scroll bar is wrapped in two widths, see `arrange`.
    flows: BTreeMap<Id, Vec<Rc<flow::Flow>>>,
    pub(super) drawn: Vec<Rc<str>>,
    measured: u32,
}
impl Texts {
    /// Everything known holds for one style only.
    pub fn style(&mut self, style: Style) {
        if self.style != style {
            *self = Self {
                style,
                measured: self.measured,
                ..Self::default()
            }
        }
    }
    fn known(&mut self, face: Face) -> (&mut Known, u8) {
        match face {
            Face::Mono => (&mut self.mono, self.style.mono),
            Face::Title => (&mut self.title, self.style.ui),
            _ => (&mut self.ui, self.style.ui),
        }
    }
    /// Of how many widths the lines are kept, for each paragraph.
    #[cfg(test)]
    pub fn wrapped(&self) -> Vec<usize> {
        self.flows.values().map(Vec::len).collect()
    }
    /// The texts with a size and those with a line, for each face.
    #[cfg(test)]
    pub fn known_texts(&self) -> [Vec<Rc<str>>; 6] {
        let [ui, mono, title] = [&self.ui, &self.mono, &self.title];
        [
            ui.sizes.keys().cloned().collect(),
            ui.lines.keys().cloned().collect(),
            mono.sizes.keys().cloned().collect(),
            mono.lines.keys().cloned().collect(),
            title.sizes.keys().cloned().collect(),
            title.lines.keys().cloned().collect(),
        ]
    }
    /// The lines in two faces that are kept, also those of the paint before.
    #[cfg(test)]
    pub fn known_mixed(&self) -> Vec<Key> {
        let kept = self.mixed.keys().chain(self.mixed_before.keys());
        kept.cloned().collect()
    }
    /// The size of an element's text, in pixels of the screen. The element gets the kept copy.
    pub fn size(&mut self, face: Face, text: &mut Rc<str>) -> Result<Size, Error> {
        let scale = self.style.scale;
        let (known, px) = self.known(face);
        if let Some((key, size)) = known.sizes.get_key_value(&**text) {
            *text = key.clone();
            return Ok(*size);
        }
        let line = text::layout(text, face, px, scale).map_err(|_| Error::Text)?;
        let size = Size {
            w: line.width(),
            h: line.height(),
        };
        known.sizes.insert(text.clone(), size);
        self.measured = self.measured.saturating_add(1);
        Ok(size)
    }
    /// Forget the sizes of texts that no element and no line holds any more.
    pub fn prune(&mut self) {
        for known in [&mut self.ui, &mut self.title, &mut self.mono] {
            known.sizes.retain(|text, _| Rc::strong_count(text) > 1)
        }
    }
    /// The lines of this paragraph in this width, in points. If its text only got longer, just the
    /// end of it is wrapped.
    pub fn flow(
        &mut self,
        id: Id,
        (text, spans): (&Rc<str>, Option<&rich::Spans>),
        look: Look,
        width: u32,
    ) -> Rc<flow::Flow> {
        let width = width * u32::from(self.style.scale);
        let kept = self.flows.entry(id).or_default();
        kept.retain(|flow| flow.look == look);
        let known = kept.iter().position(|flow| flow.width == width);
        let before = known.map(|at| kept.remove(at));
        if let Some(flow) = before.as_ref().filter(|flow| flow.is_of(text, spans)) {
            kept.push(flow.clone());
            return flow.clone();
        }
        let (flow, new) = flow::Flow::new(
            (text.clone(), spans.cloned()),
            width,
            (self.style, look),
            before,
        );
        self.measured = self.measured.saturating_add(new as u32);
        let flow = Rc::new(flow);
        if kept.len() > 1 {
            kept.remove(0);
        }
        kept.push(flow.clone());
        flow
    }
    /// Forget the lines of the paragraphs that are not in the window any more.
    pub fn prune_flows(&mut self, stays: impl Fn(Id) -> bool) {
        self.flows.retain(|id, _| stays(*id))
    }
    pub fn start_paint(&mut self, style: Style) {
        self.style(style);
        self.drawn.clear();
        for known in [&mut self.ui, &mut self.title, &mut self.mono] {
            known.before = mem::take(&mut known.lines)
        }
        self.mixed_before = mem::take(&mut self.mixed)
    }
    pub fn end_paint(&mut self) {
        for known in [&mut self.ui, &mut self.title, &mut self.mono] {
            known.before.clear()
        }
        self.mixed_before.clear();
        self.prune()
    }
    /// A text as this paint needs it.
    pub fn line(&mut self, face: Face, text: &str) -> Result<Rc<Line>, Error> {
        let (line, new) = self.laid_out(face, text)?;
        self.measured = self.measured.saturating_add(new.into());
        Ok(line)
    }
    /// Returns also whether nothing was known of the text.
    fn laid_out(&mut self, face: Face, text: &str) -> Result<(Rc<Line>, bool), Error> {
        let scale = self.style.scale;
        let (known, px) = self.known(face);
        if let Some(line) = known.lines.get(text) {
            return Ok((line.clone(), false));
        }
        let mut new = false;
        let (key, line) = if let Some(kept) = known.before.remove_entry(text) {
            kept
        } else {
            let line = text::layout(text, face, px, scale).map_err(|_| Error::Text)?;
            let key = known.sizes.get_key_value(text).map(|(key, _)| key.clone());
            new = key.is_none();
            (key.unwrap_or_else(|| text.into()), Rc::new(line))
        };
        known.lines.insert(key, line.clone());
        Ok((line, new))
    }
    /// As `line`, for a text that is not painted now. A new one is not kept, as between two paints
    /// nothing would bound how many there are.
    pub fn look(&mut self, face: Face, text: &str) -> Result<Rc<Line>, Error> {
        let scale = self.style.scale;
        let (known, px) = self.known(face);
        if let Some(line) = known.lines.get(text) {
            return Ok(line.clone());
        }
        self.measured = self.measured.saturating_add(1);
        let line = text::layout(text, face, px, scale).map_err(|_| Error::Text)?;
        Ok(line.into())
    }
    /// A text of the elements as it fits in so many pixels of the screen, with `…` at its end if
    /// something is missing. None if there is no room even for that.
    pub fn fitting<'a>(
        &mut self,
        face: Face,
        text: &'a str,
        room: u32,
    ) -> Result<Option<Cow<'a, str>>, Error> {
        // A letter takes at least one pixel. So of a long text only its start is looked at, and
        // the glyphs of all of it are not kept.
        let mut start = text;
        if text.len() > room as usize {
            let mut letters = text.grapheme_indices(true);
            start = &text[..letters.nth(room as usize).map_or(text.len(), |(at, _)| at)]
        }
        let line = self.line(face, start)?;
        if start.len() == text.len() && line.width() <= room {
            return Ok(Some(text.into()));
        }
        let dots = self.line(face, "…")?.width();
        let Some(room) = room.checked_sub(dots) else {
            return Ok(None);
        };
        let start = start[..line.prefix(room)].trim_end();
        Ok(Some(format!("{start}…").into()))
    }
    /// As `line`, for a text that is drawn and not only measured.
    pub fn draw(&mut self, face: Face, text: &str) -> Result<Rc<Line>, Error> {
        let line = self.line(face, text)?;
        self.note(face, text);
        Ok(line)
    }
    /// As `draw`, for a line of a paragraph, which was measured when it was wrapped.
    pub fn draw_line(&mut self, flow: &flow::Flow, at: usize) -> Result<Rc<Line>, Error> {
        let text = flow.line(at);
        if flow.look == Look::default() {
            let (line, _) = self.laid_out(Face::Ui, &text)?;
            self.note(Face::Ui, &text);
            return Ok(line);
        }
        self.draw_mixed(flow.look, text, flow.sets(at))
    }
    pub fn draw_mixed(
        &mut self,
        look: Look,
        text: String,
        sets: Vec<(usize, Set)>,
    ) -> Result<Rc<Line>, Error> {
        let key = (look.large, text.into(), sets);
        let (key, line) = match self.mixed.get_key_value(&key) {
            Some((key, line)) => (key.clone(), line.clone()),
            None => match self.mixed_before.remove_entry(&key) {
                Some(kept) => kept,
                None => {
                    let line = self.set_mixed(look, &key.1, &key.2)?;
                    (key, line)
                }
            },
        };
        self.drawn.push(key.1.clone());
        self.mixed.insert(key, line.clone());
        Ok(line)
    }
    fn set_mixed(&self, look: Look, text: &str, sets: &[(usize, Set)]) -> Result<Rc<Line>, Error> {
        let mixed = self.style.mixed(look);
        let line = mixed.and_then(|mut mixed| mixed.layout(text, sets));
        line.map(Rc::new).map_err(|_| Error::Text)
    }
    /// As `look`, for a line of a paragraph.
    pub fn look_line(&mut self, flow: &flow::Flow, at: usize) -> Result<Rc<Line>, Error> {
        let text = flow.line(at);
        if flow.look == Look::default() {
            return self.look(Face::Ui, &text);
        }
        let key = (flow.look.large, text.into(), flow.sets(at));
        if let Some(line) = self.mixed.get(&key) {
            return Ok(line.clone());
        }
        self.measured = self.measured.saturating_add(1);
        self.set_mixed(flow.look, &key.1, &key.2)
    }
    fn note(&mut self, face: Face, text: &str) {
        let (known, _) = self.known(face);
        if let Some((key, _)) = known.lines.get_key_value(text) {
            let key = key.clone();
            self.drawn.push(key)
        }
    }
}
impl Tree {
    /// Take over what `old` knows. An element with the same content keeps its size, and also its
    /// place if that comes out the same. `old` stays usable, in case this tree cannot be laid out.
    /// It only has to measure texts again.
    ///
    /// This comes after `retain_controls`, which brings the scroll positions that are compared
    /// here, and before the first layout. The other way round, old places would stay.
    pub fn adopt(&mut self, old: &mut Tree) {
        self.texts = mem::take(&mut old.texts);
        self.arranged = self.arranged.saturating_add(mem::take(&mut old.arranged));
        self.basis = old.basis;
        let mut changed = Vec::new();
        for (&id, n) in &mut self.nodes {
            match old.nodes.get_mut(&id) {
                Some(prev) if n.same(prev) => {
                    n.state = prev.state;
                    n.preferred = prev.preferred;
                    n.line_height = prev.line_height;
                    n.wraps = prev.wraps;
                    n.rect = prev.rect;
                    n.clip = prev.clip;
                    n.in_view = prev.in_view.clone();
                    n.bar = prev.bar;
                    n.overflow = prev.overflow;
                    n.placed = prev.placed;
                    n.text_place = prev.text_place;
                    if let (Some(t), Some(old)) = (&mut n.table, &prev.table) {
                        t.places = old.places.clone()
                    }
                    // The texts are equal, and the old ones are the copies that are kept.
                    mem::swap(&mut n.label, &mut prev.label);
                    mem::swap(&mut n.text, &mut prev.text);
                    mem::swap(&mut n.spans, &mut prev.spans);
                    mem::swap(&mut n.rows, &mut prev.rows);
                }
                _ => changed.push(id),
            }
        }
        for id in changed {
            if let Some(parent) = self.nodes[&id].parent {
                self.stale(parent)
            }
        }
    }
    pub fn take_work(&mut self) -> Work {
        Work {
            measured: mem::take(&mut self.texts.get_mut().measured),
            arranged: mem::take(&mut self.arranged),
        }
    }
    /// The texts of the last paint in the order of drawing, whole even where they were cut off.
    /// Those of a table that are too long end in `…`, as on the screen.
    /// A password shows as bullets.
    pub fn drawn(&self) -> Vec<String> {
        let texts = self.texts.borrow();
        texts.drawn.iter().map(|text| text.to_string()).collect()
    }
}
