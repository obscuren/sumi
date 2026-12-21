//! Output paths shared with the existing guest builders. Only inspect the
//! build trees each script can write. In particular, do not walk an entire
//! checkout, a personal run directory, other fixtures or the evidence store.
use super::preflight::{directories, regular};
use crate::guest::Guest;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// A cache miss can remove old toolchain directories, and a cache hit can
/// still replace files in an existing ESP. Checking only the top directory
/// misses redirected ancestors and hard-linked output files inside it.
/// Inspect metadata, never file contents. A cold cache is fine.
fn cache(root: &Path, relative: &Path) -> Result<(), String> {
    directories(root, relative)?;
    let path = root.join(relative);
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let mut pending = vec![path];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            // DirEntry::metadata does not follow symlinks.
            let m = entry.metadata().map_err(|e| e.to_string())?;
            if m.is_dir() {
                pending.push(entry.path());
            } else if !m.is_file() || m.nlink() != 1 {
                return Err(format!(
                    "refusing aliased or special build output under {}",
                    relative.display()
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn check(root: &Path, guest: Guest, editor: bool) -> Result<(), String> {
    directories(root, Path::new(crate::boot_parent(guest)))?;
    let shared = Path::new(match guest {
        Guest::X86 => "target/sumi",
        Guest::Arm => "target/sumi/aarch64",
    });
    for lock in ["", "toolchain-lock", "musl-lock"] {
        if guest == Guest::X86 && lock == "musl-lock" {
            continue;
        }
        let dir = shared.join(lock);
        directories(root, &dir)?;
        let file = root.join(dir).join("xtask.lock");
        if !file
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            regular(&file)?;
        }
    }
    for dir in ["images", "toolchain"] {
        cache(root, &shared.join(dir))?;
    }
    let native = if guest == Guest::Arm {
        shared
    } else {
        Path::new("target")
    };
    for dir in ["musl", "tcc"] {
        cache(root, &native.join(dir))?;
    }
    if guest == Guest::Arm {
        cache(root, &native.join("user-c"))?;
    }
    for dir in [
        "target/kernel",
        "target/user",
        "target/user-exec",
        "target/user-c",
        "target/user-c-dso",
        "target/user-std",
        "target/fude-sumi",
        "target/kibi",
    ] {
        cache(root, &guest.cargo_dir(dir))?;
    }
    if editor {
        cache(root, Path::new("apps/Edit/target"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn redirected_builds_never_reach_the_builder() {
        for (guest, base) in [
            (Guest::X86, "target/sumi"),
            (Guest::Arm, "target/sumi/aarch64"),
        ] {
            for dir in ["toolchain", "toolchain-lock", "images"] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path();
                fs::create_dir_all(root.join(base)).unwrap();
                let outside = root.join("unrelated");
                fs::create_dir(&outside).unwrap();
                let sentinel = outside.join("keep");
                fs::write(&sentinel, "unchanged").unwrap();
                symlink(&outside, root.join(base).join(dir)).unwrap();
                assert!(check(root, guest, false).is_err(), "{base}/{dir}");
                assert_eq!(fs::read(sentinel).unwrap(), b"unchanged");
            }
        }
    }

    #[test]
    fn an_existing_esp_or_lock_may_not_alias_another_file() {
        for (guest, leaf) in [
            (Guest::X86, "target/sumi/images/sumi-kernel"),
            (Guest::X86, "target/sumi/toolchain-lock/xtask.lock"),
            (
                Guest::Arm,
                "target/sumi/aarch64/images/esp/boot/sumi-kernel",
            ),
            (
                Guest::Arm,
                "target/sumi/aarch64/images/esp/EFI/BOOT/BOOTAA64.EFI",
            ),
            (Guest::Arm, "target/sumi/aarch64/musl-lock/xtask.lock"),
            (
                Guest::Arm,
                "apps/Edit/target/aarch64-unknown-sumi/release/Edit",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let out = root.join(leaf);
            fs::create_dir_all(out.parent().unwrap()).unwrap();
            let keep = root.join("keep");
            fs::write(&keep, "unchanged").unwrap();
            check(root, guest, true).unwrap();
            fs::hard_link(&keep, out).unwrap();
            assert!(check(root, guest, true).is_err(), "{leaf}");
            assert_eq!(fs::read(keep).unwrap(), b"unchanged");
        }
    }
}
