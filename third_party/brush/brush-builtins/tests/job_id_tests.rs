//! Sumi patch 3: job IDs for a launcher's children, and job control of them through the
//! embedder's job-control hook (`brush_core::jobcontrol`, Sumi patch 2).
//!
//! A launcher that starts processes the system doesn't (Sumi's, which spawns into jobs) gives
//! each child the IDs it knows it by with `ChildProcess::with_id`; the shell then reports them
//! (`jobs -l`, `$!`), groups a pipeline's stages under its leader's, and stops, continues and
//! foregrounds them through the hook, never through the platform's signals.
//!
//! One hook serves the whole test binary (it's process-wide, as signals are); each test uses
//! IDs of its own.

#![cfg(test)]
#![allow(clippy::panic_in_result_fn)]

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context as _, Result};
use brush_builtins::{BuiltinSet, ShellBuilderExt as _};
use brush_core::{
    ExecutionResult,
    extensions::{DefaultErrorFormatter, ProcessLauncher, ShellExtensionsImpl},
    jobcontrol::{JobControl, JobTarget},
    processes::{ChildProcess, LaunchRequest, ProcessGroup},
};
use std::future::Future;
use std::pin::Pin;

/// What the fake hook was asked, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Continue(JobTarget),
    Foreground(Option<i32>),
    Kill(JobTarget, String),
}

/// The test binary's job-control hook: it stops the processes it's told to at their start,
/// and a continued process exits with 7. As the hook's contract asks, a continue or a kill
/// reaches every process of a group and drops their stops not yet taken.
#[derive(Default)]
struct FakeControl {
    /// Processes stopped and not yet asked about.
    stops: Mutex<HashSet<i32>>,
    /// The group each process is in, if any, by ID.
    groups: Mutex<HashMap<i32, i32>>,
    /// How to end each running process, by ID.
    exits: Mutex<HashMap<i32, tokio::sync::oneshot::Sender<ExecutionResult>>>,
    /// What it was asked, by the first process ID of each test.
    calls: Mutex<Vec<Call>>,
}

impl FakeControl {
    /// The processes `target` names: a group's members, or the one process.
    fn members(&self, target: JobTarget) -> Vec<i32> {
        match target {
            JobTarget::Process(pid) => vec![pid],
            JobTarget::Group(pgid) => self
                .groups
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, group)| **group == pgid)
                .map(|(pid, _)| *pid)
                .collect(),
        }
    }

    /// Drops `target`'s pending stops and ends its processes with `status`.
    fn end(&self, target: JobTarget, status: u8) {
        for pid in self.members(target) {
            self.stops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pid);
            let exit = self
                .exits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pid);
            if let Some(exit) = exit {
                let _ = exit.send(ExecutionResult::new(status));
            }
        }
    }

    fn calls_about(&self, pid: i32) -> Vec<Call> {
        let calls = self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        calls
            .iter()
            .filter(|c| match c {
                Call::Continue(JobTarget::Process(p) | JobTarget::Group(p))
                | Call::Kill(JobTarget::Process(p) | JobTarget::Group(p), _) => *p == pid,
                Call::Foreground(p) => *p == Some(pid),
            })
            .cloned()
            .collect()
    }
}

impl JobControl for FakeControl {
    fn stop_notification(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        // Stops are made at spawn, before any wait: never one to wait for.
        Box::pin(std::future::pending())
    }

    fn take_stop(&self, pid: i32) -> bool {
        self.stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&pid)
    }

    fn continue_processes(&self, target: JobTarget) -> Result<(), brush_core::Error> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Call::Continue(target));
        self.end(target, 7);
        Ok(())
    }

    fn kill(
        &self,
        target: JobTarget,
        signal: brush_core::traps::TrapSignal,
    ) -> Result<(), brush_core::Error> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Call::Kill(target, signal.to_string()));
        self.end(target, 143);
        Ok(())
    }

    fn move_to_foreground(&self, pgid: Option<i32>) -> Result<(), brush_core::Error> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Call::Foreground(pgid));
        Ok(())
    }
}

/// The hook, installed once for the whole binary.
fn control() -> Arc<FakeControl> {
    static CONTROL: OnceLock<Arc<FakeControl>> = OnceLock::new();
    CONTROL
        .get_or_init(|| {
            let control = Arc::new(FakeControl::default());
            brush_core::jobcontrol::set_job_control(control.clone());
            control
        })
        .clone()
}

/// Gives each process it starts the next ID from its first; a program named `./stops` is
/// stopped at its start, `./exit3` exits with 3 at once, any other with 0.
#[derive(Clone, Default)]
struct IdLauncher {
    next: Arc<Mutex<i32>>,
    groups: Arc<Mutex<Vec<ProcessGroup>>>,
    /// The processes it was asked to start in the background (`&`).
    background: Arc<Mutex<Vec<i32>>>,
}

impl IdLauncher {
    fn new(first: i32) -> Self {
        Self {
            next: Arc::new(Mutex::new(first)),
            groups: Arc::default(),
            background: Arc::default(),
        }
    }
}

impl ProcessLauncher for IdLauncher {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        let control = control();
        let pid = {
            let mut next = self
                .next
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?;
            let pid = *next;
            *next += 1;
            pid
        };
        self.groups
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .push(request.process_group);
        if request.background {
            self.background
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .push(pid);
        }
        let pgid = match request.process_group {
            ProcessGroup::Join(pgid) => Some(pgid),
            ProcessGroup::New { .. } | ProcessGroup::NewSession => Some(pid),
            // `Inherit`: the shell's group, which isn't the launcher's to name.
            _ => None,
        };
        if let Some(pgid) = pgid {
            control
                .groups
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .insert(pid, pgid);
        }
        let (exit, exited) = tokio::sync::oneshot::channel();
        if request.program.ends_with("stops") {
            control
                .exits
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .insert(pid, exit);
            control
                .stops
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .insert(pid);
        } else if request.program.ends_with("exit3") {
            let _ = exit.send(ExecutionResult::new(3));
        } else {
            let _ = exit.send(ExecutionResult::success());
        }
        let future = async move { exited.await.map_err(std::io::Error::other) };
        Ok(ChildProcess::from_future(future).with_id(pid, pgid))
    }

    fn exec(&self, _request: LaunchRequest) -> std::io::Error {
        std::io::ErrorKind::Unsupported.into()
    }
}

type Host = ShellExtensionsImpl<DefaultErrorFormatter, IdLauncher>;

/// Runs `script` with job control on, in a shell that launches with `launcher`; the shell and
/// what the script wrote to its standard output and its standard error (where the shell says
/// a job stopped).
async fn run(
    launcher: &IdLauncher,
    script: &str,
) -> Result<(brush_core::Shell<Host>, String, String)> {
    control();
    let mut shell = brush_core::Shell::builder_with_extensions::<Host>()
        .default_builtins(BuiltinSet::BashMode)
        .process_launcher(launcher.clone())
        .build()
        .await?;
    shell.options_mut().enable_job_control = true;
    let (mut reader, writer) = std::io::pipe()?;
    let _ = shell.open_files_mut().set_fd(1, writer.into());
    let (mut err_reader, err_writer) = std::io::pipe()?;
    let _ = shell.open_files_mut().set_fd(2, err_writer.into());

    let params = shell.default_exec_params();
    let _ = shell
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await?;

    // The shell's write ends go, so the reads end.
    let _ = shell.open_files_mut().remove_fd(1);
    let _ = shell.open_files_mut().remove_fd(2);
    drop(params);
    let mut out = String::new();
    reader.read_to_string(&mut out)?;
    let mut err = String::new();
    err_reader.read_to_string(&mut err)?;
    Ok((shell, out, err))
}

/// A stopped child with ID 4242 is shown by `jobs -l` and is `$!` (the current job's).
#[tokio::test]
async fn child_with_id_reported_in_jobs() -> Result<()> {
    let launcher = IdLauncher::new(4242);
    let (_, out, err) = run(&launcher, "./stops 9\njobs -l\necho \"bang=$!\"").await?;
    assert!(err.contains("Stopped\t./stops 9"), "{err:?}");

    let mut lines = out.lines();
    let jobs = lines.next().context("no jobs line")?;
    assert_eq!(jobs, "[1]+  4242 Stopped\t./stops 9");
    assert_eq!(lines.next(), Some("bang=4242"));

    Ok(())
}

/// A program started through `command` and stopped is a job like any other, also in a function
/// (Sumi patch 23): `jobs` lists it, `fg` continues it and gives its status, `kill` reaches it.
#[tokio::test]
async fn a_program_stopped_under_command_is_a_job() -> Result<()> {
    let script = |start: &str| {
        std::format!(
            "f() {{ {start} \"$@\"; }}\nf 9\necho \"stopped=$?\"\njobs\nfg\necho \"fg=$?\"\njobs"
        )
    };
    let (_, out, err) = run(&IdLauncher::new(4400), &script("command ./stops")).await?;
    assert!(err.contains("[1]+  Stopped\tcommand ./stops 9"), "{err:?}");
    assert!(
        out.starts_with("stopped=148\n[1]+  Stopped\tcommand ./stops 9\n"),
        "{out:?}"
    );
    assert!(out.contains("fg=7\n"), "{out:?}");

    // All else as for the program itself.
    let (_, plain, _) = run(&IdLauncher::new(4420), &script("./stops")).await?;
    assert_eq!(
        out.replace("command ./stops 9", ""),
        plain.replace("./stops \"$@\"", "").replace("./stops 9", "")
    );

    // A name that holds a line's end, or an escape, is quoted.
    let (_, _, err) = run(
        &IdLauncher::new(4440),
        "command ./stops $'a\\nb' $'\\e[31m' 'c d'",
    )
    .await?;
    assert!(
        err.contains("[1]+  Stopped\tcommand ./stops $'a\\nb' $'\\E[31m' 'c d'\n"),
        "{err:?}"
    );

    let launcher = IdLauncher::new(4450);
    let _ = run(&launcher, "command ./stops 9\nkill %1").await?;
    assert!(
        control()
            .calls_about(4450)
            .iter()
            .any(|call| matches!(call, Call::Kill(..))),
        "kill %1 reached it"
    );

    Ok(())
}

/// A program stopped in a function that is a stage of a pipeline is in the pipeline's one job,
/// with `command` or without (Sumi patch 23): `fg` and `kill` reach its group and the others'.
#[tokio::test]
async fn a_program_stopped_in_a_function_stage_is_in_the_pipelines_job() -> Result<()> {
    for (first, body) in [(4600, "command ./stops"), (4650, "./stops")] {
        let launcher = IdLauncher::new(first);
        let script = std::format!("f() {{ {body}; }}\nf | ./stops 2\njobs\nfg\necho \"fg=$?\"");
        let (shell, out, err) = run(&launcher, &script).await?;
        assert_eq!(err.matches("Stopped").count(), 1, "{err:?}");
        assert!(err.contains("[1]+  Stopped\tf |./stops 2"), "{err:?}");
        assert_eq!(out.matches("Stopped").count(), 1, "{out:?}");
        assert!(out.contains("fg=7\n"), "{out:?}");
        drop(shell);
        let continued = |pid| {
            control()
                .calls_about(pid)
                .iter()
                .any(|call| matches!(call, Call::Continue(_)))
        };
        assert!(continued(first) && continued(first + 1), "{body}");
    }

    let launcher = IdLauncher::new(4700);
    let _ = run(
        &launcher,
        "f() { command ./stops; }\nf | ./stops 2\nkill %1",
    )
    .await?;
    for pid in [4700, 4701] {
        assert!(
            control()
                .calls_about(pid)
                .iter()
                .any(|call| matches!(call, Call::Kill(..))),
            "kill %1 reached {pid}"
        );
    }

    Ok(())
}

/// Plain `jobs` pads the annotation to three columns, as bash does (`[1]+  Stopped`; Sumi
/// patch 8), and so does the line the shell prints when a job stops.
#[tokio::test]
async fn plain_jobs_line_pads_the_annotation() -> Result<()> {
    let launcher = IdLauncher::new(4300);
    let (_, out, err) = run(&launcher, "./stops 3\n./stops 4\njobs").await?;
    assert!(err.contains("[1]+  Stopped\t./stops 3"), "{err:?}");

    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        ["[1]-  Stopped\t./stops 3", "[2]+  Stopped\t./stops 4"]
    );

    Ok(())
}

/// A pipeline's later stages join the group its first stage leads, by the ID its launcher
/// gave it (`ProcessGroup::Join(pgid)`, ruling L4).
#[tokio::test]
async fn later_stage_joins_leader_group() -> Result<()> {
    let launcher = IdLauncher::new(5100);
    let _ = run(&launcher, "./a | ./b | ./c").await?;

    let groups = launcher
        .groups
        .lock()
        .map_err(|_| anyhow::anyhow!("poisoned"))?
        .clone();
    assert!(
        matches!(groups.first(), Some(ProcessGroup::New { .. })),
        "{groups:?}"
    );
    assert_eq!(
        groups[1..],
        [ProcessGroup::Join(5100), ProcessGroup::Join(5100)]
    );

    Ok(())
}

/// `fg %1` gives a stopped launcher child's group the terminal and continues it through the
/// hook (never the platform's signals), then waits for it: its status is the shell's.
#[tokio::test]
async fn fg_continues_a_launched_child_through_the_hook() -> Result<()> {
    let launcher = IdLauncher::new(6300);
    let (shell, ..) = run(&launcher, "./stops\nfg %1").await?;

    assert_eq!(
        control().calls_about(6300),
        [
            Call::Foreground(Some(6300)),
            Call::Continue(JobTarget::Group(6300))
        ]
    );
    assert_eq!(shell.last_exit_status(), 7);

    Ok(())
}

/// `bg %1` continues a stopped launcher child through the hook (without the terminal), and
/// `wait %1` waits for it through its own future.
#[tokio::test]
async fn wait_for_a_launched_job_by_its_spec() -> Result<()> {
    let launcher = IdLauncher::new(7400);
    let (shell, ..) = run(&launcher, "./stops\nbg %1\nwait %1").await?;

    assert_eq!(
        control().calls_about(7400),
        [Call::Continue(JobTarget::Group(7400))]
    );
    assert_eq!(shell.last_exit_status(), 7);

    Ok(())
}

/// `fg %1` on a stopped two-stage pipeline continues its group through the hook, and the job
/// runs to its end: the hook drops each continued process's pending stop (here the second
/// stage's, which the stop of the first left untaken), so the job doesn't stop again at once.
#[tokio::test]
async fn fg_runs_a_stopped_pipeline_to_its_end() -> Result<()> {
    let launcher = IdLauncher::new(8500);
    let (shell, ..) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        run(&launcher, "./stops | ./stops\nfg %1"),
    )
    .await
    .context("`fg %1` did not finish")??;

    assert_eq!(
        control().calls_about(8500),
        [
            Call::Foreground(Some(8500)),
            Call::Continue(JobTarget::Group(8500))
        ]
    );
    assert_eq!(shell.last_exit_status(), 7);

    Ok(())
}

/// `kill %1` asks the hook to end a stopped launcher child's group, with the signal named,
/// then continues it (as bash does a stopped job, so it can act on the signal).
#[tokio::test]
async fn kill_reaches_a_launched_job_through_the_hook() -> Result<()> {
    let launcher = IdLauncher::new(9600);
    let (shell, ..) = run(&launcher, "./stops\nkill %1").await?;

    assert_eq!(shell.last_exit_status(), 0);
    assert_eq!(
        control().calls_about(9600),
        [
            Call::Kill(JobTarget::Group(9600), "SIGTERM".into()),
            Call::Continue(JobTarget::Group(9600))
        ]
    );

    Ok(())
}

/// Sumi patch 10: under an embedder's job control, an `&` pipeline of plain commands is
/// launched by the shell itself, in the background: the job has its processes, so `$!` is its
/// last process's ID and `kill %1` reaches its group through the hook.
#[tokio::test]
async fn an_and_pipeline_is_launched_with_its_ids() -> Result<()> {
    let launcher = IdLauncher::new(10_700);
    let (shell, out, _) = run(
        &launcher,
        "./stops | ./stops &\necho \"bang=$!\"\njobs -l\nkill %1",
    )
    .await?;

    assert_eq!(shell.last_exit_status(), 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first(), Some(&"bang=10701"));
    // (The command line as brush writes a pipeline back, for an `&` task too.)
    assert!(
        lines
            .get(1)
            .is_some_and(|l| l.starts_with("[1]+  10700 Running\t./stops |")),
        "{lines:?}"
    );
    assert_eq!(
        *launcher
            .background
            .lock()
            .map_err(|_| anyhow::anyhow!("poisoned"))?,
        [10_700, 10_701]
    );
    assert_eq!(
        control().calls_about(10_700),
        [
            Call::Kill(JobTarget::Group(10_700), "SIGTERM".into()),
            Call::Continue(JobTarget::Group(10_700))
        ]
    );

    Ok(())
}

/// `wait $!` waits for the job of the process (patch 10): its status is the shell's. A pid
/// that is no job's is refused with 127, as bash does.
#[tokio::test]
async fn wait_for_a_job_by_its_process_id() -> Result<()> {
    let launcher = IdLauncher::new(11_800);
    let (shell, _, err) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        run(&launcher, "./stops &\nbg %1\nwait $!"),
    )
    .await
    .context("`wait $!` did not finish")??;
    assert_eq!(shell.last_exit_status(), 7, "{err:?}");

    let (shell, _, err) = run(&launcher, "wait 99999").await?;
    assert_eq!(shell.last_exit_status(), 127);
    assert!(
        err.contains("pid 99999 is not a child of this shell"),
        "{err:?}"
    );

    Ok(())
}

/// What isn't a pipeline of plain commands still runs as a task of the shell's own (patch 10):
/// a compound command, a builtin, a function, a command substitution. Such a job has no
/// processes to name, so `$!` is empty.
#[tokio::test]
async fn other_and_lists_stay_tasks() -> Result<()> {
    let launcher = IdLauncher::new(12_900);
    let (_, out, _) = run(
        &launcher,
        "f() { :; }\n{ ./a; } &\necho \"1=$!\"\ntrue &\necho \"2=$!\"\nf &\necho \"3=$!\"\n\
         ./a $(echo x) &\necho \"4=$!\"\n./a && ./b &\necho \"5=$!\"\nwait",
    )
    .await?;

    // (`wait`'s lines follow: the tasks are waited for, so the output ends.)
    assert_eq!(
        out.lines().take(5).collect::<Vec<_>>(),
        ["1=", "2=", "3=", "4=", "5="]
    );
    assert!(
        launcher
            .background
            .lock()
            .map_err(|_| anyhow::anyhow!("poisoned"))?
            .is_empty()
    );

    Ok(())
}

/// `wait PID` gives that process's own status (patch 17), not its job's: the first stage of a
/// pipeline, which exits with 3, piped into a stage that exits with 0.
#[tokio::test]
async fn wait_for_a_first_stage_gives_its_status() -> Result<()> {
    let launcher = IdLauncher::new(14_000);
    let (shell, _, err) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        run(
            &launcher,
            "./exit3 | ./a &\nwait 14000\necho \"s=$?\"\nwait 14001",
        ),
    )
    .await
    .context("`wait` did not finish")??;
    assert_eq!(shell.last_exit_status(), 0, "{err:?}");

    let (_, out, err) = run(&launcher, "./exit3 | ./a &\nwait 14002\necho \"s=$?\"").await?;
    assert_eq!(out.trim(), "s=3", "{err:?}");

    Ok(())
}

/// `$!` waited for after `jobs` reported the job done still has its status, not 127.
#[tokio::test]
async fn wait_after_the_job_was_reported() -> Result<()> {
    let launcher = IdLauncher::new(14_100);
    // A bare `wait` sweeps the finished job away: its status is then only in `Remembered`.
    let (shell, out, err) = run(
        &launcher,
        "./exit3 &\nx=$!\njobs\nwait\nwait $x\necho \"s=$?\"\nwait $x\necho \"again=$?\"",
    )
    .await?;
    assert!(shell.jobs().jobs.is_empty());
    assert_eq!(shell.jobs().remembered.len(), 1);
    assert!(out.contains("s=3"), "{out:?} {err:?}");
    assert!(out.contains("again=3"), "{out:?} {err:?}");
    assert!(!err.contains("not a child"), "{err:?}");

    Ok(())
}

/// Only the last 64 ended processes' statuses are remembered, the oldest dropped first.
#[test]
fn sixty_fifth_status_is_forgotten() {
    let mut remembered = brush_core::jobs::Remembered::default();
    for pid in 1..=65_i32 {
        remembered.remember(pid, u8::try_from(pid).unwrap_or(0));
    }
    assert_eq!(remembered.len(), 64);
    assert_eq!(remembered.get(1), None);
    assert_eq!(remembered.get(2), Some(2));
    assert_eq!(remembered.get(65), Some(65));
}
