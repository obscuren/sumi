//! Bind inputs before reserving an attempt. A rerun regenerates synthetic
//! disks in new private directories. It never accepts a path to prior media.
use super::cases::{Action, Case};
use crate::{accounts, doctor, guest::Guest, qemu};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inputs {
    pub revision: String,
    pub tree: String,
    pub staged: bool,
    pub facts: BTreeMap<String, String>,
}

/// Do not follow a link when opening an evidence file. Nonblocking open
/// avoids hanging on a FIFO where a regular log should have been.
pub(super) fn regular(path: &Path) -> Result<File, String> {
    // Check type before open as even opening a device can have effects.
    // Recheck the opened descriptor as well in case the name changed.
    let m = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(format!("expected one unaliased file at {}", path.display()));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let m = file.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(format!("expected one unaliased file at {}", path.display()));
    }
    Ok(file)
}

pub(super) fn digest(mut input: impl Read) -> Result<String, String> {
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

fn output(root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("preflight {program}: {e}"))?;
    if !out.status.success() {
        return Err(format!("preflight {program} {} failed", args.join(" ")));
    }
    // No diagnostics, filenames or environment contents go into the journal.
    String::from_utf8(out.stdout)
        .map(|s| s.trim().to_owned())
        .map_err(|_| format!("invalid {program} output"))
}

/// Staged-only rehearsal lets reviewers reproduce the exact tree before
/// the commit exists. A separately authorized campaign requires clean HEAD.
fn source(root: &Path, campaign: bool) -> Result<(String, String, bool), String> {
    let git = |args: &[&str]| output(root, "git", args);
    if !git(&["ls-files", "--others", "--exclude-standard"])?.is_empty()
        || git(&["diff", "--quiet"]).is_err()
    {
        return Err(
            "unbound source changes: use a clean checkout or an entirely staged short rehearsal"
                .into(),
        );
    }
    let head = git(&["rev-parse", "HEAD"])?;
    let base = git(&["rev-parse", "HEAD^{tree}"])?;
    let tree = if git(&["diff", "--cached", "--quiet"]).is_ok() {
        base.clone()
    } else {
        git(&["write-tree"])?
    };
    if campaign && base != tree {
        return Err("campaign needs a committed revision".into());
    }
    let staged = tree != base;
    Ok((head, tree, staged))
}

/// Only steering variables are inputs. Personal account data, tokens and
/// unrelated login-shell state must never be serialized into a report.
fn environment() -> String {
    let mut h = blake3::Hasher::new();
    for (name, value) in std::env::vars_os().collect::<BTreeMap<_, _>>() {
        let key = name.to_string_lossy();
        if key.starts_with("SUMI_")
            || key.starts_with("KURAFS_")
            || key.starts_with("RUST")
            || key.starts_with("CARGO_BUILD_")
            || key.starts_with("CARGO_PROFILE_")
            || key.starts_with("CARGO_TARGET_")
            || matches!(
                key.as_ref(),
                "PATH"
                    | "CC"
                    | "CFLAGS"
                    | "CARGO_HOME"
                    | "CARGO_NET_OFFLINE"
                    | "CARGO_INCREMENTAL"
                    | "SOURCE_DATE_EPOCH"
                    | "CARGO_ENCODED_RUSTFLAGS"
                    | "SDKROOT"
                    | "MACOSX_DEPLOYMENT_TARGET"
                    | "TZ"
            )
        {
            h.update(name.as_encoded_bytes())
                .update(&[0])
                .update(value.as_encoded_bytes())
                .update(&[0]);
        }
    }
    h.finalize().to_hex().to_string()
}

fn available(root: &Path) -> Result<u64, String> {
    // POSIX -P keeps the capacity fields on one line. Count KiB available
    // to this user, not total capacity or the sparse image's logical size.
    let df = output(root, "df", &["-Pk", "target"])?;
    df.lines()
        .last()
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|s| s.parse::<u64>().ok())
        .and_then(|n| n.checked_mul(1024))
        .ok_or_else(|| "cannot determine free space".into())
}

pub(super) fn room(bytes: u64, cases: &[Case]) -> Result<(), String> {
    let guests = cases
        .iter()
        .filter(|c| matches!(c.action, Action::Boot(..)))
        .count() as u64;
    let build = if guests > 0 || cases.iter().any(|c| c.held().is_some()) {
        8
    } else {
        2
    };
    let required = (build + 2 * guests) << 30;
    if bytes < required {
        return Err(format!(
            "need at least {required} bytes free for build, disks and evidence"
        ));
    }
    Ok(())
}

/// Walk existing components before any mkdir or guest lock acquisition.
/// Only caller-independent paths built from constants and validated names
/// reach here. A missing suffix can be created by the usual boot builder.
pub(super) fn directories(root: &Path, relative: &Path) -> Result<(), String> {
    let mut path = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err("invalid subdirectory".into());
        }
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Err(format!("refusing redirected directory {}", path.display())),
        }
    }
    Ok(())
}

/// Capacity is an admission check for remaining work. Retaining a new
/// disk may reduce free space. It cannot invalidate a finished attempt.
pub(super) fn capacity(root: &Path, remaining: &[Case]) -> Result<(), String> {
    if remaining.is_empty() {
        return Ok(());
    }
    room(available(root)?, remaining)
}

pub(super) fn check(root: &Path, cases: &[Case]) -> Result<Inputs, String> {
    super::journal::check_parent(root)?;
    let (revision, tree, staged) = source(root, cases.iter().any(|c| c.held().is_some()))?;

    let mut facts = BTreeMap::new();
    facts.insert("cargo".into(), output(root, "cargo", &["--version"])?);
    let compiler = output(root, "rustc", &["-vV"])?;
    let host = compiler
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .ok_or("missing rustc host")?;
    facts.insert("rustc".into(), compiler.clone());
    facts.insert(
        "host".into(),
        digest(output(root, "uname", &["-n"])?.as_bytes())?,
    );
    facts.insert("platform".into(), output(root, "uname", &["-srm"])?);
    facts.insert("environment".into(), environment());
    facts.insert(
        "runner".into(),
        digest(
            File::open(std::env::current_exe().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )?,
    );
    facts.insert(
        "dependency lock".into(),
        digest(regular(&root.join("Cargo.lock"))?)?,
    );
    // Resolve the workspace without fetching missing dependencies or
    // allowing Cargo to change the lock file under a running batch.
    metadata(root, host, "Cargo.toml")?;
    if cases.iter().any(
        |c| matches!(c.action, Action::Boot(_, name) if crate::kura_boot::uses_host_zone(name)),
    ) {
        facts.insert("console time zone".into(), zone_digest(root)?);
    }
    for guest in [Guest::X86, Guest::Arm] {
        if cases
            .iter()
            .any(|c| matches!(c.action, Action::Boot(g, _) if g == guest))
        {
            let editor = cases
                .iter()
                .any(|c| c.action == Action::Boot(guest, "graphical-install"));
            guest_inputs(root, guest, editor, &mut facts)?;
        }
    }
    Ok(Inputs {
        revision,
        tree,
        staged,
        facts,
    })
}

/// A normal image uses the resolved POSIX rule, which may change even
/// when TZ and the tracked sources have not. Keep only its fingerprint.
pub(super) fn zone_digest(root: &Path) -> Result<String, String> {
    directories(root, Path::new("conf"))?;
    let path = root.join(crate::timezone::OVERRIDE);
    if !path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        regular(&path)?;
    }
    let rule = crate::timezone::image_rule(root).map_err(|_| "invalid guest time zone")?;
    digest(rule.as_bytes())
}

fn metadata(root: &Path, target: &str, manifest: &str) -> Result<(), String> {
    output(
        root,
        "cargo",
        &[
            "metadata",
            "--offline",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            target,
            "--manifest-path",
            manifest,
        ],
    )?;
    Ok(())
}

/// Cargo metadata accepts a known triple even if rustup never installed
/// its libraries. ARM user programs and the kernel use different triples.
fn stable_target(
    root: &Path,
    target: &str,
    facts: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    metadata(root, target, "Cargo.toml")?;
    let libdir = output(
        root,
        "rustc",
        &["--target", target, "--print", "target-libdir"],
    )?;
    let names = std::fs::read_dir(libdir)
        .map_err(|_| format!("missing Rust target {target}"))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    for lib in ["liballoc-", "libcore-", "libcompiler_builtins-"] {
        let mut files = names.iter().filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(lib) && n.ends_with(".rlib"))
        });
        let Some(file) = files.next() else {
            return Err(format!("missing {lib} for {target}"));
        };
        if files.next().is_some() {
            return Err(format!("ambiguous {lib} for {target}"));
        }
        facts.insert(
            format!("{target} {lib}rlib"),
            digest(File::open(file).map_err(|e| e.to_string())?)?,
        );
    }
    Ok(())
}

/// Ask the pinned Cargo for the actual build graph without compiling
/// packages or running build scripts. This includes the patched library's own
/// registry packages, invisible to ordinary workspace metadata.
fn guest_graph(
    root: &Path,
    tools: &crate::std_toolchain::Toolchain,
    manifest: &str,
    out: &Path,
) -> Result<(), String> {
    let mut cmd = crate::std_toolchain::build_command(root, tools, Path::new(manifest), out)?;
    let status = cmd
        .args([
            "--offline",
            "--locked",
            "-Zunstable-options",
            "--unit-graph",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "cannot resolve offline guest and standard library dependencies for {manifest}"
        ));
    }
    Ok(())
}

fn guest_manifests(editor: bool) -> Vec<&'static str> {
    let mut manifests = vec![
        "user-std/Cargo.toml",
        "fude/Cargo.toml",
        "third_party/kibi/Cargo.toml",
    ];
    if editor {
        manifests.push("apps/Edit/Cargo.toml");
    }
    manifests
}

fn guest_inputs(
    root: &Path,
    guest: Guest,
    editor: bool,
    facts: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let arch = guest.name();
    facts.insert("guest cores".into(), qemu::CORES.to_string());
    facts.insert(
        "guest RAM".into(),
        crate::desktop_memory::selected().qemu().into(),
    );
    // Require a populated bootloader cache. Otherwise the ordinary build
    // could fetch a new Limine at launch and silently change a retry.
    directories(root, Path::new("target/limine"))?;
    let efi = match guest {
        Guest::X86 => "BOOTX64.EFI",
        Guest::Arm => "BOOTAA64.EFI",
    };
    facts.insert(
        efi.into(),
        digest(regular(&root.join("target/limine").join(efi))?)?,
    );
    directories(root, Path::new("user/testconf"))?;
    super::outputs::check(root, guest, editor)?;
    stable_target(root, guest.kernel(), facts)?;
    let user_target = format!("{arch}-unknown-none");
    if user_target != guest.kernel() {
        stable_target(root, &user_target, facts)?;
    }
    let scratch = tempfile::Builder::new()
        .prefix("kura-probe-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(root.join("target"))
        .map_err(|e| e.to_string())?;
    let toolchain = crate::std_toolchain::for_preflight(root, guest, &scratch)?;
    let library = toolchain.sysroot.join("lib/rustlib/src/rust/library");
    facts.insert(
        format!("{arch} std lock"),
        digest(regular(&library.join("Cargo.lock"))?)?,
    );
    facts.insert(
        format!("{arch} compiler"),
        digest(File::open(toolchain.rustc()).map_err(|e| e.to_string())?)?,
    );
    for manifest in guest_manifests(editor) {
        let dir = Path::new(manifest).parent().expect("guest workspace");
        directories(root, dir)?;
        facts.insert(
            format!("{manifest} lock"),
            digest(regular(&root.join(dir).join("Cargo.lock"))?)?,
        );
        guest_graph(root, &toolchain, manifest, &scratch.path().join("graph"))?;
    }
    facts.insert(
        "guest compiler".into(),
        output(root, "rustup", &["run", &toolchain.nightly, "rustc", "-vV"])?,
    );
    facts.insert(
        "clang".into(),
        output(root, doctor::CLANG, &["--version"])?
            .lines()
            .next()
            .unwrap_or_default()
            .into(),
    );
    let tools = doctor::LlvmTools::find()?;
    for (name, tool) in [
        ("rust-lld", tools.ar.with_file_name("rust-lld")),
        ("llvm-objcopy", tools.ar.with_file_name("llvm-objcopy")),
        ("ar", tools.ar),
        ("nm", tools.nm),
        ("objdump", tools.objdump),
    ] {
        facts.insert(
            name.into(),
            digest(File::open(tool).map_err(|e| e.to_string())?)?,
        );
    }
    let version = qemu::doctor(guest)?;
    crate::gpu::preflight(guest, crate::gpu::Gpu::Virtio)?;
    facts.insert(
        format!("{arch} emulator"),
        version
            .rsplit_once(" (")
            .map_or(version.as_str(), |v| v.0)
            .into(),
    );
    let emulator = qemu::emulator(guest);
    let path = if emulator.is_absolute() {
        emulator
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|p| p.join(&emulator))
            .find(|p| p.is_file())
            .ok_or("missing QEMU")?
    };
    facts.insert(
        format!("{arch} binary"),
        digest(File::open(path).map_err(|e| e.to_string())?)?,
    );
    for name in qemu::firmware_files(guest) {
        facts.insert(
            name.into(),
            digest(File::open(qemu::firmware(guest).join(name)).map_err(|e| e.to_string())?)?,
        );
    }
    facts.insert(
        format!("{arch} cpu"),
        if guest == Guest::Arm {
            crate::arm_boot::launch_cpu(true)?
        } else {
            "max"
        }
        .to_owned(),
    );
    // This is the only credential fixture allowed. Refuse even a staged
    // replacement: the committed test file is the provenance boundary.
    let sample = root.join(accounts::TEST);
    let fixture = digest(regular(&sample)?)?;
    let approved = Command::new("git")
        .args(["show", &format!("HEAD:{}", accounts::TEST)])
        .current_dir(root)
        .output()
        .map_err(|e| e.to_string())?;
    if !approved.status.success() || digest(&approved.stdout[..])? != fixture {
        return Err("unexpected synthetic account fixture".into());
    }
    facts.insert("synthetic fixture".into(), fixture);
    // This reader is independent of the filesystem's own checksum code.
    let reader = output(root, "/usr/bin/shasum", &["-a", "256", "/dev/null"])?;
    if reader.split_whitespace().next()
        != Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
    {
        return Err("independent SHA-256 reader failed its known answer".into());
    }
    facts.insert(
        "independent reader".into(),
        digest(File::open("/usr/bin/shasum").map_err(|e| e.to_string())?)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn every_guest_build_has_kibi_and_only_install_needs_edit() {
        let ordinary = guest_manifests(false);
        assert!(ordinary.contains(&"third_party/kibi/Cargo.toml"));
        assert!(!ordinary.contains(&"apps/Edit/Cargo.toml"));
        let install = guest_manifests(true);
        assert!(install.contains(&"apps/Edit/Cargo.toml"));
        assert!(ordinary.iter().all(|m| install.contains(m)));
        let temp = tempfile::tempdir().unwrap();
        assert!(metadata(temp.path(), "aarch64-apple-darwin", "missing/Cargo.toml").is_err());
    }
    #[test]
    fn missing_bootloader_and_redirected_inputs_fail_before_guest_build() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cache = root.join("target/limine");
        std::fs::create_dir_all(&cache).unwrap();
        for (guest, efi) in [(Guest::X86, "BOOTX64.EFI"), (Guest::Arm, "BOOTAA64.EFI")] {
            let error = guest_inputs(root, guest, false, &mut BTreeMap::new()).unwrap_err();
            assert!(error.contains(efi), "{error}");
            std::fs::write(cache.join(efi), "mock").unwrap();
        }
        symlink(root, root.join("user")).unwrap();
        let error = guest_inputs(root, Guest::X86, false, &mut BTreeMap::new()).unwrap_err();
        assert!(error.contains("redirected directory"), "{error}");
        assert!(!root.join("target/sumi").exists());
    }
}
