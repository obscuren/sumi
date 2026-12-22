//! Fude's configuration: `~/.config/fude/init`, an ordinary Fude script.
//! There is no second config format, and bash's rc files are not read. Before it come the
//! system's function files ([`SYSTEM_FUNCTIONS`]), so the init file has the last word.

use std::path::{Path, PathBuf};

use brush_core::{Shell, ShellExtensions};

/// Fude's config folder: `$XDG_CONFIG_HOME/fude`, else `~/.config/fude`.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(Path::new(&x).join("fude"));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/fude"))
}

/// The system's completion files: the tools' own, which xtask writes from their argument
/// parsers into the image (plan 7e Task 5).
pub const SYSTEM_COMPLETIONS: &str = "/sys/share/fude/completions";

/// Where completion files are read from, in order: the user's folder (`$FUDE_COMPLETIONS`,
/// else `$XDG_CONFIG_HOME/fude/completions`, else `~/.config/fude/completions`), then the
/// system's ([`SYSTEM_COMPLETIONS`]). A command's file in an earlier folder wins over a later
/// one's.
///
/// Fude's editor reads them for flags and their descriptions; brush's completion, which the
/// fallback editor on Sumi uses, offers the flags without descriptions
/// ([`crate::completions`]).
#[must_use]
pub fn completion_dirs() -> Vec<PathBuf> {
    completion_dirs_with(std::env::var_os("FUDE_COMPLETIONS").map(PathBuf::from))
}

/// [`completion_dirs`], with `user` (a `FUDE_COMPLETIONS`, as the shell has it) in place of the
/// process's own `$FUDE_COMPLETIONS`.
#[must_use]
pub fn completion_dirs_with(user: Option<PathBuf>) -> Vec<PathBuf> {
    let user = user.or_else(|| config_dir().map(|d| d.join("completions")));
    user.into_iter()
        .chain([PathBuf::from(SYSTEM_COMPLETIONS)])
        .collect()
}

/// The system's function files (from `fude/share/functions`): shell functions an interactive
/// Fude starts with, one a file named for it, as `ls`, which asks the bare `ls` for colours
/// and marks. The user's init file may replace or `unset -f` them.
pub const SYSTEM_FUNCTIONS: &str = "/sys/share/fude/functions";

/// Where `shell`'s function files are: its `$FUDE_FUNCTIONS`, else [`SYSTEM_FUNCTIONS`].
#[must_use]
pub fn functions_dir<SE: ShellExtensions>(shell: &Shell<SE>) -> PathBuf {
    shell
        .env_str("FUDE_FUNCTIONS")
        .filter(|dir| !dir.is_empty())
        .map_or_else(
            || PathBuf::from(SYSTEM_FUNCTIONS),
            |dir| PathBuf::from(dir.as_ref()),
        )
}

/// Whether `name` can name a function file: not a path, no editor's leftover (`.ls.swp`), and
/// nothing a command would read as an option (`-p`).
fn names_a_function(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['.', '-']) && !name.contains('/')
}

/// Whether `dir` ([`functions_dir`]) ships a function called `name`: such a function dresses
/// up the program of that name, which `only` and `always` narrow in its place.
#[must_use]
pub fn is_shipped(dir: &Path, name: &str) -> bool {
    names_a_function(name) && dir.join(name).is_file()
}

/// Runs what an interactive `shell` starts with: its function files, in the order of their
/// names, then the init file. Errors in one are reported and don't stop the next.
pub async fn load_startup<SE: ShellExtensions>(shell: &mut Shell<SE>, init: Option<&Path>) {
    let dir = functions_dir(shell);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| names_a_function(name))
        .collect();
    names.sort();
    for name in names {
        load_init(shell, &dir.join(name)).await;
    }
    if let Some(init) = init {
        load_init(shell, init).await;
    }
}

/// Where the init file is: `$FUDE_INIT` if set, else
/// `$XDG_CONFIG_HOME/fude/init`, else `~/.config/fude/init`.
#[must_use]
pub fn init_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FUDE_INIT") {
        return Some(PathBuf::from(p));
    }
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(Path::new(&x).join("fude/init"));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/fude/init"))
}

/// Runs the startup file `path` (the init file, or a function file) in `shell` if it exists.
/// Errors in it are reported and don't stop the shell.
pub async fn load_init<SE: ShellExtensions>(shell: &mut Shell<SE>, path: &Path) {
    if !path.is_file() {
        return;
    }
    let params = shell.default_exec_params();
    if let Err(e) = shell
        .source_script(path, std::iter::empty::<String>(), &params)
        .await
    {
        let mut err = shell.stderr();
        let _ = shell.display_error(&mut err, &e);
    }
}
