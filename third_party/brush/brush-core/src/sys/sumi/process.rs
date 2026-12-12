//! Process management for Sumi: processes start through the embedder's
//! [`ProcessLauncher`](crate::extensions::ProcessLauncher), which gives its children their IDs
//! ([`ChildProcess::with_id`]).

use crate::processes::{ChildProcess, LaunchRequest};

/// A process ID: Sumi's process IDs fit, as do the launcher's own (ruling L4).
pub(crate) type ProcessId = i32;

/// The process ID `$$` gives, when the embedder set one ([`set_shell_pid`]); 0 for none.
static SHELL_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Returns the shell's own process ID (`$$`): the one the embedder set with
/// [`set_shell_pid`], else this process's.
#[must_use]
pub fn id() -> u32 {
    match SHELL_PID.load(std::sync::atomic::Ordering::Relaxed) {
        0 => std::process::id(),
        pid => pid,
    }
}

/// Makes `$$` read `pid` from now on (Sumi patch 10): a process an embedder started to run
/// one `&` list of another shell's keeps that shell's `$$`, as a subshell does. `BASHPID`,
/// set when a shell is built, stays the process's own if the shell is built first.
pub fn set_shell_pid(pid: u32) {
    SHELL_PID.store(pid, std::sync::atomic::Ordering::Relaxed);
}

/// Starts a process; on Sumi only the embedder's launcher can.
///
/// # Arguments
///
/// * `_command` - The process to start.
#[allow(
    clippy::needless_pass_by_value,
    reason = "matches the signature of the platforms that consume the request"
)]
pub(crate) fn spawn(_command: LaunchRequest) -> std::io::Result<ChildProcess> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "processes start through the embedder's launcher on this platform",
    ))
}

/// Replaces the current process with a new one; not supported on this platform.
///
/// # Arguments
///
/// * `_command` - The process to replace the current one with.
#[allow(
    clippy::needless_pass_by_value,
    reason = "matches the signature of the platforms that consume the request"
)]
pub(crate) fn exec(_command: LaunchRequest) -> std::io::Error {
    std::io::ErrorKind::Unsupported.into()
}
