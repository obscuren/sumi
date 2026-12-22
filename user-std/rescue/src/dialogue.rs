//! Keyboard and display rules shared by export and source actions.
//! The caller owns the foreground until a decision is made or the
//! console goes away. An incomplete prompt cannot accept input.

use crate::{Decoder, link};
use std::time::Duration;
use sumi_proto::{CANCELLED, Status};
use sumi_rescue::Key;

/// Raw console I/O. Input loss, resizing during a decision or a failed
/// redraw must abort that decision. A timeout is not an affirmative key.
pub trait Console {
    /// Columns and rows available on the current console.
    fn size(&self) -> Result<(usize, usize), Status>;
    /// Clear and replace the alternate screen with these complete lines.
    fn show(&mut self, lines: &[String]) -> Result<(), Status>;
    /// One raw byte or None for a timeout. End of input is an error.
    fn byte(&mut self, timeout: Duration) -> Result<Option<u8>, Status>;
}

/// Operator interaction on this console is bounded independently of
/// service-side expiry.
const IDLE: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub(crate) enum Error {
    Cancelled,
    Message(String),
    Uncertain,
}

impl From<Status> for Error {
    fn from(s: Status) -> Self {
        match s {
            CANCELLED => Self::Cancelled,
            _ => Self::Message(link::failed(s)),
        }
    }
}

pub(crate) type Flow<T> = Result<T, Error>;

pub(crate) enum Input {
    Up,
    Down,
    Enter,
    Byte(u8),
}

pub(crate) fn input(ui: &mut impl Console) -> Flow<Input> {
    let mut decoder = Decoder::default();
    let mut b = ui.byte(IDLE)?.ok_or(Error::Cancelled)?;
    if !matches!(b, 27 | 3 | 4 | b'\r' | b'\n') {
        return Ok(Input::Byte(b));
    }
    loop {
        if matches!(b, 3 | 4) {
            return Err(Error::Cancelled);
        }
        match decoder.byte(b).first() {
            Some(Key::Down) => return Ok(Input::Down),
            Some(Key::Up) => return Ok(Input::Up),
            Some(Key::Enter) => return Ok(Input::Enter),
            Some(Key::Escape) => return Err(Error::Cancelled),
            None if decoder.pending() => {
                b = ui
                    .byte(Duration::from_millis(100))?
                    .ok_or(Error::Cancelled)?;
            }
            None => return Err(Error::Cancelled),
        }
    }
}

/// Keep disk labels, selected paths and file names from injecting
/// terminal controls or changing the apparent order of a confirmation.
/// A literal backslash must be distinguishable from an escape.
fn plain(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\n' => out.push(c),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => out.extend(c.escape_unicode()),
        }
    }
    out
}

/// One row per scroll step. The escaped text is ASCII, so byte and
/// column offsets coincide. Keep every space in operator-supplied paths
/// and bound the work per row even on a very long unbroken file name.
pub(crate) fn rows(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for mut line in plain(text).lines() {
        while line.len() > width {
            let at = line[..width].rfind(' ').map_or(width, |i| i + 1);
            rows.push(line[..at].into());
            line = &line[at..];
        }
        rows.push(line.into());
    }
    rows
}

/// The terminal wraps at the last column. Reserve it and a final row
/// so that a full screen cannot push an earlier warning out of view.
fn size(ui: &impl Console) -> Flow<(usize, usize)> {
    match ui.size()? {
        (w, h) if w >= crate::MIN_COLS && h > 1 => Ok((w - 1, h - 1)),
        _ => Err(Error::Message(
            "Enlarge the console to show the options.".into(),
        )),
    }
}

/// Return the largest useful scroll offset. An unscrollable prompt
/// passes no offset and must fit in full.
pub(crate) fn screen(
    ui: &mut impl Console,
    body: &str,
    footer: &str,
    offset: Option<usize>,
) -> Flow<usize> {
    Ok(page(ui, body, footer, offset, false)?.0)
}

/// As [`screen`], also return the visible row count so a page advance
/// never skips an unseen row. Use a constant-height footer across pages.
pub(crate) fn page(
    ui: &mut impl Console,
    body: &str,
    footer: &str,
    offset: Option<usize>,
    review: bool,
) -> Flow<(usize, usize)> {
    let (width, height) = size(ui)?;
    let body = rows(body, width);
    let footer = rows(footer, width);
    let room = height.saturating_sub(footer.len() + usize::from(review));
    if room == 0 || (offset.is_none() && body.len() > room) {
        return Err(Error::Message(
            "The full confirmation does not fit. Widen the console.".into(),
        ));
    }
    let last = body.len().saturating_sub(room);
    let mut out: Vec<_> = body
        .into_iter()
        .skip(offset.unwrap_or(0).min(last))
        .take(room)
        .collect();
    if review {
        // Both labels fit a single row even at the minimum width.
        let progress = if offset.unwrap_or(0) < last {
            "More. Press Space."
        } else {
            "End of review."
        };
        out.push(progress.into());
    }
    out.extend(footer);
    ui.show(&out)?;
    Ok((last, room))
}
