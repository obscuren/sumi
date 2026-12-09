//! Fude's process launcher: the seam where Sumi will start programs.
//!
//! On the host it wraps another launcher (brush's default one) and:
//! - records every request in a [`LaunchLog`] (and prints it with
//!   `FUDE_LOG_LAUNCHES=1`);
//! - tracks the processes a peek starts, so a peek cut short can stop them;
//! - applies narrowing (`only`, and the user's `always` rules): on the host it
//!   records what the program would get and says it isn't enforced.
//!
//! On Sumi the inner launcher is [`crate::sumi::SumiLauncher`] (plan 7e), which enforces the
//! narrowing (Task 4): this launcher hands it on as [`ONLY_VAR`], whichever way it came (an
//! `only`, or a rule), and the inner one takes it out before the program starts.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_core::extensions::ProcessLauncher;
use brush_core::openfiles::OpenFiles;
use brush_core::processes::{ChildProcess, LaunchRequest};

use crate::builtins::HasPolicy;
use crate::narrow::{self, Narrowing, ONLY_VAR, SharedPolicy};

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
    /// What it was narrowed to (not enforced on the host), if anything.
    pub narrowing: Option<Narrowing>,
    /// Whether that came from a rule (`always`) rather than `only`.
    pub by_rule: bool,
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
    policy: SharedPolicy,
}

impl<L: ProcessLauncher> FudeLauncher<L> {
    /// Wraps `inner`, recording into `log`; with `echo`, also prints each launch.
    #[must_use]
    pub fn new(inner: L, log: LaunchLog, echo: bool) -> Self {
        Self { inner, log, echo, shared: Arc::default(), policy: SharedPolicy::default() }
    }

    /// The log this launcher records into.
    #[must_use]
    pub const fn log(&self) -> &LaunchLog {
        &self.log
    }

    /// Takes Fude's own markers out of the request, works out its narrowing,
    /// and records it. Returns the peek id, if any.
    fn prepare(&self, kind: LaunchKind, request: &mut LaunchRequest) -> Option<u64> {
        let mut peek = None;
        let mut only = None;
        request.env.retain(|(name, value)| {
            if name == PEEK_VAR {
                peek = value.parse().ok();
                false
            } else if name == ONLY_VAR {
                only = Narrowing::decode(value);
                false
            } else {
                true
            }
        });
        // An explicit `only` wins; otherwise the user's rule for this command.
        let by_rule = only.is_none();
        let mut notice = None;
        let narrowing = only.or_else(|| {
            let policy = narrow::lock(&self.policy);
            let rule = policy.rule_for(&request.argv0)?;
            let n = policy.resolve(&rule.items, &request.working_dir).ok()?;
            // Never pretend: say each time a rule would have applied.
            #[cfg(not(target_os = "sumi"))]
            {
                notice = Some(format!(
                    "fude: {}: rule `always {} = {}` not enforced on this host (on Sumi it would get {})\n",
                    request.argv0,
                    rule.commands.join(" "),
                    rule.items.join(" "),
                    n.describe()
                ));
            }
            // On Sumi it is enforced; only the network waits.
            #[cfg(target_os = "sumi")]
            if n.net {
                notice = Some(format!("fude: {}: {}\n", request.argv0, narrow::NET_WAITS));
            }
            Some(n)
        });
        // The Sumi launcher enforces it: it gets the narrowing, the program does not.
        #[cfg(target_os = "sumi")]
        if let Some(n) = &narrowing {
            request.env.push((ONLY_VAR.to_owned(), n.encode()));
        }
        // The notice goes where the command's own errors go; a peek stays quiet.
        if let (Some(text), None) = (notice, peek)
            && let Some(mut err) = request.open_files.remove_fd(OpenFiles::STDERR_FD)
        {
            let _ = std::io::Write::write_all(&mut err, text.as_bytes());
            let _ = std::io::Write::flush(&mut err);
            request.open_files.set_fd(OpenFiles::STDERR_FD, err);
        }
        let record = LaunchRecord {
            kind,
            program: request.program.clone(),
            argv0: request.argv0.clone(),
            args: request.args.clone(),
            working_dir: request.working_dir.clone(),
            peek: peek.is_some(),
            by_rule: by_rule && narrowing.is_some(),
            narrowing,
        };
        if self.echo {
            eprintln!("fude: {:?} {} {:?}", record.kind, record.program.display(), record.args);
        }
        self.log.push(record);
        peek
    }
}

impl<L> HasPolicy for FudeLauncher<L> {
    fn policy(&self) -> &SharedPolicy {
        &self.policy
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

/// Stops the process `pid` this launcher started.
#[cfg(target_os = "sumi")]
fn kill(pid: i32) {
    crate::sumi::kill(pid);
}

/// Stops the process `pid` this launcher started.
#[cfg(not(target_os = "sumi"))]
fn kill(pid: i32) {
    // SAFETY: kill(2) with a pid this launcher started; no memory is touched.
    // If the process already exited (and was reaped), this fails harmlessly
    // with ESRCH; brush reaps its children, so a reused pid is unlikely within
    // a peek's lifetime.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}
