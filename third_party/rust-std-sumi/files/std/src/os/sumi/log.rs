//! Writing to the system log through the process's `debug_log` (which only system services and
//! the processes their starters choose have: consoles spec §11.2).

use crate::io;
use crate::sys::{error, startup};

/// Writes `text` to the log at `level` (`sumi_abi::LOG_DEBUG` to `LOG_ERROR`), under the
/// process's name; a text longer than a record's continues in the next. `NotFound` if the
/// process has no `debug_log`.
pub fn write(level: u8, text: &str) -> io::Result<()> {
    let log = startup::std_handle(startup::DEBUG_LOG).ok_or(io::const_error!(
        io::ErrorKind::NotFound,
        "the process has no `debug_log`",
    ))?;
    sumi_sys::log_write(log, level, text).map_err(error)
}
