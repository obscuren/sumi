//! The `fude` binary: brush, run with Fude's extensions.
//!
//! `fude` reads commands interactively (brush's own line editor), or runs
//! `fude -c 'COMMANDS'`. Set `FUDE_LOG_LAUNCHES=1` to see each program Fude's
//! launcher starts.

use std::io::IsTerminal as _;
use std::sync::Arc;

use brush_builtins::ShellBuilderExt as _;
use brush_core::extensions::DefaultProcessLauncher;
use brush_interactive::{InteractiveShell, ShellError, UIOptions, VtInputBackend};
use fude::launcher::{LaunchLog, LoggingLauncher};
use fude::{FudeExtensions, FudeShell};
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
    let launcher = LoggingLauncher::new(DefaultProcessLauncher, LaunchLog::default(), echo);

    let shell: FudeShell = brush_core::Shell::builder_with_extensions::<FudeExtensions>()
        .interactive(interactive)
        .command_string_mode(command.is_some())
        .read_commands_from_stdin(command.is_none())
        .shell_name(String::from("fude"))
        .shell_product_display_str(format!("fude {}", env!("CARGO_PKG_VERSION")))
        .shell_version(env!("CARGO_PKG_VERSION").to_string())
        .process_launcher(launcher)
        .default_builtins(brush_builtins::BuiltinSet::BashMode)
        .build()
        .await?;
    let shell = Arc::new(Mutex::new(shell));

    if let Some(command) = command {
        let _ = shell.lock().await.run_dash_c_command(command).await?;
    } else {
        let ui_options = UIOptions::default();
        let mut input = VtInputBackend::default().with_ui_options(&ui_options);
        input.install_key_bindings(&mut *shell.lock().await);
        InteractiveShell::new(&shell, &mut input, &(&ui_options).into())?
            .run_interactively()
            .await?;
    }

    let status = shell.lock().await.last_exit_status();
    Ok(status)
}
