//! Signals on Sumi: none reach the shell. A signal has bash's name and number
//! ([`Signal`], Sumi patch 4), so a `trap` of one is accepted, and it never fires; Ctrl+C
//! and Ctrl+Z reach the embedder as terminal events, and it stops, continues and kills its
//! children's jobs. So every request here goes to the embedder's
//! [`JobControl`](crate::jobcontrol::JobControl), which, if none is installed, does what a
//! platform without job control does.

use crate::jobcontrol::{self, JobTarget, Notification};
use crate::{error, sys, traps};

pub use super::signal_names::Signal;
pub(crate) use crate::sys::stubs::signal::{
    continue_stopped_on, lead_new_process_group, mask_sigttou,
};

pub(crate) fn continue_process(pid: sys::process::ProcessId) -> Result<(), error::Error> {
    jobcontrol::continue_processes(JobTarget::Process(pid))
}

pub(crate) fn continue_process_group(pgid: sys::process::ProcessId) -> Result<(), error::Error> {
    jobcontrol::continue_processes(JobTarget::Group(pgid))
}

/// Checks whether a specific process exists and can be signaled.
///
/// # Arguments
///
/// * `pid` - The process ID.
pub fn check_signalable(pid: sys::process::ProcessId) -> Result<(), error::Error> {
    jobcontrol::check_signalable(JobTarget::Process(pid))
}

/// Sends a signal to a specific process: the embedder ends its job.
///
/// # Arguments
///
/// * `pid` - The process ID.
/// * `signal` - The signal to send.
pub fn kill_process(
    pid: sys::process::ProcessId,
    signal: traps::TrapSignal,
) -> Result<(), error::Error> {
    jobcontrol::kill(JobTarget::Process(pid), signal)
}

pub(crate) fn check_process_group_signalable(
    pgid: sys::process::ProcessId,
) -> Result<(), error::Error> {
    jobcontrol::check_signalable(JobTarget::Group(pgid))
}

pub(crate) fn kill_process_group(
    pgid: sys::process::ProcessId,
    signal: traps::TrapSignal,
) -> Result<(), error::Error> {
    jobcontrol::kill(JobTarget::Group(pgid), signal)
}

/// Hears of the embedder's children's stops, counting each from the moment the listener (and,
/// after each wake, its next notification) is made.
pub(crate) struct StopListener {
    next: Notification,
}

impl StopListener {
    fn new() -> Self {
        Self {
            next: jobcontrol::stop_notification(),
        }
    }

    /// Waits for the next stop of any child.
    pub async fn recv(&mut self) {
        // The next notification is made before this one is awaited, so a stop after this
        // wake is never missed (at worst one is heard twice).
        let this = std::mem::replace(&mut self.next, jobcontrol::stop_notification());
        this.await;
    }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn tstp_signal_listener() -> Result<StopListener, error::Error> {
    Ok(StopListener::new())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn chld_signal_listener() -> Result<StopListener, error::Error> {
    Ok(StopListener::new())
}

/// Waits for the user to interrupt the shell itself (Ctrl+C reaching the shell), as the
/// embedder reports it.
pub async fn await_ctrl_c() -> std::io::Result<()> {
    jobcontrol::interrupt_notification().await;
    Ok(())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn poll_for_stopped_children(
    pid: sys::process::ProcessId,
) -> Result<bool, error::Error> {
    Ok(jobcontrol::take_stop(pid))
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn poll_for_stopped_child(pid: sys::process::ProcessId) -> Result<bool, error::Error> {
    Ok(jobcontrol::take_stop(pid))
}
