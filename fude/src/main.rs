//! The `fude` binary: brush, run with Fude's extensions.
//!
//! `fude` reads commands interactively, runs `fude -c 'COMMANDS'`, or runs the script
//! `fude FILE [ARGS...]` (its arguments as `$1`...). `fude --list` is an `&` list's own Fude
//! (phase 7.6 Task 5d, invariant P3): it reads the shell's state and the list on its `list`
//! (on the host, its stdin), applies the one and runs the other ([`fude::sumi::prelude`]).
//! Interactive shells run `~/.config/fude/init` first. They edit with reedline, Fude's own
//! editor (`fude::editor`); `FUDE_EDITOR=brush` picks brush's own editor, which is also what
//! a shell falls back to when reedline cannot start. On Sumi reedline edits on the shell's own
//! console job, on a thread of its own (phase 7.5b Task 7), and brush's editor on the
//! session's terminal (consoles spec §13). Set `FUDE_LOG_LAUNCHES=1` to see each program
//! Fude's launcher starts.

#[cfg(not(target_os = "sumi"))]
use std::io::IsTerminal as _;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

#[cfg(not(target_os = "sumi"))]
use brush_core::extensions::DefaultProcessLauncher;
use brush_interactive::{InputBackend, InteractiveShell, ShellError, UIOptions, VtInputBackend};
use fude::backend::FudeBackend;
use fude::editor::ReedlineBackend;
use fude::launcher::{FudeLauncher, LaunchLog};
use fude::{FudeExtensions, FudeShell, ShellOptions};
use tokio::sync::Mutex;

/// What the shell runs: lines read (interactively or not), `-c`'s commands, a script, or an
/// `&` list with the state of the shell that started it (`--list`).
enum Input {
    Lines,
    Command(String),
    Script(String, Vec<String>),
    List,
}

impl Input {
    const fn is_lines(&self) -> bool {
        matches!(self, Self::Lines)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let input = match args.get(1).map(String::as_str) {
        None => Input::Lines,
        Some("-c") => match args.get(2) {
            Some(command) => Input::Command(command.clone()),
            None => usage(),
        },
        Some("--list") if args.len() == 2 => Input::List,
        Some(option) if option.starts_with('-') => usage(),
        Some(script) => Input::Script(script.to_owned(), args[2..].to_vec()),
    };
    std::process::exit(platform_main(input));
}

fn usage() -> ! {
    eprintln!("usage: fude [-c COMMANDS | FILE [ARGS...]]");
    std::process::exit(2);
}

/// Runs `-c`'s commands, a script or an `&` list (`text`, what came on its `list`): `None` for
/// lines, which the caller reads.
async fn run_given(shell: &mut FudeShell, input: Input) -> Result<Option<u8>, ShellError> {
    match input {
        Input::Lines => Ok(None),
        Input::List => Ok(Some(match list_text() {
            Ok(text) => fude::sumi::prelude::run_list(shell, &text)
                .await
                .unwrap_or_else(|line| {
                    eprintln!("{line}");
                    2
                }),
            Err(e) => {
                eprintln!("fude: --list: {e}");
                2
            }
        })),
        Input::Command(command) => {
            let _ = shell.run_dash_c_command(command).await?;
            Ok(Some(shell.last_exit_status()))
        }
        Input::Script(script, args) => {
            let _ = shell.run_script(script, args.into_iter()).await?;
            Ok(Some(shell.last_exit_status()))
        }
    }
}

/// What came for `fude --list`: on Sumi its `list` stream, on the host its stdin.
fn list_text() -> std::io::Result<String> {
    #[cfg(target_os = "sumi")]
    {
        fude::sumi::read_list()
    }
    #[cfg(not(target_os = "sumi"))]
    {
        std::io::read_to_string(std::io::stdin())
    }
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
fn platform_main(command: Input) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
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
fn platform_main(command: Input) -> i32 {
    // An `&` list's Fude: its `$$` is the shell's that started it (bash's subshell's is).
    let shell_pid = matches!(command, Input::List)
        .then(fude::sumi::take_shell_pid)
        .flatten();
    let session = match fude::sumi::Session::start(command.is_lines()) {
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
            exit_code(runtime.block_on(run_sumi(command, session, shell_pid)))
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

/// Runs the shell's commands from `input` until it ends, with `hooks` around each read.
async fn interact(
    shell: &Arc<Mutex<FudeShell>>,
    input: impl InputBackend,
    ui_options: &UIOptions,
    hooks: Option<Arc<dyn fude::backend::LineHooks>>,
) -> Result<(), ShellError> {
    let mut input = FudeBackend::new(input);
    if let Some(hooks) = hooks {
        input = input.with_hooks(hooks);
    }
    InteractiveShell::new(shell, &mut input, &ui_options.into())?
        .run_interactively()
        .await?;
    Ok(())
}

#[cfg(not(target_os = "sumi"))]
async fn run(command: Input) -> Result<u8, ShellError> {
    let interactive = command.is_lines() && std::io::stdin().is_terminal();
    let echo = std::env::var_os("FUDE_LOG_LAUNCHES").is_some_and(|v| v == "1");
    let launcher = FudeLauncher::new(DefaultProcessLauncher, LaunchLog::default(), echo);
    let tracker: Arc<dyn fude::launcher::ProcessTracker> = Arc::new(launcher.clone());
    let options = ShellOptions {
        interactive,
        command_mode: !command.is_lines(),
    };

    let policy = fude::builtins::HasPolicy::policy(&launcher).clone();
    let mut shell = fude::build_fude_shell::<FudeExtensions>(&options, launcher).await?;
    if interactive && let Some(init) = fude::config::init_path() {
        fude::config::load_init(&mut shell, &init).await;
    }
    if let Some(status) = run_given(&mut shell, command).await? {
        return Ok(status);
    }
    let shell = Arc::new(Mutex::new(shell));
    {
        let ui_options = UIOptions::default();
        let reedline = if interactive && !brush_editor_asked() {
            reedline(&shell, tracker, policy)
        } else {
            None
        };
        if let Some(backend) = reedline {
            interact(&shell, backend, &ui_options, None).await?;
        } else {
            let vt = VtInputBackend::default().with_ui_options(&ui_options);
            vt.install_key_bindings(&mut *shell.lock().await);
            interact(&shell, vt, &ui_options, None).await?;
        }
    }

    let status = shell.lock().await.last_exit_status();
    Ok(status)
}

/// Whether the user asked for brush's own editor (`FUDE_EDITOR=brush`).
fn brush_editor_asked() -> bool {
    std::env::var_os("FUDE_EDITOR").is_some_and(|v| v == "brush")
}

/// Fude's own editor for `shell`, with the user's history; `None`, with a word on stderr, if
/// it cannot start (brush's editor is used then).
fn reedline(
    shell: &Arc<Mutex<FudeShell>>,
    tracker: Arc<dyn fude::launcher::ProcessTracker>,
    policy: fude::narrow::SharedPolicy,
) -> Option<ReedlineBackend> {
    let history = fude::history::default_path().map_or_else(
        fude::history::History::in_memory,
        fude::history::History::load,
    );
    match ReedlineBackend::new(
        shell,
        Arc::new(StdMutex::new(history)),
        Some(tracker),
        Some(policy),
    ) {
        Ok(backend) => Some(backend),
        Err(e) => {
            eprintln!("fude: line editor unavailable ({e}); using the basic one");
            None
        }
    }
}

/// The shell on Sumi: Fude's own editor on the shell's console job, or brush's `vt` editor on
/// the session's terminal ([`fude::sumi`]), or lines read from standard input without one.
///
/// An `&` list's Fude (`--list`) installs no job-control hook: an `&` inside the list runs as
/// a task of its own, and the list's programs end with its job. Its `$$` is `shell_pid`.
#[cfg(target_os = "sumi")]
async fn run_sumi(
    command: Input,
    session: fude::sumi::Session,
    shell_pid: Option<u32>,
) -> Result<u8, ShellError> {
    let list = matches!(command, Input::List);
    let interactive = command.is_lines() && session.terminal.is_some();
    if interactive && let Some(view) = sumi_rt::ns::root() {
        use std::io::Write;
        for _ in 0..16 {
            let until = sumi_rt::deadline_after(1_000_000_000);
            let Ok(Some(note)) = sumi_rt::kura::notice(view, 0, until) else { break };
            let Some(title) = note.summary() else { break };
            let mut out = std::io::stderr().lock();
            if writeln!(out, "Kura #{}  {title} {} (item {}, time {})", note.id, note.detail, note.number, note.utc).is_err()
                || out.flush().is_err()
                || sumi_rt::kura::notice(view, note.id, until).is_err()
            {
                break;
            }
        }
        let _ = sumi_rt::handle_close(view);
    }

    let echo = std::env::var_os("FUDE_LOG_LAUNCHES").is_some_and(|v| v == "1");
    // Without a terminal of its own the launcher opens no console jobs (`own` is `None`).
    let own = session.terminal.as_ref().and(session.own_job);
    // Its own streams that are terminals stay terminals for the programs given them (P7).
    let sumi = fude::sumi::SumiLauncher::with_terminal(
        fude::sumi::SumiSpawner,
        own,
        fude::sumi::own_terminal(),
    );
    if !list && let Err(err) = fude::sumi::install(&sumi) {
        eprintln!("fude: Ctrl+C and Ctrl+Z will not work: {err}");
    }
    let launcher = FudeLauncher::new(sumi.clone(), LaunchLog::default(), echo);
    let tracker: Arc<dyn fude::launcher::ProcessTracker> = Arc::new(launcher.clone());
    let policy = fude::builtins::HasPolicy::policy(&launcher).clone();
    let options = ShellOptions {
        interactive,
        command_mode: !command.is_lines(),
    };
    let mut shell = fude::build_fude_shell::<FudeExtensions>(&options, launcher).await?;
    // After the shell is built, so `$BASHPID` stays this process's own.
    if let Some(pid) = shell_pid {
        brush_core::sys::process::set_shell_pid(pid);
    }
    // Its descriptors from 3 up, before anything runs (review of Task 5d, I1).
    for (fd, file) in fude::sumi::given_fds() {
        shell.open_files_mut().set_fd(fd, file);
    }

    if let Some(status) = run_given(&mut shell, command).await? {
        return Ok(status);
    }
    // An interactive shell's own input is the run's console job: builtins (`read`) read what
    // the programs of the command line would.
    if interactive {
        shell.open_files_mut().set_fd(
            brush_core::openfiles::OpenFiles::STDIN_FD,
            brush_core::openfiles::OpenFile::Stream(Box::new(sumi.console_input())),
        );
    }
    let ui_options = UIOptions::default();
    // Fude's own editor edits on the shell's own job, where the keys are its to read
    // (`Session::editor`); brush's when asked for, or without that.
    let want_reedline = interactive && session.editor && !brush_editor_asked();
    let mut vt = session
        .terminal
        .map(|terminal| VtInputBackend::new(terminal).with_ui_options(&ui_options));
    // Bindings made in the init file belong to brush's editor: installed before it runs.
    if let Some(vt) = vt.as_ref().filter(|_| !want_reedline) {
        vt.install_key_bindings(&mut shell);
    }
    if interactive && let Some(init) = fude::config::init_path() {
        fude::config::load_init(&mut shell, &init).await;
    }
    let shell = Arc::new(Mutex::new(shell));
    let hooks: Option<Arc<dyn fude::backend::LineHooks>> =
        own.map(|_| Arc::new(sumi.clone()) as Arc<dyn fude::backend::LineHooks>);
    let reedline = if want_reedline {
        reedline(&shell, tracker, policy)
    } else {
        None
    };
    if let Some(backend) = reedline {
        // The editor's thread is the one reader of the job's keys, through `std`'s terminal:
        // brush's editor's connection and its end of the key input are closed.
        drop(vt.take());
        let backend = match &hooks {
            Some(hooks) => backend.with_hooks(hooks.clone()),
            None => backend,
        };
        interact(&shell, backend, &ui_options, hooks).await?;
    } else if let Some(vt) = vt {
        if want_reedline {
            vt.install_key_bindings(&mut *shell.lock().await);
        }
        interact(&shell, vt, &ui_options, hooks).await?;
    } else {
        let minimal = brush_interactive::MinimalInputBackend;
        interact(&shell, minimal, &ui_options, hooks).await?;
    }
    let status = shell.lock().await.last_exit_status();
    Ok(status)
}
