//! kibi's syntax files for the system image (phase 7.6; `third_party/kibi/SUMI.md`): every
//! `third_party/kibi/syntax.d/*.ini`, unchanged, under `share/kibi/syntax.d/`
//! (`/sys/share/kibi/syntax.d/`, where kibi looks after the user's own folder).

use std::fs;
use std::path::Path;

/// Where kibi's syntax files go in the system image.
pub const SYNTAX_FOLDER: &str = "share/kibi/syntax.d";

/// kibi's syntax files: `(image path, contents)`, one a language, sorted by name.
pub fn syntax_files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let dir = root.join("third_party/kibi/syntax.d");
    let entries =
        fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
            .path();
        if path.extension().is_none_or(|x| x != "ini") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{}: not a UTF-8 name", path.display()))?;
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        files.push((format!("{SYNTAX_FOLDER}/{name}"), bytes));
    }
    files.sort();
    Ok(files)
}
