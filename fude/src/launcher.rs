//! Fude's process launcher: the seam where Sumi will start programs.
//!
//! For now it wraps another launcher (brush's default one on the host) and
//! records every request it hands on. In phase 7 the Sumi launcher goes here.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_core::extensions::ProcessLauncher;
use brush_core::processes::{ChildProcess, LaunchRequest};

/// How a launch was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchKind {
    /// A child process (`ProcessLauncher::spawn`).
    Spawn,
    /// Replacing the shell, for `exec` (`ProcessLauncher::exec`).
    Exec,
}

/// What Fude recorded about one launch request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRecord {
    /// Spawn or exec.
    pub kind: LaunchKind,
    /// The program as the shell resolved it.
    pub program: PathBuf,
    /// What the program sees as `argv[0]`.
    pub argv0: String,
    /// The arguments after `argv[0]`.
    pub args: Vec<String>,
    /// The directory it starts in.
    pub working_dir: PathBuf,
}

impl LaunchRecord {
    fn new(kind: LaunchKind, request: &LaunchRequest) -> Self {
        Self {
            kind,
            program: request.program.clone(),
            argv0: request.argv0.clone(),
            args: request.args.clone(),
            working_dir: request.working_dir.clone(),
        }
    }
}

/// A shared, append-only list of launch records. Clones share the list.
#[derive(Clone, Debug, Default)]
pub struct LaunchLog(Arc<Mutex<Vec<LaunchRecord>>>);

impl LaunchLog {
    fn push(&self, record: LaunchRecord) {
        // A poisoned lock only means another thread panicked mid-push; the
        // list itself is still sound, so keep recording.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }

    /// Returns a copy of everything recorded so far, oldest first.
    #[must_use]
    pub fn records(&self) -> Vec<LaunchRecord> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Wraps a [`ProcessLauncher`], recording each request before handing it on.
/// With `echo` set it also prints each one to standard error (`FUDE_LOG_LAUNCHES=1`).
#[derive(Clone, Default)]
pub struct LoggingLauncher<L> {
    inner: L,
    log: LaunchLog,
    echo: bool,
}

impl<L: ProcessLauncher> LoggingLauncher<L> {
    /// Wraps `inner`, recording into `log`.
    #[must_use]
    pub const fn new(inner: L, log: LaunchLog, echo: bool) -> Self {
        Self { inner, log, echo }
    }

    /// The log this launcher records into.
    #[must_use]
    pub const fn log(&self) -> &LaunchLog {
        &self.log
    }

    fn record(&self, kind: LaunchKind, request: &LaunchRequest) {
        let record = LaunchRecord::new(kind, request);
        if self.echo {
            eprintln!(
                "fude: {:?} {} {:?}",
                record.kind,
                record.program.display(),
                record.args
            );
        }
        self.log.push(record);
    }
}

impl<L: ProcessLauncher> ProcessLauncher for LoggingLauncher<L> {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        self.record(LaunchKind::Spawn, &request);
        self.inner.spawn(request)
    }

    fn exec(&self, request: LaunchRequest) -> std::io::Error {
        self.record(LaunchKind::Exec, &request);
        self.inner.exec(request)
    }
}
