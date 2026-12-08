//! Networking utilities for Sumi: no host name lookup (no network yet); the host name is the
//! console's settings'.

use super::etc;

pub(crate) fn get_hostname() -> std::io::Result<std::ffi::OsString> {
    let settings = std::fs::read_to_string(etc::CONSOLE_CONF)?;
    Ok(etc::hostname(&settings).into())
}
