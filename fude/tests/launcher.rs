//! Proves Fude's launcher seam: brush hands every external command to Fude's
//! `FudeLauncher`, which records it and passes it on to the launcher it
//! wraps (here a fake that starts nothing).

use std::sync::{Arc, Mutex};

use brush_builtins::ShellBuilderExt as _;
use brush_core::ExecutionResult;
use brush_core::extensions::{DefaultErrorFormatter, ProcessLauncher, ShellExtensionsImpl};
use brush_core::processes::{ChildProcess, LaunchRequest};
use fude::launcher::{FudeLauncher, HasView, LaunchKind, LaunchLog};
use fude::narrow::{Narrowing, ShellView};

/// Starts nothing: counts the requests it gets, and reports each "process"
/// as exiting with 7.
#[derive(Clone, Default)]
struct FakeLauncher {
    programs: Arc<Mutex<Vec<String>>>,
}

impl ProcessLauncher for FakeLauncher {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        self.programs
            .lock()
            .unwrap()
            .push(request.program.display().to_string());
        Ok(ChildProcess::from_future(std::future::ready(Ok(
            ExecutionResult::new(7),
        ))))
    }
}

/// Nothing here is narrowed: its view is never asked for.
impl HasView for FakeLauncher {
    fn shell_view(&self, _: &Narrowing) -> std::io::Result<ShellView> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

type Host = ShellExtensionsImpl<DefaultErrorFormatter, FudeLauncher<FakeLauncher>>;

async fn run(script: &str) -> (LaunchLog, FakeLauncher, u8) {
    let fake = FakeLauncher::default();
    let log = LaunchLog::default();
    let mut shell = brush_core::Shell::builder_with_extensions::<Host>()
        .default_builtins(brush_builtins::BuiltinSet::BashMode)
        .process_launcher(FudeLauncher::new(fake.clone(), log.clone(), false))
        .build()
        .await
        .unwrap();
    let params = shell.default_exec_params();
    let _ = shell
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await
        .unwrap();
    (log, fake, shell.last_exit_status())
}

#[tokio::test]
async fn external_commands_are_recorded_and_handed_on() {
    let (log, fake, status) = run("./prog a 'b c'; echo builtin >/dev/null; ./other").await;

    let records = log.records();
    assert_eq!(
        records.len(),
        2,
        "the echo builtin launches nothing: {records:?}"
    );
    assert_eq!(records[0].kind, LaunchKind::Spawn);
    assert_eq!(records[0].program.to_str(), Some("./prog"));
    assert_eq!(records[0].argv0, "./prog");
    assert_eq!(records[0].args, ["a", "b c"]);
    assert_eq!(records[1].program.to_str(), Some("./other"));

    // Every request reached the wrapped launcher, and its result came back.
    assert_eq!(*fake.programs.lock().unwrap(), ["./prog", "./other"]);
    assert_eq!(status, 7);
}

#[tokio::test]
async fn exec_is_recorded_and_handed_on() {
    // The fake can't exec (the trait's default refuses), so the shell carries on.
    let (log, fake, _) = run("exec ./prog x").await;

    let records = log.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, LaunchKind::Exec);
    assert_eq!(records[0].args, ["x"]);
    assert!(fake.programs.lock().unwrap().is_empty());
}
