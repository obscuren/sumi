//! The handles the process was started with, by name (consoles spec §11.2: `fd:N`,
//! `fd:N:file`, `tty`, `ctl`, `job`, `ns`, `debug_log`, and any other its starter chose).
//! Invariant P2: a process's handles reach `std` by name from its start-up message.

use crate::os::sumi::handle::OwnedHandle;
use crate::sys::startup as imp;

/// The handle the process was started with under `name`. Most are taken once (`None` after
/// that, or if there is none). The names `std` keeps for itself give a new handle each time
/// instead, so that `std` goes on using its own: `fd:0`, `fd:1`, `fd:2` (or their `:file`
/// forms), `debug_log` and `job` give a duplicate with the same rights, and `ns` a fresh
/// connection to the root of the process's view.
pub fn take(name: &str) -> Option<OwnedHandle> {
    imp::take(name.as_bytes()).map(OwnedHandle::from_inner)
}

/// The names of the handles the process was started with that [`take`] can still give.
pub fn names() -> Vec<String> {
    imp::names()
        .into_iter()
        .map(|n| String::from_utf8_lossy(&n).into_owned())
        .collect()
}
