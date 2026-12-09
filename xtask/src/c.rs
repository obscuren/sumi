//! Builds Sumi's C programs (plan 7.5 Task 2; consoles spec §18): each is compiled with the
//! Mac's clang against the musl sysroot ([`crate::musl`]) and linked, static and non-PIE
//! (rulings 75-L1, 75-L2: intermediate until the dynamic loader before 7.6), with musl's
//! `libc.a` and `sumi-posix` (`user-std/sumi-posix`, `libsumi_posix.a`): its `_start`, its
//! `__sumi_syscall` and the Rust it needs, `compiler_builtins` included (which gives `libc.a`
//! its `__muldc3` and `__mulsc3`).
//!
//! - [`build_rust_lib`]: `sumi-posix` (or Doom's `doom-sumi` over it, Task 3) for
//!   `x86_64-unknown-sumi`, `no_std` on `core` and `alloc` (ruling 75-L6), small
//!   (`opt-level = "z"`, one codegen unit: ruling 75-L10), into `target/user-c`.
//! - [`build_c`]: one program, from its `.c` files, into `target/user-c/bin/<name>`, with
//!   `third_party/musl/sumi/c.ld`, then [`check_elf`] on it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::doctor::{C_TARGET, CLANG};
use crate::std_toolchain::Toolchain;

/// Where `sumi-posix` and the C programs are built, relative to the repository root.
pub const OUT: &str = "target/user-c";
/// The C programs' linker script, relative to the repository root.
pub const LINKER_SCRIPT: &str = "third_party/musl/sumi/c.ld";
/// The Sumi target's JSON, relative to the repository root.
const TARGET_JSON: &str = "third_party/rust-std-sumi/x86_64-unknown-sumi.json";

/// What C programs are compiled with (beside `--target` and the sysroot's headers): small
/// (ruling 75-L10), SSE as Rust's target has it, no unwind tables (the linker script drops
/// `.eh_frame`), each function and object in a section of its own so the link keeps only
/// what is used. `-fPIE` as musl itself is built (the link is still a fixed-address one).
/// clang's own C dialect (gnu17) and warnings: ported programs (Task 3's Doom) are built as
/// they come.
pub const C_FLAGS: &[&str] = &[
    "-nostdinc",
    "-Os",
    "-msse2",
    "-fPIE",
    "-fno-stack-protector",
    "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables",
    "-ffunction-sections",
    "-fdata-sections",
];

/// The Rust library of `sumi-posix` (plan 7.5 Task 2), under every C program but Doom.
pub const POSIX: &str = "sumi-posix";

/// The cargo command that builds the Rust library `package` of `user-std` (`sumi-posix`, or a
/// C program's own over it: Task 3's `doom-sumi`) as a static library, with `toolchain`'s copy
/// of the pinned nightly (the `std` programs' build, [`crate::std_toolchain`], with `core` and
/// `alloc` only and no `compiler-builtins-mem`: musl's `memcpy` and `memset` serve the Rust
/// code).
pub fn rust_lib_command(root: &Path, toolchain: &Toolchain, package: &str) -> Command {
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root)
        .args(["run", &toolchain.nightly, "cargo", "build"])
        .arg("-Zjson-target-spec")
        .arg("-Zbuild-std=core,alloc")
        .args(["--release", "--target", TARGET_JSON])
        .args(["--manifest-path", "user-std/Cargo.toml"])
        .args(["-p", package, "--lib"])
        .args(["--target-dir", OUT])
        .env("RUSTC", toolchain.rustc())
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        // The stable toolchain's, from `cargo xtask`: not for this cargo.
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS");
    cmd
}

/// Builds the static library of the `user-std` package `package` ([`rust_lib_command`]); its
/// path (`lib<package, `-` as `_`>.a`).
pub fn build_rust_lib(
    root: &Path,
    toolchain: &Toolchain,
    package: &str,
) -> Result<PathBuf, String> {
    run(&mut rust_lib_command(root, toolchain, package))?;
    Ok(root
        .join(OUT)
        .join("x86_64-unknown-sumi/release")
        .join(format!("lib{}.a", package.replace('-', "_"))))
}

/// The clang command that compiles `source` into `object`, against the headers `include`,
/// with [`C_FLAGS`] and then the program's own `extra` flags (Doom's defines).
pub fn compile_command(source: &Path, object: &Path, include: &Path, extra: &[&str]) -> Command {
    let mut cmd = Command::new(CLANG);
    cmd.arg(format!("--target={C_TARGET}"))
        .args(C_FLAGS)
        .args(extra)
        .arg("-isystem")
        .arg(include)
        .arg("-c")
        .arg(source)
        .arg("-o")
        .arg(object);
    cmd
}

/// The link of `objects` into `out` with `rust_lld` (`ld.lld`): static, at the linker script's
/// fixed address, unused sections dropped, symbols stripped; `libc.a` and `rust_lib` in one
/// group, as each needs the other (`__sumi_syscall` one way, `memcpy` the other; ruling 75-L4).
pub fn link_command(
    rust_lld: &Path,
    script: &Path,
    objects: &[PathBuf],
    libc: &Path,
    rust_lib: &Path,
    out: &Path,
) -> Command {
    let mut cmd = Command::new(rust_lld);
    cmd.args(["-flavor", "gnu", "-static", "--no-pie", "-T"])
        .arg(script)
        .args(["--gc-sections", "--strip-all", "-o"])
        .arg(out)
        .args(objects)
        .arg("--start-group")
        .arg(libc)
        .arg(rust_lib)
        .arg("--end-group");
    cmd
}

/// Builds the C program `name` from `sources` (compiled with [`C_FLAGS`] and `extra`, several
/// at once) over musl's `sysroot` and `rust_lib` (the Rust library linked under musl:
/// `libsumi_posix.a`, or a program's own staticlib over it); its ELF, checked ([`check_elf`]).
pub fn build_c(
    root: &Path,
    sysroot: &crate::musl::Sysroot,
    name: &str,
    sources: &[PathBuf],
    rust_lib: &Path,
    extra: &[&str],
) -> Result<PathBuf, String> {
    if sources.is_empty() {
        return Err(format!("C program {name} has no sources"));
    }
    let obj = root.join(OUT).join("obj").join(name);
    fs::create_dir_all(&obj).map_err(|e| format!("{}: {e}", obj.display()))?;
    let mut objects = Vec::with_capacity(sources.len());
    for source in sources {
        let stem = source
            .file_stem()
            .ok_or_else(|| format!("{}: no file name", source.display()))?;
        objects.push(obj.join(stem).with_extension("o"));
    }
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    let pairs: Vec<(&PathBuf, &PathBuf)> = sources.iter().zip(&objects).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = pairs
            .chunks(pairs.len().div_ceil(jobs))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk.iter().try_for_each(|(source, object)| {
                        run(&mut compile_command(
                            source,
                            object,
                            &sysroot.include,
                            extra,
                        ))
                    })
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| {
            w.join()
                .map_err(|_| "a compile thread panicked".to_string())?
        })
    })?;
    let bin = root.join(OUT).join("bin");
    fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    let out = bin.join(name);
    let rust_lld = crate::doctor::LlvmTools::find()?
        .ar
        .with_file_name("rust-lld");
    run(&mut link_command(
        &rust_lld,
        &root.join(LINKER_SCRIPT),
        &objects,
        &sysroot.libc,
        rust_lib,
        &out,
    ))?;
    let elf = fs::read(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    check_elf(&elf).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// The `.c` files of the folder `dir`, sorted.
pub fn sources(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.extension().is_some_and(|x| x == "c") {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// What a C program's ELF must be for Sumi's loader and musl's start (ruling 75-L2): a
/// 64-bit little-endian x86_64 `ET_EXEC`; a `PT_LOAD` from file offset 0 (the ELF header and
/// the program headers mapped, for `AT_PHDR`), a `PT_PHDR`, and a `PT_TLS` whose alignment
/// is a power of two.
pub fn check_elf(elf: &[u8]) -> Result<(), String> {
    let u16_at = |o: usize| elf.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| {
        elf.get(o..o + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
    };
    let u64_at = |o: usize| {
        elf.get(o..o + 8)
            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
    };
    if elf.len() < 64 || elf[..4] != *b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Err("not a 64-bit little-endian ELF".into());
    }
    if u16_at(16) != Some(2) {
        return Err("not ET_EXEC (Sumi's loader takes only fixed-address executables)".into());
    }
    if u16_at(18) != Some(62) {
        return Err("not x86_64".into());
    }
    let phoff = u64_at(32).ok_or("no program header offset")? as usize;
    let phent = u16_at(54).ok_or("no program header size")? as usize;
    let phnum = u16_at(56).ok_or("no program header count")? as usize;
    if phent < 56 {
        return Err(format!("program headers of {phent} bytes"));
    }
    let (mut load_at_0, mut phdr, mut tls) = (false, false, None);
    for i in 0..phnum {
        let at = phoff + i * phent;
        let kind = u32_at(at).ok_or("program headers past the file's end")?;
        let offset = u64_at(at + 8).ok_or("program headers past the file's end")?;
        let align = u64_at(at + 48).ok_or("program headers past the file's end")?;
        match kind {
            1 if offset == 0 => load_at_0 = true,
            6 => phdr = true,
            7 => tls = Some(align),
            _ => {}
        }
    }
    if !load_at_0 {
        return Err("no PT_LOAD from file offset 0: the program headers are not mapped".into());
    }
    if !phdr {
        return Err("no PT_PHDR".into());
    }
    match tls {
        None => Err("no PT_TLS".into()),
        Some(align) if !align.is_power_of_two() => {
            Err(format!("PT_TLS alignment {align} is not a power of two"))
        }
        Some(_) => Ok(()),
    }
}

/// Runs `cmd`.
fn run(cmd: &mut Command) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} failed with {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// An ELF header and `phdrs` (`(type, offset, align)`) as program headers after it.
    fn elf(kind: u16, phdrs: &[(u32, u64, u64)]) -> Vec<u8> {
        let mut e = vec![0u8; 64];
        e[..4].copy_from_slice(b"\x7fELF");
        e[4] = 2;
        e[5] = 1;
        e[16..18].copy_from_slice(&kind.to_le_bytes());
        e[18..20].copy_from_slice(&62u16.to_le_bytes());
        e[32..40].copy_from_slice(&64u64.to_le_bytes());
        e[54..56].copy_from_slice(&56u16.to_le_bytes());
        e[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for &(t, offset, align) in phdrs {
            let mut p = [0u8; 56];
            p[..4].copy_from_slice(&t.to_le_bytes());
            p[8..16].copy_from_slice(&offset.to_le_bytes());
            p[48..56].copy_from_slice(&align.to_le_bytes());
            e.extend_from_slice(&p);
        }
        e
    }

    #[test]
    fn c_elf_check_wants_headers_mapped_and_tls() {
        let good = [
            (6, 64, 8),
            (1, 0, 4096),
            (1, 0x16000, 4096),
            (7, 0x1b360, 4),
        ];
        assert_eq!(check_elf(&elf(2, &good)), Ok(()));
        // ET_DYN (a PIE): the loader refuses it.
        assert!(check_elf(&elf(3, &good)).unwrap_err().contains("ET_EXEC"));
        // The headers not mapped (user-std.ld's layout).
        let unmapped = [(6, 64, 8), (1, 0x1000, 4096), (7, 0x1b360, 4)];
        assert!(
            check_elf(&elf(2, &unmapped))
                .unwrap_err()
                .contains("offset 0")
        );
        assert!(
            check_elf(&elf(2, &[(1, 0, 4096), (7, 0, 4)]))
                .unwrap_err()
                .contains("PT_PHDR")
        );
        assert!(
            check_elf(&elf(2, &[(6, 64, 8), (1, 0, 4096)]))
                .unwrap_err()
                .contains("no PT_TLS")
        );
        assert!(
            check_elf(&elf(2, &[(6, 64, 8), (1, 0, 4096), (7, 0, 0)]))
                .unwrap_err()
                .contains("power of two")
        );
        assert!(check_elf(b"\x7fELF").is_err());
    }

    #[test]
    fn c_link_groups_libc_and_the_rust_library() {
        let cmd = link_command(
            Path::new("/t/rust-lld"),
            Path::new("/r/c.ld"),
            &[PathBuf::from("/o/hello.o")],
            Path::new("/m/libc.a"),
            Path::new("/p/libsumi_posix.a"),
            Path::new("/b/chello"),
        );
        let a = args(&cmd);
        let at = |s: &str| {
            a.iter()
                .position(|x| x == s)
                .unwrap_or_else(|| panic!("{s}: {a:?}"))
        };
        // Static, fixed address (ruling 75-L1): no PIE.
        assert!(
            a.contains(&"-static".into()) && a.contains(&"--no-pie".into()),
            "{a:?}"
        );
        assert!(!a.iter().any(|x| x == "-pie"), "{a:?}");
        assert_eq!(a[at("-T") + 1], "/r/c.ld");
        assert!(at("/o/hello.o") < at("--start-group"));
        assert_eq!(at("/m/libc.a"), at("--start-group") + 1);
        assert_eq!(at("/p/libsumi_posix.a"), at("--start-group") + 2);
        assert_eq!(at("--end-group"), at("--start-group") + 3);
    }

    #[test]
    fn c_compile_is_small_and_uses_the_sysroot() {
        let cmd = compile_command(
            Path::new("/s/hello.c"),
            Path::new("/o/hello.o"),
            Path::new("/m/include"),
            &["-DX=1"],
        );
        let a = args(&cmd);
        assert_eq!(a[0], format!("--target={C_TARGET}"));
        // The program's own flags come after the common ones, so they can override them.
        let x = a.iter().position(|f| f == "-DX=1").expect("-DX=1");
        assert!(x > a.iter().position(|f| f == "-Os").unwrap(), "{a:?}");
        for flag in ["-Os", "-nostdinc", "-msse2", "-c"] {
            assert!(a.contains(&flag.into()), "{flag}: {a:?}");
        }
        let i = a.iter().position(|x| x == "-isystem").expect("-isystem");
        assert_eq!(a[i + 1], "/m/include");
    }

    #[test]
    fn posix_is_built_for_sumi_without_std() {
        let toolchain = Toolchain {
            nightly: "nightly-x".into(),
            sysroot: PathBuf::from("/tc"),
        };
        let cmd = rust_lib_command(Path::new("/r"), &toolchain, POSIX);
        let a = args(&cmd);
        let p = a.iter().position(|x| x == "-p").expect("-p");
        assert_eq!(a[p + 1], "sumi-posix");
        assert!(a.contains(&"-Zbuild-std=core,alloc".into()), "{a:?}");
        assert!(
            !a.iter().any(|x| x.contains("compiler-builtins-mem")),
            "{a:?}"
        );
        assert!(
            a.contains(&TARGET_JSON.into()) && a.contains(&OUT.into()),
            "{a:?}"
        );
        let env = |k: &str| {
            cmd.get_envs()
                .find(|(key, _)| *key == k)
                .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
        };
        assert_eq!(env("CARGO_PROFILE_RELEASE_OPT_LEVEL").as_deref(), Some("z"));
        assert_eq!(env("RUSTC").as_deref(), Some("/tc/bin/rustc"));
    }

    /// The C programs' linker script maps the headers and keeps the constructors (75-L2).
    #[test]
    fn c_linker_script_maps_the_headers() {
        let script = include_str!("../../third_party/musl/sumi/c.ld");
        assert!(script.contains("PT_PHDR PHDRS"));
        assert!(script.contains("PT_LOAD FILEHDR PHDRS FLAGS(5)"));
        assert!(script.contains(". = 0x400000 + SIZEOF_HEADERS;"));
        assert!(script.contains("KEEP(*(.init_array))") && script.contains("KEEP(*(.fini_array))"));
        assert!(script.contains("PT_TLS"));
    }
}
