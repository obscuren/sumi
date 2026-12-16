//! `cargo xtask doctor` (plan 7.5 Task 1): checks each host prerequisite of building C for
//! Sumi and prints `ok` or the command that fixes it; also where xtask finds the tools it
//! checks (ruling 75-L17: the LLVM tools are not on `PATH` but in the stable toolchain).
//!
//! The prerequisites (plan 7.5's Global Constraints): clang that emits x86_64 ELF objects
//! (Xcode's command-line tools), `llvm-ar` with `llvm-nm` and `llvm-objdump` (the 1.98
//! toolchain's `llvm-tools`; the Mac's own `ar` writes archives `rust-lld` may misread), and
//! the pinned nightly with `rust-src` (plan 7b). Task 3 adds Doom's two, which are optional (the
//! Doom boot is skipped without them, so they are not counted as missing): doomgeneric fetched
//! at its pinned commit, and a WAD named in `conf/doom.local` (its path is never printed).
//! Nothing here installs anything.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::{guest::Guest, std_toolchain};

/// The stable toolchain (`rust-toolchain.toml`), whose `llvm-tools` component xtask uses.
pub const STABLE: &str = "1.98";
/// What installs the LLVM tools.
const LLVM_TOOLS_FIX: &str = "rustup component add llvm-tools --toolchain 1.98";
/// The C compiler, from `PATH` (Xcode's).
pub const CLANG: &str = "clang";
/// What installs clang on a Mac.
const CLANG_FIX: &str = "xcode-select --install";
/// The target clang compiles C for Sumi as (consoles spec §18.6).
pub const C_TARGET: &str = "x86_64-unknown-linux-musl";

/// Runs `cmd`; its standard output, trimmed, if it succeeds.
fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The LLVM tools xtask runs, from the stable toolchain's `llvm-tools` component.
pub struct LlvmTools {
    /// `llvm-ar`, which builds `libc.a`.
    pub ar: PathBuf,
    /// `llvm-nm`, which lists an archive's symbols.
    pub nm: PathBuf,
    /// `llvm-objdump`, which disassembles it.
    pub objdump: PathBuf,
}

impl LlvmTools {
    /// Finds them in `$(rustup run 1.98 rustc --print sysroot)/lib/rustlib/<host>/bin/`, or
    /// says what installs them.
    pub fn find() -> Result<LlvmTools, String> {
        let rustc = |args: &[&str]| {
            output(
                Command::new("rustup")
                    .args(["run", STABLE, "rustc"])
                    .args(args),
            )
        };
        let sysroot = rustc(&["--print", "sysroot"])?;
        let version = rustc(&["-vV"])?;
        let host = version
            .lines()
            .find_map(|l| l.strip_prefix("host: "))
            .ok_or_else(|| format!("rustc {STABLE} -vV names no host"))?;
        let bin = Path::new(&sysroot)
            .join("lib/rustlib")
            .join(host)
            .join("bin");
        let tool = |name: &str| {
            let path = bin.join(name);
            if path.is_file() {
                Ok(path)
            } else {
                Err(format!(
                    "{name} is not in {}; install it: {LLVM_TOOLS_FIX}",
                    bin.display()
                ))
            }
        };
        Ok(LlvmTools {
            ar: tool("llvm-ar")?,
            nm: tool("llvm-nm")?,
            objdump: tool("llvm-objdump")?,
        })
    }
}

/// Whether `bytes` begin a 64-bit little-endian ELF relocatable object for x86_64.
fn is_object(guest: Guest, bytes: &[u8]) -> bool {
    bytes.len() >= 20
        && bytes[..4] == *b"\x7fELF"
        && bytes[4] == 2
        && bytes[5] == 1
        && u16::from_le_bytes([bytes[16], bytes[17]]) == 1
        && u16::from_le_bytes([bytes[18], bytes[19]]) == guest.machine()
}

/// Checks that clang compiles C into an x86_64 ELF object; its version line if it does.
fn check_clang(scratch: &Path, guest: Guest) -> Result<String, String> {
    let target = guest.c_target();
    let version = output(Command::new(CLANG).arg("--version"))
        .map_err(|e| format!("{e}; install it: {CLANG_FIX}"))?;
    fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let source = scratch.join("doctor.c");
    let object = scratch.join("doctor.o");
    fs::write(&source, "int sumi_doctor(int x) { return x + 1; }\n")
        .map_err(|e| format!("{}: {e}", source.display()))?;
    let _ = fs::remove_file(&object);
    output(
        Command::new(CLANG)
            .arg(format!("--target={target}"))
            .args(["-ffreestanding", "-nostdinc", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&object),
    )
    .map_err(|e| format!("{e}; install Xcode's command-line tools: {CLANG_FIX}"))?;
    let bytes = fs::read(&object).map_err(|e| format!("{}: {e}", object.display()))?;
    if !is_object(guest, &bytes) {
        return Err(format!(
            "clang --target={target} -c wrote no matching ELF object; install Xcode's command-line tools: {CLANG_FIX}"
        ));
    }
    Ok(version.lines().next().unwrap_or_default().to_owned())
}

/// `cargo xtask doctor`: one line per prerequisite, `ok` or `missing` with the fix.
pub fn run(root: &Path, guest: Guest) -> Result<ExitCode, String> {
    let label = format!("clang emits {} ELF objects", guest.name());
    let mut checks = vec![
        (
            label.as_str(),
            check_clang(&root.join("target/sumi/doctor").join(guest.name()), guest),
        ),
        (
            "llvm-ar, llvm-nm, llvm-objdump (llvm-tools of 1.98)",
            LlvmTools::find().map(|t| {
                t.ar.parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            }),
        ),
        (
            "the pinned nightly with rust-src",
            std_toolchain::find_nightly(root).map(|(nightly, _)| nightly),
        ),
    ];
    checks.push(("QEMU and EDK2", crate::qemu::doctor(guest)));
    let mut missing = 0;
    for (what, result) in &checks {
        match result {
            Ok(detail) => println!("ok       {what}: {detail}"),
            Err(fix) => {
                missing += 1;
                println!("missing  {what}: {fix}");
            }
        }
    }
    for (what, result) in doom_checks(root) {
        match result {
            Ok(detail) => println!("ok       {what}: {detail}"),
            Err(fix) => println!("optional {what}: {fix}"),
        }
    }
    if missing == 0 {
        println!("xtask: doctor: every prerequisite is present");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("xtask: doctor: {missing} missing");
        Ok(ExitCode::FAILURE)
    }
}

/// Doom's prerequisites (plan 7.5 Task 3), optional: the fetched source at the pinned commit,
/// and the owner's WAD named in `conf/doom.local` (never its path: ruling 75-L19).
fn doom_checks(root: &Path) -> [(&'static str, Result<String, String>); 2] {
    use crate::doom::{CONF, DOOMGENERIC_COMMIT, FETCHED};
    let source = match Command::new("git")
        .arg("-C")
        .arg(root.join(FETCHED))
        .args(["rev-parse", "HEAD"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let at = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if at == DOOMGENERIC_COMMIT {
                Ok(format!("{FETCHED} at {DOOMGENERIC_COMMIT}"))
            } else {
                Err(format!(
                    "{FETCHED} is at {at}, not {DOOMGENERIC_COMMIT}; remove it, then: cargo xtask fetch-doom"
                ))
            }
        }
        _ => Err(
            "not fetched: cargo xtask fetch-doom (network once; or --from a local clone)".into(),
        ),
    };
    let conf = root.join(CONF);
    let wad = if !conf.is_file() {
        Err(format!(
            "no {CONF}: write one with the line `wad = /path/to/doom1.wad` (a WAD you own)"
        ))
    } else {
        fs::read_to_string(&conf)
            .map_err(|e| format!("{CONF}: {e}"))
            .and_then(|text| crate::doom::parse_conf(Path::new(CONF), &text))
            .and_then(|wad| {
                if wad.is_file() {
                    Ok(format!("{CONF} names a WAD that is there"))
                } else {
                    Err(format!("the WAD {CONF} names is not there"))
                }
            })
    };
    [
        ("doomgeneric's source (for the Doom boot)", source),
        ("a WAD (for the Doom boot)", wad),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_is_the_repository_toolchain() {
        let toml =
            std::fs::read_to_string(crate::workspace_root().join("rust-toolchain.toml")).unwrap();
        assert!(toml.contains(&format!("channel = \"{STABLE}\"")), "{toml}");
        assert!(LLVM_TOOLS_FIX.ends_with(&format!("--toolchain {STABLE}")));
    }

    #[test]
    fn only_an_x86_64_elf_object_passes() {
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // 64-bit
        elf[5] = 1; // little-endian
        elf[16] = 1; // ET_REL
        elf[18] = 62; // EM_X86_64
        assert!(is_object(Guest::X86, &elf));
        let mut arm = elf.clone();
        arm[18] = 183; // EM_AARCH64
        assert!(!is_object(Guest::X86, &arm));
        assert!(is_object(Guest::Arm, &arm));
        assert!(!is_object(Guest::X86, b"\xcf\xfa\xed\xfe")); // Mach-O
        assert!(!is_object(Guest::X86, &elf[..10]));
    }
}
