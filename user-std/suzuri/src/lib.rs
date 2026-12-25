//! Suzuri. One bounded terminal grid per window, with the console's
//! line discipline, cell renderer and job ownership rules.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::RangeInclusive,
};

use consoled::{
    history::Bounded,
    screen::{self, PADDING, RowCells},
};
use sumi_blit::Format;
use sumi_exchange::semantics::SUBJECT;
use sumi_glyphs::GlyphCache;
use sumi_proto::{
    term::Size,
    window::{MAX_HEIGHT, MAX_WIDTH},
};
use sumi_style::{FONT_MONO_PX, TERM_BG};
use sumi_term::{
    render::Renderer,
    screen::{CellRange, Flags, InView, Terminal},
};

/// Keep the application prefix even when a foreground job supplies OSC 2.
pub fn caption(label: &str) -> String {
    use sumi_proto::window::{MAX_TITLE_BYTES, title_char};
    let mut title = String::from("Suzuri");
    if !label.trim().is_empty() {
        title.push_str(" — ");
        for c in label.trim().chars() {
            let c = if title_char(c) { c } else { '�' };
            if title.len() + c.len_utf8() + '…'.len_utf8() > MAX_TITLE_BYTES {
                title.push('…');
                break;
            }
            title.push(c);
        }
    }
    title
}

pub mod describe;
pub mod drag;
mod input;
pub mod outbox;
pub mod pixels;
pub mod requests;
pub mod strip;
pub use input::Shortcut;

const FONT: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const XRGB: Format = Format {
    red_shift: 16,
    green_shift: 8,
    blue_shift: 0,
};
const HISTORY: usize = 2 << 20;
const MAX_COPY: usize = 32 << 10;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSize;

pub struct Pane {
    dims: (u32, u32),
    cell: (u32, u32),
    rows: RowCells,
    glyphs: GlyphCache,
    draw: Renderer,
    /// The text that was selected, or inside it `None` if that is too long to copy.
    /// `Terminal` knows where it is by now. If another text is there, nothing is selected.
    selection: Option<Option<String>>,
    /// The age of the terminal when that was last compared.
    compared: Option<u64>,
    /// [`MAX_COPY`]. A test takes less, so that a small text is too long.
    max_copy: usize,
    dragging: bool,
    preview: bool,
    dirty: bool,
    cursor: bool,
    /// The rows of the last picture. Output comes at any time, and the mouse is on what
    /// the person sees.
    seen: Vec<u64>,
    /// Where the last picture shows the selection.
    shown: Option<(usize, usize)>,
    /// The same, or where the mouse has put it since. A drag goes on from there, as many
    /// movements can come before the next picture.
    place: Option<(usize, usize)>,
    /// On the strip in the next picture.
    says: Option<strip::Says>,
}
/// The letters of a row, in short. Marks are left out, as the renderer never draws them.
fn letters(t: &Terminal, row: usize) -> u64 {
    let mut hash = DefaultHasher::new();
    for col in 0..t.cols() {
        let v = t.cell(row, col);
        (v.c, v.flags.contains(Flags::HIDDEN)).hash(&mut hash);
    }
    hash.finish()
}
fn check((w, h): (u32, u32), cell: (u32, u32)) -> Result<(), InvalidSize> {
    if w > MAX_WIDTH || h > MAX_HEIGHT || w < 2 * PADDING + 2 * cell.0 || h < 2 * PADDING + cell.1 {
        Err(InvalidSize)
    } else {
        Ok(())
    }
}
impl Pane {
    pub fn dimensions(&self) -> (u32, u32) {
        self.dims
    }
    pub fn cell_size(&self) -> (u32, u32) {
        self.cell
    }
    pub fn new(w: u32, h: u32) -> Result<(Self, Bounded), InvalidSize> {
        let glyphs = GlyphCache::new(FONT, FONT_MONO_PX, XRGB);
        let cell = glyphs.cell_size();
        check((w, h), cell)?;
        let mut draw = Renderer::new(XRGB, cell);
        draw.origin = (PADDING, PADDING);
        let (c, r) = screen::grid(w, h, cell);
        let rows = RowCells::new(c);
        let mut term = Bounded::new(Terminal::new(c, r, rows.history(r, HISTORY)), HISTORY);
        term.set_cell_size(cell);
        Ok((
            Self {
                dims: (w, h),
                cell,
                rows,
                glyphs,
                draw,
                selection: None,
                compared: None,
                max_copy: MAX_COPY,
                dragging: false,
                preview: false,
                dirty: true,
                cursor: true,
                says: None,
                seen: Vec::new(),
                shown: None,
                place: None,
            },
            term,
        ))
    }
    pub fn size(&self, t: &Terminal) -> Size {
        Size {
            cols: t.cols() as u16,
            rows: t.rows() as u16,
            width: t.cols() as u32 * self.cell.0,
            height: t.rows() as u32 * self.cell.1,
        }
    }
    /// Report a size change exactly when the tty geometry changes.
    pub fn resize(&mut self, t: &mut Bounded, w: u32, h: u32) -> Result<Option<Size>, InvalidSize> {
        check((w, h), self.cell)?;
        if self.dims == (w, h) {
            return Ok(None);
        }
        self.dims = (w, h);
        self.dirty = true;
        let (c, r) = screen::grid(w, h, self.cell);
        if (c, r) == (t.cols(), t.rows()) {
            return Ok(None);
        }
        // The selection moves with its lines, and `look` sees whether all of them are still there.
        // With other columns all lines are laid anew, and the terminal drops it.
        self.dragging = false;
        self.rows.resized(c);
        t.resize(c, r, self.rows.history(r, HISTORY));
        Ok(Some(self.size(t)))
    }
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    pub fn cursor(&mut self, on: bool) {
        if on != self.cursor {
            self.cursor = on;
            self.invalidate()
        }
    }
    pub fn clear(&mut self) {
        self.dragging = false;
        self.dirty |= self.selection.take().is_some();
    }
    /// The keys go to another window, or come here. What is selected stays, as the person may ask
    /// the assistant about it, and that is another window. A click selects its own cell too, but
    /// nobody means that by it.
    pub fn focus(&mut self, t: &Terminal) {
        self.dragging = false;
        if !t.selects_more() {
            self.clear()
        }
    }
    pub fn scroll(&mut self, t: &mut Bounded, lines: i32) {
        t.scroll_display(lines.clamp(-10000, 10000));
        self.invalidate()
    }
    fn cell_at(&self, t: &Terminal, (x, y): (i32, i32)) -> (usize, usize) {
        let cell = |v: i32, side: u32, max: usize| {
            ((v.max(0) as u32).saturating_sub(PADDING) / side).min(max as u32 - 1) as usize
        };
        let row = cell(y, self.cell.1, t.rows());
        let mut col = cell(x, self.cell.0, t.cols());
        if col > 0 && t.cell(row, col).flags.contains(Flags::WIDE_CHAR_SPACER) {
            col -= 1
        }
        (row, col)
    }
    fn see(&mut self, t: &Terminal) {
        self.seen = (0..t.rows()).map(|row| letters(t, row)).collect();
        self.shown = self.range(t);
        self.place = self.shown
    }
    /// Whether the last picture shows these rows as they are now.
    fn as_seen(&self, t: &Terminal, mut rows: RangeInclusive<usize>) -> bool {
        rows.all(|row| self.seen.get(row) == Some(&letters(t, row)))
    }
    pub fn start(&mut self, t: &mut Bounded, p: (i32, i32)) {
        self.clear();
        let (row, col) = self.cell_at(t, p);
        if self.as_seen(t, row..=row) {
            t.select(row, col);
            self.selection = Some(t.selected_text(self.max_copy));
            self.place = t.selection();
            self.dragging = true;
            self.invalidate();
        }
    }
    pub fn extend(&mut self, t: &mut Bounded, p: (i32, i32), end: bool) {
        self.look(t);
        if !self.dragging {
            return;
        }
        let (row, col) = self.cell_at(t, p);
        let before = t.selection();
        let (first, last) = before.unwrap_or((0, t.rows() * t.cols() - 1));
        // If not, the next movement counts, and a release leaves it as it is. Rows out of
        // view are taken as they are. Nobody has seen all that a wheel passes.
        if before == self.place
            && self.as_seen(t, row.min(first / t.cols())..=row.max(last / t.cols()))
        {
            t.select_to(row, col);
            self.selection = Some(t.selected_text(self.max_copy));
            self.place = t.selection();
            self.dirty |= self.place != before;
        }
        self.dragging = !end;
    }
    pub fn preview(&mut self, active: bool) {
        self.dirty |= active != self.preview;
        self.preview = active;
    }
    pub fn in_selection(&self, t: &Terminal, p: (i32, i32)) -> bool {
        let (x, y) = p;
        let pad = PADDING as i32;
        if x < pad
            || y < pad
            || (x - pad) as usize >= t.cols() * self.cell.0 as usize
            || (y - pad) as usize >= t.rows() * self.cell.1 as usize
        {
            return false;
        }
        let (row, col) = self.cell_at(t, p);
        let range = self.range(t);
        range.is_some_and(|(a, b)| a < b && (a..=b).contains(&(row * t.cols() + col)))
            && range == self.shown
            && self.as_seen(t, row..=row)
    }
    /// The selected cells that are in view.
    fn range(&self, t: &Terminal) -> Option<(usize, usize)> {
        self.selection.as_ref().and_then(|_| t.selection())
    }
    /// The text to copy: only what was selected, and only while it is still there.
    /// Decline an oversized offer atomically.
    pub fn selected(&self, t: &Terminal) -> Option<String> {
        let text = self.selection.clone()?;
        text.filter(|text| t.selected_text(self.max_copy).as_ref() == Some(text))
    }
    /// What the screen shows as selected, for whoever asks what is in the window. It is only what
    /// was selected and is still there, and only the rows of it that are in view.
    /// `hasher` gets all of the selected text, so that a change is noticed out of view as well.
    pub fn marked(&mut self, t: &mut Bounded, hasher: &mut impl Hasher) -> Option<InView> {
        self.look(t);
        self.selection.as_ref()?;
        t.selected_in_view(SUBJECT, hasher)
    }
    /// Takes notice of output. It ends the selection if another text is there now. Of a
    /// text that is too long nobody knows, so any output ends that, and so does scrolling.
    fn look(&mut self, t: &mut Bounded) {
        let changed = !t.changes().is_empty();
        self.dirty |= changed;
        // Only the age tells of output that is not to be drawn yet.
        let age = Some(t.age());
        let output = self.compared != age;
        self.compared = age;
        let ended = match &self.selection {
            None => false,
            Some(None) => output || changed,
            // This reads all of the selected text, and the loop comes here at each turn.
            text => output && *text != Some(t.selected_text(self.max_copy)),
        };
        if ended {
            self.clear()
        }
    }
    /// Keep damage until a successful commit. Leases rotate and an acquired
    /// buffer can contain an unrelated older frame, so rebuild it completely.
    pub fn needs_frame(&mut self, t: &mut Bounded) -> bool {
        self.look(t);
        self.dirty
    }
    pub fn committed(&mut self) {
        self.dirty = false
    }
    pub fn paint(&mut self, t: &Terminal, dst: &mut [u32]) -> Result<(), InvalidSize> {
        let (w, h) = self.dims;
        if dst.len() != w as usize * h as usize
            || screen::grid(w, h, self.cell) != (t.cols(), t.rows())
        {
            return Err(InvalidSize);
        }
        self.see(t);
        dst.fill(XRGB.pixel(TERM_BG.0, TERM_BG.1, TERM_BG.2));
        let ranges: Vec<_> = (0..t.rows())
            .map(|row| CellRange {
                row,
                left: 0,
                right: t.cols() - 1,
            })
            .collect();
        self.draw
            .draw(&mut self.glyphs, t, &ranges, dst, w as usize, self.cursor);
        if let Some((first, last)) = self.range(t) {
            for i in first..=last {
                let x = PADDING + (i % t.cols()) as u32 * self.cell.0;
                let y = PADDING + (i / t.cols()) as u32 * self.cell.1;
                for row in y..y + self.cell.1 {
                    let start = (row * w + x) as usize;
                    for px in &mut dst[start..start + self.cell.0 as usize] {
                        *px ^= 0x00ff_ffff
                    }
                }
            }
        }
        if self.preview {
            let accent = XRGB.pixel(184, 67, 46);
            for (y, row) in dst.chunks_exact_mut(w as usize).enumerate() {
                if y < 3 || y + 3 >= h as usize {
                    row.fill(accent)
                } else {
                    row[..3].fill(accent);
                    row[w as usize - 3..].fill(accent);
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;
