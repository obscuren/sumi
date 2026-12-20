//! The admin box's action line (`dispd`'s `adminbox`; phase 7.6 Task 2b, ruling 76-T2b-wrap):
//! `<program> wants to <action>` wrapped over at most [`ACTION_ROWS`] rows of [`TEXT_MAX`]
//! characters. Shared by `dispd`, which draws it, and `privd`, which refuses an account change
//! the box could not show in full ([`fits`]): what one draws is what the other checked.
//!
//! A row breaks at a space (dropped) or after a comma (kept), at the last such place that
//! fits; a word is never split unless it alone is longer than a row: then it is broken after
//! `TEXT_MAX - 1` characters and the row ends in [`MARK`]. A line that needs more rows is cut:
//! its last row ends in [`MARK`] and the rest is not shown.

/// The most characters a row of the box shows (once its 60 cells less 2 on each side; since
/// phase 9.11 K1 the box is as wide as its widest row needs in proportional text, so a row
/// this check lets through is never cut).
pub const TEXT_MAX: usize = 56;
/// The most rows the action line takes.
pub const ACTION_ROWS: usize = 3;
/// What ends a row whose word goes on in the next row, or a cut last row.
pub const MARK: char = '…';

/// One row: `text[start..end]`, followed by [`MARK`] if `marked`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub start: usize,
    pub end: usize,
    pub marked: bool,
}

/// A wrapped line: its first `len` rows, and whether the line was cut (did not fit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wrapped {
    pub rows: [Row; ACTION_ROWS],
    pub len: usize,
    pub cut: bool,
}

/// The byte index after the first `n` characters of `text` (its length if it has fewer).
fn after_chars(text: &str, n: usize) -> usize {
    text.char_indices().nth(n).map_or(text.len(), |(i, _)| i)
}

/// `text` wrapped over at most [`ACTION_ROWS`] rows of [`TEXT_MAX`] characters.
pub fn wrap(text: &str) -> Wrapped {
    let mut out = Wrapped {
        rows: [Row::default(); ACTION_ROWS],
        len: 0,
        cut: false,
    };
    let mut pos = 0;
    loop {
        // A row starts at its first character that is no space.
        pos += text[pos..].len() - text[pos..].trim_start_matches(' ').len();
        let rest = &text[pos..];
        if rest.is_empty() {
            return out;
        }
        let last = out.len + 1 == ACTION_ROWS;
        let (row, next) = if rest.chars().count() <= TEXT_MAX {
            (
                Row {
                    start: pos,
                    end: text.len(),
                    marked: false,
                },
                text.len(),
            )
        } else if last {
            // No room for the rest: cut.
            out.cut = true;
            let end = pos + after_chars(rest, TEXT_MAX - 1);
            (
                Row {
                    start: pos,
                    end,
                    marked: true,
                },
                text.len(),
            )
        } else {
            // The last break that fits: a space at most `TEXT_MAX` characters in, or a comma
            // that is itself within the row.
            let mut best = None;
            for (i, (b, c)) in rest.char_indices().enumerate() {
                if i > TEXT_MAX {
                    break;
                }
                if c == ' ' && i > 0 {
                    best = Some((b, b + 1));
                } else if c == ',' && i < TEXT_MAX {
                    best = Some((b + 1, b + 1));
                }
            }
            match best {
                Some((end, next)) => (
                    Row {
                        start: pos,
                        end: pos + end,
                        marked: false,
                    },
                    pos + next,
                ),
                // One word longer than a row: broken, marked.
                None => {
                    let end = pos + after_chars(rest, TEXT_MAX - 1);
                    (
                        Row {
                            start: pos,
                            end,
                            marked: true,
                        },
                        end,
                    )
                }
            }
        };
        out.rows[out.len] = Row {
            end: row.start + text[row.start..row.end].trim_end_matches(' ').len(),
            ..row
        };
        out.len += 1;
        pos = next;
        if out.cut || out.len == ACTION_ROWS {
            // Anything left past the last row (spaces aside) is cut.
            if !out.cut && !text[pos..].trim_start_matches(' ').is_empty() {
                out.cut = true;
                let r = &mut out.rows[ACTION_ROWS - 1];
                let shown = &text[r.start..];
                r.end = r.start + after_chars(shown, TEXT_MAX - 1);
                r.marked = true;
            }
            return out;
        }
    }
}

/// Whether the box shows all of `text` (no row cut).
pub fn fits(text: &str) -> bool {
    !wrap(text).cut
}
