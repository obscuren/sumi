//! The handles the process was started with, by name (consoles spec §11.2: `fd:N`,
//! `fd:N:file`, `tty`, `ctl`, `job`, `ns`, `debug_log`, `session` (phase 7.6), and any other
//! its starter chose).
//! Invariant P2: a process's handles reach `std` by name from its start-up message.

use crate::os::sumi::handle::OwnedHandle;
use crate::sys::startup as imp;

/// The handle the process was started with under `name`. Most are taken once (`None` after
/// that, or if there is none). The names `std` keeps for itself give a new handle each time
/// instead, so that `std` goes on using its own: `fd:0`, `fd:1`, `fd:2` (or their `:file`
/// forms), `debug_log`, `job` and `session` (which `std` hands on to the children it starts)
/// give a duplicate with the same rights, `ns` a fresh
/// connection to the root of the process's view, and the job connection `std` keeps
/// (`tty:job` if the process has one, else `tty`) another connection to the same console job
/// (`None` if the console refuses one).
///
/// A service's listen grants (`net_listen`, `net_listen:1`, ...) are taken once like any other
/// handle, but until then `std::net`'s `bind` shows them to `netd` when a port needs one. One
/// that is being shown just now is waited for.
pub fn take(name: &str) -> Option<OwnedHandle> {
    imp::take(name.as_bytes()).map(OwnedHandle::from_inner)
}

/// Which of the process's standard streams its starter marked the console's (bit `i`: `fd:i`),
/// when `std` holds a connection to the console job (phase 7.5b spec §5.1, invariant P7): 0
/// without one, since a mark alone is no terminal. `std::io::IsTerminal` answers from it.
pub fn terminal_marks() -> u8 {
    imp::terminal_marks()
}

/// The names of the handles the process was started with that [`take`] can still give.
pub fn names() -> Vec<String> {
    imp::names()
        .into_iter()
        .map(|n| String::from_utf8_lossy(&n).into_owned())
        .collect()
}
