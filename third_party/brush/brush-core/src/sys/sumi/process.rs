//! Process management for Sumi: processes start through the embedder's
//! [`ProcessLauncher`](crate::extensions::ProcessLauncher), which gives its children their IDs
//! ([`ChildProcess::with_id`]).

use crate::processes::{ChildProcess, LaunchRequest};

/// A process ID: Sumi's process IDs fit, as do the launcher's own (ruling L4).
pub(crate) type ProcessId = i32;

/// Returns the shell's own process ID.
#[must_use]
pub fn id() -> u32 {
    std::process::id()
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
