//! Sumi related logic for terminal manipulation (Sumi's own file: third_party/crossterm/SUMI.md).
//!
//! Everything goes through the program's console terminal, `std::os::sumi::terminal::current()`
//! (the job connection `std` keeps, or the one a shell set for its own job): raw mode is the
//! job's modes, saved and set to `Modes::RAW`; the size is the console's.

use std::io;
use std::os::sumi::terminal::{self, Modes, Terminal};

use parking_lot::Mutex;

use crate::terminal::WindowSize;

// The job's modes before raw mode was enabled, to set again when it is disabled.
static TERMINAL_MODE_PRIOR_RAW_MODE: Mutex<Option<Modes>> = parking_lot::const_mutex(None);

fn current() -> io::Result<&'static Terminal> {
    terminal::current().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotConnected,
            "the program has no console terminal",
        )
    })
}

pub(crate) fn is_raw_mode_enabled() -> bool {
    TERMINAL_MODE_PRIOR_RAW_MODE.lock().is_some()
}

pub(crate) fn enable_raw_mode() -> io::Result<()> {
    let mut original_mode = TERMINAL_MODE_PRIOR_RAW_MODE.lock();
    if original_mode.is_some() {
        return Ok(());
    }

    let terminal = current()?;
    let original_mode_ios = terminal.modes()?;
    terminal.set_modes(Modes::RAW)?;
    // Keep it last - set the original mode only if we were able to switch to the raw mode
    *original_mode = Some(original_mode_ios);
    Ok(())
}

/// Reset the raw mode.
///
/// More precisely, reset the whole termios mode to what it was before the first call
/// to [enable_raw_mode]. If you don't mess with termios outside of crossterm, it's
/// effectively disabling the raw mode and doing nothing else.
pub(crate) fn disable_raw_mode() -> io::Result<()> {
    let mut original_mode = TERMINAL_MODE_PRIOR_RAW_MODE.lock();
    if let Some(original_mode_ios) = original_mode.as_ref() {
        current()?.set_modes(*original_mode_ios)?;
        // Keep it last - remove the original mode only if we were able to switch back
        *original_mode = None;
    }
    Ok(())
}

pub(crate) fn size() -> io::Result<(u16, u16)> {
    let size = current()?.size()?;
    Ok((size.cols, size.rows))
}

pub(crate) fn window_size() -> io::Result<WindowSize> {
    let size = current()?.size()?;
    Ok(WindowSize {
        rows: size.rows,
        columns: size.cols,
        width: u16::try_from(size.width).unwrap_or(u16::MAX),
        height: u16::try_from(size.height).unwrap_or(u16::MAX),
    })
}

/// Queries the terminal's support for progressive keyboard enhancement.
///
/// Sumi's console does not have it: `Ok(false)`, without asking.
#[cfg(feature = "events")]
pub fn supports_keyboard_enhancement() -> io::Result<bool> {
    Ok(false)
}
