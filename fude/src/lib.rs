//! Fude (筆, "brush"), Sumi's shell.
//!
//! Fude is a thin Sumi layer over brush (`third_party/brush`): brush parses and
//! runs the shell language, Fude chooses how the shell meets the OS through
//! brush's `ShellExtensions` seam, and adds its own prompt, editor and builtins.
//!
//! One source tree for the Mac and Sumi (plan 7e): Fude edits with reedline ([`editor`]) on
//! both (on Sumi since phase 7.5b Task 7, on a thread of its own, over crossterm's Sumi
//! backend; brush's `vt` editor is the fallback), and starts programs through brush's own
//! launcher on the Mac, through Sumi's on Sumi ([`sumi`]).

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

#[cfg(any(test,target_os="sumi"))]
mod application;
pub mod alerts;
pub mod backend;
pub mod builtins;
pub mod capture;
pub mod completions;
pub mod config;
#[cfg(any(test, target_os = "sumi"))]
mod desktop;
pub mod editor;
pub mod history;
pub mod launcher;
pub mod narrow;
pub mod prompt;
pub mod stack;
pub mod stages;
pub mod style;
#[cfg(target_os = "sumi")]
pub mod sumi;
/// Fude on Sumi: on the host only the parts the host tests run (plan 7e Task 3: the launcher
/// over a fake spawner, and its job-control hook).
#[cfg(not(target_os = "sumi"))]
pub mod sumi {
    pub mod control;
    pub mod launcher;
    pub mod prelude;
}
pub mod tasks;

use brush_builtins::ShellBuilderExt as _;
#[cfg(not(target_os = "sumi"))]
use brush_core::extensions::DefaultProcessLauncher;
use brush_core::extensions::{DefaultErrorFormatter, ShellExtensionsImpl};

/// The launcher Fude runs brush with on the host.
#[cfg(not(target_os = "sumi"))]
pub type HostLauncher = launcher::FudeLauncher<DefaultProcessLauncher>;

/// The launcher Fude runs brush with on Sumi: Sumi's, wrapped in Fude's.
#[cfg(target_os = "sumi")]
pub type HostLauncher = launcher::FudeLauncher<sumi::SumiLauncher>;

/// The shell extensions Fude runs brush with: the platform's launcher (brush's own on the
/// host, [`sumi::SumiLauncher`] on Sumi), wrapped in Fude's [`launcher::FudeLauncher`]; on Sumi
/// Fude's [`tasks::ThreadSpawner`] (rulings T2-I1, T2-I2), on the host brush's own spawner.
#[cfg(not(target_os = "sumi"))]
pub type FudeExtensions = ShellExtensionsImpl<DefaultErrorFormatter, HostLauncher>;

/// The shell extensions Fude runs brush with: the platform's launcher (brush's own on the
/// host, [`sumi::SumiLauncher`] on Sumi), wrapped in Fude's [`launcher::FudeLauncher`]; on Sumi
/// Fude's [`tasks::ThreadSpawner`] (rulings T2-I1, T2-I2), on the host brush's own spawner.
#[cfg(target_os = "sumi")]
pub type FudeExtensions =
    ShellExtensionsImpl<DefaultErrorFormatter, HostLauncher, tasks::ThreadSpawner>;

/// A brush shell running with Fude's extensions.
pub type FudeShell = brush_core::Shell<FudeExtensions>;

/// How to set up a shell.
#[derive(Default)]
pub struct ShellOptions {
    /// Reading commands from a terminal.
    pub interactive: bool,
    /// Running a `-c` command string.
    pub command_mode: bool,
}

/// Builds a Fude shell with Fude's launcher and builtins (`only`, `reach`,
/// `profile`, `always`).
///
/// # Errors
///
/// If brush can't build the shell.
pub async fn build_fude_shell<SE: brush_core::ShellExtensions>(
    options: &ShellOptions,
    launcher: SE::ProcessLauncher,
) -> Result<brush_core::Shell<SE>, brush_core::Error>
where
    SE::ProcessLauncher: builtins::HasPolicy,
{
    build_shell_with(options, launcher, builtins::registrations::<SE>()).await
}

/// Builds a shell with brush's builtins only (for tests with other launchers).
///
/// # Errors
///
/// If brush can't build the shell.
pub async fn build_shell<SE: brush_core::ShellExtensions>(
    options: &ShellOptions,
    launcher: SE::ProcessLauncher,
) -> Result<brush_core::Shell<SE>, brush_core::Error> {
    build_shell_with(options, launcher, Vec::new()).await
}

/// The deepest function calls may nest: on Sumi [`sumi::FUNCTION_DEPTH_MAX`] (deeper recursion
/// would near the end of a thread's 16 MiB stack; the session's budget, which all the threads'
/// stacks share, is kept by the room check at each call, [`tasks::CALL_HEADROOM`]); on the
/// host unlimited, as bash's is.
#[cfg(target_os = "sumi")]
const FUNCTION_DEPTH_MAX: Option<usize> = Some(sumi::FUNCTION_DEPTH_MAX);
#[cfg(not(target_os = "sumi"))]
const FUNCTION_DEPTH_MAX: Option<usize> = None;

/// Builds a Fude shell with the given launcher and extra builtins. bash's profile and rc files are
/// never read; Fude's function files and init file are loaded separately
/// ([`config::load_startup`]).
///
/// # Errors
///
/// If brush can't build the shell.
async fn build_shell_with<SE: brush_core::ShellExtensions>(
    options: &ShellOptions,
    launcher: SE::ProcessLauncher,
    extra: Vec<(String, brush_core::builtins::Registration<SE>)>,
) -> Result<brush_core::Shell<SE>, brush_core::Error> {
    let mut shell = brush_core::Shell::builder_with_extensions::<SE>()
        .interactive(options.interactive)
        .command_string_mode(options.command_mode)
        .read_commands_from_stdin(!options.command_mode)
        .profile(brush_core::ProfileLoadBehavior::Skip)
        .rc(brush_core::RcLoadBehavior::Skip)
        .shell_name(String::from("fude"))
        .shell_product_display_str(format!("fude {}", env!("CARGO_PKG_VERSION")))
        .shell_version(env!("CARGO_PKG_VERSION").to_string())
        .process_launcher(launcher)
        .default_builtins(brush_builtins::BuiltinSet::BashMode)
        .builtins(
            extra
                .into_iter()
                .chain([completions::registration::<SE>()])
                .collect::<Vec<_>>(),
        )
        .maybe_max_function_call_depth(FUNCTION_DEPTH_MAX)
        .build()
        .await?;
    // The memory the session is charged, for whoever asks (`$FUDE_SESSION_KIB`).
    #[cfg(target_os = "sumi")]
    let _ = shell.set_env_global(sumi::SESSION_KIB_VAR, sumi::session_kib_variable());
    if options.interactive {
        // The tools' flags for Tab (ruling T5-I1): brush's completion, the fallback editor's.
        completions::register(&mut shell)?;
        // brush's own editor (the fallback) shows the same default prompt.
        let _ = shell.set_env_global("PS1", brush_core::ShellVariable::new(prompt::default_ps1()));
        if std::env::var_os("HISTFILE").is_none()
            && let Some(file) = histfile()
        {
            let _ = shell.set_env_global(
                "HISTFILE",
                brush_core::ShellVariable::new(file.to_string_lossy().into_owned()),
            );
        }
    }
    Ok(shell)
}

/// brush's own history file: kept out of the user's home, next to Fude's own history (with
/// folders: `~/.local/share/fude/history`), which Fude's editor keeps on both systems (on
/// Sumi since phase 7.5b Task 7; in one file each would write over the other's lines). On
/// Sumi the folder is made if missing (in `ramfsd`: gone at shutdown).
fn histfile() -> Option<std::path::PathBuf> {
    let dir = history::default_path()?.parent()?.to_path_buf();
    if cfg!(target_os = "sumi") {
        let _ = std::fs::create_dir_all(&dir);
    }
    Some(dir.join("brush_history"))
}
