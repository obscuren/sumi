//! Suzuri. One bounded terminal grid per window, with the console's
//! line discipline, cell renderer and job ownership rules.
use consoled::{
    history::Bounded,
    screen::{self, PADDING, RowCells},
};
use sumi_blit::Format;
use sumi_glyphs::GlyphCache;
use sumi_proto::{
    term::Size,
    window::{MAX_HEIGHT, MAX_WIDTH},
};
use sumi_style::{FONT_MONO_PX, TERM_BG};
use sumi_term::{
    render::Renderer,
    screen::{CellRange, Flags, Terminal},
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

pub mod drag;
mod input;
pub mod outbox;
pub mod pixels;
pub mod requests;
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
    selection: Option<(usize, usize)>,
    dragging: bool,
    preview: bool,
    dirty: bool,
    cursor: bool,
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
                dragging: false,
                preview: false,
                dirty: true,
                cursor: true,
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
        self.clear();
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
    pub fn scroll(&mut self, t: &mut Bounded, lines: i32) {
        self.clear();
        t.scroll_display(lines.clamp(-10000, 10000));
        self.invalidate()
    }
    fn index(&self, t: &Terminal, (x, y): (i32, i32)) -> usize {
        let cell = |v: i32, side: u32, max: usize| {
            ((v.max(0) as u32).saturating_sub(PADDING) / side).min(max as u32 - 1) as usize
        };
        let row = cell(y, self.cell.1, t.rows());
        let mut col = cell(x, self.cell.0, t.cols());
        if col > 0 && t.cell(row, col).flags.contains(Flags::WIDE_CHAR_SPACER) {
            col -= 1
        }
        row * t.cols() + col
    }
    pub fn start(&mut self, t: &Terminal, p: (i32, i32)) {
        let at = self.index(t, p);
        self.selection = Some((at, at));
        self.dragging = true;
        self.invalidate();
    }
    pub fn extend(&mut self, t: &Terminal, p: (i32, i32), end: bool) {
        if !self.dragging {
            return;
        }
        let at = self.index(t, p);
        if let Some((_, last)) = &mut self.selection {
            self.dirty |= *last != at;
            *last = at;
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
        self.range(t)
            .is_some_and(|(a, b)| a < b && (a..=b).contains(&self.index(t, p)))
    }
    fn range(&self, t: &Terminal) -> Option<(usize, usize)> {
        let (a, b) = self.selection?;
        let first = a.min(b);
        let mut last = a.max(b);
        if last >= t.cols() * t.rows() {
            return None;
        }
        if last % t.cols() + 1 < t.cols()
            && t.cell(last / t.cols(), last % t.cols())
                .flags
                .contains(Flags::WIDE_CHAR)
        {
            last += 1
        }
        Some((first, last))
    }
    /// Copy logical lines. Hidden cells, including their combining marks,
    /// never enter the clipboard. Decline an oversized offer atomically.
    pub fn selected(&self, t: &Terminal) -> Option<String> {
        let (first, last) = self.range(t)?;
        let mut s = String::new();
        for i in first..=last {
            let (row, col) = (i / t.cols(), i % t.cols());
            let v = t.cell(row, col);
            if v.flags.contains(Flags::HIDDEN) {
                s.push(' ')
            } else if !v
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                s.push(v.c);
                for c in t.zerowidth(row, col) {
                    s.push(c);
                    if s.len() > MAX_COPY {
                        return None;
                    }
                }
            }
            if i < last && col + 1 == t.cols() && !v.flags.contains(Flags::WRAPLINE) {
                s.truncate(s.trim_end_matches(' ').len());
                s.push('\n')
            }
            if s.len() > MAX_COPY {
                return None;
            }
        }
        Some(s)
    }
    /// Keep damage until a successful commit. Leases rotate and an acquired
    /// buffer can contain an unrelated older frame, so rebuild it completely.
    pub fn needs_frame(&mut self, t: &mut Bounded) -> bool {
        if !t.changes().is_empty() {
            self.clear();
            self.invalidate()
        }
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
