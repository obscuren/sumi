use crate::{
    editor::syntax::{self, Kind},
    workspace::Workspace,
};
use kami::{Canvas, Color, Environment, Rect};
use sumi_gfx::text::{self, Face, Text};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub struct Surface {
    font: Text,
    cell: u32,
    height: u32,
    gutter: u32,
    top: usize,
    left: usize,
}

fn reveal(first: usize, at: usize, room: u32) -> usize {
    first
        .min(at)
        .max((at + 1).saturating_sub(room.max(1) as usize))
}

impl Surface {
    pub fn hit(&self, x: i32, y: i32) -> (usize, usize) {
        let col = (x.max(0) as u32).saturating_sub(self.gutter);
        (
            self.top + (y.max(0) as u32 / self.height.max(1)) as usize,
            self.left + ((col + self.cell / 2) / self.cell.max(1)) as usize,
        )
    }
    pub fn paint(
        &mut self,
        id: crate::editor::ViewId,
        w: &mut Workspace,
        env: &Environment,
        r: Rect,
        c: &mut Canvas<'_>,
    ) {
        let t = env.theme;
        let size = t.mono_size;
        let scale = c.scale() as u32;
        let Ok(metric) = text::layout("M", Face::Mono, size, c.scale()) else {
            return;
        };
        self.height = metric.height().div_ceil(scale) + 3;
        self.cell = metric.width().div_ceil(scale).max(1);
        self.gutter = if w.numbers {
            self.cell * (w.buffer().line_count().ilog10().max(1) + 3)
        } else {
            6
        };
        let (row, col) = w.buffer().position(id);
        let view = w.buffer().view(id);
        let rows = (r.h / self.height).max(1);
        let cols = (r.w.saturating_sub(self.gutter) / self.cell).max(1);
        self.top = reveal(view.first_line, row, rows);
        self.left = reveal(view.first_column, col, cols);
        if let Ok(b) = w.docs.model_mut(w.active()) {
            b.scroll(id, self.top, self.left);
        }
        let b = w.buffer();
        let selection = view.selection();
        let mut lex = syntax::State::default();
        c.with_clip(r, |c| {
            c.fill(r, Color::rgb(t.paper));
            if w.numbers {
                c.fill(
                    Rect::new(r.x, r.y, self.gutter - self.cell, r.h),
                    Color::rgb(t.face),
                );
            }
            for visible in 0..rows {
                let line_no = self.top + visible as usize;
                let Some(line) = b.line(line_no) else { break };
                let start = b.line_start(line_no).unwrap();
                let y = r.y + (visible * self.height) as i32;
                if w.numbers
                    && let Ok(label) =
                        text::layout(&(line_no + 1).to_string(), Face::Mono, size, c.scale())
                {
                    let _ = self
                        .font
                        .draw(c, (r.x + 3, y + 1), &label, Color::rgb(t.ink));
                }
                // Keep pathological long lines editable without allocating a
                // token for every character of an unbounded line.
                let spans = if line.len() <= text::MAX_LINE {
                    syntax::spans(line, w.language(), &mut lex)
                } else {
                    vec![]
                };
                let mut tokens = spans.iter().peekable();
                for (column, (i, g)) in line
                    .grapheme_indices(true)
                    .skip(self.left)
                    .take(cols as usize)
                    .enumerate()
                {
                    let x = r.x + (self.gutter + column as u32 * self.cell) as i32;
                    let selected = selection.contains(&(start + i));
                    while tokens.peek().is_some_and(|(span, _)| span.end <= i) {
                        tokens.next();
                    }
                    let color = if selected {
                        c.fill(Rect::new(x, y, self.cell, self.height), Color::rgb(t.title));
                        t.title_text
                    } else {
                        match tokens
                            .peek()
                            .filter(|(s, _)| s.contains(&i))
                            .map(|(_, k)| *k)
                        {
                            Some(Kind::Keyword | Kind::Directive) => t.seal,
                            Some(Kind::Comment) => t.shadow,
                            Some(Kind::Number | Kind::String) => t.title,
                            _ => t.ink,
                        }
                    };
                    if let Ok(run) = text::layout(g, Face::Mono, size, c.scale()) {
                        let _ = self.font.draw(c, (x, y + 1), &run, Color::rgb(color));
                    }
                }
                if line_no == row {
                    let x = r.x + (self.gutter + ((col - self.left) as u32) * self.cell) as i32;
                    c.fill(Rect::new(x, y, 1, self.height), Color::rgb(t.ink));
                }
            }
        });
    }
}
