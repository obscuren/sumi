//! Terminal utilities for Sumi: no process groups and no terminal attributes of the Unix kind
//! (the embedder sets its terminal's modes through Sumi's terminal protocol); which job is in
//! front is the embedder's to say, through its [`JobControl`](crate::jobcontrol::JobControl),
//! and so is the echo of a terminal whose input it gave the shell (`read -s`; Sumi patch 11,
//! [`Config`]). A standard stream `std` says is a terminal is set through `std`'s terminal
//! (Sumi patch 12).

use crate::{error, jobcontrol, openfiles, sys};

pub use super::echo::Config;
pub use crate::sys::stubs::terminal::{
    get_columns, get_foreground_pid, get_parent_process_id, get_process_group_id,
    try_get_terminal_device_path,
};

/// Whether `file`, not known to be a terminal, may still be one whose echo the shell cannot
/// set (Sumi patches 11, 12, 14): the process's own standard input while `std` holds no
/// connection to a console job (it cannot say then); with one, its starter marked what is the
/// console's, so an unmarked stdin is none. `read -s` refuses the first rather than read a
/// secret that may show.
///
/// # Arguments
///
/// * `file` - The file to check.
pub fn may_be_terminal(file: &openfiles::OpenFile) -> bool {
    super::echo::may_be_terminal_with(file, std::os::sumi::terminal::current().is_some())
}

/// Gives the terminal to the job led by `pid`.
///
/// # Arguments
///
/// * `pid` - The ID of the job's leader.
pub fn move_to_foreground(pid: sys::process::ProcessId) -> Result<(), error::Error> {
    jobcontrol::move_to_foreground(Some(pid))
}

/// Gives the terminal back to the shell.
pub fn move_self_to_foreground() -> Result<(), std::io::Error> {
    jobcontrol::move_to_foreground(None).map_err(std::io::Error::other)
}
