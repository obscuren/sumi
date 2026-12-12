//! The line discipline (spec §12.3): what a key press turns into on its way to the foreground
//! job. Cooked mode edits a line (echo, Backspace, Ctrl+U, Ctrl+W, Enter, Ctrl+D); with keys
//! as events Ctrl+C, Ctrl+Z and Ctrl+\ are [`SessionEvent`]s for the shell; raw mode delivers
//! every key as bytes.
//!
//! No system calls: `consoled` writes `Echo` to its screen, `Deliver` to the job's input.

use unicode_width::UnicodeWidthChar;

use crate::modes::Modes;

/// The longest line cooked mode collects, in bytes (the newline is not counted).
pub const LINE_MAX: usize = 4096;

const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;
const BACKSPACE: u8 = 0x08;
const CTRL_U: u8 = 0x15;
const CTRL_W: u8 = 0x17;
const CTRL_Z: u8 = 0x1A;
const ESC: u8 = 0x1B;
const CTRL_BACKSLASH: u8 = 0x1C;
const DEL: u8 = 0x7F;

/// What a terminal tells the shell that holds its session connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// Ctrl+C.
    Interrupt,
    /// Ctrl+Z.
    Suspend,
    /// Ctrl+\.
    Quit,
}

/// A key press as the discipline sees it: bytes from [`crate::keys::encode`], with the keys
/// that have a meaning of their own named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyInput {
    Bytes(Vec<u8>),
    /// Ctrl+C.
    Interrupt,
    /// Ctrl+Z.
    Suspend,
    /// Ctrl+\.
    Quit,
    /// Ctrl+D: end of line (Unix's VEOF), end of input on an empty line.
    EndOfLine,
}

impl KeyInput {
    /// Classifies what a key sent: a lone control byte 0x03, 0x1A, 0x1C or 0x04 is the key
    /// named above; anything else is bytes.
    pub fn from_bytes(bytes: &[u8]) -> KeyInput {
        match bytes {
            [CTRL_C] => KeyInput::Interrupt,
            [CTRL_Z] => KeyInput::Suspend,
            [CTRL_BACKSLASH] => KeyInput::Quit,
            [CTRL_D] => KeyInput::EndOfLine,
            _ => KeyInput::Bytes(bytes.to_vec()),
        }
    }

    /// The byte a raw-mode program reads for the named keys.
    fn raw_byte(&self) -> Option<u8> {
        match self {
            KeyInput::Interrupt => Some(CTRL_C),
            KeyInput::Suspend => Some(CTRL_Z),
            KeyInput::Quit => Some(CTRL_BACKSLASH),
            KeyInput::EndOfLine => Some(CTRL_D),
            KeyInput::Bytes(_) => None,
        }
    }
}

/// What the discipline asks `consoled` to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisciplineOut {
    /// Show these bytes on the terminal (fed to its screen).
    Echo(Vec<u8>),
    /// Write these bytes to the foreground job's input.
    Deliver(Vec<u8>),
    /// Tell the session's holder.
    Event(SessionEvent),
    /// Ctrl+D on an empty line: close the job's stdin write end.
    EndOfInput,
}

/// The line being typed: a buffer of its full size from the start (so the line never moves to a
/// bigger one and leaves the old one behind), and every byte it gives up (erased, killed,
/// delivered, dropped) is zeroed (phase 7.6 Task 7: a password typed at a prompt is not left
/// in the heap). The newline of a delivered line is the one byte past [`LINE_MAX`].
struct Line {
    buf: Box<[u8]>,
    len: usize,
}

impl Line {
    fn new() -> Line {
        Line {
            buf: vec![0u8; LINE_MAX + 1].into_boxed_slice(),
            len: 0,
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn len(&self) -> usize {
        self.len
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends `s`, which the caller has checked fits.
    fn extend_from_slice(&mut self, s: &[u8]) {
        self.buf[self.len..self.len + s.len()].copy_from_slice(s);
        self.len += s.len();
    }

    fn push(&mut self, byte: u8) {
        self.extend_from_slice(&[byte]);
    }

    /// Cuts the line to `len` bytes, zeroing what is cut.
    fn truncate(&mut self, len: usize) {
        if len < self.len {
            wipe(&mut self.buf[len..self.len]);
            self.len = len;
        }
    }

    fn clear(&mut self) {
        self.truncate(0);
    }

    /// The line's bytes, in a vector of their own (the caller zeroes it once it has written
    /// them); the line starts again, zeroed, at the same capacity.
    fn take(&mut self) -> Vec<u8> {
        let out = self.bytes().to_vec();
        self.clear();
        out
    }
}

impl core::fmt::Debug for Line {
    /// Its length only: what is typed may be a password.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Line({} bytes)", self.len)
    }
}

/// Zeroes `bytes` in a way the compiler may not drop as a dead store.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Cooked mode's state: the line being typed, and whether any of it was typed unseen.
#[derive(Debug)]
pub struct Discipline {
    line: Line,
    /// A character of `line` was stored with echo off (plan 7e ruling T3c-I1): the line is
    /// its job's alone, and `consoled` drops it rather than hand it to another job.
    unseen: bool,
}

impl Default for Discipline {
    fn default() -> Discipline {
        Discipline {
            line: Line::new(),
            unseen: false,
        }
    }
}

impl Discipline {
    pub fn new() -> Discipline {
        Discipline::default()
    }

    /// The line typed so far (cooked mode).
    pub fn line(&self) -> &[u8] {
        self.line.bytes()
    }

    /// The whole of the line's buffer, whatever it holds (for tests: after a line is erased,
    /// killed or delivered it must hold only zeros past what is typed now).
    #[doc(hidden)]
    pub fn buffer(&self) -> &[u8] {
        &self.line.buf
    }

    /// Whether any character of the line was typed with echo off (a password): such a line
    /// goes to no job but the one it was typed for (ruling T3c-I1). Characters erased again
    /// do not count once the line is empty.
    pub fn unseen(&self) -> bool {
        self.unseen
    }

    /// Drops the line being typed (a new foreground job; a switch to raw, once `consoled` has
    /// handed it to the job, plan 7e ruling L13).
    pub fn clear(&mut self) {
        self.line.clear();
        self.unseen = false;
    }

    /// Handles one key press in `modes`.
    pub fn key(&mut self, modes: &Modes, input: KeyInput) -> Vec<DisciplineOut> {
        let out = self.handle(modes, input);
        // A line delivered, cleared or erased to nothing holds nothing typed unseen.
        if self.line.is_empty() {
            self.unseen = false;
        }
        out
    }

    fn handle(&mut self, modes: &Modes, input: KeyInput) -> Vec<DisciplineOut> {
        let mut out = Out(Vec::new());
        let event = match input {
            KeyInput::Interrupt => Some(SessionEvent::Interrupt),
            KeyInput::Suspend => Some(SessionEvent::Suspend),
            KeyInput::Quit => Some(SessionEvent::Quit),
            _ => None,
        };
        if let (Some(event), true) = (event, modes.keys_as_events) {
            self.line.clear();
            out.0.push(DisciplineOut::Event(event));
            return out.0;
        }
        // Not an event: the key is its byte, and (cooked) Ctrl+D is the line's end.
        if let KeyInput::EndOfLine = input
            && modes.canonical
        {
            if self.line.is_empty() {
                out.0.push(DisciplineOut::EndOfInput);
            } else {
                out.0.push(DisciplineOut::Deliver(self.line.take()));
            }
            return out.0;
        }
        let bytes = match input {
            KeyInput::Bytes(b) => b,
            ref other => other.raw_byte().into_iter().collect(),
        };
        if modes.canonical {
            self.cooked(modes, &bytes, &mut out);
            // A copy of what was typed, a password's perhaps.
            let mut bytes = bytes;
            wipe(&mut bytes);
        } else {
            self.line.clear();
            if modes.echo {
                out.echo(&echo_raw(&bytes));
            }
            if !bytes.is_empty() {
                out.0.push(DisciplineOut::Deliver(bytes));
            }
        }
        out.0
    }

    fn cooked(&mut self, modes: &Modes, bytes: &[u8], out: &mut Out) {
        let echo = modes.echo;
        for c in String::from_utf8_lossy(bytes).chars() {
            match c {
                '\r' | '\n' => {
                    self.line.push(b'\n');
                    if echo {
                        out.echo(b"\r\n");
                    }
                    out.0.push(DisciplineOut::Deliver(self.line.take()));
                }
                c if c as u32 == u32::from(BACKSPACE) || c as u32 == u32::from(DEL) => {
                    if let Some(width) = self.pop_char()
                        && echo
                    {
                        out.erase(&[width]);
                    }
                }
                c if c as u32 == u32::from(CTRL_U) => {
                    let all = self.pop_while(|_| true);
                    if echo {
                        out.erase(&all);
                    }
                }
                c if c as u32 == u32::from(CTRL_W) => {
                    // Trailing blanks, then the word before them.
                    let mut gone = self.pop_while(|c| c.is_whitespace());
                    gone.extend(self.pop_while(|c| !c.is_whitespace()));
                    if echo {
                        out.erase(&gone);
                    }
                }
                // An escape sequence (an arrow key): cooked mode has no cursor to move.
                c if c as u32 == u32::from(ESC) => return,
                c if c.is_control() && c != '\t' => {}
                c => {
                    let mut utf8 = [0u8; 4];
                    let s = c.encode_utf8(&mut utf8).as_bytes();
                    // Past the cap, nothing is stored and nothing is echoed ("rings
                    // nothing"); Backspace still works.
                    if self.line.len() + s.len() <= LINE_MAX {
                        self.line.extend_from_slice(s);
                        if echo {
                            out.echo(s);
                        } else {
                            self.unseen = true;
                        }
                    }
                }
            }
        }
    }

    /// Removes the last character of the line, returning its width in cells (never the
    /// character: no copy of what was typed is made outside the line's buffer).
    fn pop_char(&mut self) -> Option<usize> {
        let start = self
            .line()
            .iter()
            .rposition(|&b| b & 0xC0 != 0x80)
            .unwrap_or(0);
        let c = std::str::from_utf8(&self.line()[start..])
            .ok()
            .and_then(|s| s.chars().next())
            .map(cells);
        // The line holds only whole characters (bytes come through `from_utf8_lossy`).
        self.line.truncate(start);
        c
    }

    /// Removes trailing characters while `keep_going`; returns their widths in cells, last
    /// removed first (never the characters: Ctrl+U on a password must leave no copy of it).
    fn pop_while(&mut self, keep_going: impl Fn(char) -> bool) -> Vec<usize> {
        let mut gone = Vec::new();
        while let Some(&last) = self.line().last() {
            let start = self
                .line()
                .iter()
                .rposition(|&b| b & 0xC0 != 0x80)
                .unwrap_or(0);
            let c = std::str::from_utf8(&self.line()[start..])
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or(last as char);
            if !keep_going(c) {
                break;
            }
            self.line.truncate(start);
            gone.push(cells(c));
        }
        gone
    }
}

/// The cells `c` takes on the screen.
fn cells(c: char) -> usize {
    c.width().unwrap_or(1).max(1)
}

/// Raw and non-canonical echo: printable text and Enter; never an escape sequence.
fn echo_raw(bytes: &[u8]) -> Vec<u8> {
    if bytes.first() == Some(&ESC) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &b in bytes {
        match b {
            b'\r' => out.extend_from_slice(b"\r\n"),
            b'\t' | 0x20..=0x7E | 0x80..=0xFF => out.push(b),
            _ => {}
        }
    }
    out
}

/// The output list, merging neighbouring echoes into one.
struct Out(Vec<DisciplineOut>);

impl Out {
    fn echo(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Some(DisciplineOut::Echo(last)) = self.0.last_mut() {
            last.extend_from_slice(bytes);
        } else {
            self.0.push(DisciplineOut::Echo(bytes.to_vec()));
        }
    }

    /// Erases characters of these widths from the screen, last typed first: back, blank, back,
    /// per cell.
    fn erase(&mut self, widths: &[usize]) {
        for &w in widths {
            let mut seq = Vec::with_capacity(3 * w);
            seq.extend(std::iter::repeat_n(b'\x08', w));
            seq.extend(std::iter::repeat_n(b' ', w));
            seq.extend(std::iter::repeat_n(b'\x08', w));
            self.echo(&seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 7.6 Task 7, fix round 1 (review I1): what the kill and word-erase paths collect
    /// is widths, not characters, so no copy of what was typed is made outside the line's
    /// buffer (and none is left unzeroed in the heap).
    #[test]
    fn erase_paths_hold_widths_not_characters() {
        let mut d = Discipline::new();
        d.line.extend_from_slice("pä汉".as_bytes());
        let widths: Vec<usize> = d.pop_while(|_| true);
        assert_eq!(widths, [2, 1, 1]);
        assert!(d.line().is_empty());
        assert!(d.buffer().iter().all(|&b| b == 0));
        d.line.extend_from_slice("é".as_bytes());
        let one: Option<usize> = d.pop_char();
        assert_eq!(one, Some(1));
    }
}
