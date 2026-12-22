//! Job control done by the program that embeds the shell (Sumi patch 2).
//!
//! On a system without signals and process groups (Sumi's processes run in jobs, and its
//! terminal reports Ctrl+C and Ctrl+Z to the shell as events), the shell can't stop, continue,
//! kill or foreground its children by itself; the program that embeds it and launches its
//! processes (its [`ProcessLauncher`](crate::extensions::ProcessLauncher)) can. It installs a
//! [`JobControl`] once ([`set_job_control`]), and the shell asks it:
//!
//! - for the job control of every job whose children its launcher gave IDs with
//!   [`ChildProcess::with_id`](crate::processes::ChildProcess::with_id), on every platform
//!   (`fg`, `bg`, `kill %N`, `wait`, Ctrl+Z): those IDs are the launcher's, not the system's,
//!   so the platform's signals must not reach them that way. (A `kill` given a bare process
//!   ID still goes to the platform's `kill_process`: on Sumi that is the hook too; on Unix an
//!   embedder whose launcher gives IDs would have it signal the host's process of that number,
//!   and none does.)
//! - on Sumi, for everything the platform's `signal` and `terminal` modules do (the shell's
//!   own Ctrl+C, giving itself the terminal back).
//!
//! With none installed, each request behaves as on a platform without job control: nothing
//! stops, a continue or a kill fails as unsupported, and the terminal stays where it is.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

use crate::processes::{ChildProcess, LaunchRequest};
use crate::{error, sys::process::ProcessId, traps};

/// A future the shell waits on.
pub type Notification = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The processes a job-control request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobTarget {
    /// One process, by the ID its launcher gave it.
    Process(ProcessId),
    /// A process group (a pipeline under job control), by its leader's ID.
    Group(ProcessId),
}

/// Job control of the embedder's children, which it installs with [`set_job_control`]. Each
/// method's default is what a platform without job control does.
///
/// Stops are kept per process, as a Unix kernel keeps a child's stop status, and the embedder
/// keeps them as one does (Sumi patch 5):
///
/// - when it suspends a group (Ctrl+Z), **every** process of the group is reported stopped
///   ([`Self::take_stop`] answers yes once for each), not only its leader: the shell waits a
///   stopped pipeline from any of its stages;
/// - continuing or killing processes ([`Self::continue_processes`], [`Self::kill`]) **drops
///   every pending stop** of the processes it reaches, as `SIGCONT` discards a pending stop
///   report. At Ctrl+Z the shell takes only some of a pipeline's stops (it waits the first
///   stage and polls the rest), so a stop left pending would stop the job again as soon as
///   `fg` waits for it.
pub trait JobControl: Send + Sync {
    /// A future that completes when any of the embedder's children stops (Ctrl+Z); which one
    /// is [`Self::take_stop`]'s to say. It must count the stops from the moment it's made,
    /// polled or not, so that a stop between its making and a check is not missed. Default:
    /// never.
    fn stop_notification(&self) -> Notification {
        Box::pin(std::future::pending())
    }

    /// Whether the process `pid` has stopped since this was last asked about it and since it
    /// was last continued; the answer consumes the stop. Default: never.
    fn take_stop(&self, _pid: ProcessId) -> bool {
        false
    }

    /// Continues `target`'s stopped processes (`fg`, `bg`), first dropping every stop of
    /// theirs not yet taken (see the trait's contract). Default: unsupported.
    fn continue_processes(&self, _target: JobTarget) -> Result<(), error::Error> {
        Err(error::ErrorKind::NotSupportedOnThisPlatform("continuing process").into())
    }

    /// Whether `target` could be sent a signal: it exists and may be (`kill -0`). Default:
    /// unsupported.
    fn check_signalable(&self, _target: JobTarget) -> Result<(), error::Error> {
        Err(error::ErrorKind::NotSupportedOnThisPlatform("checking process").into())
    }

    /// Sends `target` `signal` (`kill`; on Sumi, ending its job), dropping the pending stops
    /// of the processes it reaches as a continue does. Default: unsupported.
    fn kill(&self, _target: JobTarget, _signal: traps::TrapSignal) -> Result<(), error::Error> {
        Err(error::ErrorKind::NotSupportedOnThisPlatform("killing process").into())
    }

    /// Gives the terminal to the job led by `pgid` (or that process, if it has no group), or back
    /// to the shell itself (`None`). Called for each group of a job in turn, each continued next.
    /// Default: the terminal stays where it is.
    fn move_to_foreground(&self, _pgid: Option<ProcessId>) -> Result<(), error::Error> {
        Ok(())
    }

    /// A future that completes when the user interrupts the shell itself (Ctrl+C reaching the
    /// shell, not one of its children); it counts from the moment it's made. Default: never.
    fn interrupt_notification(&self) -> Notification {
        Box::pin(std::future::pending())
    }

    /// Whether the terminal echoes what is typed, for the terminal whose input the embedder
    /// gave the shell as a stream (`Stream::is_terminal`; Sumi patch 11). Default:
    /// unsupported.
    fn terminal_echo(&self) -> Result<bool, error::Error> {
        Err(error::ErrorKind::NotSupportedOnThisPlatform("terminal echo").into())
    }

    /// Turns that terminal's echo on or off (`read -s`; Sumi patch 11). Default: unsupported,
    /// and then `read -s` refuses rather than read a secret that shows.
    fn set_terminal_echo(&self, _on: bool) -> Result<(), error::Error> {
        Err(error::ErrorKind::NotSupportedOnThisPlatform("terminal echo").into())
    }

    /// Starts the `&` list `list` (its text) in a process of its own, which applies `prelude`
    /// (the shell's state as shell text, from its launcher's
    /// [`list_prelude`](crate::extensions::ProcessLauncher::list_prelude)) and runs the list
    /// (Sumi patch 10). `request` is what to start it with, the program left to the hook: the
    /// shell's environment, working directory and open files (stdin null, as for any `&`
    /// list), a new process group, in the background. The shell keeps the child as the list's
    /// job, so `$!`, `kill %N` and `wait` reach it. Default: `None`, and the list runs as a
    /// task of the shell's own.
    fn launch_list(
        &self,
        _list: &str,
        _prelude: String,
        _request: LaunchRequest,
    ) -> Option<std::io::Result<ChildProcess>> {
        None
    }
}

/// What a request goes to when no hook is installed.
struct NoJobControl;

impl JobControl for NoJobControl {}

/// The installed hook.
static INSTALLED: RwLock<Option<Arc<dyn JobControl>>> = RwLock::new(None);

/// Installs `control` as the shell's job control, for every shell in the process (as signals
/// are the process's); a later call replaces it.
pub fn set_job_control(control: Arc<dyn JobControl>) {
    *INSTALLED.write().unwrap_or_else(PoisonError::into_inner) = Some(control);
}

/// Calls `f` with the installed hook, or the default one (the hook is cloned out first, so it
/// may install another).
pub(crate) fn with_installed<T>(f: impl FnOnce(&dyn JobControl) -> T) -> T {
    let installed = INSTALLED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    match installed {
        Some(control) => f(control.as_ref()),
        None => f(&NoJobControl),
    }
}

/// Whether an embedder's job control is installed (Sumi patch 10: the shell then launches an
/// `&` pipeline of plain commands itself, and asks the hook to start any other `&` list).
pub(crate) fn installed() -> bool {
    INSTALLED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// See [`JobControl::launch_list`].
pub(crate) fn launch_list(
    list: &str,
    prelude: String,
    request: LaunchRequest,
) -> Option<std::io::Result<ChildProcess>> {
    with_installed(|c| c.launch_list(list, prelude, request))
}

/// See [`JobControl::stop_notification`].
pub(crate) fn stop_notification() -> Notification {
    with_installed(|c| c.stop_notification())
}

/// See [`JobControl::take_stop`].
pub(crate) fn take_stop(pid: ProcessId) -> bool {
    with_installed(|c| c.take_stop(pid))
}

/// See [`JobControl::continue_processes`].
pub(crate) fn continue_processes(target: JobTarget) -> Result<(), error::Error> {
    with_installed(|c| c.continue_processes(target))
}

/// See [`JobControl::check_signalable`].
pub(crate) fn check_signalable(target: JobTarget) -> Result<(), error::Error> {
    with_installed(|c| c.check_signalable(target))
}

/// See [`JobControl::kill`].
pub(crate) fn kill(target: JobTarget, signal: traps::TrapSignal) -> Result<(), error::Error> {
    with_installed(|c| c.kill(target, signal))
}

/// See [`JobControl::move_to_foreground`].
pub(crate) fn move_to_foreground(pgid: Option<ProcessId>) -> Result<(), error::Error> {
    with_installed(|c| c.move_to_foreground(pgid))
}

/// See [`JobControl::interrupt_notification`].
#[allow(
    dead_code,
    reason = "used by the platforms whose signals are the embedder's"
)]
pub(crate) fn interrupt_notification() -> Notification {
    with_installed(|c| c.interrupt_notification())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Whether `future` is done after one poll.
    fn ready(mut future: Notification) -> bool {
        let mut cx = Context::from_waker(Waker::noop());
        matches!(future.as_mut().poll(&mut cx), Poll::Ready(()))
    }

    /// With no hook, each request does what a platform without job control does: nothing
    /// stops or interrupts, continuing, checking and killing are unsupported, and moving the
    /// terminal does nothing.
    #[test]
    fn without_a_hook_requests_act_as_the_stubs() {
        let none = NoJobControl;
        let target = JobTarget::Group(12);
        assert!(!ready(none.stop_notification()));
        assert!(!ready(none.interrupt_notification()));
        assert!(!none.take_stop(12));
        for result in [
            none.continue_processes(target),
            none.check_signalable(target),
            none.kill(target, traps::TrapSignal::Exit),
        ] {
            assert!(
                matches!(
                    result.as_ref().map_err(error::Error::kind),
                    Err(error::ErrorKind::NotSupportedOnThisPlatform(_))
                ),
                "{result:?}"
            );
        }
        assert!(none.move_to_foreground(Some(12)).is_ok());
        assert!(none.move_to_foreground(None).is_ok());
        // Sumi patch 11: no hook, no echo to turn off (so `read -s` refuses).
        assert!(none.terminal_echo().is_err());
        assert!(none.set_terminal_echo(false).is_err());
    }

    /// Records what it's asked; every process has stopped once.
    #[derive(Default)]
    struct Recording {
        asked: Mutex<Vec<String>>,
        stopped: Mutex<Vec<ProcessId>>,
    }

    impl Recording {
        fn note(&self, what: String) {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(what);
        }
    }

    impl JobControl for Recording {
        fn stop_notification(&self) -> Notification {
            Box::pin(std::future::ready(()))
        }

        fn take_stop(&self, pid: ProcessId) -> bool {
            let mut stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
            if stopped.contains(&pid) {
                return false;
            }
            stopped.push(pid);
            true
        }

        fn continue_processes(&self, target: JobTarget) -> Result<(), error::Error> {
            self.note(format!("continue {target:?}"));
            Ok(())
        }

        fn check_signalable(&self, target: JobTarget) -> Result<(), error::Error> {
            self.note(format!("check {target:?}"));
            Ok(())
        }

        fn kill(&self, target: JobTarget, _signal: traps::TrapSignal) -> Result<(), error::Error> {
            self.note(format!("kill {target:?}"));
            Ok(())
        }

        fn move_to_foreground(&self, pgid: Option<ProcessId>) -> Result<(), error::Error> {
            self.note(format!("foreground {pgid:?}"));
            Ok(())
        }

        fn interrupt_notification(&self) -> Notification {
            Box::pin(std::future::ready(()))
        }
    }

    /// An installed hook gets every request, as made; the crate's own entry points reach it.
    /// (This is the only test in the crate that installs one.)
    #[test]
    #[allow(clippy::panic_in_result_fn, reason = "assertions in a fallible test")]
    fn an_installed_hook_gets_every_request() -> Result<(), error::Error> {
        let hook = Arc::new(Recording::default());
        set_job_control(hook.clone());

        assert!(ready(stop_notification()));
        assert!(ready(interrupt_notification()));
        assert!(take_stop(7));
        assert!(!take_stop(7), "a stop is taken once");
        continue_processes(JobTarget::Group(7))?;
        check_signalable(JobTarget::Process(8))?;
        kill(JobTarget::Group(7), traps::TrapSignal::Exit)?;
        move_to_foreground(Some(7))?;
        move_to_foreground(None)?;

        let asked = hook.asked.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            *asked,
            [
                "continue Group(7)",
                "check Process(8)",
                "kill Group(7)",
                "foreground Some(7)",
                "foreground None",
            ]
        );
        Ok(())
    }
}
