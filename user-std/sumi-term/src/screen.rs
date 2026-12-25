//! The terminal's screen: [`Terminal`] wraps `alacritty_terminal`'s `Term` and the `vte`
//! parser behind the small API `consoled` and the renderer use: bytes in ([`Terminal::feed`]),
//! damage out ([`Terminal::damage`]), cells, the cursor and the modes programs have set, and
//! the replies a terminal makes to programs' queries ([`Terminal::take_replies`], ruling H17).
//!
//! **One thread (ruling H25).** `Term` and the parser stay on the thread that made the
//! `Terminal`; it is not `Send`. Parsing long input and rendering can need more than a `std`
//! program's 64 KiB main-thread stack: run them on a thread with an explicit `stack_size`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::color::COUNT as COLOR_COUNT;
use alacritty_terminal::term::{Config, Osc52, Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{Color, Processor, Rgb as TermRgb, Timeout};
use sumi_style::Rgb;

use crate::theme;

mod select;

pub use alacritty_terminal::term::cell::Flags;
pub use alacritty_terminal::vte::ansi::CursorShape;
pub use select::InView;

/// The most queued events that need an answer; a program that asks and never reads loses the
/// newest questions (and its terminal stays bounded).
const MAX_PENDING: usize = 256;
/// Smallest grid: wide characters need two columns.
const MIN_COLS: usize = 2;
const MIN_ROWS: usize = 1;

/// Changed cells of one row: columns `left..=right`, row 0 the top of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRange {
    pub row: usize,
    pub left: usize,
    pub right: usize,
}

/// One cell, with colours resolved: inverse applied, dim and bold-as-bright, hidden text
/// shown as its background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellView {
    pub c: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub flags: Flags,
}

/// How much of the mouse a program asked to hear about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseReport {
    None,
    /// DEC mode 1000: presses and releases.
    Click,
    /// DEC mode 1002: and motion while a button is down.
    Drag,
    /// DEC mode 1003: and all motion.
    Motion,
}

/// The modes programs set that the console has to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermModes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub alt_screen: bool,
    pub mouse: MouseReport,
    /// DEC mode 1006: mouse reports in the SGR form.
    pub sgr_mouse: bool,
    /// DEC mode 1007: wheel as arrow keys on the alternate screen.
    pub alternate_scroll: bool,
    pub bracketed_paste: bool,
    /// DEC mode 2026: a synchronised update is in progress (output is held back).
    pub sync_update: bool,
}

/// The grid's size, for alacritty.
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Preserve only the latest title separately from the bounded reply queue.
/// OSC title updates cannot displace terminal queries.
#[derive(Clone)]
struct Listener(Rc<RefCell<Vec<Event>>>, Rc<RefCell<Option<String>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(title) => {
                self.1.replace(Some(title));
                return;
            }
            Event::ResetTitle => {
                self.1.replace(Some(String::new()));
                return;
            }
            _ => (),
        }
        if matches!(
            event,
            Event::PtyWrite(_) | Event::ColorRequest(..) | Event::TextAreaSizeRequest(_)
        ) {
            let mut queue = self.0.borrow_mut();
            if queue.len() < MAX_PENDING {
                queue.push(event);
            }
        }
    }
}

/// The synchronised-update timer (DEC mode 2026). vte's own is behind its `std` feature,
/// which also makes its OSC buffer unbounded: Sumi builds vte without `std` (SUMI.md,
/// patch 11), so an OSC string is held to vte's fixed buffer (1024 bytes, the rest dropped).
#[derive(Default)]
struct SyncTimer(Option<Instant>);

impl Timeout for SyncTimer {
    fn set_timeout(&mut self, duration: Duration) {
        self.0 = Some(Instant::now() + duration);
    }
    fn clear_timeout(&mut self) {
        self.0 = None;
    }
    fn pending_timeout(&self) -> bool {
        self.0.is_some()
    }
}

/// A terminal screen with its parser. Not `Send` (ruling H25).
pub struct Terminal {
    term: Term<Listener>,
    processor: Processor<SyncTimer>,
    pending: Rc<RefCell<Vec<Event>>>,
    title: Rc<RefCell<Option<String>>>,
    cell_px: (u16, u16),
    /// How the cursor's cell looked at the last [`Terminal::damage`]: see [`CursorLook`].
    last_cursor: Option<CursorLook>,
}

/// What decides how the cursor's cell is drawn: the cursor as [`Terminal::cursor`] gives it,
/// the cursor's place in the grid, and the cell there.
type CursorLook = (
    Option<(usize, usize, CursorShape)>,
    Point,
    alacritty_terminal::term::cell::Cell,
);

/// The emulator's settings, keeping `scrollback` lines of history.
fn config(scrollback: usize) -> Config {
    Config {
        scrolling_history: scrollback,
        // No clipboard until phase 9's service.
        osc52: Osc52::Disabled,
        ..Config::default()
    }
}

impl Terminal {
    /// OSC titles are untrusted display text. A reset supplies an empty string.
    pub fn take_title(&self) -> Option<String> {
        self.title.take()
    }

    /// A `cols` × `rows` screen (at least 2 × 1) keeping `scrollback` lines of history.
    pub fn new(cols: usize, rows: usize, scrollback: usize) -> Terminal {
        let title = Rc::new(RefCell::new(None));
        let pending = Rc::new(RefCell::new(Vec::new()));
        let config = config(scrollback);
        let size = Size {
            cols: cols.max(MIN_COLS),
            rows: rows.max(MIN_ROWS),
        };
        Terminal {
            term: Term::new(config, &size, Listener(pending.clone(), title.clone())),
            processor: Processor::new(),
            pending,
            title,
            cell_px: (0, 0),
            last_cursor: None,
        }
    }

    /// Keeps at most `lines` lines of history from now on: lines beyond go at once (the view
    /// stays within what is left). Call it before a `resize` that makes lines wider, so the
    /// history never holds more lines of the new width than `lines`.
    pub fn set_history(&mut self, lines: usize) {
        self.term.set_options(config(lines));
    }

    /// The lines of history the terminal holds now.
    pub fn history(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Tells the terminal how big a cell is in pixels, for the size queries programs make
    /// (`ESC [ 14 t`).
    pub fn set_cell_size(&mut self, cell: (u32, u32)) {
        self.cell_px = (
            cell.0.min(u32::from(u16::MAX)) as u16,
            cell.1.min(u32::from(u16::MAX)) as u16,
        );
    }

    pub fn cols(&self) -> usize {
        self.term.columns()
    }

    pub fn rows(&self) -> usize {
        self.term.screen_lines()
    }

    /// Parses what a program printed. Control sequences split between calls are fine.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
    }

    /// Changes the size (reflowing the text; at least 2 × 1).
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.term.resize(Size {
            cols: cols.max(MIN_COLS),
            rows: rows.max(MIN_ROWS),
        });
    }

    /// The end of the synchronised update in progress (DEC mode 2026), if any: after it the
    /// held-back output is shown whether or not the program ended the update.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.processor.sync_timeout().0
    }

    /// The bytes a synchronised update in progress holds back unparsed (0 when none is).
    pub fn sync_bytes(&self) -> usize {
        self.processor.sync_bytes_count()
    }

    /// Ends a synchronised update now (its time ran out, or it holds back too much): what it
    /// held back is parsed and shown, and what follows is parsed as it comes.
    pub fn stop_sync(&mut self) {
        self.processor.stop_sync(&mut self.term);
    }

    fn syncing(&self) -> bool {
        self.sync_deadline().is_some()
    }

    /// The cells changed since the last call: whole rows after a scroll, a mode switch or a
    /// colour change; nothing while a synchronised update holds output back (and the update's
    /// time has not run out). The cursor's old and new cells count as changed when it moved,
    /// and its cell when that cell, or how the cursor is drawn there, changed.
    pub fn damage(&mut self) -> Vec<CellRange> {
        if let Some(deadline) = self.sync_deadline() {
            if Instant::now() < deadline {
                return Vec::new();
            }
            self.stop_sync();
        }
        let (cols, rows) = (self.cols(), self.rows());
        let mut ranges: Vec<CellRange> = Vec::new();
        let full = match self.term.damage() {
            TermDamage::Full => true,
            TermDamage::Partial(lines) => {
                ranges.extend(lines.filter(|b| b.line < rows).map(|b| CellRange {
                    row: b.line,
                    left: b.left.min(cols - 1),
                    right: b.right.min(cols - 1),
                }));
                false
            }
        };
        self.term.reset_damage();
        // `alacritty_terminal` always names the cursor's cell. Nothing changed when that cell
        // is all it names and it looks as it did: a caller drawing after every `damage` would
        // otherwise draw that cell forever.
        let look = self.cursor_look();
        let unchanged =
            !full && ranges == [self.cursor_cell()] && self.last_cursor.as_ref() == Some(&look);
        self.last_cursor = Some(look);
        if unchanged {
            ranges.clear();
        }
        if full {
            ranges = (0..rows)
                .map(|row| CellRange {
                    row,
                    left: 0,
                    right: cols - 1,
                })
                .collect();
        }
        ranges
    }

    /// See [`CursorLook`].
    fn cursor_look(&self) -> CursorLook {
        let grid = self.term.grid();
        let point = grid.cursor.point;
        (self.cursor(), point, grid[point].clone())
    }

    /// The cell `alacritty_terminal` names for the cursor, as [`Terminal::damage`] reports it.
    fn cursor_cell(&self) -> CellRange {
        let grid = self.term.grid();
        let point = grid.cursor.point;
        let col = point.column.0.min(self.cols() - 1);
        CellRange {
            row: point.line.0 as usize + grid.display_offset(),
            left: col,
            right: col,
        }
    }

    /// The cell at `row`, `col` of what is on the screen (scrolled back by the display
    /// offset); a blank cell outside it.
    pub fn cell(&self, row: usize, col: usize) -> CellView {
        let blank = || CellView {
            c: ' ',
            fg: sumi_style::TERM_FG,
            bg: sumi_style::TERM_BG,
            flags: Flags::empty(),
        };
        if row >= self.rows() || col >= self.cols() {
            return blank();
        }
        let line = Line(row as i32 - self.term.grid().display_offset() as i32);
        self.as_drawn(&self.term.grid()[Point::new(line, Column(col))])
    }

    /// A cell with the colours in which it is drawn.
    fn as_drawn(&self, cell: &alacritty_terminal::term::cell::Cell) -> CellView {
        let mut fg = cell.fg;
        // Bold text in one of the eight normal colours is drawn in its bright one, as xterm.
        if cell.flags.contains(Flags::BOLD) {
            if let Color::Named(n) = fg {
                fg = Color::Named(n.to_bright());
            } else if let Color::Indexed(i @ 0..=7) = fg {
                fg = Color::Indexed(i + 8);
            }
        }
        let (mut fg, mut bg) = (self.color(fg), self.color(cell.bg));
        if cell.flags.contains(Flags::DIM) {
            fg = theme::dim(fg);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        CellView {
            c: cell.c,
            fg,
            bg,
            flags: cell.flags,
        }
    }

    /// The combining characters stored with the cell at `row`, `col`.
    pub fn zerowidth(&self, row: usize, col: usize) -> Vec<char> {
        if row >= self.rows() || col >= self.cols() {
            return Vec::new();
        }
        let line = Line(row as i32 - self.term.grid().display_offset() as i32);
        self.term.grid()[Point::new(line, Column(col))]
            .zerowidth()
            .map(<[char]>::to_vec)
            .unwrap_or_default()
    }

    /// A colour, with the program's own changes (OSC 4, 10, 11) over the theme's.
    fn color(&self, color: Color) -> Rgb {
        match color {
            Color::Spec(TermRgb { r, g, b }) => Rgb(r, g, b),
            Color::Indexed(i) => self.table(usize::from(i)),
            Color::Named(n) => self.table(n as usize),
        }
    }

    fn table(&self, index: usize) -> Rgb {
        if index < COLOR_COUNT
            && let Some(TermRgb { r, g, b }) = self.term.colors()[index]
        {
            return Rgb(r, g, b);
        }
        theme::indexed(index).unwrap_or(sumi_style::TERM_FG)
    }

    /// The cursor: row, column and shape, or `None` while it is hidden or scrolled out of
    /// view. A wide character's cursor is on its first cell.
    pub fn cursor(&self) -> Option<(usize, usize, CursorShape)> {
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let shape = self.term.cursor_style().shape;
        if shape == CursorShape::Hidden {
            return None;
        }
        let grid = self.term.grid();
        let mut point = grid.cursor.point;
        if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) && point.column.0 > 0 {
            point.column -= 1;
        }
        let row = point.line.0 + grid.display_offset() as i32;
        (row >= 0 && (row as usize) < self.rows()).then_some((row as usize, point.column.0, shape))
    }

    /// The cell range of the cursor: add it to the damage when the cursor blinks.
    pub fn cursor_range(&self) -> Option<CellRange> {
        let (row, col, _) = self.cursor()?;
        let wide = self.cell(row, col).flags.contains(Flags::WIDE_CHAR);
        Some(CellRange {
            row,
            left: col,
            right: (col + usize::from(wide)).min(self.cols() - 1),
        })
    }

    /// The modes programs have set.
    pub fn modes(&self) -> TermModes {
        let m = *self.term.mode();
        let mouse = if m.contains(TermMode::MOUSE_MOTION) {
            MouseReport::Motion
        } else if m.contains(TermMode::MOUSE_DRAG) {
            MouseReport::Drag
        } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseReport::Click
        } else {
            MouseReport::None
        };
        TermModes {
            app_cursor: m.contains(TermMode::APP_CURSOR),
            app_keypad: m.contains(TermMode::APP_KEYPAD),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            mouse,
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            sync_update: self.syncing(),
        }
    }

    /// How far the view is scrolled back, in lines (0 at the bottom).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Scrolls the view `lines` up into the history (negative: down).
    pub fn scroll_display(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    /// Scrolls the view back to the bottom (a key was typed, or output arrived).
    pub fn reset_display_offset(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Restores the terminal when a job ends (spec §12.5): the alternate screen left, the
    /// cursor shown, mouse, bracketed paste, application keys, colours and a synchronised
    /// update off, the scroll region the whole screen again (the cursor saved around it, as
    /// DECSTBM homes it), the palette and the text, background and cursor colours the
    /// theme's (OSC 104, 110, 111, 112), the view at the bottom. The text stays.
    pub fn reset(&mut self) {
        if self.syncing() {
            self.stop_sync();
        }
        let mut seq = String::new();
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            seq.push_str("\x1b[?1049l");
        }
        seq.push_str(
            "\x1b[?25h\x1b[?1l\x1b>\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\
             \x1b[?1007l\x1b[?2004l\x1b[?1004l\x1b[?7h\x1b[?6l\x1b[4l\x1b[0m\x1b(B\x0f\x1b[0 q\
             \x1b7\x1b[r\x1b8\x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07",
        );
        self.feed(seq.as_bytes());
        self.reset_display_offset();
    }

    /// The bytes the terminal answers its program with (cursor position, device attributes,
    /// colour and size queries), in order; empty if nothing was asked. `consoled` writes them
    /// to the foreground job like key input.
    pub fn take_replies(&mut self) -> Vec<u8> {
        let events = std::mem::take(&mut *self.pending.borrow_mut());
        let mut out = Vec::new();
        for event in events {
            match event {
                Event::PtyWrite(text) => out.extend_from_slice(text.as_bytes()),
                Event::ColorRequest(index, format) => {
                    let Rgb(r, g, b) = self.table(index);
                    out.extend_from_slice(format(TermRgb { r, g, b }).as_bytes());
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize {
                        num_lines: self.rows().min(usize::from(u16::MAX)) as u16,
                        num_cols: self.cols().min(usize::from(u16::MAX)) as u16,
                        cell_width: self.cell_px.0,
                        cell_height: self.cell_px.1,
                    };
                    out.extend_from_slice(format(size).as_bytes());
                }
                _ => {}
            }
        }
        out
    }
}
