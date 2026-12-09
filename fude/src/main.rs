//! The `fude` binary: brush, run with Fude's extensions.
//!
//! `fude` reads commands interactively, or runs `fude -c 'COMMANDS'`.
//! Interactive shells run `~/.config/fude/init` first. On the host they edit with reedline
//! (`FUDE_EDITOR=brush` picks brush's own editor); on Sumi with brush's own editor on the
//! session's terminal (consoles spec §13). Set `FUDE_LOG_LAUNCHES=1` to see each program
//! Fude's launcher starts.

#[cfg(not(target_os = "sumi"))]
use std::io::IsTerminal as _;
use std::sync::Arc;
#[cfg(not(target_os = "sumi"))]
use std::sync::Mutex as StdMutex;

#[cfg(not(target_os = "sumi"))]
use brush_core::extensions::DefaultProcessLauncher;
use brush_interactive::{InputBackend, InteractiveShell, ShellError, UIOptions, VtInputBackend};
use fude::backend::FudeBackend;
#[cfg(not(target_os = "sumi"))]
use fude::editor::ReedlineBackend;
use fude::launcher::{FudeLauncher, LaunchLog};
use fude::{FudeExtensions, FudeShell, ShellOptions};
use tokio::sync::Mutex;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let command = match args.get(1).map(String::as_str) {
        None => None,
        Some("-c") => match args.get(2) {
            Some(command) => Some(command.clone()),
            None => usage(),
        },
        Some(_) => usage(),
    };
    std::process::exit(platform_main(command));
}

fn usage() -> ! {
    eprintln!("usage: fude [-c COMMANDS]");
    std::process::exit(2);
}

/// The exit code of a run's result.
fn exit_code(result: Result<u8, ShellError>) -> i32 {
    match result {
        Ok(code) => i32::from(code),
        Err(err) => {
            eprintln!("fude: {err}");
            1
        }
    }
}

#[cfg(not(target_os = "sumi"))]
fn platform_main(command: Option<String>) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("fude: cannot start the runtime: {err}");
            return 1;
        }
    };
    exit_code(runtime.block_on(run(command)))
}

/// On Sumi the interpreter runs on a thread of its own with a large stack (ruling L8: the main
/// thread has 64 KiB), on a single-threaded runtime (no `rt-multi-thread` on Sumi); the reactor
/// is the second thread, and Fude's spawner adds its own ([`fude::tasks`]).
#[cfg(target_os = "sumi")]
fn platform_main(command: Option<String>) -> i32 {
    let session = match fude::sumi::Session::start() {
        Ok(session) => session,
        Err(err) => {
            eprintln!("fude: cannot start: {err}");
            return 1;
        }
    };
    let interpreter = std::thread::Builder::new()
        .name("fude".into())
        .stack_size(fude::sumi::INTERPRETER_STACK)
        .spawn(move || {
            // Fude's spawner runs brush's blocking tasks on threads of their own and its
            // concurrent ones on a second runtime (`fude::tasks`): tokio's blocking pool, which
            // panics when it cannot start a thread, is never used.
            let runtime = match tokio::runtime::Builder::new_current_thread().build() {
                Ok(runtime) => runtime,
                Err(err) => {
                    eprintln!("fude: cannot start the runtime: {err}");
                    return 1;
                }
            };
            exit_code(runtime.block_on(run_sumi(command, session)))
        });
    match interpreter.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        Ok(Err(_)) => 1,
        Err(err) => {
            eprintln!("fude: cannot start the interpreter: {err}");
            1
        }
    }
}

/// Runs the shell's commands from `input` until it ends: the last command's status.
async fn interact(
    shell: &Arc<Mutex<FudeShell>>,
    input: impl InputBackend,
    ui_options: &UIOptions,
) -> Result<(), ShellError> {
    let mut input = FudeBackend::new(input);
    InteractiveShell::new(shell, &mut input, &ui_options.into())?
        .run_interactively()
        .await?;
    Ok(())
}

#[cfg(not(target_os = "sumi"))]
async fn run(command: Option<String>) -> Result<u8, ShellError> {
    let interactive = command.is_none() && std::io::stdin().is_terminal();
    let echo = std::env::var_os("FUDE_LOG_LAUNCHES").is_some_and(|v| v == "1");
    let launcher = FudeLauncher::new(DefaultProcessLauncher, LaunchLog::default(), echo);
    let tracker: Arc<dyn fude::launcher::ProcessTracker> = Arc::new(launcher.clone());
    let options = ShellOptions { interactive, command_mode: command.is_some() };

    let policy = fude::builtins::HasPolicy::policy(&launcher).clone();
    let mut shell = fude::build_fude_shell::<FudeExtensions>(&options, launcher).await?;
    if interactive && let Some(init) = fude::config::init_path() {
        fude::config::load_init(&mut shell, &init).await;
    }
    let shell = Arc::new(Mutex::new(shell));

    if let Some(command) = command {
        let _ = shell.lock().await.run_dash_c_command(command).await?;
    } else {
        let ui_options = UIOptions::default();
        let use_brush_editor = !interactive
            || std::env::var_os("FUDE_EDITOR").is_some_and(|v| v == "brush");
        let reedline = if use_brush_editor {
            None
        } else {
            let history = fude::history::default_path()
                .map_or_else(fude::history::History::in_memory, fude::history::History::load);
            match ReedlineBackend::new(&shell, Arc::new(StdMutex::new(history)), Some(tracker), Some(policy)) {
                Ok(backend) => Some(backend),
                Err(e) => {
                    eprintln!("fude: line editor unavailable ({e}); using the basic one");
                    None
                }
            }
        };
        if let Some(backend) = reedline {
            interact(&shell, backend, &ui_options).await?;
        } else {
            let vt = VtInputBackend::default().with_ui_options(&ui_options);
            vt.install_key_bindings(&mut *shell.lock().await);
            interact(&shell, vt, &ui_options).await?;
        }
    }

    let status = shell.lock().await.last_exit_status();
    Ok(status)
}

/// The shell on Sumi: brush's `vt` editor on the session's terminal ([`fude::sumi`]), or lines
/// read from standard input without one.
#[cfg(target_os = "sumi")]
async fn run_sumi(command: Option<String>, session: fude::sumi::Session) -> Result<u8, ShellError> {
    let interactive = command.is_none() && session.terminal.is_some();
    let echo = std::env::var_os("FUDE_LOG_LAUNCHES").is_some_and(|v| v == "1");
    let launcher = FudeLauncher::new(fude::sumi::SumiLauncher::new(), LaunchLog::default(), echo);
    let options = ShellOptions { interactive, command_mode: command.is_some() };
    let mut shell = fude::build_fude_shell::<FudeExtensions>(&options, launcher).await?;

    if let Some(command) = command {
        let _ = shell.run_dash_c_command(command).await?;
        return Ok(shell.last_exit_status());
    }
    let ui_options = UIOptions::default();
    let vt = session
        .terminal
        .map(|terminal| VtInputBackend::new(terminal).with_ui_options(&ui_options));
    // Bindings made in the init file belong to the editor: installed before it runs.
    if let Some(vt) = &vt {
        vt.install_key_bindings(&mut shell);
    }
    if interactive && let Some(init) = fude::config::init_path() {
        fude::config::load_init(&mut shell, &init).await;
    }
    let shell = Arc::new(Mutex::new(shell));
    match vt {
        Some(vt) => interact(&shell, vt, &ui_options).await?,
        None => interact(&shell, brush_interactive::MinimalInputBackend, &ui_options).await?,
    }
    let status = shell.lock().await.last_exit_status();
    Ok(status)
}
