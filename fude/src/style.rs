//! Terminal colours for Fude, taken from the Sumi theme (`sumi-style`).
//! Plain 24-bit ANSI escapes for now; the Sumi terminal maps the same roles.

use sumi_style::{ANSI, Rgb};

/// Escape that ends any styling.
pub const RESET: &str = "\x1b[0m";

fn fg(c: Rgb) -> String {
    format!("\x1b[38;2;{};{};{}m", c.0, c.1, c.2)
}

/// User and host in the prompt: the theme's blue.
#[must_use]
pub fn blue() -> String {
    fg(ANSI[4])
}

/// Dimmed text: the path in the prompt, suggestions, peek output frame.
#[must_use]
pub fn dim() -> String {
    fg(ANSI[8])
}

/// Errors: a failed exit code, unknown commands.
#[must_use]
pub fn red() -> String {
    fg(ANSI[1])
}

/// The git branch in the prompt.
#[must_use]
pub fn teal() -> String {
    fg(ANSI[6])
}

/// The theme's colours as `nu_ansi_term` colours, for the line editor.
pub mod term {
    use nu_ansi_term::Color;
    use sumi_style::ANSI;

    const fn rgb(i: usize) -> Color {
        Color::Rgb(ANSI[i].0, ANSI[i].1, ANSI[i].2)
    }

    /// Blue.
    pub const BLUE: Color = rgb(4);
    /// Dimmed grey.
    pub const DIM: Color = rgb(8);
    /// Red.
    pub const RED: Color = rgb(1);
    /// Green.
    pub const GREEN: Color = rgb(2);
    /// Yellow.
    pub const YELLOW: Color = rgb(3);
    /// Magenta.
    pub const MAGENTA: Color = rgb(5);
    /// Teal.
    pub const TEAL: Color = rgb(6);
}
