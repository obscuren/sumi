//! The sources of `/bin/awk`, the original awk (`third_party/awk`, its `SUMI.md`; invariant T13).
//!
//! `third_party/awk` holds upstream's files unchanged, and `sumi/` beside them holds the three C
//! files that upstream's makefile would make, and Sumi's patches. [`sources`] puts them together
//! in `target/`. Upstream's makefile never runs. [`crate::user`] builds the result as it builds
//! the other C programs, and the tests here build it for the Mac.

use std::fs;
use std::path::{Path, PathBuf};

use crate::guest::Guest;

/// awk's vendored source, relative to the repository root.
pub const SOURCE: &str = "third_party/awk";
/// The made files and the patches, below [`SOURCE`].
const SUMI: &str = "sumi";
/// Upstream's program that makes `proctab.c` on the build machine: no part of awk.
const MAKETAB: &str = "maketab.c";

/// Where the patched copy for `guest` is made, relative to the repository root.
pub fn out_dir(guest: Guest) -> &'static str {
    match guest {
        Guest::Arm => "target/sumi/aarch64/awk",
        _ => "target/awk",
    }
}

/// Makes the patched copy anew in `out`, and gives its `.c` files, sorted.
pub fn sources(root: &Path, out: &Path) -> Result<Vec<PathBuf>, String> {
    let source = root.join(SOURCE);
    if out.exists() {
        fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for dir in [source.clone(), source.join(SUMI)] {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let (path, name) = (entry.path(), entry.file_name());
            if path.extension().is_some_and(|x| x == "c" || x == "h") && name != MAKETAB {
                fs::copy(&path, out.join(name)).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    crate::std_toolchain::apply_patches(&source.join(SUMI).join("patches"), out)?;
    crate::c::sources(out)
}

#[cfg(test)]
mod tests;
