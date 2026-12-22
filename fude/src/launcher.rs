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
//!
//! Narrowing fails closed: an [`ONLY_VAR`] that doesn't decode, or a rule that doesn't
//! resolve, refuses the command; it never runs with everything. A rule's refusal is one plain
//! line on the command's stderr and status 126 (phase 7.6 spec §5.5.8: [`Rule::refusal`]),
//! never brush's `error: failed to execute command …`.
//!
//! [`Rule::refusal`]: crate::narrow::Rule::refusal

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_core::ExecutionResult;
#[cfg(not(target_os = "sumi"))]
use brush_core::extensions::DefaultProcessLauncher;
use brush_core::extensions::ProcessLauncher;
use brush_core::openfiles::OpenFiles;
use brush_core::processes::{ChildProcess, LaunchRequest};

use crate::builtins::HasPolicy;
use crate::narrow::{self, NO_NETWORK, Narrowing, ONLY_VAR, SharedPolicy, ShellView};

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

/// A launcher that can say what the shell's own view has: what a narrowed program can be
/// given. Asked only where narrowing is enforced ([`FudeLauncher::handing_off`]).
pub trait HasView {
    /// What the shell's own view has now of what the narrowing `n` keeps unasked
    /// ([`ShellView::read`]).
    ///
    /// # Errors
    ///
    /// If that cannot be found out.
    fn shell_view(&self, n: &Narrowing) -> std::io::Result<ShellView>;
}

/// The host has no views.
#[cfg(not(target_os = "sumi"))]
impl HasView for DefaultProcessLauncher {
    fn shell_view(&self, _: &Narrowing) -> std::io::Result<ShellView> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[derive(Debug, Default)]
struct Shared {
    next_peek: u64,
    peeks: HashMap<u64, Vec<i32>>,
}

/// Fude's launcher: wraps a [`ProcessLauncher`] (clones share their state).
#[derive(Clone)]
pub struct FudeLauncher<L> {
    inner: L,
    log: LaunchLog,
    echo: bool,
    hand_off: bool,
    shared: Arc<Mutex<Shared>>,
    policy: SharedPolicy,
}

impl<L: ProcessLauncher + HasView> Default for FudeLauncher<L> {
    fn default() -> Self {
        Self::new(L::default(), LaunchLog::default(), false)
    }
}

impl<L: ProcessLauncher + HasView> FudeLauncher<L> {
    /// Wraps `inner`, recording into `log`; with `echo`, also prints each launch. On Sumi it
    /// hands each narrowing on to `inner` (see [`Self::handing_off`]).
    #[must_use]
    pub fn new(inner: L, log: LaunchLog, echo: bool) -> Self {
        Self {
            inner,
            log,
            echo,
            hand_off: cfg!(target_os = "sumi"),
            shared: Arc::default(),
            policy: SharedPolicy::default(),
        }
    }

    /// Whether to hand each launch's narrowing on to `inner` as [`ONLY_VAR`]: on Sumi always,
    /// since the inner launcher enforces it; elsewhere only to test the hand-off, and what
    /// Fude says where narrowing is enforced.
    #[must_use]
    pub const fn handing_off(mut self, on: bool) -> Self {
        self.hand_off = on;
        self
    }

    /// The log this launcher records into.
    #[must_use]
    pub const fn log(&self) -> &LaunchLog {
        &self.log
    }

    /// Takes Fude's own markers out of the request, works out its narrowing,
    /// and records it. Returns the peek id, if any, or that the user's rule for the command
    /// refused it ([`Prepared::Refused`]: its line is on the command's stderr already, unless a
    /// peek asked).
    ///
    /// # Errors
    ///
    /// When an [`ONLY_VAR`] doesn't decode, or when what the shell's own view has cannot be
    /// found out, where narrowing is enforced (a peek leaves that to the inner launcher). The
    /// command is then not started.
    fn prepare(&self, kind: LaunchKind, request: &mut LaunchRequest) -> std::io::Result<Prepared> {
        let mut peek = None;
        let mut only = None;
        request.env.retain(|(name, value)| {
            if name == PEEK_VAR {
                peek = value.parse().ok();
                false
            } else if name == ONLY_VAR {
                only = Some(value.clone());
                false
            } else {
                true
            }
        });
        let only = only
            .map(|value| {
                Narrowing::decode(&value).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("only: {ONLY_VAR} does not say what to give; not started"),
                    )
                })
            })
            .transpose()?;
        // An explicit `only` (or `__FUDE_ONLY` value) wins; otherwise the user's rule for this
        // command.
        let by_rule = only.is_none();
        let mut notice = None;
        let narrowing = match only {
            Some(n) => {
                // It replaces the command's rule rather than narrowing it further: say so.
                if let Some(rule) = narrow::lock(&self.policy).rule_for(&request.argv0) {
                    notice = Some(format!(
                        "fude: {}: this narrowing replaces the rule `always {} = {}` for this run\n",
                        request.argv0,
                        rule.commands.join(" "),
                        rule.items.join(" ")
                    ));
                }
                Some(n)
            }
            None => match self.by_rule(request, &mut notice) {
                Ok(n) => n,
                Err(line) => {
                    // Not run, and said plainly where its own errors go (a peek stays quiet).
                    if peek.is_none() {
                        say(request, Some(&line));
                    }
                    return Ok(Prepared::Refused);
                }
            },
        };
        // The Sumi launcher enforces it: it gets the narrowing, the program does not.
        if self.hand_off
            && let Some(n) = &narrowing
        {
            // The inner launcher reads the view for itself, but not knowing whether a rule
            // narrows the command. So it is read here too, to name what narrows it when the
            // view cannot be read or has no network. A peek says nothing, so not for one.
            if peek.is_none() {
                let who = if by_rule {
                    format!("fude: {}", request.argv0)
                } else {
                    String::from("only")
                };
                let shell = self
                    .shell_view(n)
                    .map_err(|e| std::io::Error::new(e.kind(), format!("{who}: {e}")))?;
                if n.lacks_network(&shell) {
                    let _ = writeln!(notice.get_or_insert_default(), "{who}: {NO_NETWORK}");
                }
            }
            request.env.push((ONLY_VAR.to_owned(), n.encode()));
        }
        // The notice goes where the command's own errors go; a peek stays quiet.
        if peek.is_none() {
            say(request, notice.as_deref());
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
            eprintln!(
                "fude: {:?} {} {:?}",
                record.kind,
                record.program.display(),
                record.args
            );
        }
        self.log.push(record);
        Ok(Prepared::Go(peek))
    }

    /// The narrowing the user's rule for this command gives, if there is a rule, with the
    /// notice to print for it.
    ///
    /// # Errors
    ///
    /// The line to print ([`narrow::Rule::refusal`]) when the rule cannot be applied (an
    /// unknown or self-referencing profile, a folder or file it names that is not there): a
    /// rule that can't be applied refuses the command, never runs it with everything.
    fn by_rule(
        &self,
        request: &LaunchRequest,
        notice: &mut Option<String>,
    ) -> Result<Option<Narrowing>, String> {
        let policy = narrow::lock(&self.policy);
        let Some(rule) = policy.rule_for(&request.argv0) else {
            return Ok(None);
        };
        let n = policy
            .resolve_existing(&rule.items, &request.working_dir)
            .map_err(|cause| rule.refusal(&request.argv0, &cause))?;
        // Never pretend: say each time a rule would have applied.
        if !self.hand_off {
            *notice = Some(format!(
                "fude: {}: rule `always {} = {}` not enforced on this host (on Sumi it would get {})\n",
                request.argv0,
                rule.commands.join(" "),
                rule.items.join(" "),
                n.describe()
            ));
        }
        Ok(Some(n))
    }
}

/// What [`FudeLauncher::prepare`] found.
enum Prepared {
    /// Start it; the peek it belongs to, if any.
    Go(Option<u64>),
    /// The user's rule for the command cannot be applied: not started (status 126).
    Refused,
}

/// Writes `text`, if any, to the request's stderr: where the command's own errors go.
fn say(request: &mut LaunchRequest, text: Option<&str>) {
    if let Some(text) = text
        && let Some(mut err) = request.open_files.remove_fd(OpenFiles::STDERR_FD)
    {
        let _ = std::io::Write::write_all(&mut err, text.as_bytes());
        let _ = std::io::Write::flush(&mut err);
        request.open_files.set_fd(OpenFiles::STDERR_FD, err);
    }
}

impl<L: HasView> HasView for FudeLauncher<L> {
    fn shell_view(&self, n: &Narrowing) -> std::io::Result<ShellView> {
        self.inner.shell_view(n)
    }
}

impl<L: HasView> HasPolicy for FudeLauncher<L> {
    fn policy(&self) -> &SharedPolicy {
        &self.policy
    }

    fn enforces(&self) -> bool {
        self.hand_off
    }
}

impl<L: ProcessLauncher + HasView> ProcessLauncher for FudeLauncher<L> {
    fn spawn(&self, mut request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        let peek = match self.prepare(LaunchKind::Spawn, &mut request)? {
            Prepared::Go(peek) => peek,
            Prepared::Refused => {
                return Ok(ChildProcess::from_future(std::future::ready(Ok(
                    ExecutionResult::new(narrow::REFUSED_STATUS),
                ))));
            }
        };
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

    /// The inner launcher's prelude for an `&` list's Fude (phase 7.6 Task 5d), with the
    /// `profile`s and `always` rules first ([`crate::sumi::prelude::policy_text`]): a program
    /// the list starts is narrowed as one this shell starts.
    fn list_prelude(
        &self,
        shell: &brush_core::Shell<impl brush_core::ShellExtensions>,
        list: &str,
    ) -> Option<Result<String, String>> {
        let prelude = self.inner.list_prelude(shell, list)?;
        Some(prelude.and_then(|prelude| {
            let policy = crate::sumi::prelude::policy_text(&narrow::lock(&self.policy))
                .map_err(|e| e.line())?;
            Ok(policy + &prelude)
        }))
    }

    fn exec(&self, mut request: LaunchRequest) -> std::io::Error {
        match self.prepare(LaunchKind::Exec, &mut request) {
            Err(e) => e,
            // Its line is said; the shell stays.
            Ok(Prepared::Refused) => std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "not run: its rule cannot be applied",
            ),
            // A peek never replaces the shell.
            Ok(Prepared::Go(Some(_))) => std::io::ErrorKind::Unsupported.into(),
            Ok(Prepared::Go(None)) => self.inner.exec(request),
        }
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
