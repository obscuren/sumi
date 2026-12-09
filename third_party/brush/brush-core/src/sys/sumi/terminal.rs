//! Terminal utilities for Sumi: no process groups and no terminal attributes of the Unix kind
//! (the embedder sets its terminal's modes through Sumi's terminal protocol); which job is in
//! front is the embedder's to say, through its [`JobControl`](crate::jobcontrol::JobControl).

use crate::{error, jobcontrol, sys};

pub use crate::sys::stubs::terminal::{
    Config, get_columns, get_foreground_pid, get_parent_process_id, get_process_group_id,
    try_get_terminal_device_path,
};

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
