//! Copy data only. The broker still verifies the actual code and its dependencies
//! on discovery and again at launch. Never run an installer or touch user state.
#[cfg(target_os = "sumi")]
use std::os::sumi::fs::{DirBuilderExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};
use sumi_bundle::{
    MAX_SOURCE, Manifest,
    catalogue::{Location, Origin},
    code::MAX_CODE_BYTES,
    relative_path,
};

pub(super) fn manage(
    install: bool,
    selected: Option<bool>,
    arg: &str,
    shell_home: Option<&str>,
    cwd: &Path,
) -> Result<String, String> {
    manage_in(
        install,
        selected,
        arg,
        shell_home,
        cwd,
        Path::new("/applications"),
    )
}

fn manage_in(
    install: bool,
    selected: Option<bool>,
    arg: &str,
    shell_home: Option<&str>,
    cwd: &Path,
    system: &Path,
) -> Result<String, String> {
    let home = selected.unwrap_or(true);
    let root = if home {
        shell_home
            .map(PathBuf::from)
            .filter(|p| p.has_root())
            .ok_or("home unavailable")?
            .join("applications")
    } else {
        system.to_owned()
    };
    let name = if install {
        Path::new(arg)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("expected PATH.app")?
            .to_owned()
    } else {
        super::directory(arg)?
    };
    let origin = if home { Origin::Home } else { Origin::System };
    Location::new(origin, &name).map_err(|_| "invalid bundle name")?;
    // Check both paths even without a broker. Never fall back to removing
    // a system bundle, including when HOME resolves to the filesystem root.
    if home && !install {
        let home_path = fs::canonicalize(&root).map_err(|_| "home applications unavailable")?;
        if home_path == system {
            return Err("system removal requires --system".into());
        }
        if selected.is_none()
            && system
                .join(&name)
                .try_exists()
                .map_err(|_| "cannot check system applications, use --home")?
        {
            if !root
                .join(&name)
                .try_exists()
                .map_err(|_| "cannot check home applications")?
            {
                return Err("system removal requires --system".into());
            }
            return Err("ambiguous installation, use --home or --system".into());
        }
    }
    let verb = if install { "install" } else { "remove" };
    // Sumi has slash-rooted paths but does not set cfg(unix).
    let source = if Path::new(arg).has_root() {
        PathBuf::from(arg)
    } else {
        cwd.join(arg)
    };
    let leftover =
        change(&root, &name, install.then_some(source.as_path()), home).map_err(|e| {
            format!(
                "{verb} {}: {}",
                super::safe(&name),
                super::safe(&e.to_string())
            )
        })?;
    let done = if install { "installed" } else { "removed" };
    let warning = leftover
        .map(|path| {
            format!(
                " (cleanup pending in {})",
                super::safe(&path.display().to_string())
            )
        })
        .unwrap_or_default();
    Ok(format!(
        "{done} {} {}{warning}\n",
        super::origin(home),
        super::safe(&name)
    ))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("expected a directory"));
    }
    Ok(())
}

fn absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn change(
    root: &Path,
    name: &str,
    source: Option<&Path>,
    home: bool,
) -> io::Result<Option<PathBuf>> {
    if source.is_some() && home && !root.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(root)?;
    }
    directory(root)?;
    let dest = root.join(name);
    if let Some(source) = source {
        directory(source)?;
        absent(&dest)?;
    } else {
        directory(&dest)?;
        if !fs::symlink_metadata(dest.join("app.toml"))?.is_file() {
            return Err(invalid("missing app.toml"));
        }
        inventory(&dest)?;
    }
    // Exclusive scratch directory on the same filesystem for atomic publication
    // and removal. Never reuse or clean up another operation's staging area.
    let scratch = (0..256)
        .find_map(|i| {
            let path = root.join(format!(".fude-stage-{i}"));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => Some(Ok(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .ok_or_else(|| invalid("too many interrupted installs"))??;
    let staged = scratch.join("bundle");
    let result = if let Some(source) = source {
        stage(source, &staged).and_then(|()| {
            absent(&dest)?;
            fs::rename(&staged, &dest)
        })
    } else {
        fs::rename(&dest, &staged)
    };
    let cleanup = fs::remove_dir_all(&scratch);
    // Rename is the commit point. Still refresh the catalogue when
    // post-commit cleanup fails and tell the user which directory remains.
    result?;
    Ok(cleanup.err().map(|_| scratch))
}

// Iterative traversal bounds both stack and work on untrusted directories.
fn inventory(source: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
    let mut entries = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(source.join(&dir))? {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            if entries.len() >= 1024
                || path.components().count() > 16
                || !path.to_str().is_some_and(relative_path)
            {
                return Err(invalid("invalid path or too many bundle entries"));
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(path.clone());
            } else if !kind.is_file() {
                return Err(invalid("expected regular bundle files"));
            }
            entries.push((path, kind.is_dir()));
        }
    }
    Ok(entries)
}

fn stage(source: &Path, staged: &Path) -> io::Result<()> {
    let entries = inventory(source)?;
    fs::DirBuilder::new().mode(0o755).create(staged)?;
    let mut remaining = 64_u64 << 20;
    for (path, dir) in entries {
        let out = staged.join(&path);
        if dir {
            fs::DirBuilder::new().mode(0o755).create(out)?;
            continue;
        }
        let limit = if path == Path::new("app.toml") {
            remaining.min(MAX_SOURCE as u64)
        } else {
            remaining
        };
        let mut reader = File::open(source.join(&path))?.take(limit + 1);
        let mut writer = File::create_new(&out)?;
        let bytes = io::copy(&mut reader, &mut writer)?;
        if bytes > limit {
            return Err(invalid("bundle size limit exceeded"));
        }
        remaining -= bytes;
        drop(writer);
        fs::set_permissions(
            out,
            fs::Permissions::from_mode(if path.starts_with("lib") {
                0o755
            } else {
                0o644
            }),
        )?;
    }
    let bytes = fs::read(staged.join("app.toml"))?;
    let app = Manifest::parse(&bytes)
        .map_err(|_| invalid("invalid app.toml"))?
        .application;
    if let Some(icon) = app.icon
        && !staged.join(icon).is_file()
    {
        return Err(invalid("missing icon"));
    }
    let exe = staged.join(app.executable);
    let len = fs::metadata(&exe)?.len();
    let mut head = Vec::new();
    File::open(&exe)?.take(65536).read_to_end(&mut head)?;
    if len > MAX_CODE_BYTES || sumi_elf::parse_headers(&head, len).is_err() {
        return Err(invalid("invalid application executable"));
    }
    fs::set_permissions(exe, fs::Permissions::from_mode(0o755))
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAME: &str = "Clock.app";
    fn bundle(dir: &Path) -> PathBuf {
        let source = dir.join(NAME);
        fs::create_dir_all(source.join("bin")).unwrap();
        fs::write(
            source.join("app.toml"),
            r#"[application]
id = "test.clock"
name = "Clock"
version = "1"
executable = "bin/clock"
"#,
        )
        .unwrap();
        // One executable x86-64 PT_LOAD spanning this header and table.
        let mut elf = [0u8; 120];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        for (off, n) in [
            (16, 2u16),
            (18, 62),
            (20, 1),
            (32, 64),
            (52, 64),
            (54, 56),
            (56, 1),
            (64, 1),
            (68, 5),
            (96, 120),
            (104, 120),
            (112, 4096),
        ] {
            elf[off..off + 2].copy_from_slice(&n.to_le_bytes());
        }
        elf[26] = 64;
        elf[82] = 64;
        fs::write(source.join("bin/clock"), elf).unwrap();
        source
    }
    #[test]
    fn offline_remove_requires_an_origin_for_duplicates_and_never_falls_back_to_system() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("applications");
        let system = dir.path().join("system");
        let local = bundle(&home);
        let other = bundle(&system);
        let remove = |origin| {
            manage_in(
                false,
                origin,
                NAME,
                dir.path().to_str(),
                dir.path(),
                &system,
            )
        };
        assert!(remove(None).unwrap_err().contains("ambiguous"));
        assert!(local.exists() && other.exists());
        remove(Some(true)).unwrap();
        assert!(!local.exists() && other.exists());
        assert!(remove(None).unwrap_err().contains("requires --system"));
        assert!(other.exists());
        remove(Some(false)).unwrap();
        assert!(!other.exists());
        let local = bundle(&home);
        let alias = fs::canonicalize(&home).unwrap();
        assert!(
            manage_in(
                false,
                Some(true),
                NAME,
                dir.path().to_str(),
                dir.path(),
                &alias
            )
            .unwrap_err()
            .contains("requires --system")
        );
        remove(None).unwrap();
        assert!(!local.exists());
    }
    #[test]
    fn interrupted_staging_is_neither_reused_nor_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let source = bundle(temp.path());
        let root = temp.path().join("applications");
        let old = root.join(".fude-stage-0");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("pending"), b"keep").unwrap();
        assert_eq!(change(&root, NAME, Some(&source), true).unwrap(), None);
        assert_eq!(change(&root, NAME, None, true).unwrap(), None);
        assert_eq!(fs::read(old.join("pending")).unwrap(), b"keep");
    }
    #[test]
    fn install_remove_preserves_source_documents_and_existing_installs() {
        let t = tempfile::tempdir().unwrap();
        let source = bundle(t.path());
        let root = t.path().join("applications");
        let doc = t.path().join("personal");
        fs::write(&doc, "mine").unwrap();
        change(&root, NAME, Some(&source), true).unwrap();
        let exe = root.join(NAME).join("bin/clock");
        assert_ne!(fs::metadata(&exe).unwrap().permissions().mode() & 0o100, 0);
        fs::write(source.join("bin/clock"), "bad").unwrap();
        assert_eq!(
            change(&root, NAME, Some(&source), true).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::metadata(exe).unwrap().len(), 120);
        change(&root, NAME, None, true).unwrap();
        assert!(!root.join(NAME).exists());
        assert_eq!(fs::read_to_string(doc).unwrap(), "mine");
        assert!(source.exists());
        assert!(change(&root, NAME, Some(&source), true).is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
    #[test]
    fn reject_links_oversized_manifest_and_unrelated_directories() {
        let t = tempfile::tempdir().unwrap();
        let source = bundle(t.path());
        let root = t.path().join("applications");
        std::os::unix::fs::symlink(t.path(), source.join("loop")).unwrap();
        assert!(change(&root, NAME, Some(&source), true).is_err());
        fs::remove_file(source.join("loop")).unwrap();
        fs::write(source.join("app.toml"), vec![b' '; MAX_SOURCE + 1]).unwrap();
        assert!(change(&root, NAME, Some(&source), true).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::create_dir(root.join(NAME)).unwrap();
        assert!(change(&root, NAME, None, true).is_err());
        assert!(root.join(NAME).exists());
    }
}
