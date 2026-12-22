//! Fude's shell functions in the system image: the files of `fude/share/functions`, put under
//! `share/fude/functions/` (`/sys/share/fude/functions/`), which an interactive Fude reads
//! before the user's init file.

use std::fs;
use std::path::Path;

/// Where the functions go in the system image.
const FOLDER: &str = "share/fude/functions";

/// The functions: `(image path, contents)`, one a file named for it, sorted by name. A name
/// with a leading dot (an editor's leftover) is left out, as Fude would.
pub fn files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let dir = root.join("fude/share/functions");
    let wrong = |path: &Path, e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| wrong(&dir, e))? {
        let path = entry.map_err(|e| wrong(&dir, e))?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{}: not a UTF-8 name", path.display()))?;
        if !name.starts_with('.') {
            let bytes = fs::read(&path).map_err(|e| wrong(&path, e))?;
            files.push((format!("{FOLDER}/{name}"), bytes));
        }
    }
    files.sort();
    Ok(files)
}
