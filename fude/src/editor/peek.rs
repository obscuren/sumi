//! Peek (Alt+Enter): runs the line as typed and shows its first screenful under
//! it, without leaving the editor and without adding to history. It never runs
//! on its own: a peek at `… | xargs rm` would delete files.
//!
//! [proposal] The run happens on a copy of the shell (so `cd` or assignments in
//! the line don't stick), with standard input from the null device, standard
//! error shown with the output, and a 3 s limit. The line being edited is
//! drawn again below the output.

use std::time::Duration;

use crate::capture::Captured;
use crate::style::{RESET, dim, red};

/// The host command Alt+Enter sends to the backend.
pub const PEEK_COMMAND: &str = "\u{1}fude:peek";

/// How long a peek may run.
pub const PEEK_TIMEOUT: Duration = Duration::from_secs(3);

/// How many lines of output fit on a screen of `rows` rows, leaving room for
/// the frame and the prompt.
#[must_use]
pub fn lines_for(rows: u16) -> usize {
    usize::from(rows).saturating_sub(4).max(3)
}

/// Draws a peek's result: a dim header, the output, and a dim footer that says
/// what's missing (more output, a run cut short) or how it failed.
#[must_use]
pub fn render(c: &Captured) -> String {
    let mut s = format!("{}── peek ──{RESET}\r\n", dim());
    for line in c.text.lines() {
        s.push_str(line);
        s.push_str(RESET);
        s.push_str("\r\n");
    }
    let footer = if c.timed_out {
        Some(format!("{}── still running after {} s; stopped ──{RESET}", dim(), PEEK_TIMEOUT.as_secs()))
    } else if c.truncated {
        Some(format!("{}── more output not shown ──{RESET}", dim()))
    } else {
        match c.status {
            Some(0) | None => None,
            Some(n) => Some(format!("{}── exit {n} ──{RESET}", red())),
        }
    };
    if let Some(f) = footer {
        s.push_str(&f);
        s.push_str("\r\n");
    }
    s
}
