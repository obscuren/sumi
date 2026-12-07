//! Fude's process launcher: the seam where Sumi will start programs.
//!
//! On the host it wraps another launcher (brush's default one) and:
//! - records every request in a [`LaunchLog`] (and prints it with
//!   `FUDE_LOG_LAUNCHES=1`);
//! - tracks the processes a peek starts, so a peek cut short can stop them.
//!
//! In phase 7 the Sumi launcher goes here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_core::extensions::ProcessLauncher;
use brush_core::processes::{ChildProcess, LaunchRequest};

/// The variable that marks launches made for a peek (stripped before launch).
pub const PEEK_VAR: &str = "__FUDE_PEEK";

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
    /// Whether it was started by a peek.
    pub peek: bool,
}

/// A shared, append-only list of launch records. Clones share the list.
#[derive(Clone, Debug, Default)]
pub struct LaunchLog(Arc<Mutex<Vec<LaunchRecord>>>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A poisoned lock only means another thread panicked mid-update; the data
    // is still usable here.
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl LaunchLog {
    fn push(&self, record: LaunchRecord) {
        lock(&self.0).push(record);
    }

    /// Returns a copy of everything recorded so far, oldest first.
    #[must_use]
    pub fn records(&self) -> Vec<LaunchRecord> {
        lock(&self.0).clone()
    }
}

/// Keeps track of the processes started for a run, so they can be stopped.
pub trait ProcessTracker: Send + Sync {
    /// Starts tracking a new run; launches whose environment has
    /// [`PEEK_VAR`] set to the returned id belong to it.
    fn begin(&self) -> u64;
    /// Ends tracking the run; with `kill`, stops its processes still running.
    fn end(&self, id: u64, kill: bool);
}

#[derive(Debug, Default)]
struct Shared {
    next_peek: u64,
    peeks: HashMap<u64, Vec<i32>>,
}

/// Fude's launcher: wraps a [`ProcessLauncher`] (clones share their state).
#[derive(Clone, Default)]
pub struct FudeLauncher<L> {
    inner: L,
    log: LaunchLog,
    echo: bool,
    shared: Arc<Mutex<Shared>>,
}

impl<L: ProcessLauncher> FudeLauncher<L> {
    /// Wraps `inner`, recording into `log`; with `echo`, also prints each launch.
    #[must_use]
    pub fn new(inner: L, log: LaunchLog, echo: bool) -> Self {
        Self { inner, log, echo, shared: Arc::default() }
    }

    /// The log this launcher records into.
    #[must_use]
    pub const fn log(&self) -> &LaunchLog {
        &self.log
    }

    /// Takes Fude's own markers out of the request; returns the peek id, if any.
    fn prepare(&self, kind: LaunchKind, request: &mut LaunchRequest) -> Option<u64> {
        let mut peek = None;
        request.env.retain(|(name, value)| {
            if name == PEEK_VAR {
                peek = value.parse().ok();
                false
            } else {
                true
            }
        });
        let record = LaunchRecord {
            kind,
            program: request.program.clone(),
            argv0: request.argv0.clone(),
            args: request.args.clone(),
            working_dir: request.working_dir.clone(),
            peek: peek.is_some(),
        };
        if self.echo {
            eprintln!("fude: {:?} {} {:?}", record.kind, record.program.display(), record.args);
        }
        self.log.push(record);
        peek
    }
}

impl<L: ProcessLauncher> ProcessLauncher for FudeLauncher<L> {
    fn spawn(&self, mut request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        let peek = self.prepare(LaunchKind::Spawn, &mut request);
        let child = self.inner.spawn(request)?;
        if let (Some(id), Some(pid)) = (peek, child.pid()) {
            let mut shared = lock(&self.shared);
            match shared.peeks.get_mut(&id) {
                Some(pids) => pids.push(pid),
                // The peek already ended: don't let this one outlive it.
                None => kill(pid),
            }
        }
        Ok(child)
    }

    fn exec(&self, mut request: LaunchRequest) -> std::io::Error {
        if self.prepare(LaunchKind::Exec, &mut request).is_some() {
            // A peek never replaces the shell.
            return std::io::ErrorKind::Unsupported.into();
        }
        self.inner.exec(request)
    }
}

impl<L: ProcessLauncher> ProcessTracker for FudeLauncher<L> {
    fn begin(&self) -> u64 {
        let mut shared = lock(&self.shared);
        shared.next_peek += 1;
        let id = shared.next_peek;
        shared.peeks.insert(id, Vec::new());
        id
    }

    fn end(&self, id: u64, kill_running: bool) {
        let pids = lock(&self.shared).peeks.remove(&id).unwrap_or_default();
        if kill_running {
            for pid in pids {
                kill(pid);
            }
        }
    }
}

fn kill(pid: i32) {
    // SAFETY: kill(2) with a pid this launcher started; no memory is touched.
    // If the process already exited (and was reaped), this fails harmlessly
    // with ESRCH; brush reaps its children, so a reused pid is unlikely within
    // a peek's lifetime.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}
