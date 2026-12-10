// SPDX-FileCopyrightText: 2026 Sumi contributors
//
// SPDX-License-Identifier: MIT OR Apache-2.0

//! # sys (Sumi)
//!
//! Sumi-specific structs and functions. Will be imported as `sys` on Sumi.
//!
//! The terminal is the program's console job (`std::os::sumi::terminal::current()`): its
//! modes, its size, its key input, and its events. Sumi has no signals: a resize is an event
//! on the job connection, seen by the key reader below.

use std::io::{self, BufRead, IsTerminal, Read};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use std::os::sumi::terminal::{self, Event, Ready, Terminal};

use crate::Error;
use crate::xdg::xdg_dirs;

/// On Sumi, the job's modes represent the terminal mode.
pub use std::os::sumi::terminal::Modes as TermMode;

/// How long a read waits for a key before it returns nothing, as Unix's `VTIME` of one tenth
/// of a second: kibi tells a lone Esc from an escape sequence, and looks at the window size,
/// when a read comes back empty.
const KEY_WAIT: Duration = Duration::from_millis(100);

/// The program's console terminal, or `NotConnected` without one.
fn current() -> io::Result<&'static Terminal> {
    terminal::current()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "kibi needs a console terminal"))
}

/// Return the current window size as (rows, columns).
pub fn get_window_size() -> Result<(usize, usize), Error> {
    let size = current()?.size()?;
    if size.rows == 0 || size.cols == 0 {
        return Err(Error::InvalidWindowSize);
    }
    Ok((size.rows.into(), size.cols.into()))
}

/// Stores whether the window size has changed since last call to
/// `has_window_size_changed`.
static WSC: AtomicBool = AtomicBool::new(false);

/// On Sumi a resize is an event the key reader sees: there is nothing to register.
#[expect(clippy::unnecessary_wraps)] // Result required on other platforms
pub const fn register_winsize_change_signal_handler() -> io::Result<()> { Ok(()) }

/// Check if the windows size has changed since the last call to this function.
pub fn has_window_size_changed() -> bool { WSC.swap(false, Relaxed) }

/// Set the terminal mode.
#[expect(clippy::trivially_copy_pass_by_ref)] // the signature of the other platforms
pub fn set_term_mode(term: &TermMode) -> io::Result<()> { current()?.set_modes(*term) }

/// Set the job's modes to raw (every key a byte, nothing echoed, Ctrl+C the byte 0x03), and
/// return the modes it had. The console also puts them back when the program ends.
pub fn enable_raw_mode() -> io::Result<TermMode> {
    let terminal = current()?;
    let orig = terminal.modes()?;
    terminal.set_modes(TermMode::RAW)?;
    Ok(orig)
}

/// The keys of the console terminal, read with [`KEY_WAIT`] as their timeout.
struct Keys(&'static Terminal);

impl Read for Keys {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.wait(Some(KEY_WAIT))? {
            Ready::TimedOut => Ok(0),
            Ready::Event => {
                if let Some(Event::Resized(_)) = self.0.next_event() {
                    WSC.store(true, Relaxed);
                }
                Ok(0)
            }
            Ready::Input => match self.0.read_input(buf)? {
                // The console closed the key input (a hang-up). kibi takes an empty read for
                // "no key yet", so this must be an error, or it would wait for ever.
                0 => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the terminal's key input ended")),
                n => Ok(n),
            },
        }
    }
}

/// A reader of the console terminal's keys.
///
/// # Errors
///
/// `NotConnected` if the standard input is not the console terminal.
///
/// The buffer is one byte: kibi may make more than one reader, and bytes read ahead into one
/// would be lost to the next. The console's key stream keeps what is not read yet.
pub fn stdin() -> io::Result<impl BufRead> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::new(io::ErrorKind::NotConnected, "the standard input is not a terminal"));
    }
    Ok(io::BufReader::with_capacity(1, Keys(current()?)))
}

pub fn path(filename: &str) -> std::path::PathBuf { std::path::PathBuf::from(filename) }

/// Return configuration directories: the user's, then Sumi's system configuration.
pub fn conf_dirs() -> Vec<String> { xdg_dirs("CONFIG", "/.config", "/sys/etc") }

/// Return syntax directories: the user's, then Sumi's system image.
pub fn data_dirs() -> Vec<String> { xdg_dirs("DATA", "/.local/share", "/sys/share") }
