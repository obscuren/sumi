//! What Suzuri says when a copy or a paste came to nothing, on a strip at the edge
//! of the window. Nobody would know otherwise: no program is told, and the keys
//! behind a lost paste are left out.
//!
//! It is no text of the terminal. So no program sees it, and no selection can
//! hold it. It also covers the margin around the text, where no program can write
//! unless it has borrowed the whole screen. It never says why, nor what text or
//! which program it was about.
use super::{InvalidSize, PADDING, Pane, XRGB};
use sumi_style::{INK, PAPER, Rgb, SEAL};
use sumi_term::screen::{CellRange, Terminal};

/// `Nothing` in the words of a terminal. In no other window typed letters are missing too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Says {
    Pasted,
    LeftOut,
    Copied,
}
impl Says {
    fn text(self) -> &'static str {
        match self {
            Self::Pasted => "Nothing was pasted.",
            Self::LeftOut => "Nothing was pasted. What you typed right after it was left out.",
            Self::Copied => "Nothing was copied.",
        }
    }
    /// The part that is never left out.
    fn first(self) -> &'static str {
        let end = self.text().find('.').map_or(0, |at| at + 1);
        &self.text()[..end]
    }
}
/// The lines of a text in so many columns.
fn wrap(text: &str, cols: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().unwrap();
        if line.is_empty() {
            line.push_str(word)
        } else if line.len() + 1 + word.len() <= cols {
            *line += " ";
            line.push_str(word)
        } else {
            lines.push(word.into())
        }
        // A word that is longer than a line goes on in the next one.
        while lines.last().is_some_and(|line| line.len() > cols) {
            let rest = lines.last_mut().unwrap().split_off(cols);
            lines.push(rest)
        }
    }
    lines
}
/// The lines of the strip, and whether it is at the top. That is only if the cursor
/// would be under it at the bottom. If there is no other place, the end of the text
/// is left out.
fn lay(says: Says, (cols, rows): (usize, usize), cursor: Option<usize>) -> (Vec<String>, bool) {
    let texts = [says.text(), says.first()].map(|text| wrap(text, cols));
    for lines in &texts {
        let free = |top: bool| {
            let place = if top {
                0..lines.len()
            } else {
                rows.saturating_sub(lines.len())..rows
            };
            lines.len() <= rows && !cursor.is_some_and(|row| place.contains(&row))
        };
        if let Some(top) = [false, true].into_iter().find(|top| free(*top)) {
            return (lines.clone(), top);
        }
    }
    let [_, mut lines] = texts;
    lines.truncate(rows);
    (lines, false)
}
impl Pane {
    /// What the strip says from the next picture on. `anew`: the same words are said once
    /// more, so there must be another picture.
    pub fn say(&mut self, what: Option<Says>, anew: bool) {
        if anew || self.says != what {
            self.says = what;
            self.invalidate()
        }
    }
    /// Over a picture that is finished. `lent`: it is that of a program that has
    /// borrowed the screen, so the cursor is not in it.
    pub fn paint_strip(
        &mut self,
        t: &Terminal,
        lent: bool,
        dst: &mut [u32],
    ) -> Result<(), InvalidSize> {
        let Some(says) = self.says else {
            return Ok(());
        };
        let (w, h) = self.dims;
        if dst.len() != w as usize * h as usize {
            return Err(InvalidSize);
        }
        let (cols, rows) = consoled::screen::grid(w, h, self.cell);
        let cursor = t.cursor().filter(|_| !lent).map(|(row, ..)| row);
        let (lines, top) = lay(says, (cols, rows), cursor);
        let high = lines.len() as u32 * self.cell.1;
        let place = if top {
            0..PADDING + high
        } else {
            PADDING + rows as u32 * self.cell.1 - high..h
        };
        let y = place.start + (place.end - place.start - high) / 2;
        let color = |Rgb(r, g, b)| XRGB.pixel(r, g, b);
        for row in place {
            let row = &mut dst[(row * w) as usize..][..w as usize];
            row.fill(color(PAPER));
            row[..PADDING as usize / 2].fill(color(SEAL))
        }
        // The letters are drawn as those of a terminal, but of one of its own.
        let mut own = Terminal::new(cols, lines.len(), 0);
        let (Rgb(r, g, b), Rgb(pr, pg, pb)) = (INK, PAPER);
        let mut text = format!("\x1b[38;2;{r};{g};{b};48;2;{pr};{pg};{pb}m\x1b[2J\x1b[H");
        text += &lines.join("\r\n");
        own.feed(text.as_bytes());
        let ranges = (0..lines.len()).map(|row| CellRange {
            row,
            left: 0,
            right: cols - 1,
        });
        let ranges: Vec<_> = ranges.collect();
        let origin = std::mem::replace(&mut self.draw.origin, (PADDING, y));
        self.draw
            .draw(&mut self.glyphs, &own, &ranges, dst, w as usize, false);
        self.draw.origin = origin;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
