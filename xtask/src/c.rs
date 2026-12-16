//! Builds Sumi's C programs (plan 7.5 Task 2; consoles spec §18): each is compiled with the
//! Mac's clang against the musl sysroot ([`crate::musl`]) and linked as a static-pie (phase
//! 7.5b Task 4: `ET_DYN`, no interpreter, relocated by `sumi-posix`'s own `_start`; the
//! fixed-address link of rulings 75-L1 and 75-L2 is gone), with musl's `libc.a` and
//! `sumi-posix` (`user-std/sumi-posix`, `libsumi_posix.a`): its `_start`, its `__sumi_syscall`
//! and the Rust it needs, `compiler_builtins` included (which gives `libc.a` its `__muldc3`
//! and `__mulsc3`).
//!
//! - [`build_rust_lib`]: `sumi-posix` (or Doom's `doom-sumi` over it, Task 3) for
//!   `x86_64-unknown-sumi`, `no_std` on `core` and `alloc` (ruling 75-L6), small
//!   (`opt-level = "z"`, one codegen unit: ruling 75-L10), into `target/user-c`.
//! - [`build_c`]: one program, from its `.c` files, into `target/user-c/bin/<name>`, with
//!   `third_party/musl/sumi/c.ld`, then [`check_elf`] on it.
//!
//! **Two links** (phase 7.7 Task 6, [`Link`]). That is a *static* program. A *dynamic* one
//! holds neither musl nor `sumi-posix`: it is linked against `libc.so` (which holds both
//! and is the run-time linker: [`crate::musl`]) between musl's start files, names
//! `/sys/lib/ld-musl-x86_64.so.1` as its interpreter, and is laid out by the linker's own
//! rules, with no script ([`dynamic_link_command`]). [`build_rust_lib`] with
//! [`Link::Dynamic`] is the `sumi-posix` that goes into `libc.so`.
//!
//! **Libraries** (phase 7.7 Task 7, [`build_so`]): a shared library of the system image is
//! built from C the same way, compiled as library code ([`library_flags`]) and linked
//! `-shared` against `libc.so` ([`library_link_command`]). A dynamic program that uses one
//! is linked against it, before `libc.so`. musl's run-time linker maps it when the program
//! starts (or at `dlopen`), its code straight from the image.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(test)]
use crate::doctor::C_TARGET;
use crate::doctor::CLANG;
use crate::guest::Guest;
use crate::std_toolchain::Toolchain;

/// Where `sumi-posix` and the C programs are built, relative to the repository root.
pub const OUT: &str = "target/user-c";
/// Where the `sumi-posix` of `libc.so` is built ([`Link::Dynamic`]): a folder of its own,
/// since the same crates are built with another feature and other flags.
pub const OUT_DSO: &str = "target/user-c-dso";

/// How a C program is linked (phase 7.7 Task 6), and so which `sumi-posix` it runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Against `libc.so`, which the kernel maps beside the program and enters first: the
    /// program names it as its run-time linker.
    Dynamic,
    /// A static-pie holding musl's `libc.a` and `sumi-posix` itself, as every C program was
    /// before phase 7.7.
    Static,
}
/// The C programs' linker script, relative to the repository root.
pub const LINKER_SCRIPT: &str = "third_party/musl/sumi/c.ld";
/// The Sumi target's JSON, relative to the repository root.
const TARGET_JSON: &str = "third_party/rust-std-sumi/x86_64-unknown-sumi.json";

/// What C programs are compiled with (beside `--target` and the sysroot's headers): small
/// (ruling 75-L10), SSE as Rust's target has it, no unwind tables (the linker script drops
/// `.eh_frame`), each function and object in a section of its own so the link keeps only
/// what is used. `-fPIE` as musl itself is built, for the static-pie link, and
/// `-fstack-clash-protection`: a function with a large frame touches each page of it in
/// turn, so the guard page below the stack cannot be jumped over (the main stack is 8 MiB of
/// pages that fill in on touch: invariant M10). clang's own C dialect (gnu17) and warnings: ported
/// programs (Task 3's Doom) are built as they come.
pub const C_FLAGS: &[&str] = &[
    "-nostdinc",
    "-Os",
    "-msse2",
    "-fPIE",
    "-fstack-clash-protection",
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
///
/// `link` says what the library is for: a static program ([`Link::Static`]: as it always
/// was, into [`OUT`]), or `libc.so` ([`Link::Dynamic`]: `sumi-posix` with its feature `dso`,
/// compiled as position-independent code, core and alloc with it, into [`OUT_DSO`]).
pub fn rust_lib_command(root: &Path, toolchain: &Toolchain, package: &str, link: Link) -> Command {
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root)
        .args(["run", &toolchain.nightly, "cargo", "build"])
        .arg("-Zjson-target-spec")
        .arg("-Zbuild-std=core,alloc")
        .args([
            "--release",
            "--target",
            match toolchain.guest {
                crate::guest::Guest::Arm => "third_party/rust-std-sumi/aarch64-unknown-sumi.json",
                _ => TARGET_JSON,
            },
        ])
        .args(["--manifest-path", "user-std/Cargo.toml"])
        .args(["-p", package, "--lib"]);
    match link {
        Link::Static => cmd.arg("--target-dir").arg(toolchain.guest.cargo_dir(OUT)),
        Link::Dynamic => cmd
            .args(["--features", "dso", "--target-dir"])
            .arg(toolchain.guest.cargo_dir(OUT_DSO)),
    };
    cmd.env("RUSTC", toolchain.rustc())
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        // The stable toolchain's, from `cargo xtask`: not for this cargo.
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS");
    if link == Link::Dynamic {
        // After the removal (pre-flight A19 of phase 7.7): this build's own flags.
        cmd.env("RUSTFLAGS", "-C relocation-model=pic");
    }
    cmd
}

/// Builds the static library of the `user-std` package `package` ([`rust_lib_command`]) for
/// `link`; its path (`lib<package, `-` as `_`>.a`).
pub fn build_rust_lib(
    root: &Path,
    toolchain: &Toolchain,
    package: &str,
    link: Link,
) -> Result<PathBuf, String> {
    build_rust_lib_with_env(root, toolchain, package, link, &[])
}

/// Give Cargo target-specific build inputs without changing the environment
/// of other programs built for the same image.
pub fn build_rust_lib_with_env(
    root: &Path,
    toolchain: &Toolchain,
    package: &str,
    link: Link,
    env: &[(&str, &str)],
) -> Result<PathBuf, String> {
    run(rust_lib_command(root, toolchain, package, link).envs(env.iter().copied()))?;
    Ok(root
        .join(toolchain.guest.cargo_dir(match link {
            Link::Static => OUT,
            Link::Dynamic => OUT_DSO,
        }))
        .join(format!("{}-unknown-sumi/release", toolchain.guest.name()))
        .join(format!("lib{}.a", package.replace('-', "_"))))
}

/// Sumi's own C headers (phase 7.5b Task 6: `<sumi/interrupt.h>`, what `sumi-posix` adds to
/// musl), relative to the repository: every C program compiles against them after musl's.
pub const POSIX_INCLUDE: &str = "user-std/sumi-posix/include";

/// The clang command that compiles `source` into `object`, against the headers `includes` (in
/// order: musl's, then [`POSIX_INCLUDE`]), with [`C_FLAGS`] and then the program's own `extra`
/// flags (Doom's defines).
#[cfg(test)]
pub fn compile_command(
    source: &Path,
    object: &Path,
    includes: &[&Path],
    extra: &[&str],
) -> Command {
    compile_command_for(Guest::X86, source, object, includes, extra)
}

pub fn compile_command_for(
    guest: Guest,
    source: &Path,
    object: &Path,
    includes: &[&Path],
    extra: &[&str],
) -> Command {
    let mut cmd = Command::new(CLANG);
    cmd.arg(format!("--target={}", guest.c_target()))
        .args(
            C_FLAGS
                .iter()
                .copied()
                .filter(|flag| guest == Guest::X86 || *flag != "-msse2"),
        )
        .args(extra);
    for include in includes {
        cmd.arg("-isystem").arg(include);
    }
    cmd.arg("-c").arg(source).arg("-o").arg(object);
    cmd
}

/// The link of `objects` into `out` with `rust_lld` (`ld.lld`): a static-pie with no
/// interpreter (the loader runs no dynamic linker: `sumi-posix`'s `_start` relocates the
/// program itself), no text relocations, its relative relocations packed (`DT_RELR`, as the
/// other programs'), unused sections dropped, symbols stripped; `libc.a` and `rust_lib` in one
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
    cmd.args([
        "-flavor",
        "gnu",
        "-static",
        "-pie",
        "--no-dynamic-linker",
        "-z",
        "text",
        "-z",
        "pack-relative-relocs",
        "-T",
    ])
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

/// The link of `objects` into `out` with `rust_lld` (`ld.lld`) as a dynamic program (phase
/// 7.7 Task 6): position-independent, naming Sumi's one run-time linker
/// ([`crate::pie::INTERP_PATH`]), between musl's start files in `crt` (`Scrt1.o` and
/// `crti.o` before the objects, `crtn.o` last) and against `libc_so`. No text relocations,
/// the RELRO run marked, every symbol bound at start (so the run is whole and musl's linker
/// makes it read-only before the program runs), the relative relocations packed, unused
/// sections dropped, symbols stripped. No linker script: the linker's own layout has the
/// `PT_PHDR` and `PT_INTERP` headers, the file's headers in the first segment and a RELRO
/// run that ends on a page boundary, where the static programs' script would leave the
/// dynamic sections wherever they fell. `libs` are the program's own libraries
/// ([`build_so`]), which it then names before `libc.so`.
#[cfg(test)]
pub fn dynamic_link_command(
    rust_lld: &Path,
    crt: &Path,
    objects: &[PathBuf],
    libs: &[PathBuf],
    libc_so: &Path,
    out: &Path,
) -> Command {
    dynamic_link_command_naming(
        rust_lld,
        crate::pie::INTERP_PATH,
        crt,
        objects,
        libs,
        libc_so,
        out,
    )
}

/// The run-time linker the C program `name` is linked to name: Sumi's one
/// ([`crate::pie::INTERP_PATH`]), but for `cother` ([`OTHER_INTERP`]).
pub fn interpreter_of(name: &str) -> &'static str {
    if name == OTHER_PROGRAM {
        OTHER_INTERP
    } else {
        crate::pie::INTERP_PATH
    }
}

/// The one C program that names a run-time linker Sumi does not have (phase 7.7 Task 9):
/// `cother`, which the fude-libs boot starts to see `std`'s `Command` refuse it.
pub const OTHER_PROGRAM: &str = "cother";
/// The name `cother` is linked to give as its run-time linker. No file is there: that is
/// the test.
pub const OTHER_INTERP: &str = "/sys/lib/ld-other.so.1";

/// [`dynamic_link_command`] with the run-time linker's name `interp`, which is
/// [`crate::pie::INTERP_PATH`] for every program but one ([`interpreter_of`]).
pub fn dynamic_link_command_naming(
    rust_lld: &Path,
    interp: &str,
    crt: &Path,
    objects: &[PathBuf],
    libs: &[PathBuf],
    libc_so: &Path,
    out: &Path,
) -> Command {
    let mut cmd = Command::new(rust_lld);
    cmd.args(["-flavor", "gnu", "-pie"])
        .arg(format!("--dynamic-linker={interp}"))
        .args(["-z", "text", "-z", "relro", "-z", "now"])
        .args([
            "-z",
            "pack-relative-relocs",
            "--gc-sections",
            "--strip-all",
            "-o",
        ])
        .arg(out)
        .arg(crt.join("Scrt1.o"))
        .arg(crt.join("crti.o"))
        .args(objects)
        .args(libs)
        .arg(libc_so)
        .arg(crt.join("crtn.o"));
    cmd
}

/// What a library's sources are compiled with after [`C_FLAGS`]: `-fPIC` (which takes the
/// place of the programs' `-fPIE`: a library's own symbols may be another's at run time),
/// then the library's own `extra` flags.
pub fn library_flags<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut flags = vec!["-fPIC"];
    flags.extend_from_slice(extra);
    flags
}

/// The link of `objects` into the shared library `out` with `rust_lld` (phase 7.7 Task 7),
/// named `soname` (what a program linked against it asks musl's linker for), against
/// `libc_so`. No text relocations (its code is mapped from the system image as it is, and
/// never written), the RELRO run marked and every symbol bound at load, so musl's linker
/// makes the run read-only before any of the library's code runs; the relative relocations
/// packed, unused sections dropped, symbols stripped (the dynamic ones stay). No start
/// files and no run-time linker's name: a library is no program.
pub fn library_link_command(
    rust_lld: &Path,
    objects: &[PathBuf],
    libc_so: &Path,
    soname: &str,
    out: &Path,
) -> Command {
    let mut cmd = Command::new(rust_lld);
    cmd.args(["-flavor", "gnu", "-shared"])
        .arg(format!("-soname={soname}"))
        .args(["-z", "text", "-z", "relro", "-z", "now"])
        .args([
            "-z",
            "pack-relative-relocs",
            "--gc-sections",
            "--strip-all",
            "-o",
        ])
        .arg(out)
        .args(objects)
        .arg(libc_so);
    cmd
}

/// Where the shared libraries are built, below [`OUT`]: each at its path in the system
/// image.
const LIBRARIES: &str = "so";

/// Builds the shared library that goes into the system image at `place`
/// (`lib/<name>.so`, or a folder below `lib/`) from `sources`, compiled as library code
/// ([`library_flags`] with `extra`) over musl's `sysroot` and linked against its `libc.so`
/// ([`library_link_command`]; the library's name is the file name of `place`). The built
/// file, checked ([`crate::pie::check_layout_library`]): `target/user-c/so/<place>`.
pub fn build_so(
    root: &Path,
    sysroot: &crate::musl::Sysroot,
    place: &str,
    sources: &[PathBuf],
    extra: &[&str],
) -> Result<PathBuf, String> {
    let soname = Path::new(place)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("library {place}: no file name"))?;
    let key = format!("so-{}", place.replace('/', "-"));
    let objects = compile(root, sysroot, &key, sources, &library_flags(extra))?;
    let out = root
        .join(if sysroot.guest == Guest::Arm {
            "target/sumi/aarch64/user-c"
        } else {
            OUT
        })
        .join(LIBRARIES)
        .join(place);
    let dir = out.parent().expect("below target/user-c/so");
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let rust_lld = crate::doctor::LlvmTools::find()?
        .ar
        .with_file_name("rust-lld");
    run(&mut library_link_command(
        &rust_lld,
        &objects,
        &sysroot.libc_so,
        soname,
        &out,
    ))?;
    let elf = fs::read(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    (if sysroot.guest == Guest::Arm {
        sysroot.guest.layout(&elf, sumi_elf::layout::Kind::Linker)
    } else {
        crate::pie::check_layout_library(&elf)
    })
    .map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// Builds the C program `name` from `sources` (compiled with [`C_FLAGS`] and `extra`, several
/// at once) over musl's `sysroot`, linked as `link` says: static, with `libc.a` and
/// `rust_lib` (the Rust library linked under musl: `libsumi_posix.a`, or a program's own
/// staticlib over it), or dynamic, against the sysroot's `libc.so` (`rust_lib` is not read:
/// `sumi-posix` is in `libc.so`) and, before it, the program's own libraries `libs`
/// ([`build_so`]; a static program has none). Its ELF, checked ([`check_elf`]).
#[expect(clippy::too_many_arguments, reason = "one build, said once")]
pub fn build_c(
    root: &Path,
    sysroot: &crate::musl::Sysroot,
    name: &str,
    sources: &[PathBuf],
    link: Link,
    rust_lib: &Path,
    libs: &[PathBuf],
    extra: &[&str],
) -> Result<PathBuf, String> {
    let interp = if sysroot.guest == Guest::Arm && name != OTHER_PROGRAM {
        sysroot.guest.interpreter()
    } else {
        interpreter_of(name)
    };
    if link == Link::Static && !libs.is_empty() {
        return Err(format!("C program {name} is static and names libraries"));
    }
    let objects = compile(root, sysroot, name, sources, extra)?;
    let bin = root
        .join(if sysroot.guest == Guest::Arm {
            "target/sumi/aarch64/user-c"
        } else {
            OUT
        })
        .join("bin");
    fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    let out = bin.join(name);
    let rust_lld = crate::doctor::LlvmTools::find()?
        .ar
        .with_file_name("rust-lld");
    run(&mut match link {
        Link::Static => link_command(
            &rust_lld,
            &root.join(LINKER_SCRIPT),
            &objects,
            &sysroot.libc,
            rust_lib,
            &out,
        ),
        Link::Dynamic => dynamic_link_command_naming(
            &rust_lld,
            interp,
            &sysroot.crt,
            &objects,
            libs,
            &sysroot.libc_so,
            &out,
        ),
    })?;
    let elf = fs::read(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    check_elf_for(sysroot.guest, &elf, link, interp)
        .map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// Compiles `sources` (with [`C_FLAGS`] and `extra`, several at once) against musl's
/// headers in `sysroot` and Sumi's own, into `target/user-c/obj/<name>/`: the objects, in
/// the sources' order.
fn compile(
    root: &Path,
    sysroot: &crate::musl::Sysroot,
    name: &str,
    sources: &[PathBuf],
    extra: &[&str],
) -> Result<Vec<PathBuf>, String> {
    if sources.is_empty() {
        return Err(format!("C program {name} has no sources"));
    }
    let obj = root
        .join(if sysroot.guest == Guest::Arm {
            "target/sumi/aarch64/user-c"
        } else {
            OUT
        })
        .join("obj")
        .join(name);
    fs::create_dir_all(&obj).map_err(|e| format!("{}: {e}", obj.display()))?;
    let mut objects = Vec::with_capacity(sources.len());
    for source in sources {
        let stem = source
            .file_stem()
            .ok_or_else(|| format!("{}: no file name", source.display()))?;
        objects.push(obj.join(stem).with_extension("o"));
    }
    let posix_include = root.join(POSIX_INCLUDE);
    let includes = [sysroot.include.as_path(), posix_include.as_path()];
    let includes = &includes;
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    let pairs: Vec<(&PathBuf, &PathBuf)> = sources.iter().zip(&objects).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = pairs
            .chunks(pairs.len().div_ceil(jobs))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk.iter().try_for_each(|(source, object)| {
                        run(&mut compile_command_for(
                            sysroot.guest,
                            source,
                            object,
                            includes,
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
    Ok(objects)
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

/// What a C program's ELF must be for Sumi's loader and musl's start: a position-independent
/// program laid out as the loader and `sumi-posix`'s relocation need ([`crate::pie::check_layout`]:
/// `ET_DYN`, no `PT_INTERP`, a `PT_DYNAMIC` and a `PT_GNU_STACK`, no two segments on a page,
/// what the relocator writes in a writable one); and, when it has thread-local storage
/// (`PT_TLS`: musl's `static_init_tls` reads the template through it), a `PT_TLS` whose alignment
/// is a power of two. A program without thread-locals has no `PT_TLS` and needs none.
///
/// A dynamic program (`link`) is checked as one instead
/// ([`crate::pie::check_layout_dynamic`]: it names the one run-time linker, its headers are
/// in its first segment, the linker's own layout), with the same rule for `PT_TLS`: musl's
/// linker reads the template through the program's headers.
#[cfg(test)]
pub fn check_elf(elf: &[u8], link: Link) -> Result<(), String> {
    check_elf_naming(elf, link, crate::pie::INTERP_PATH)
}

/// [`check_elf`] for a dynamic program that must name `interp` as its run-time linker
/// ([`interpreter_of`]).
#[cfg(test)]
pub fn check_elf_naming(elf: &[u8], link: Link, interp: &str) -> Result<(), String> {
    check_elf_for(Guest::X86, elf, link, interp)
}

fn check_elf_for(guest: Guest, elf: &[u8], link: Link, interp: &str) -> Result<(), String> {
    if guest == Guest::Arm {
        use sumi_elf::layout::{self, Kind};
        layout::check_for(
            elf,
            if link == Link::Static {
                Kind::Static
            } else {
                Kind::Dynamic
            },
            interp,
            guest.elf(),
        )?;
    } else {
        match link {
            Link::Static => crate::pie::check_layout(elf)?,
            Link::Dynamic => crate::pie::check_layout_dynamic_naming(elf, interp)?,
        }
    }
    let u16_at = |o: usize| elf.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| {
        elf.get(o..o + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
    };
    let u64_at = |o: usize| {
        elf.get(o..o + 8)
            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
    };
    // `check_layout` has read these already: the table is inside the file.
    let phoff = u64_at(32).ok_or("no program header offset")? as usize;
    let phent = u16_at(54).ok_or("no program header size")? as usize;
    let phnum = u16_at(56).ok_or("no program header count")? as usize;
    for i in 0..phnum {
        let at = phoff + i * phent;
        let kind = u32_at(at).ok_or("program headers past the file's end")?;
        let align = u64_at(at + 48).ok_or("program headers past the file's end")?;
        if kind == 7 && !align.is_power_of_two() {
            return Err(format!("PT_TLS alignment {align} is not a power of two"));
        }
    }
    Ok(())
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

    const R: u32 = 4;
    const W: u32 = 2;
    const X: u32 = 1;

    /// An ELF header and `phdrs` (`(type, flags, vaddr, memsz, align)`) as program headers
    /// after it.
    fn elf(kind: u16, phdrs: &[(u32, u32, u64, u64, u64)]) -> Vec<u8> {
        let mut e = vec![0u8; 64];
        e[..4].copy_from_slice(b"\x7fELF");
        e[4] = 2;
        e[5] = 1;
        e[16..18].copy_from_slice(&kind.to_le_bytes());
        e[18..20].copy_from_slice(&62u16.to_le_bytes());
        e[32..40].copy_from_slice(&64u64.to_le_bytes());
        e[54..56].copy_from_slice(&56u16.to_le_bytes());
        e[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for &(t, flags, vaddr, memsz, align) in phdrs {
            let mut p = [0u8; 56];
            p[..4].copy_from_slice(&t.to_le_bytes());
            p[4..8].copy_from_slice(&flags.to_le_bytes());
            p[16..24].copy_from_slice(&vaddr.to_le_bytes());
            p[40..48].copy_from_slice(&memsz.to_le_bytes());
            p[48..56].copy_from_slice(&align.to_le_bytes());
            e.extend_from_slice(&p);
        }
        e
    }

    /// The layout `c.ld` gives a program with thread-locals: the RELRO run a segment of
    /// whole pages (the thread-local template first in it), the data after it.
    fn good() -> Vec<(u32, u32, u64, u64, u64)> {
        vec![
            (6, R, 0x40, 0x1c0, 8),
            (1, R, 0, 0x800, 4096),
            (1, R | X, 0x1000, 0x2345, 4096),
            (1, R | W, 0x4000, 0x1000, 4096),
            (2, R | W, 0x4010, 0xb0, 8),
            (7, R, 0x4000, 0x20, 4),
            (0x6474_e551, R | W, 0, 0, 16),
            (0x6474_e552, R, 0x4000, 0x1000, 1),
            (1, R | W, 0x5000, 0x800, 4096),
        ]
    }

    #[test]
    fn c_elf_check_wants_a_static_pie_and_sane_tls() {
        let check_elf = |elf: &[u8]| super::check_elf(elf, Link::Static);
        assert_eq!(check_elf(&elf(3, &good())), Ok(()));
        // A static file is no dynamic program (it names no run-time linker).
        assert!(
            super::check_elf(&elf(3, &good()), Link::Dynamic)
                .unwrap_err()
                .contains("names no interpreter")
        );
        // No thread-locals: no `PT_TLS`, nothing for musl to find.
        let mut no_tls = good();
        no_tls.remove(5);
        assert_eq!(check_elf(&elf(3, &no_tls)), Ok(()));
        // A fixed-address file (the old link): refused.
        assert!(
            check_elf(&elf(2, &good()))
                .unwrap_err()
                .contains("not position-independent")
        );
        // An interpreter.
        let mut interp = good();
        interp.push((3, R, 0x200, 0x1c, 1));
        assert!(
            check_elf(&elf(3, &interp))
                .unwrap_err()
                .contains("PT_INTERP")
        );
        // No dynamic section, no stack header.
        let mut no_dyn = good();
        no_dyn.remove(4);
        assert!(
            check_elf(&elf(3, &no_dyn))
                .unwrap_err()
                .contains("dynamic section")
        );
        let mut no_stack = good();
        no_stack.remove(6);
        assert!(
            check_elf(&elf(3, &no_stack))
                .unwrap_err()
                .contains("PT_GNU_STACK")
        );
        // The template's alignment.
        let mut odd = good();
        odd[5].4 = 0;
        assert!(
            check_elf(&elf(3, &odd))
                .unwrap_err()
                .contains("power of two")
        );
        assert!(check_elf(b"\x7fELF").is_err());
    }

    #[test]
    fn link_is_static_pie() {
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
        // Static, position-independent, no interpreter, no text relocations, packed
        // relative relocations (`-z <word>` pairs).
        assert!(
            a.contains(&"-static".into()) && a.contains(&"-pie".into()),
            "{a:?}"
        );
        assert!(!a.iter().any(|x| x == "--no-pie"), "{a:?}");
        assert!(a.contains(&"--no-dynamic-linker".into()), "{a:?}");
        let z: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "-z")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(z, ["text", "pack-relative-relocs"], "{a:?}");
        assert_eq!(a[at("-T") + 1], "/r/c.ld");
        // `libc.a` and the Rust library in one group, each needing the other.
        assert!(at("/o/hello.o") < at("--start-group"));
        assert_eq!(at("/m/libc.a"), at("--start-group") + 1);
        assert_eq!(at("/p/libsumi_posix.a"), at("--start-group") + 2);
        assert_eq!(at("--end-group"), at("--start-group") + 3);
    }

    /// Phase 7.7 Task 6: a dynamic C program is a position-independent program that names
    /// Sumi's one run-time linker, linked against `libc.so` between musl's own start files,
    /// by the linker's own layout (no script).
    #[test]
    fn dynamic_link_names_the_interpreter() {
        let cmd = dynamic_link_command(
            Path::new("/t/rust-lld"),
            Path::new("/m/lib"),
            &[PathBuf::from("/o/hello.o"), PathBuf::from("/o/more.o")],
            &[],
            Path::new("/m/lib/libc.so"),
            Path::new("/b/chello"),
        );
        let a = args(&cmd);
        assert_eq!(cmd.get_program(), "/t/rust-lld");
        let at = |s: &str| {
            a.iter()
                .position(|x| x == s)
                .unwrap_or_else(|| panic!("{s}: {a:?}"))
        };
        assert_eq!(&a[..3], ["-flavor", "gnu", "-pie"], "{a:?}");
        at("--dynamic-linker=/sys/lib/ld-musl-x86_64.so.1");
        assert_eq!(
            format!("--dynamic-linker={}", crate::pie::INTERP_PATH),
            "--dynamic-linker=/sys/lib/ld-musl-x86_64.so.1"
        );
        let z: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "-z")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(z, ["text", "relro", "now", "pack-relative-relocs"], "{a:?}");
        at("--gc-sections");
        at("--strip-all");
        // No script, not static, and the linker is named.
        for never in [
            "-T",
            "-static",
            "--no-dynamic-linker",
            "-shared",
            "--start-group",
        ] {
            assert!(!a.iter().any(|x| x == never), "{never}: {a:?}");
        }
        assert!(
            !a.iter().any(|x| x.ends_with("c.ld") || x.ends_with(".a")),
            "{a:?}"
        );
        assert_eq!(a[at("-o") + 1], "/b/chello");
        // The start files around the program's objects, `libc.so` after them.
        assert_eq!(
            &a[at("-o") + 2..],
            [
                "/m/lib/Scrt1.o",
                "/m/lib/crti.o",
                "/o/hello.o",
                "/o/more.o",
                "/m/lib/libc.so",
                "/m/lib/crtn.o"
            ]
        );
    }

    /// Phase 7.7 Task 9: every C program names Sumi's one run-time linker but `cother`, the
    /// test program that names another to see what `std`'s `Command` says of it; the link
    /// command carries the name the program is given.
    #[test]
    fn only_cother_names_another_linker() {
        assert_eq!(interpreter_of("chello"), crate::pie::INTERP_PATH);
        assert_eq!(interpreter_of("cterm"), crate::pie::INTERP_PATH);
        assert_eq!(interpreter_of("cother"), "/sys/lib/ld-other.so.1");
        assert_ne!(OTHER_INTERP, crate::pie::INTERP_PATH);
        let cmd = dynamic_link_command_naming(
            Path::new("/t/rust-lld"),
            OTHER_INTERP,
            Path::new("/m/lib"),
            &[PathBuf::from("/o/cother.o")],
            &[],
            Path::new("/m/lib/libc.so"),
            Path::new("/b/cother"),
        );
        let a = args(&cmd);
        assert!(
            a.iter()
                .any(|x| x == "--dynamic-linker=/sys/lib/ld-other.so.1"),
            "{a:?}"
        );
        assert!(!a.iter().any(|x| x.contains("ld-musl")), "{a:?}");
        // The plain command is the same with Sumi's name.
        let plain = dynamic_link_command(
            Path::new("/t/rust-lld"),
            Path::new("/m/lib"),
            &[PathBuf::from("/o/cother.o")],
            &[],
            Path::new("/m/lib/libc.so"),
            Path::new("/b/cother"),
        );
        let same = dynamic_link_command_naming(
            Path::new("/t/rust-lld"),
            crate::pie::INTERP_PATH,
            Path::new("/m/lib"),
            &[PathBuf::from("/o/cother.o")],
            &[],
            Path::new("/m/lib/libc.so"),
            Path::new("/b/cother"),
        );
        assert_eq!(args(&plain), args(&same));
    }

    /// Phase 7.7 Task 7: a program's own libraries are linked after its objects and before
    /// `libc.so`, so the program names each (by the library's own name, its `DT_SONAME`)
    /// before the C library, the order musl's linker loads and searches them in.
    #[test]
    fn dynamic_link_takes_the_programs_libraries() {
        let cmd = dynamic_link_command(
            Path::new("/t/rust-lld"),
            Path::new("/m/lib"),
            &[PathBuf::from("/o/cgreet.o")],
            &[PathBuf::from("/l/lib/libgreet.so")],
            Path::new("/m/lib/libc.so"),
            Path::new("/b/cgreet"),
        );
        let a = args(&cmd);
        let out = a.iter().position(|x| x == "-o").expect("-o");
        assert_eq!(
            &a[out + 1..],
            [
                "/b/cgreet",
                "/m/lib/Scrt1.o",
                "/m/lib/crti.o",
                "/o/cgreet.o",
                "/l/lib/libgreet.so",
                "/m/lib/libc.so",
                "/m/lib/crtn.o"
            ]
        );
    }

    /// Phase 7.7 Task 7: a library is a shared object under its own name, with no text
    /// relocations (its code is the image's pages, mapped in place and never written), its
    /// RELRO run marked and every symbol bound when it is loaded (so musl's linker makes
    /// the run read-only before any of its code runs), linked against `libc.so`. It has no
    /// start files, names no run-time linker, and is no program.
    #[test]
    fn library_link_is_shared_with_relro() {
        let cmd = library_link_command(
            Path::new("/t/rust-lld"),
            &[PathBuf::from("/o/greet.o"), PathBuf::from("/o/more.o")],
            Path::new("/m/lib/libc.so"),
            "libgreet.so",
            Path::new("/l/lib/second/libgreet.so"),
        );
        let a = args(&cmd);
        assert_eq!(cmd.get_program(), "/t/rust-lld");
        assert_eq!(&a[..3], ["-flavor", "gnu", "-shared"], "{a:?}");
        assert!(a.iter().any(|x| x == "-soname=libgreet.so"), "{a:?}");
        let z: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "-z")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(z, ["text", "relro", "now", "pack-relative-relocs"], "{a:?}");
        for never in ["-pie", "-static", "-T", "--no-dynamic-linker"] {
            assert!(!a.iter().any(|x| x == never), "{never}: {a:?}");
        }
        assert!(
            !a.iter().any(|x| x.starts_with("--dynamic-linker")
                || x.ends_with("crt1.o")
                || x.ends_with("crti.o")
                || x.ends_with(".a")),
            "{a:?}"
        );
        let out = a.iter().position(|x| x == "-o").expect("-o");
        assert_eq!(
            &a[out + 1..],
            [
                "/l/lib/second/libgreet.so",
                "/o/greet.o",
                "/o/more.o",
                "/m/lib/libc.so"
            ]
        );
        // Its code is compiled for a library: `-fPIC` after the programs' `-fPIE`.
        let compile = compile_command(
            Path::new("/s/greet.c"),
            Path::new("/o/greet.o"),
            &[],
            &library_flags(&["-DGREET_SECOND"]),
        );
        let c = args(&compile);
        let pie = c.iter().position(|x| x == "-fPIE").expect("-fPIE");
        let pic = c.iter().position(|x| x == "-fPIC").expect("-fPIC");
        assert!(pie < pic, "{c:?}");
        assert!(c.iter().any(|x| x == "-DGREET_SECOND"), "{c:?}");
    }

    /// Every C source (the programs', and musl's, `musl::CFLAGS`) is built with stack-clash
    /// protection: a large frame cannot jump the guard page of a stack that fills in on touch.
    #[test]
    fn c_flags_probe_the_stack() {
        assert!(C_FLAGS.contains(&"-fstack-clash-protection"));
        assert!(crate::musl::CFLAGS.contains(&"-fstack-clash-protection"));
        let cmd = compile_command(
            Path::new("/s/a.c"),
            Path::new("/o/a.o"),
            &[Path::new("/m/include")],
            &[],
        );
        assert!(args(&cmd).contains(&"-fstack-clash-protection".into()));
    }

    #[test]
    fn c_compile_is_small_and_uses_the_sysroot() {
        let cmd = compile_command(
            Path::new("/s/hello.c"),
            Path::new("/o/hello.o"),
            &[
                Path::new("/m/include"),
                Path::new("/r/user-std/sumi-posix/include"),
            ],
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
        // musl's headers first, then Sumi's own (`<sumi/interrupt.h>`).
        let i: Vec<usize> = (0..a.len()).filter(|&i| a[i] == "-isystem").collect();
        assert_eq!(i.len(), 2, "{a:?}");
        assert_eq!(a[i[0] + 1], "/m/include");
        assert_eq!(a[i[1] + 1], "/r/user-std/sumi-posix/include");
        assert!(i[1] < a.iter().position(|f| f == "-c").unwrap());
    }

    #[test]
    fn posix_is_built_for_sumi_without_std() {
        let toolchain = Toolchain {
            guest: crate::guest::Guest::X86,
            nightly: "nightly-x".into(),
            sysroot: PathBuf::from("/tc"),
        };
        let cmd = rust_lib_command(Path::new("/r"), &toolchain, POSIX, Link::Static);
        let a = args(&cmd);
        // The library a static program links: no feature, and the flags of the target.
        assert!(!a.iter().any(|x| x == "--features"), "{a:?}");
        assert!(!cmd.get_envs().any(|(k, v)| k == "RUSTFLAGS" && v.is_some()));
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

    /// The C programs' linker script is the shared one (pre-flight A5): no `PHDRS`, the headers
    /// in the first segment, the constructor tables kept with the symbols musl walks.
    #[test]
    fn c_linker_script_is_position_independent() {
        let script = include_str!("../../third_party/musl/sumi/c.ld");
        // No `PHDRS` command (the comment says "No PHDRS:"): the linker makes the headers.
        assert!(!script.lines().any(|l| l.trim() == "PHDRS"));
        assert!(script.contains(". = SIZEOF_HEADERS;"));
        assert!(!script.contains("0x400000"));
        assert!(script.contains("KEEP(*(.init_array))") && script.contains("KEEP(*(.fini_array))"));
        for symbol in [
            "__init_array_start",
            "__init_array_end",
            "__fini_array_start",
            "__fini_array_end",
        ] {
            assert!(script.contains(symbol), "{symbol}");
        }
        for section in [".tdata", ".tbss", ".dynamic", ".data.rel.ro", ".relr.dyn"] {
            assert!(script.contains(section), "{section}");
        }
        // The RELRO run ends on a page boundary (phase 7.7 Task 2: the start code makes
        // its whole pages read-only): its last section is padded, and the data follows.
        let pad = script
            .find(".bss.rel.ro   : {")
            .expect("the run's last section");
        let align = script[pad..].find(". = ALIGN(4096);").expect("its padding") + pad;
        let data = script.find(".data : {").expect("the data");
        assert!(script.find(".got.plt").expect(".got.plt") < pad && align < data);
        assert!(
            !script[align + 1..data].contains(": {"),
            "a section after the padding"
        );
        // The two stopgaps are gone (rulings 75-L1, 75-L2).
        assert!(!script.contains("Intermediate"));
    }
}
