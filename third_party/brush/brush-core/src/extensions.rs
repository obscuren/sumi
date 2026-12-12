//! Definition of shell behavior traits and defaults.

use crate::{
    Shell, error, extensions,
    processes::{ChildProcess, LaunchRequest},
    sys,
    tasks::TaskHandle,
};

/// Trait for static shell extensions. Collects all associated types needed to
/// instantiate a shell into a single containing struct.
pub trait ShellExtensions: Clone + Default + Send + Sync + 'static {
    /// Type of the error behavior implementation.
    type ErrorFormatter: ErrorFormatter;
    /// Type of the process launcher implementation.
    type ProcessLauncher: ProcessLauncher;
    /// Type of the task spawner implementation.
    type TaskSpawner: TaskSpawner;
}

/// Shell extensions implementation constructed from component types.
#[derive(Clone, Default)]
pub struct ShellExtensionsImpl<
    EF: ErrorFormatter = DefaultErrorFormatter,
    PL: ProcessLauncher = DefaultProcessLauncher,
    TS: TaskSpawner = DefaultTaskSpawner,
> {
    _marker: std::marker::PhantomData<(EF, PL, TS)>,
}

impl<EF: ErrorFormatter, PL: ProcessLauncher, TS: TaskSpawner> ShellExtensions
    for ShellExtensionsImpl<EF, PL, TS>
{
    type ErrorFormatter = EF;
    type ProcessLauncher = PL;
    type TaskSpawner = TS;
}

/// Default shell extensions implementation.
/// This is a type alias for the most common shell configuration.
pub type DefaultShellExtensions = ShellExtensionsImpl;

/// Trait for defining shell error behaviors.
pub trait ErrorFormatter: Clone + Default + Send + Sync + 'static {
    /// Format the given error for display within the context of the provided shell.
    ///
    /// # Arguments
    ///
    /// * `error` - The error to format
    /// * `shell` - The shell context in which the error occurred.
    fn format_error(
        &self,
        error: &error::Error,
        shell: &Shell<impl extensions::ShellExtensions>,
    ) -> String {
        let _ = shell;
        std::format!("error: {error:#}\n")
    }
}

/// Default shell error behavior implementation.
#[derive(Clone, Default)]
pub struct DefaultErrorFormatter;

impl ErrorFormatter for DefaultErrorFormatter {}

/// Trait for launching the processes a shell runs.
///
/// These are the external programs that commands resolve to, once the shell has
/// set up everything they start with. A host provides its own launcher to launch
/// them some other way (e.g., in a sandbox, or where the platform can't start
/// processes).
///
/// # Limitations
///
/// Only processes the [`DefaultProcessLauncher`] starts (including for a host's
/// launcher that hands a request on to it) are native children of the shell.
/// Those a host's launcher makes itself, with [`ChildProcess::from_future`],
/// have no process ID, and so take no part in job control:
///
/// * `$!` expands to nothing for them, and `jobs -p` has no ID to list.
/// * `kill` can't signal them, and they can't be stopped (e.g., with Ctrl-Z) or
///   continued. The shell can only drop them, if [`LaunchRequest::kill_on_drop`]
///   asks it to.
/// * The shell doesn't forward signals to them: Ctrl-C reaches one only if it's
///   in the terminal's foreground process group. Waiting for one ends only when
///   its future does.
/// * They have no process group for others to join: under job control, each
///   pipeline stage after the first is asked to run in the shell's group
///   ([`ProcessGroup::Inherit`](crate::processes::ProcessGroup::Inherit)), not
///   the first stage's.
pub trait ProcessLauncher: Clone + Default + Send + Sync + 'static {
    /// Starts a process.
    ///
    /// The error starting it decides what the shell reports: one of kind
    /// [`std::io::ErrorKind::NotFound`] means the command could not be found
    /// (status 127); any other, that it could not be executed (status 126).
    ///
    /// Once started, the process's result is that of the future it was made
    /// from. If that future fails, the shell reports the error as it would any
    /// error running a command, and the command's status is 1.
    ///
    /// # Arguments
    ///
    /// * `request` - The process to start.
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error>;

    /// Replaces the shell's process with a new one, for `exec`. Returns only if
    /// that fails, with the reason why.
    ///
    /// By default, it fails as unsupported.
    ///
    /// # Arguments
    ///
    /// * `request` - The process to replace the shell's with.
    fn exec(&self, request: LaunchRequest) -> std::io::Error {
        let _ = request;
        std::io::ErrorKind::Unsupported.into()
    }

    /// The shell's state as shell text, for an `&` list (its text `list`) run in a process
    /// of its own through the job-control hook's
    /// [`launch_list`](crate::jobcontrol::JobControl::launch_list) (Sumi patch 10).
    ///
    /// By default `None`: the launcher writes none, and the list runs as a task of the
    /// shell's own. `Some(Err(line))`: this list cannot leave the shell (`line` says why; the
    /// shell shows it and runs the list as a task).
    ///
    /// # Arguments
    ///
    /// * `shell` - The shell whose state the list starts with.
    /// * `list` - The list's text.
    fn list_prelude(
        &self,
        shell: &Shell<impl extensions::ShellExtensions>,
        list: &str,
    ) -> Option<Result<String, String>> {
        let _ = (shell, list);
        None
    }
}

/// Default process launcher implementation: launches native processes, where
/// the platform can start them. Elsewhere (e.g., on wasm), every launch fails as
/// unsupported.
#[derive(Clone, Default)]
pub struct DefaultProcessLauncher;

impl ProcessLauncher for DefaultProcessLauncher {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        sys::process::spawn(request)
    }

    fn exec(&self, request: LaunchRequest) -> std::io::Error {
        sys::process::exec(request)
    }
}

/// Trait for starting the tasks a shell runs concurrently with itself (e.g.,
/// pipeline stages, asynchronous lists, and command and process substitutions).
///
/// By default, they run on tokio's runtime with [`tokio::spawn`], which needs
/// tokio to be driving the thread. A host provides its own spawner when
/// something else drives it: for example, a WASI 0.3 component, whose async
/// imports only make progress under the component's own executor, can start the
/// shell's tasks with [`tokio::task::spawn_local`] on a
/// [`tokio::task::LocalSet`] it drives from that executor.
pub trait TaskSpawner: Clone + Default + Send + Sync + 'static {
    /// Starts running a future concurrently with the caller.
    ///
    /// # Arguments
    ///
    /// * `future` - The future to run.
    fn spawn<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static;

    /// Starts running a future that may block the thread it runs on (e.g., with
    /// synchronous I/O), so that it doesn't hold up the caller where it can be
    /// avoided. The returned future yields the task's handle once the caller may
    /// go on: right away if the task runs elsewhere, or once it has finished if
    /// it can only run on the caller's thread.
    ///
    /// # Arguments
    ///
    /// * `future` - The future to run.
    fn spawn_blocking<F>(
        &self,
        future: F,
    ) -> impl Future<Output = TaskHandle<F::Output>> + Send + use<Self, F>
    where
        F: Future + Send + 'static,
        F::Output: Send + Sync + 'static;

    /// Whether the shell has room to call a shell function, asked as each call is entered
    /// (Sumi patch 13). A deeper call runs on the stack of the thread that makes it, and the
    /// threads are the spawner's: an embedder whose threads' stacks are paid as they are
    /// touched, from a budget all of them share, refuses a call the budget has no room for, so
    /// that a runaway recursion fails its command where it would otherwise end the shell.
    /// `max_function_call_depth` bounds one chain of calls; this bounds all of them together,
    /// on every thread, whatever earlier calls left touched.
    ///
    /// By default every call has room.
    ///
    /// # Errors
    ///
    /// Why the call is refused; the call then fails with
    /// [`ErrorKind::FunctionCallRefused`](crate::ErrorKind::FunctionCallRefused).
    fn room_for_call(&self) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Default task spawner implementation: runs tasks on tokio's runtime, with
/// blocking tasks on threads of their own where the platform has them.
#[derive(Clone, Default)]
pub struct DefaultTaskSpawner;

impl TaskSpawner for DefaultTaskSpawner {
    fn spawn<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        sys::tasks::spawn(future)
    }

    fn spawn_blocking<F>(
        &self,
        future: F,
    ) -> impl Future<Output = TaskHandle<F::Output>> + Send + use<F>
    where
        F: Future + Send + 'static,
        F::Output: Send + Sync + 'static,
    {
        sys::tasks::spawn_blocking(future)
    }
}

/// Trait for placeholder behavior (stub for future extension).
pub trait PlaceholderBehavior: Clone + Default + Send + Sync + 'static {}

/// Default placeholder implementation.
#[derive(Clone, Default)]
pub struct DefaultPlaceholder;

impl PlaceholderBehavior for DefaultPlaceholder {}
