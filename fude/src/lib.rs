//! Fude (筆, "brush"), Sumi's shell.
//!
//! Fude is a thin Sumi layer over brush (`third_party/brush`): brush parses and
//! runs the shell language, Fude chooses how the shell meets the OS through
//! brush's `ShellExtensions` seam, and adds its own prompt, editor and builtins.

pub mod backend;
pub mod builtins;
pub mod capture;
pub mod config;
pub mod editor;
pub mod history;
pub mod launcher;
pub mod narrow;
pub mod prompt;
pub mod stages;
pub mod style;

use brush_builtins::ShellBuilderExt as _;
use brush_core::extensions::{DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl};

/// The launcher Fude runs brush with on the host.
pub type HostLauncher = launcher::FudeLauncher<DefaultProcessLauncher>;

/// The shell extensions Fude runs brush with on the host: brush's own
/// launcher, wrapped in Fude's [`launcher::FudeLauncher`].
pub type FudeExtensions = ShellExtensionsImpl<DefaultErrorFormatter, HostLauncher>;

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

/// Builds a Fude shell with the given launcher and extra builtins. bash's profile and rc files are
/// never read; Fude's init file is loaded separately ([`config::load_init`]).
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
        .builtins(extra)
        .build()
        .await?;
    if options.interactive {
        // brush's own editor (the fallback) shows the same default prompt.
        let _ = shell.set_env_global("PS1", brush_core::ShellVariable::new(prompt::default_ps1()));
        // Keep brush's own history file out of the user's home; Fude keeps its
        // own history (with folders) next to it.
        if std::env::var_os("HISTFILE").is_none()
            && let Some(dir) = history::default_path().and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        {
            let file = dir.join("brush_history");
            let _ = shell.set_env_global(
                "HISTFILE",
                brush_core::ShellVariable::new(file.to_string_lossy().into_owned()),
            );
        }
    }
    Ok(shell)
}
