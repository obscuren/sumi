//! The `fude` binary: brush, run with Fude's extensions.
//!
//! `fude` reads commands interactively, or runs `fude -c 'COMMANDS'`.
//! Interactive shells run `~/.config/fude/init` first and edit with reedline
//! (`FUDE_EDITOR=brush` picks brush's own editor). Set `FUDE_LOG_LAUNCHES=1`
//! to see each program Fude's launcher starts.

use std::io::IsTerminal as _;
use std::sync::{Arc, Mutex as StdMutex};

use brush_core::extensions::DefaultProcessLauncher;
use brush_interactive::{InteractiveShell, ShellError, UIOptions, VtInputBackend};
use fude::backend::FudeBackend;
use fude::editor::ReedlineBackend;
use fude::launcher::{FudeLauncher, LaunchLog};
use fude::{FudeExtensions, ShellOptions};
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

    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("fude: cannot start the runtime: {err}");
            std::process::exit(1);
        }
    };

    let code = match runtime.block_on(run(command)) {
        Ok(code) => i32::from(code),
        Err(err) => {
            eprintln!("fude: {err}");
            1
        }
    };
    std::process::exit(code);
}

fn usage() -> ! {
    eprintln!("usage: fude [-c COMMANDS]");
    std::process::exit(2);
}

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
            let mut input = FudeBackend::new(backend);
            InteractiveShell::new(&shell, &mut input, &(&ui_options).into())?
                .run_interactively()
                .await?;
        } else {
            let vt = VtInputBackend::default().with_ui_options(&ui_options);
            vt.install_key_bindings(&mut *shell.lock().await);
            let mut input = FudeBackend::new(vt);
            InteractiveShell::new(&shell, &mut input, &(&ui_options).into())?
                .run_interactively()
                .await?;
        }
    }

    let status = shell.lock().await.last_exit_status();
    Ok(status)
}
