//! Job management

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::Display;

use futures::FutureExt;

use crate::ExecutionResult;
use crate::error;
use crate::jobcontrol::{self, JobTarget};
use crate::processes;
use crate::sys;
use crate::tasks;
use crate::trace_categories;
use crate::traps;

pub(crate) type JobResult = (Job, Result<ExecutionResult, error::Error>);

/// Manages the jobs that are currently managed by the shell.
#[derive(Default)]
pub struct JobManager {
    /// The jobs that are currently managed by the shell.
    pub jobs: Vec<Job>,

    /// The statuses of the last processes that ended in jobs no longer managed (Sumi patch 17).
    pub remembered: Remembered,
}

/// The order processes ended in, across every job (Sumi patch 17): the newest of two ended
/// processes with one ID (a reused ID) is the one `wait PID` answers for.
static ENDED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_seq() -> u64 {
    ENDED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// How many ended processes' statuses are remembered (Sumi patch 17).
pub const REMEMBERED_MAX: usize = 64;

/// The statuses of the last [`REMEMBERED_MAX`] processes that ended, oldest dropped first, so
/// that `wait PID` still has a process's own status after its job was reported (Sumi
/// patch 17).
#[derive(Default, Clone, Debug)]
pub struct Remembered {
    /// Oldest first.
    ended: VecDeque<(sys::process::ProcessId, u8, u64)>,
}

impl Remembered {
    /// Remembers that process `pid` ended with `status`; the oldest of
    /// [`REMEMBERED_MAX`] is forgotten.
    pub fn remember(&mut self, pid: sys::process::ProcessId, status: u8) {
        self.remember_at(pid, status, next_seq());
    }

    fn remember_at(&mut self, pid: sys::process::ProcessId, status: u8, seq: u64) {
        self.ended.retain(|(p, ..)| *p != pid);
        if self.ended.len() == REMEMBERED_MAX {
            self.ended.pop_front();
        }
        self.ended.push_back((pid, status, seq));
    }

    fn get_at(&self, pid: sys::process::ProcessId) -> Option<(u8, u64)> {
        self.ended
            .iter()
            .rev()
            .find_map(|(p, status, seq)| (*p == pid).then_some((*status, *seq)))
    }

    /// The status process `pid` ended with, if it is remembered.
    pub fn get(&self, pid: sys::process::ProcessId) -> Option<u8> {
        self.get_at(pid).map(|(status, _)| status)
    }

    /// How many statuses are remembered.
    pub fn len(&self) -> usize {
        self.ended.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.ended.is_empty()
    }
}

/// Represents a task that is part of a job.
pub enum JobTask {
    /// An external process.
    External(processes::ChildProcess),
    /// An internal asynchronous task.
    Internal(tasks::TaskHandle<Result<ExecutionResult, error::Error>>),
}

/// Represents the result of waiting on a job task.
pub enum JobTaskWaitResult {
    /// The task has completed.
    Completed(ExecutionResult),
    /// The task was stopped.
    Stopped,
}

impl JobTask {
    /// Returns whether the task is an external process.
    pub const fn is_external(&self) -> bool {
        matches!(self, Self::External(_))
    }

    /// Waits for the task to complete. Returns the result of the wait.
    pub async fn wait(&mut self) -> Result<JobTaskWaitResult, error::Error> {
        match self {
            Self::External(process) => {
                let wait_result = process.wait().await?;
                match wait_result {
                    processes::ProcessWaitResult::Completed(result) => {
                        Ok(JobTaskWaitResult::Completed(result))
                    }
                    processes::ProcessWaitResult::Stopped => Ok(JobTaskWaitResult::Stopped),
                }
            }
            Self::Internal(handle) => Ok(JobTaskWaitResult::Completed(handle.await??)),
        }
    }

    /// Polls the task for completion. Returns `Some(result)` if the task has completed,
    /// or `None` if it is still running. The result is the execution result of the task.
    /// Behaves in a best-effort manner; if an internal error occurs during polling,
    /// it will return `None`.
    fn poll(&mut self) -> Option<Result<ExecutionResult, error::Error>> {
        match self {
            Self::External(process) => process.poll(),
            Self::Internal(handle) => {
                let checkable_handle = handle;
                checkable_handle.now_or_never().and_then(|r| r.ok())
            }
        }
    }
}

impl JobManager {
    /// Returns a new job manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a job to the job manager and marks it as the current job;
    /// returns an immutable reference to the job.
    ///
    /// # Arguments
    ///
    /// * `job` - The job to add.
    #[allow(
        clippy::missing_panics_doc,
        reason = "push() guarantees the vector length is >= 1"
    )]
    pub fn add_as_current(&mut self, mut job: Job) -> &Job {
        for j in &mut self.jobs {
            if matches!(j.annotation, JobAnnotation::Current) {
                j.annotation = JobAnnotation::Previous;
                break;
            }
        }

        let id = self.jobs.len() + 1;
        job.id = id;
        job.annotation = JobAnnotation::Current;
        self.jobs.push(job);

        #[allow(clippy::unwrap_used, reason = "we just pushed an element")]
        self.jobs.last().unwrap()
    }

    /// Returns the current job, if there is one.
    pub fn current_job(&self) -> Option<&Job> {
        self.jobs
            .iter()
            .find(|j| matches!(j.annotation, JobAnnotation::Current))
    }

    /// Returns a mutable reference to the current job, if there is one.
    pub fn current_job_mut(&mut self) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|j| matches!(j.annotation, JobAnnotation::Current))
    }

    /// Returns the previous job, if there is one.
    pub fn prev_job(&self) -> Option<&Job> {
        self.jobs
            .iter()
            .find(|j| matches!(j.annotation, JobAnnotation::Previous))
    }

    /// Returns a mutable reference to the previous job, if there is one.
    pub fn prev_job_mut(&mut self) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|j| matches!(j.annotation, JobAnnotation::Previous))
    }

    /// Tries to resolve the given job specification to a job.
    ///
    /// # Arguments
    ///
    /// * `job_spec` - The job specification to resolve.
    pub fn resolve_job_spec(&mut self, job_spec: &str) -> Option<&mut Job> {
        let remainder = job_spec.strip_prefix('%')?;

        match remainder {
            "%" | "+" => self.current_job_mut(),
            "-" => self.prev_job_mut(),
            s if s.chars().all(char::is_numeric) => {
                let id = s.parse::<usize>().ok()?;
                self.jobs.iter_mut().find(|j| j.id == id)
            }
            _ => {
                tracing::warn!(target: trace_categories::UNIMPLEMENTED, "unimplemented: job spec naming command: '{job_spec}'");
                None
            }
        }
    }

    /// The status process `pid` ended with, if it ended in a job (managed still, or
    /// remembered): Sumi patch 17.
    pub fn ended_status(&self, pid: sys::process::ProcessId) -> Option<u8> {
        // The newest ended process with that ID wins, listed or remembered.
        self.jobs
            .iter()
            .filter_map(|job| job.ended_at(pid))
            .chain(self.remembered.get_at(pid))
            .max_by_key(|(_, seq)| *seq)
            .map(|(status, _)| status)
    }

    /// Removes the job at `index`, remembering the statuses of its ended processes.
    fn remove_job(&mut self, index: usize) -> Job {
        let job = self.jobs.remove(index);
        for (pid, status, seq) in &job.ended {
            self.remembered.remember_at(*pid, *status, *seq);
        }
        job
    }

    /// Waits for all managed jobs to complete.
    pub async fn wait_all(&mut self) -> Result<Vec<Job>, error::Error> {
        for job in &mut self.jobs {
            // The caller wants the jobs, not their statuses: `wait` with no operands returns 0
            // whatever they were.
            let _ = job.wait().await?;
        }

        Ok(self.sweep_completed_jobs())
    }

    /// Polls all managed jobs for completion.
    pub fn poll(&mut self) -> Result<Vec<JobResult>, error::Error> {
        let mut results = Vec::with_capacity(self.jobs.len());

        let mut i = 0;
        while i != self.jobs.len() {
            if let Some(result) = self.jobs[i].poll_done()? {
                let job = self.remove_job(i);
                results.push((job, result));
            } else if matches!(self.jobs[i].state, JobState::Done) {
                // TODO(jobs): This is a workaround to remove jobs that are done but for which we
                // don't know what happened.
                results.push((self.remove_job(i), Ok(ExecutionResult::success())));
            } else {
                i += 1;
            }
        }

        Ok(results)
    }

    fn sweep_completed_jobs(&mut self) -> Vec<Job> {
        let mut completed_jobs = vec![];

        let mut i = 0;
        while i != self.jobs.len() {
            if self.jobs[i].tasks.is_empty() {
                completed_jobs.push(self.remove_job(i));
            } else {
                i += 1;
            }
        }

        completed_jobs
    }
}

/// Represents the current execution state of a job.
#[derive(Clone)]
pub enum JobState {
    /// Unknown state.
    Unknown,
    /// The job is running.
    Running,
    /// The job is stopped.
    Stopped,
    /// The job has completed.
    Done,
}

impl Display for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown => write!(f, "Unknown"),
            Self::Running => write!(f, "Running"),
            Self::Stopped => write!(f, "Stopped"),
            Self::Done => write!(f, "Done"),
        }
    }
}

/// Represents an annotation for a job.
#[derive(Clone)]
pub enum JobAnnotation {
    /// No annotation.
    None,
    /// The job is the current job.
    Current,
    /// The job is the previous job.
    Previous,
}

impl Display for JobAnnotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Padded to the width asked for, as `jobs` lines ask (`[1]+  Stopped`, bash's form;
        // Sumi patch 8).
        f.pad(match self {
            Self::None => "",
            Self::Current => "+",
            Self::Previous => "-",
        })
    }
}

/// Encapsulates a set of processes managed by the shell as a single unit.
pub struct Job {
    /// The tasks that make up the job.
    tasks: VecDeque<JobTask>,

    /// The annotation of the job (e.g., current, previous).
    annotation: JobAnnotation,

    /// The shell-internal ID of the job.
    pub id: usize,

    /// The command line of the job.
    pub command_line: String,

    /// The current operational state of the job.
    pub state: JobState,

    /// The processes of the job that ended, with the statuses they ended with (Sumi patch 17).
    ended: Vec<(sys::process::ProcessId, u8, u64)>,
}

impl Display for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}]{:3}{}\t{}",
            self.id, self.annotation, self.state, self.command_line
        )
    }
}

impl Job {
    /// Returns a new job object.
    ///
    /// # Arguments
    ///
    /// * `children` - The job's known child processes.
    /// * `command_line` - The command line of the job.
    /// * `state` - The current operational state of the job.
    pub(crate) fn new<I>(tasks: I, command_line: String, state: JobState) -> Self
    where
        I: IntoIterator<Item = JobTask>,
    {
        Self {
            id: 0,
            tasks: tasks.into_iter().collect(),
            annotation: JobAnnotation::None,
            command_line,
            state,
            ended: Vec::new(),
        }
    }

    /// Notes that `task` ended with `result`, if it is a process with an ID.
    fn note_ended(&mut self, pid: Option<sys::process::ProcessId>, result: &ExecutionResult) {
        if let Some(pid) = pid {
            self.ended
                .push((pid, u8::from(result.exit_code), next_seq()));
        }
    }

    /// The status process `pid` ended with, and when, if it is one of the job's and ended.
    fn ended_at(&self, pid: sys::process::ProcessId) -> Option<(u8, u64)> {
        self.ended
            .iter()
            .rev()
            .find_map(|(p, status, seq)| (*p == pid).then_some((*status, *seq)))
    }

    /// Waits for process `pid` of the job to end, and gives the status it ended with (Sumi
    /// patch 17); `None` if it is not one of the job's live processes. Its stop ends the wait
    /// with [`ExecutionResult::stopped`], as the job's does.
    pub async fn wait_process(
        &mut self,
        pid: sys::process::ProcessId,
    ) -> Result<Option<ExecutionResult>, error::Error> {
        let Some(index) = self
            .tasks
            .iter()
            .position(|task| matches!(task, JobTask::External(child) if child.pid() == Some(pid)))
        else {
            return Ok(None);
        };

        match self.tasks[index].wait().await? {
            JobTaskWaitResult::Completed(result) => {
                self.tasks.remove(index);
                self.note_ended(Some(pid), &result);
                if self.tasks.is_empty() {
                    self.state = JobState::Done;
                }
                Ok(Some(result))
            }
            JobTaskWaitResult::Stopped => {
                self.state = JobState::Stopped;
                Ok(Some(ExecutionResult::stopped()))
            }
        }
    }

    /// Returns a pid-style string for the job.
    pub fn to_pid_style_string(&self) -> String {
        let display_pid = self
            .representative_pid()
            .map_or(Cow::Borrowed("<pid unknown>"), |pid| {
                Cow::Owned(pid.to_string())
            });
        std::format!("[{}]{}\t{}", self.id, self.annotation, display_pid)
    }

    /// Returns the annotation of the job.
    pub fn annotation(&self) -> JobAnnotation {
        self.annotation.clone()
    }

    /// Returns the command name of the job.
    pub fn command_name(&self) -> &str {
        self.command_line
            .split_ascii_whitespace()
            .next()
            .unwrap_or_default()
    }

    /// Returns whether the job is the current job.
    pub const fn is_current(&self) -> bool {
        matches!(self.annotation, JobAnnotation::Current)
    }

    /// Returns whether the job is the previous job.
    pub const fn is_prev(&self) -> bool {
        matches!(self.annotation, JobAnnotation::Previous)
    }

    /// Polls whether the job has completed.
    pub fn poll_done(
        &mut self,
    ) -> Result<Option<Result<ExecutionResult, error::Error>>, error::Error> {
        let mut result: Option<Result<ExecutionResult, error::Error>> = None;

        tracing::debug!(target: trace_categories::JOBS, "Polling job {} for completion...", self.id);

        while !self.tasks.is_empty() {
            let task = &mut self.tasks[0];
            match task.poll() {
                Some(r) => {
                    let pid = match &self.tasks[0] {
                        JobTask::External(child) => child.pid(),
                        JobTask::Internal(_) => None,
                    };
                    if let Ok(done) = &r {
                        self.note_ended(pid, done);
                    }
                    self.tasks.remove(0);
                    result = Some(r);
                }
                None => {
                    return Ok(None);
                }
            }
        }

        tracing::debug!(target: trace_categories::JOBS, "Job {} has completed.", self.id);

        self.state = JobState::Done;

        Ok(result)
    }

    /// Waits for the job to complete.
    pub async fn wait(&mut self) -> Result<ExecutionResult, error::Error> {
        let mut result = ExecutionResult::success();

        while let Some(task) = self.tasks.back_mut() {
            let pid = match task {
                JobTask::External(child) => child.pid(),
                JobTask::Internal(_) => None,
            };
            match task.wait().await? {
                JobTaskWaitResult::Completed(execution_result) => {
                    result = execution_result;
                    self.note_ended(pid, &result);
                    self.tasks.pop_back();
                }
                JobTaskWaitResult::Stopped => {
                    self.state = JobState::Stopped;
                    return Ok(ExecutionResult::stopped());
                }
            }
        }

        self.state = JobState::Done;

        Ok(result)
    }

    /// Moves the job to execute in the background.
    pub fn move_to_background(&mut self) -> Result<(), error::Error> {
        self.continue_job()
    }

    /// Moves the job to execute in the foreground.
    pub fn move_to_foreground(&mut self) -> Result<(), error::Error> {
        // The job gets the terminal before it's continued, so that it doesn't find itself in the
        // background and stop again on reading from the terminal. (Without a terminal, as in a
        // script that enables job control, there's none to give it, and it's continued anyway.)
        // A launcher's job is the embedder's to move (Sumi patch 3).
        if self.is_launched() {
            // In turn, each before it's continued: beside a stage that is a function, each
            // stage is on its own (Sumi patch 23).
            for target in self.targets() {
                let (JobTarget::Group(id) | JobTarget::Process(id)) = target;
                if let Err(err) = jobcontrol::move_to_foreground(Some(id)) {
                    tracing::debug!(target: trace_categories::JOBS, "not giving job {} the terminal: {err}", self.id);
                }
                let continued = jobcontrol::continue_processes(target);
                if matches!(self.state, JobState::Stopped) {
                    continued?;
                }
            }
            self.state = JobState::Running;
            return Ok(());
        }
        if let Some(pgid) = self.own_process_group()
            && let Err(err) = sys::terminal::move_to_foreground(pgid)
        {
            tracing::debug!(target: trace_categories::JOBS, "not giving job {} the terminal: {err}", self.id);
        }

        self.continue_job()
    }

    /// Continues the job, and records it running.
    fn continue_job(&mut self) -> Result<(), error::Error> {
        if matches!(self.state, JobState::Stopped) {
            self.continue_processes()?;
            self.state = JobState::Running;
        } else {
            // As bash does for `fg`, continue it anyway: it may have been stopped without the
            // shell noticing yet (e.g., by reading from the terminal in the background).
            let _ = self.continue_processes();
        }

        Ok(())
    }

    /// Continues the job's stopped processes: all of its process groups, if it has any.
    fn continue_processes(&self) -> Result<(), error::Error> {
        if self.is_launched() {
            return self
                .targets()
                .into_iter()
                .try_for_each(jobcontrol::continue_processes);
        }
        let groups = self.own_process_groups();
        if !groups.is_empty() {
            groups
                .into_iter()
                .try_for_each(sys::signal::continue_process_group)
        } else if let Some(pid) = self.representative_pid() {
            sys::signal::continue_process(pid)
        } else {
            Err(error::ErrorKind::FailedToSendSignal.into())
        }
    }

    /// Checks whether the job can be signaled.
    pub fn check_signalable(&self) -> Result<(), error::Error> {
        if self.is_launched() {
            return jobcontrol::check_signalable(self.target()?);
        }
        if let Some(pgid) = self.own_process_group() {
            sys::signal::check_process_group_signalable(pgid)
        } else if let Some(pid) = self.representative_pid() {
            sys::signal::check_signalable(pid)
        } else {
            Err(error::ErrorKind::FailedToSendSignal.into())
        }
    }

    /// Kills the job: sends the signal to all of its process groups, if it has any. A job sent
    /// SIGTERM or SIGHUP is also continued, so that it acts on it if it's stopped.
    ///
    /// # Arguments
    ///
    /// * `signal` - The signal to send to the job.
    pub fn kill(&mut self, signal: traps::TrapSignal) -> Result<(), error::Error> {
        if self.is_launched() {
            for target in self.targets() {
                jobcontrol::kill(target, signal)?;
            }
        } else if self.own_process_group().is_some() {
            for pgid in self.own_process_groups() {
                sys::signal::kill_process_group(pgid, signal)?;
            }
        } else if let Some(pid) = self.representative_pid() {
            sys::signal::kill_process(pid, signal)?;
        } else {
            return Err(error::ErrorKind::FailedToSendSignal.into());
        }

        // As bash does, continue a stopped job sent SIGTERM or SIGHUP, so that it acts on it;
        // and one not known to be stopped, which may have stopped without the shell's noticing.
        if sys::signal::continue_stopped_on(signal) {
            self.continue_job()?;
        }

        Ok(())
    }

    /// Whether the job's processes are a launcher's, with IDs of its own
    /// ([`ChildProcess::with_id`](processes::ChildProcess::with_id)): job control reaches them
    /// through the embedder's hook, never the platform's signals (Sumi patch 3).
    fn is_launched(&self) -> bool {
        self.tasks.iter().any(|task| match task {
            JobTask::External(child) => child.is_launched(),
            JobTask::Internal(_) => false,
        })
    }

    /// What job control of the job is for: its process group, if it has one, or else its
    /// representative process.
    fn target(&self) -> Result<JobTarget, error::Error> {
        if let Some(pgid) = self.own_process_group() {
            Ok(JobTarget::Group(pgid))
        } else if let Some(pid) = self.representative_pid() {
            Ok(JobTarget::Process(pid))
        } else {
            Err(error::ErrorKind::FailedToSendSignal.into())
        }
    }

    /// All that job control of the job is for: each process group in it, and each process
    /// without one. More than one when a stage of its pipeline is a function, whose program has
    /// a group of its own (Sumi patch 23).
    fn targets(&self) -> Vec<JobTarget> {
        let mut targets = vec![];
        for task in &self.tasks {
            let JobTask::External(child) = task else {
                continue;
            };
            let target = child
                .pgid()
                .map(JobTarget::Group)
                .or_else(|| child.pid().map(JobTarget::Process));
            if let Some(target) = target
                && !targets.contains(&target)
            {
                targets.push(target);
            }
        }
        targets
    }

    /// Returns the process groups the job's processes are in, each once.
    fn own_process_groups(&self) -> Vec<sys::process::ProcessId> {
        let mut groups = vec![];
        for task in &self.tasks {
            if let JobTask::External(child) = task
                && let Some(pgid) = child.pgid()
                && !groups.contains(&pgid)
            {
                groups.push(pgid);
            }
        }
        groups
    }

    /// Returns the job's line for `jobs -l`: as its plain line, with its representative pid
    /// before its state (`[1]+  4242 Stopped\tsleep 9`). A job without one (a job run with
    /// `&` is the shell's own task) gets the plain line.
    pub fn to_long_string(&self) -> String {
        match self.representative_pid() {
            Some(pid) => std::format!(
                "[{}]{:<3}{} {}\t{}",
                self.id,
                self.annotation.to_string(),
                pid,
                self.state,
                self.command_line
            ),
            None => self.to_string(),
        }
    }

    /// Tries to retrieve a "representative" pid for the job.
    pub fn representative_pid(&self) -> Option<sys::process::ProcessId> {
        for task in &self.tasks {
            match task {
                JobTask::External(p) => {
                    if let Some(pid) = p.pid() {
                        return Some(pid);
                    }
                }
                JobTask::Internal(_) => (),
            }
        }
        None
    }

    /// The ID of the job's last process, if it has one (`$!` after `bg`; Sumi patch 10).
    pub fn last_pid(&self) -> Option<sys::process::ProcessId> {
        self.tasks.iter().rev().find_map(|task| match task {
            JobTask::External(child) => child.pid(),
            JobTask::Internal(_) => None,
        })
    }

    /// Whether process `pid` is one of the job's (`wait PID`; Sumi patch 10).
    pub fn has_process(&self, pid: sys::process::ProcessId) -> bool {
        self.tasks
            .iter()
            .any(|task| matches!(task, JobTask::External(child) if child.pid() == Some(pid)))
    }

    /// Tries to retrieve the process group ID (PGID) of the job: that of its own process group,
    /// if it has one, or else its representative pid.
    pub fn process_group_id(&self) -> Option<sys::process::ProcessId> {
        self.own_process_group()
            .or_else(|| self.representative_pid())
    }

    /// Returns the job's own process group, if it has one: under job control, its processes
    /// run in a group of their own, which needn't be led by the first of them.
    fn own_process_group(&self) -> Option<sys::process::ProcessId> {
        self.tasks.iter().find_map(|task| match task {
            JobTask::External(child) => child.pgid(),
            JobTask::Internal(_) => None,
        })
    }
}
