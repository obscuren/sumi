//! Terminal colours: the 16 basic colours and the defaults come from `sumi-style`; the 256
//! colour cube, the grey ramp and 24-bit colours are shown as asked (spec §10.1).

use alacritty_terminal::vte::ansi::{Color, Rgb as TermRgb};
use sumi_blit::Format;
use sumi_style::{ANSI, Rgb, TERM_BG, TERM_CURSOR, TERM_FG};

/// Index of the foreground, background and cursor in alacritty's colour table (`Colors`).
pub const FOREGROUND: usize = 256;
pub const BACKGROUND: usize = 257;
pub const CURSOR: usize = 258;
/// First of the eight dim colours (256-index table order: dim black … dim white).
const DIM_FIRST: usize = 259;
const BRIGHT_FOREGROUND: usize = 267;
const DIM_FOREGROUND: usize = 268;

/// The colour of entry `index` of alacritty's colour table (0–15 basic, 16–255 cube and
/// ramp, then foreground, background, cursor, dim colours, bright and dim foreground), or
/// `None` for an index past the table.
pub fn indexed(index: usize) -> Option<Rgb> {
    Some(match index {
        0..=15 => ANSI[index],
        16..=231 => {
            let i = index as u8 - 16;
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            Rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        232..=255 => {
            let v = 8 + 10 * (index as u8 - 232);
            Rgb(v, v, v)
        }
        FOREGROUND | BRIGHT_FOREGROUND => TERM_FG,
        BACKGROUND => TERM_BG,
        CURSOR => TERM_CURSOR,
        DIM_FIRST..=266 => dim(ANSI[index - DIM_FIRST]),
        DIM_FOREGROUND => dim(TERM_FG),
        _ => return None,
    })
}

/// `c` at two thirds of its brightness (alacritty's dim).
pub fn dim(c: Rgb) -> Rgb {
    let f = |v: u8| (u16::from(v) * 2 / 3) as u8;
    Rgb(f(c.0), f(c.1), f(c.2))
}

/// The colour a cell colour stands for, without the terminal's own overrides (OSC 4, 10, 11).
pub fn resolve_rgb(color: Color) -> Rgb {
    match color {
        Color::Spec(TermRgb { r, g, b }) => Rgb(r, g, b),
        Color::Indexed(i) => indexed(usize::from(i)).unwrap_or(TERM_FG),
        Color::Named(n) => indexed(n as usize).unwrap_or(TERM_FG),
    }
}

/// [`resolve_rgb`] as a pixel in `format`.
pub fn resolve(color: Color, format: Format) -> u32 {
    pixel(resolve_rgb(color), format)
}

/// `c` as a pixel in `format`.
pub fn pixel(c: Rgb, format: Format) -> u32 {
    format.pixel(c.0, c.1, c.2)
}
