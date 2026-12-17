//! Package exactly the bytes checked here, both for run and for distribution.
use crate::guest::Guest;
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use sumi_bundle::{
    MAX_SOURCE,
    catalogue::{Entry, Location, Origin},
};
use sumi_elf::layout::{self, Kind};

type Files = Vec<(String, Vec<u8>)>;

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!(
            "expected a regular file of at most {limit} bytes: {}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} grew past size limit", path.display()));
    }
    Ok(bytes)
}

fn manifest(name: &str, bytes: &[u8]) -> Result<Entry, String> {
    Location::new(Origin::Home, &format!("{name}.app"))
        .and_then(|loc| Entry::parse(loc, bytes))
        .map_err(|e| format!("invalid bundle or app.toml: {e:?}"))
}

fn executable(guest: Guest, bytes: &[u8]) -> Result<(), String> {
    let image = sumi_elf::parse_headers_for(bytes, bytes.len() as u64, guest.elf())
        .map_err(|e| e.to_string())?;
    guest.layout(bytes, Kind::Static)?;
    // Static PIE still has a relocation table. Inspect tags directly so we
    // don't expand untrusted dependency names or walk relocation lists.
    let headers = layout::headers_for(bytes, guest.elf())?;
    let mut tables = headers
        .phdrs
        .iter()
        .filter(|p| p.kind == layout::PT_DYNAMIC);
    let bad = "invalid static PIE dynamic table";
    let p = tables.next().ok_or(bad)?;
    if tables.next().is_some()
        || p.filesz > p.memsz
        || p.filesz > 65536
        || !p.filesz.is_multiple_of(16)
        || !image.segments.iter().any(|s| {
            let Some(delta) = p.vaddr.checked_sub(s.vaddr) else {
                return false;
            };
            delta
                .checked_add(p.filesz)
                .is_some_and(|end| end <= s.filesz)
                && s.file_offset.checked_add(delta) == Some(p.offset)
        })
    {
        return Err(bad.into());
    }
    let data = bytes
        .get(p.offset as usize..)
        .and_then(|b| b.get(..p.filesz as usize))
        .ok_or(bad)?;
    for tag in data.as_chunks::<16>().0 {
        match u64::from_le_bytes(tag[..8].try_into().unwrap()) {
            0 => return Ok(()),
            1 | 15 | 29 => {
                return Err("static application declares a dependency or library path".into());
            }
            _ => {}
        }
    }
    Err(bad.into())
}

fn resources(project: &Path, icon: Option<&str>, files: &mut Files) -> Result<(), String> {
    let mut pending = Vec::new();
    match project.join("resources").symlink_metadata() {
        Ok(meta) if meta.is_dir() => pending.push("resources".to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        _ => return Err("resources must be a directory without symlinks".into()),
    }
    let mut budget = 16 << 20;
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for child in fs::read_dir(project.join(&dir)).map_err(|e| e.to_string())? {
            count += 1;
            if count > 256 {
                return Err("too many resource entries".into());
            }
            let child = child.map_err(|e| e.to_string())?;
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| "resource name is not UTF-8")?;
            let path = format!("{dir}/{name}");
            let kind = child.file_type().map_err(|e| e.to_string())?;
            if !sumi_bundle::relative_path(&path)
                || name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "Cargo.toml" | "Cargo.lock" | "target" | "src"
                )
                || name.ends_with(".rs")
            {
                return Err(format!("invalid resource path: {path}"));
            }
            if kind.is_dir() {
                pending.push(path)
            } else if kind.is_file() {
                let data = read(&child.path(), budget)?;
                budget -= data.len() as u64;
                files.push((path, data));
            } else {
                return Err(format!("unsupported resource: {path}"));
            }
        }
    }
    if let Some(icon) = icon {
        if !icon.contains('/')
            && !icon.starts_with('.')
            && [".svg", ".png", ".jpg", ".jpeg"]
                .iter()
                .any(|ext| icon.ends_with(ext))
        {
            files.push((icon.into(), read(&project.join(icon), budget)?));
        }
        if !files
            .iter()
            .any(|(path, data)| path == icon && !data.is_empty())
        {
            return Err(format!("missing or invalid icon: {icon}"));
        }
    }
    Ok(())
}

pub(super) fn collect(
    project: &Path,
    name: &str,
    binary: &Path,
    guest: Guest,
) -> Result<Files, String> {
    if !project.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(format!("invalid project directory: {}", project.display()));
    }
    let source = read(&project.join("app.toml"), MAX_SOURCE as u64)?;
    let app = manifest(name, &source)?.manifest.application;
    if app.executable != format!("bin/{name}") {
        return Err(format!("expected executable bin/{name}"));
    }
    // A symlink in target/<triple>/release would redirect both input and output.
    for dir in binary
        .ancestors()
        .skip(1)
        .take_while(|p| p.starts_with(project))
    {
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(format!("invalid build directory: {}", dir.display()));
        }
    }
    // Match appd's limit for the main image on a named launch.
    let bytes = read(binary, 8 << 20)?;
    executable(guest, &bytes)?;
    let mut files = vec![("app.toml".into(), source), (app.executable, bytes)];
    resources(project, app.icon.as_deref(), &mut files)?;
    files[2..].sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

struct Stage(PathBuf);
impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = parent.join(format!(
            ".sumi-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn swap(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::other("atomic replacement unsupported"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn swap(stage: &Path, dest: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(stage.as_os_str().as_bytes())?;
    let to = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, nul-terminated strings for this call.
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn replaceable(dest: &Path, name: &str, source: &[u8]) -> Result<bool, String> {
    match dest.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Ok(m) if m.is_dir() => (),
        _ => return Err(format!("invalid output {}", dest.display())),
    }
    let old = manifest(name, &read(&dest.join("app.toml"), MAX_SOURCE as u64)?)?
        .manifest
        .application;
    let new = manifest(name, source)?.manifest.application;
    if old.id != new.id || old.executable != new.executable {
        return Err("refusing to replace another application".into());
    }
    // Apply the same resource limits and reject links before removing an old tree.
    resources(dest, old.icon.as_deref(), &mut Vec::new())?;
    for path in [dest.to_owned(), dest.join("bin")] {
        if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("invalid bundle directory".into());
        }
        for entry in fs::read_dir(&path).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let file = entry.file_name();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let valid = if path == dest {
                kind.is_dir() && (file == "resources" || file == "bin")
                    || kind.is_file()
                        && (file == "app.toml"
                            || old.icon.as_ref().is_some_and(|icon| file == icon.as_str()))
            } else {
                kind.is_file() && file == name
            };
            if !valid {
                return Err(format!(
                    "unexpected file in prior bundle: {}",
                    entry.path().display()
                ));
            }
        }
    }
    if !dest.join(old.executable).is_file() {
        return Err("missing previous executable".into());
    }
    Ok(true)
}

pub(super) fn publish(
    project: &Path,
    name: &str,
    binary: &Path,
    output: &Path,
    guest: Guest,
) -> Result<PathBuf, String> {
    let files = collect(project, name, binary, guest)?;
    let dest = output.join(format!("{name}.app"));
    let replace = replaceable(&dest, name, &files[0].1)?;
    let install = || -> io::Result<()> {
        fs::create_dir_all(output)?;
        if !output.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("invalid output directory"));
        }
        let stage = Stage::new(output)?;
        let app = stage.0.join("bundle");
        for (path, data) in files {
            let to = app.join(&path);
            fs::create_dir_all(to.parent().unwrap())?;
            let mode = if path.starts_with("bin/") {
                0o755
            } else {
                0o644
            };
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(to)?
                .write_all(&data)?;
        }
        if replace {
            swap(&app, &dest)
        } else {
            fs::rename(app, &dest)
        }
    };
    install().map_err(|e| format!("publishing {}: {e}", dest.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    const SOURCE: &str = r#"[application]
id="org.sumi.notes"
name="Notes"
version="1"
executable="bin/notes"
icon="resources/icon.svg"
"#;
    fn pie() -> Vec<u8> {
        let mut bytes = crate::pie::testing::static_pie();
        bytes.resize(0x5800, 0);
        bytes[24..32].copy_from_slice(&0x1000u64.to_le_bytes());
        for p in bytes[64..64 + 56 * 7].as_chunks_mut::<56>().0 {
            p.copy_within(16..24, 8);
            p.copy_within(40..48, 32);
        }
        bytes
    }
    #[test]
    fn checks_guest_and_static_dependencies() {
        let mut bytes = pie();
        executable(Guest::X86, &bytes).unwrap();
        assert!(executable(Guest::Arm, &bytes).is_err());
        bytes[18..20].copy_from_slice(&Guest::Arm.machine().to_le_bytes());
        executable(Guest::Arm, &bytes).unwrap();
        bytes[0x4010] = 1;
        assert!(
            executable(Guest::Arm, &bytes)
                .unwrap_err()
                .contains("dependency")
        );
    }
    #[test]
    fn rejects_build_files_and_oversized_resources() {
        let tmp = Stage::new(&std::env::temp_dir()).unwrap();
        let dir = tmp.0.join("resources");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Cargo.toml"), "private").unwrap();
        assert!(resources(&tmp.0, None, &mut Vec::new()).is_err());
        fs::remove_file(dir.join("Cargo.toml")).unwrap();
        fs::File::create(dir.join("data"))
            .unwrap()
            .set_len((16 << 20) + 1)
            .unwrap();
        assert!(resources(&tmp.0, None, &mut Vec::new()).is_err());
    }
    #[test]
    fn only_validated_files_are_published() {
        let tmp = Stage::new(&std::env::temp_dir()).unwrap();
        let root = &tmp.0;
        let bin = root.join("notes");
        let out = root.join("out");
        let run = || publish(root, "notes", &bin, &out, Guest::X86);
        fs::write(&bin, pie()).unwrap();
        fs::write(root.join("app.toml"), SOURCE).unwrap();
        fs::write(root.join("Cargo.lock"), "private").unwrap();
        fs::create_dir(root.join("resources")).unwrap();
        let icon = root.join("resources/icon.svg");
        assert!(run().is_err());
        assert!(!out.exists());
        fs::write(&icon, "first").unwrap();
        let app = run().unwrap();
        assert!(!app.join("Cargo.lock").exists());
        assert_eq!(fs::read(app.join("bin/notes")).unwrap(), pie());
        fs::write(&icon, "second").unwrap();
        run().unwrap();
        let unrelated = app.join("personal.txt");
        fs::write(&unrelated, "keep").unwrap();
        assert!(run().is_err());
        assert_eq!(fs::read_to_string(&unrelated).unwrap(), "keep");
        fs::remove_file(unrelated).unwrap();
        symlink(root, root.join("resources/leak")).unwrap();
        assert!(run().is_err());
        fs::write(root.join("app.toml"), "bad").unwrap();
        assert!(run().is_err());
        assert_eq!(
            fs::read_to_string(app.join("resources/icon.svg")).unwrap(),
            "second"
        );
        assert_eq!(fs::read_dir(out).unwrap().count(), 1);
    }
}
