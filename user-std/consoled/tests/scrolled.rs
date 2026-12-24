//! No output ends a console, also while its view shows older lines: what a console does with
//! its terminal between two pictures, in any order, for any output.

use consoled::history::Bounded;
use consoled::screen::{Draw, PADDING, Screen, damage_rects, grid};
use sumi_blit::Format;
use sumi_glyphs::GlyphCache;
use sumi_term::render::Renderer;
use sumi_term::screen::{CellRange, Terminal};

mod any_output;
use any_output::AnyOutput;

const XRGB: Format = Format {
    red_shift: 16,
    green_shift: 8,
    blue_shift: 0,
};

struct Console {
    term: Bounded,
    screen: Screen,
    glyphs: GlyphCache,
    renderer: Renderer,
    pixels: Vec<u32>,
    stride: usize,
    any: AnyOutput,
    log: Vec<String>,
}

impl Console {
    fn new(seed: u64) -> Self {
        let font = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
        let glyphs = GlyphCache::new(font, sumi_style::FONT_MONO_PX, XRGB);
        let mut renderer = Renderer::new(XRGB, glyphs.cell_size());
        renderer.origin = (PADDING, PADDING);
        let mut console = Console {
            term: Bounded::new(Terminal::new(7, 5, 6), usize::MAX),
            screen: Screen::new(5),
            glyphs,
            renderer,
            pixels: Vec::new(),
            stride: 0,
            any: AnyOutput::new(seed),
            log: Vec::new(),
        };
        console.resize(7, 5);
        console
    }

    /// What `Console::attached` of the program does with a new size.
    fn resize(&mut self, cols: usize, rows: usize) {
        let cell = self.glyphs.cell_size();
        let (w, h) = (
            2 * PADDING + cols as u32 * cell.0,
            2 * PADDING + rows as u32 * cell.1,
        );
        assert_eq!(grid(w, h, cell), (cols, rows));
        self.stride = w as usize;
        self.pixels = vec![0; (w * h) as usize];
        let lines = self.any.any(9);
        self.term.resize(cols, rows, lines);
        self.screen.attached(rows);
    }

    fn step(&mut self) {
        let rows = self.term.rows();
        let what = self.any.any(24);
        self.log.push(format!("step {what}"));
        match what {
            // Shift+PgUp and Shift+PgDn, and a few lines.
            0..=3 => {
                let page = rows.saturating_sub(1).max(1) as i32;
                let lines = [page, page, -page, 1, 2, -1][self.any.any(6)];
                self.term.scroll_display(lines)
            }
            4 => self.term.reset_display_offset(),
            5 => {
                let (cols, rows) = (2 + self.any.any(9), 1 + self.any.any(8));
                self.resize(cols, rows)
            }
            6 => {
                let lines = self.any.any(9);
                self.term.set_history(lines)
            }
            7 if self.any.any(3) == 0 => self.term.reset(),
            8 => self.screen.front(),
            9 => {
                if self.screen.blink()
                    && let Some(range) = self.term.cursor_range()
                {
                    self.screen.damage(&[range])
                }
            }
            10 => self.screen.shown(),
            _ => {
                let output = self.any.next(rows);
                self.log.push(format!("{output:?}"));
                self.term.feed(output.as_bytes())
            }
        }
    }

    /// `Console::settle` and `Console::draw` of the program.
    fn settle(&mut self) {
        self.term.take_replies();
        let damage = self.term.damage();
        self.screen.damage(&damage);
        let ranges = match self.screen.take() {
            None => return,
            Some(Draw::Cells(ranges)) => ranges,
            Some(Draw::Whole) => (0..self.term.rows())
                .map(|row| CellRange {
                    row,
                    left: 0,
                    right: self.term.cols() - 1,
                })
                .collect(),
        };
        let cursor_on = self.screen.cursor_on();
        let drawn = self.renderer.draw(
            &mut self.glyphs,
            &self.term,
            &ranges,
            &mut self.pixels,
            self.stride,
            cursor_on,
        );
        if damage_rects(&drawn).is_empty() {
            self.screen.shown()
        }
    }

    /// All that can be read can be read, also what no picture has asked for.
    fn check(&self) {
        let (offset, history) = (self.term.display_offset(), self.term.history());
        for row in 0..self.term.rows() {
            for col in 0..self.term.cols() {
                self.term.cell(row, col);
                self.term.zerowidth(row, col);
            }
        }
        assert!(offset <= history, "{offset} lines back in {history}");
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{:#?}", &self.log[self.log.len().saturating_sub(12)..])
        }
    }
}

#[test]
fn no_output_ends_a_console_scrolled_back() {
    let mut back = 0;
    for seed in 0..60 {
        let mut console = Console::new(seed);
        for _ in 0..400 {
            console.step();
            console.settle();
            console.check();
            back += u32::from(console.term.display_offset() > 0);
        }
    }
    assert!(back > 3000, "scrolled back only {back} times");
}
