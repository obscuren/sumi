//! Fude's configuration: `~/.config/fude/init`, an ordinary Fude script.
//! There is no second config format, and bash's rc files are not read.

use std::path::{Path, PathBuf};

use brush_core::ShellExtensions;

/// Fude's config folder: `$XDG_CONFIG_HOME/fude`, else `~/.config/fude`.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(Path::new(&x).join("fude"));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".config/fude"))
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

/// Runs the init file in `shell` if it exists. Errors in it are reported and
/// don't stop the shell.
pub async fn load_init<SE: ShellExtensions>(shell: &mut brush_core::Shell<SE>, path: &Path) {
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
