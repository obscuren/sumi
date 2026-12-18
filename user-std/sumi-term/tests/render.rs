//! The cell renderer (spec §10.3).

use sumi_blit::{Format, Rect};
use sumi_glyphs::GlyphCache;
use sumi_term::render::Renderer;
use sumi_term::screen::{CellRange, Terminal};
use sumi_term::theme;

const FONT: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const FMT: Format = Format {
    red_shift: 16,
    green_shift: 8,
    blue_shift: 0,
};
const COLS: usize = 20;
const ROWS: usize = 5;

struct Rig {
    term: Terminal,
    glyphs: GlyphCache,
    renderer: Renderer,
    buf: Vec<u32>,
    stride: usize,
    cell: (u32, u32),
}

impl Rig {
    fn new() -> Rig {
        let glyphs = GlyphCache::new(FONT, 14.0, FMT);
        let cell = glyphs.cell_size();
        let stride = COLS * cell.0 as usize;
        let mut rig = Rig {
            term: Terminal::new(COLS, ROWS, 100),
            renderer: Renderer::new(FMT, cell),
            glyphs,
            buf: vec![0xDEAD_BEEF; stride * ROWS * cell.1 as usize],
            stride,
            cell,
        };
        rig.paint(false);
        rig
    }

    /// Draws the terminal's damage; returns the rectangles drawn.
    fn paint(&mut self, cursor_on: bool) -> Vec<Rect> {
        let ranges = self.term.damage();
        self.renderer.draw(
            &mut self.glyphs,
            &self.term,
            &ranges,
            &mut self.buf,
            self.stride,
            cursor_on,
        )
    }

    fn px(&self, x: u32, y: u32) -> u32 {
        self.buf[y as usize * self.stride + x as usize]
    }
}

fn inside(r: &Rect, x: u32, y: u32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

#[test]
fn the_first_paint_covers_the_whole_screen() {
    let r = Rig::new();
    let bg = theme::pixel(sumi_style::TERM_BG, FMT);
    assert!(
        r.buf.iter().all(|&p| p == bg),
        "every pixel is the background"
    );
}

#[test]
fn drawing_one_cell_changes_only_that_cells_rectangle() {
    let mut r = Rig::new();
    let before = r.buf.clone();
    r.term.feed(b"W");
    let rects = r.paint(false);
    assert!(!rects.is_empty());
    // Everything that changed is inside the rectangles; the rectangles are the character's
    // cell and the cursor's two cells at most.
    let mut changed = 0;
    for (i, (&a, &b)) in before.iter().zip(&r.buf).enumerate() {
        if a != b {
            changed += 1;
            let (x, y) = ((i % r.stride) as u32, (i / r.stride) as u32);
            assert!(
                rects.iter().any(|rc| inside(rc, x, y)),
                "({x}, {y}) outside {rects:?}"
            );
        }
    }
    assert!(changed > 10);
    let (cw, ch) = r.cell;
    for rc in &rects {
        assert_eq!((rc.y, rc.h), (0, ch));
        assert!(rc.x + rc.w <= 2 * cw, "within cells 0 and 1: {rc:?}");
    }
}

#[test]
fn only_the_given_ranges_are_drawn() {
    let mut r = Rig::new();
    r.term.feed(b"abcdef");
    r.term.damage();
    let before = r.buf.clone();
    let rects = r.renderer.draw(
        &mut r.glyphs,
        &r.term,
        &[CellRange {
            row: 0,
            left: 2,
            right: 3,
        }],
        &mut r.buf,
        r.stride,
        false,
    );
    assert_eq!(
        rects,
        vec![Rect {
            x: 2 * r.cell.0,
            y: 0,
            w: 2 * r.cell.0,
            h: r.cell.1
        }]
    );
    for (i, (&a, &b)) in before.iter().zip(&r.buf).enumerate() {
        if a != b {
            let (x, y) = ((i % r.stride) as u32, (i / r.stride) as u32);
            assert!(inside(&rects[0], x, y));
        }
    }
    // Out-of-screen ranges are skipped.
    let none = r.renderer.draw(
        &mut r.glyphs,
        &r.term,
        &[
            CellRange {
                row: 99,
                left: 0,
                right: 3,
            },
            CellRange {
                row: 0,
                left: 99,
                right: 120,
            },
        ],
        &mut r.buf,
        r.stride,
        false,
    );
    assert!(none.is_empty());
}

#[test]
fn a_missing_glyph_draws_the_box_over_two_cells() {
    let mut r = Rig::new();
    r.term.feed("\u{1F600}".as_bytes());
    let rects = r.paint(false);
    let (cw, ch) = r.cell;
    assert!(rects.iter().any(|rc| rc.w >= 2 * cw), "{rects:?}");
    let fg = theme::pixel(sumi_style::TERM_FG, FMT);
    let mid = ch / 2;
    assert_eq!(r.px(1, mid), fg, "left edge of the box");
    assert_eq!(r.px(2 * cw - 2, mid), fg, "right edge, in the second cell");
}

#[test]
fn the_cursor_cell_is_inverted_when_on() {
    let mut r = Rig::new();
    let bg = theme::pixel(sumi_style::TERM_BG, FMT);
    let fg = theme::pixel(sumi_style::TERM_FG, FMT);
    // The cursor is at 0,0 on an empty screen: a block of the foreground colour.
    let full = r.term.cursor_range().unwrap();
    r.renderer
        .draw(&mut r.glyphs, &r.term, &[full], &mut r.buf, r.stride, true);
    assert_eq!(r.px(0, 0), fg);
    assert_eq!(r.px(r.cell.0 - 1, r.cell.1 - 1), fg);
    assert_eq!(r.px(r.cell.0, 0), bg, "the next cell is untouched");
    // Blinked off: drawn again as an ordinary cell.
    r.renderer
        .draw(&mut r.glyphs, &r.term, &[full], &mut r.buf, r.stride, false);
    assert_eq!(r.px(0, 0), bg);
}

#[test]
fn a_character_under_the_cursor_is_drawn_inverted() {
    let mut r = Rig::new();
    r.term.feed(b"W\x1b[1D");
    r.paint(true);
    let fg = theme::pixel(sumi_style::TERM_FG, FMT);
    let bg = theme::pixel(sumi_style::TERM_BG, FMT);
    let cell: Vec<u32> = (0..r.cell.1)
        .flat_map(|y| (0..r.cell.0).map(move |x| (x, y)))
        .map(|(x, y)| r.px(x, y))
        .collect();
    assert!(cell.contains(&fg) && cell.contains(&bg));
    assert_eq!(cell[0], fg, "background became the cursor colour");
}

#[test]
fn colours_and_underline_are_drawn() {
    let mut r = Rig::new();
    r.term.feed(b"\x1b[48;2;10;20;30m \x1b[4m \x1b[0m");
    r.paint(false);
    assert_eq!(r.px(0, 0), FMT.pixel(10, 20, 30));
    let ul = r.px(r.cell.0, r.cell.1 - 2);
    assert_ne!(ul, FMT.pixel(10, 20, 30));
}

#[test]
fn a_range_cutting_a_wide_character_is_widened() {
    let mut r = Rig::new();
    r.term.feed("\u{3042}".as_bytes());
    r.term.damage();
    let rects = r.renderer.draw(
        &mut r.glyphs,
        &r.term,
        &[CellRange {
            row: 0,
            left: 1,
            right: 1,
        }],
        &mut r.buf,
        r.stride,
        false,
    );
    assert_eq!(rects[0].x, 0);
    assert_eq!(rects[0].w, 2 * r.cell.0);
}

#[test]
fn the_screen_can_be_offset_by_padding() {
    let mut r = Rig::new();
    r.renderer.origin = (4, 3);
    let rect = r.renderer.rect(CellRange {
        row: 1,
        left: 2,
        right: 3,
    });
    assert_eq!(
        rect,
        Rect {
            x: 4 + 2 * r.cell.0,
            y: 3 + r.cell.1,
            w: 2 * r.cell.0,
            h: r.cell.1
        }
    );
}

#[test]
fn damage_after_printing_one_character_is_that_cell_and_the_cursors() {
    let mut r = Rig::new();
    r.term.feed(b"x");
    let d = r.term.damage();
    // The character's cell and the cursor's new one: row 0, columns 0 and 1.
    assert_eq!(
        d,
        vec![CellRange {
            row: 0,
            left: 0,
            right: 1
        }]
    );
    r.term.feed(b"y");
    assert_eq!(
        r.term.damage(),
        vec![CellRange {
            row: 0,
            left: 1,
            right: 2
        }]
    );
    assert!(
        r.term
            .damage()
            .iter()
            .all(|c| c.row == 0 && c.left == 2 && c.right == 2)
    );
}

// A console asks for damage after every packet, including each `Shown`.
// An unchanged terminal must report none, or the console and `dispd`
// trade `Damage` and `Shown` forever.
#[test]
fn damage_with_nothing_changed_is_empty() {
    let mut r = Rig::new();
    r.term.feed(b"x");
    assert!(!r.term.damage().is_empty());
    assert_eq!(r.term.damage(), vec![]);
    assert_eq!(r.term.damage(), vec![]);
}

#[test]
fn damage_still_names_a_change_at_the_unmoved_cursor() {
    let mut r = Rig::new();
    let last = r.term.cols() - 1;
    let cursor = vec![CellRange {
        row: 0,
        left: last,
        right: last,
    }];
    r.term.feed(b"\x1b[999G");
    let _ = r.term.damage();
    // Printing in the last column leaves the cursor where it was.
    r.term.feed(b"a");
    assert_eq!(r.term.damage(), cursor);
    assert_eq!(r.term.damage(), vec![]);
    // Hiding the cursor changes how its cell is drawn.
    r.term.feed(b"\x1b[?25l");
    assert_eq!(r.term.damage(), cursor);
    assert_eq!(r.term.damage(), vec![]);
}

#[test]
fn damage_names_a_reshaped_cursor_once() {
    let mut r = Rig::new();
    r.term.feed(b"\x1b[3;5H");
    let _ = r.term.damage();
    assert_eq!(r.term.damage(), vec![]);
    // A steady underline in place of the block, the cursor unmoved.
    r.term.feed(b"\x1b[4 q");
    assert_eq!(
        r.term.damage(),
        vec![CellRange {
            row: 2,
            left: 4,
            right: 4
        }]
    );
    assert_eq!(r.term.damage(), vec![]);
}

#[test]
fn damage_with_nothing_changed_is_empty_while_scrolled_back() {
    let mut r = Rig::new();
    r.term.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
    r.term.feed(b"\x1b[2;1H");
    let _ = r.term.damage();
    r.term.scroll_display(1);
    assert_eq!(r.term.display_offset(), 1);
    // The view moved: every row.
    assert_eq!(r.term.damage().len(), ROWS);
    // alacritty names only the cursor, now shown one row lower, so
    // nothing is reported.
    assert_eq!(r.term.damage(), vec![]);
}
