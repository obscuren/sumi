//! Builds TCC (phase 7.8 Task 9; `third_party/tcc`, its `SUMI.md`; invariant T8), twice, with
//! xtask's own commands: TCC's `configure` and `Makefile` never run.
//!
//! - **For Sumi** ([`compile_command`]): the Mac's clang for Sumi's C target, as every C
//!   program is compiled ([`crate::c::C_FLAGS`], musl's headers and `sumi-posix`'s), over
//!   `tcc.c` alone (`ONE_SOURCE`: it includes the rest), with Sumi's hand-written
//!   `third_party/tcc/sumi/config.h`; linked as any dynamic C program
//!   ([`crate::c::dynamic_link_command`]) into `target/tcc/tcc`, which must pass
//!   [`crate::pie::check_layout_dynamic`].
//! - **`libtcc1.a`**: the eight files of [`LIBTCC1`] compiled by the same clang as library code
//!   and archived with `llvm-ar --format=gnu rcs`, as `libc.a` is: TCC reads an archive only
//!   through its GNU symbol index (the builder check of the spec).
//! - **For the Mac** ([`host_compile_command`], ruling 78-D10): the host's clang over the same
//!   source and `config.h`, a cross compiler that writes x86-64 ELF, with `CONFIG_SYSROOT` the
//!   staged root `target/tcc/root` (what the image holds under `/sys`: the start files'
//!   folder cannot be given on TCC's command line). Only [`check`] runs it; nothing it writes
//!   ships.
//!
//! - **The static set** (phase 7.8 Task 11, spec §5.8, ruling 78-D6): what `tcc -static`
//!   links besides musl's `libc.a`: Sumi's start file [`STATIC_START`], `sumi-posix`'s static
//!   library prelinked into one relocatable object ([`static_start`]), and musl's eight empty
//!   archives ([`EMPTY_ARCHIVES`], so that `-lm` finds `libm.a`).
//!
//! [`check`] then compiles the test sources of `user/c/tcctest` with the Mac's build and runs
//! the layout checks on what it wrote ([`CHECKS`]). `cargo xtask tcc` builds both and checks;
//! `cargo xtask test` runs the check once, after musl's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::doctor::{CLANG, LlvmTools};
use crate::guest::Guest;
use sumi_elf::layout::Kind;
use crate::musl::Sysroot;
use crate::std_toolchain::Toolchain;

/// TCC's vendored source, relative to the repository root.
pub const SOURCE: &str = "third_party/tcc";
/// Where TCC is built, relative to the repository root.
pub const OUT: &str = "target/tcc";
fn out_dir(guest: Guest) -> &'static str {
    match guest {
        Guest::X86 => OUT,
        Guest::Arm => "target/sumi/aarch64/tcc",
    }
}
fn config(guest: Guest) -> &'static str {
    match guest {
        Guest::X86 => SUMI,
        Guest::Arm => "third_party/tcc/sumi/aarch64",
    }
}
const ARM_RUNTIME: &[&str] = &[
    "lib-arm64.c",
    "stdatomic.c",
    "atomic.S",
    "builtin.c",
    "alloca.S",
    "alloca-bt.S",
    "armflush.c",
    "dsohandle.c",
];
/// Sumi's own files beside TCC's (`config.h`), relative to the repository root.
const SUMI: &str = "third_party/tcc/sumi";
/// The test sources [`check`] compiles, relative to the repository root (the fude-tcc boots
/// compile them on Sumi: [`crate::user::test_sources`]).
const TESTS: &str = crate::user::TEST_SOURCES;
/// The members of `libtcc1.a`, in TCC's `lib/`: upstream's list for x86-64 Linux (its
/// `lib/Makefile`: `libtcc1.o`, `COMMON_O`, `va_list.o`, `dsohandle.o`), without what a native
/// build adds for `-run`, backtraces and bounds checking (`runmain`, `tcov`, `bt-*`, `bcheck`).
pub const LIBTCC1: [&str; 8] = [
    "libtcc1.c",
    "stdatomic.c",
    "builtin.c",
    "va_list.c",
    "dsohandle.c",
    "alloca.S",
    "alloca-bt.S",
    "atomic.S",
];
/// What the library code of `libtcc1.a` is compiled with after [`crate::c::C_FLAGS`]:
/// position-independent (it is linked into programs and libraries alike), and no executable
/// stack asked for by the assembler files.
const LIBTCC1_FLAGS: [&str; 2] = ["-fPIC", "-Wa,--noexecstack"];
/// The names `target/tcc/tcc` must not import: what `-run` needs (patch 1).
pub const NOT_IMPORTED: [&str; 4] = ["dlopen", "dlsym", "mprotect", "sigaction"];
/// Names `target/tcc/tcc` surely imports from `libc.so` (it opens its sources and grows its
/// buffers): a listing that lacks them was not read, and would pass for nothing (Task 9's
/// review, m5).
pub const SURELY_IMPORTED: [&str; 2] = ["open", "realloc"];
/// What `env.c` reads from `libc.so`: each must be bound through the GOT
/// (`R_X86_64_GLOB_DAT`), the evidence that `tcc_program_has_no_copy_relocation` read the
/// tables it found no copy in (Task 9's review, m5).
const ENV_READS: [&str; 2] = ["environ", "stdout"];
/// What TCC says of `-run` when it is not built in: the text the fude-tcc boot looks for.
pub const RUN_REFUSED: &str = "-run is not available in a cross compiler";
/// The checks [`check`] makes, by name; each is named in its own error (invariant T8).
pub const CHECKS: [&str; 13] = [
    "tcc_imports_nothing_for_run",
    "tcc_program_is_dynamic",
    "tcc_library_is_a_library",
    "tcc_program_has_no_copy_relocation",
    "tcc_compiles_forty_headers",
    "tcc_refuses_run",
    "tcc_static_is_fixed",
    "tcc_static_start_defines_no_library_name",
    "tcc_static_links_an_archive",
    "tcc_links_libm",
    "tcc_empty_relro_run_stays_empty",
    "static_data_rel_ro_is_in_relro",
    "tcc_reports_a_full_disk",
];
/// Sumi's static start file (phase 7.8 Task 11): its name in TCC's start-file folder
/// (`/sys/lib`), which `tcc -static` links in place of musl's `crt1.o` (patch 5).
pub const STATIC_START: &str = "crt1-static.o";
/// The linker script of the static start file's prelink, relative to the repository root.
pub const STATIC_START_SCRIPT: &str = "third_party/musl/sumi/crt1-static.ld";
/// The empty archives musl installs beside `libc.a` (its `Makefile`'s `EMPTY_LIB_NAMES`): its
/// math, threads, real-time, `dl` and other functions are all in the C library, and these
/// names exist so that `-lm` and its kin find something and add nothing.
pub const EMPTY_ARCHIVES: [&str; 8] = [
    "libm.a",
    "libpthread.a",
    "librt.a",
    "libdl.a",
    "libutil.a",
    "libcrypt.a",
    "libresolv.a",
    "libxnet.a",
];
/// An archive with no member: its magic and nothing else.
pub const EMPTY_ARCHIVE: &[u8; 8] = b"!<arch>\n";

/// What [`build`] made.
pub struct Built {
    /// TCC for Sumi: `target/tcc/tcc`, a dynamic C program.
    pub tcc: PathBuf,
    /// TCC's run-time library: `target/tcc/libtcc1.a`.
    pub libtcc1: PathBuf,
    /// TCC's own headers (`third_party/tcc/include`, `tccdefs.h` among them), which go to
    /// `/sys/lib/tcc/include`.
    pub include: PathBuf,
    /// TCC for the Mac: `target/tcc/host/tcc`.
    pub host: PathBuf,
    /// The Mac build's `CONFIG_SYSROOT`: `target/tcc/root`, with `sys/` staged as the image
    /// holds it.
    pub host_root: PathBuf,
    /// Sumi's static start file ([`static_start`]): `target/tcc/crt1-static.o`.
    pub static_start: PathBuf,
    /// The empty archives ([`EMPTY_ARCHIVES`], in that order), in `target/tcc/empty/`.
    pub empty: Vec<PathBuf>,
}

/// The clang command that compiles TCC for Sumi into the object `out`: one unit, `tcc.c`
/// (`ONE_SOURCE`), with Sumi's `config.h` found first (`-I third_party/tcc/sumi`), against
/// musl's headers in `sysroot` and `sumi-posix`'s, with the C programs' flags.
pub fn compile_command(root: &Path, sysroot: &Sysroot, out: &Path) -> Command {
    let sumi = root.join(config(sysroot.guest));
    let source = root.join(SOURCE);
    let (sumi, source_dir) = (sumi.to_string_lossy(), source.to_string_lossy());
    let posix = root.join(crate::c::POSIX_INCLUDE);
    crate::c::compile_command_for(
        sysroot.guest,
        &source.join("tcc.c"),
        out,
        &[sysroot.include.as_path(), posix.as_path()],
        &["-DONE_SOURCE=1", "-I", &*sumi, "-I", &*source_dir],
    )
}

/// The Mac build's `CONFIG_SYSROOT` definition for the staged root `host_root`, as one
/// argument (no shell: the quotes are the argument's own, pre-flight A13). A root holding `"`
/// or `\` would end or escape the string, so it is refused.
fn sysroot_define(host_root: &Path) -> Result<String, String> {
    let path = host_root
        .to_str()
        .ok_or_else(|| format!("{}: not UTF-8", host_root.display()))?;
    if path.contains(['"', '\\']) {
        return Err(format!(
            "{path}: TCC's sysroot is compiled in as a C string, and this path holds \" or \\"
        ));
    }
    Ok(format!("-DCONFIG_SYSROOT=\"{path}\""))
}

/// The host clang command that compiles and links TCC for the Mac into `out`: the same one
/// unit and `config.h`, `-O2`, and `CONFIG_SYSROOT` the staged root `<root>/target/tcc/root`
/// ([`sysroot_define`]; an error for a root it cannot name).
#[cfg(test)]
pub fn host_compile_command(root: &Path, out: &Path) -> Result<Command, String> {
    host_compile_for(Guest::X86, root, out)
}
fn host_compile_for(guest: Guest, root: &Path, out: &Path) -> Result<Command, String> {
    let source = root.join(SOURCE);
    let mut cmd = Command::new(CLANG);
    // `-Wno-pointer-sign`: upstream's fold of an x86 `long double` constant on an AArch64
    // host (`tccgen.c`, the "quad -> extended" case, compiled only in a cross build there)
    // passes a `char *` where `unsigned char *` is declared. Upstream's code, left as it is.
    cmd.args(["-O2", "-DONE_SOURCE=1", "-Wno-pointer-sign"])
        .arg("-I")
        .arg(root.join(config(guest)))
        .arg("-I")
        .arg(&source)
        .arg(sysroot_define(&root.join(out_dir(guest)).join("root"))?)
        .arg(source.join("tcc.c"))
        .arg("-o")
        .arg(out);
    Ok(cmd)
}

/// The Mac's TCC ([`Built::host`]) with its own folder (`{B}`) in the staged root, as
/// `/sys/lib/tcc` is on Sumi.
pub fn host(built: &Built) -> Command {
    let mut cmd = Command::new(&built.host);
    cmd.arg("-B").arg(built.host_root.join("sys/lib/tcc"));
    cmd
}

/// The names Sumi's static start file keeps besides `_start` ([`static_start_command`]'s
/// `-u`): the window ABI, musl's system-call hook and `<sumi/interrupt.h>`'s
/// function, which a static C program may call as a dynamic one does (Task 11's review, m1:
/// `--gc-sections` dropped it, and such a program did not link).
pub const STATIC_START_KEEPS: [&str; 3] =
    ["__sumi_syscall", "sumi_interrupt_fd", "sumi_window_v1"];

/// The relocatable link (`rust-lld -flavor gnu -r`) of `sumi-posix`'s static library `lib`
/// into Sumi's static start file `out`, with the script `script` ([`STATIC_START_SCRIPT`]):
/// only what `_start` and [`STATIC_START_KEEPS`] reach (`--gc-sections` from those), with
/// the sections merged by name, no debug information and no local symbols but the section
/// symbols the relocations use (`--discard-all` keeps those).
pub fn static_start_command(rust_lld: &Path, script: &Path, lib: &Path, out: &Path) -> Command {
    let mut cmd = Command::new(rust_lld);
    cmd.args(["-flavor", "gnu", "-r", "--gc-sections", "-e", "_start"]);
    for name in STATIC_START_KEEPS {
        cmd.args(["-u", name]);
    }
    cmd.args(["--strip-debug", "--discard-all", "-T"])
        .arg(script)
        .arg("-o")
        .arg(out)
        .arg(lib);
    cmd
}

/// Builds Sumi's static start file, `target/tcc/crt1-static.o` (phase 7.8 Task 11; spec
/// §5.8, ruling 78-D6): `sumi-posix` built for a static program (the library clang's static
/// C programs link, [`crate::c::build_rust_lib`] with [`crate::c::Link::Static`]) and linked
/// into one relocatable object ([`static_start_command`]), which must be one
/// ([`static_start_shape`]); its path.
///
/// Why one object: the Rust library and `libc.a` need each other, and TCC searches one
/// archive at a time; and TCC makes one output section per input section name, so the
/// library's thousands of `.text.<function>` sections would each be a section of every
/// static program.
pub fn static_start(root: &Path, toolchain: &Toolchain) -> Result<PathBuf, String> {
    let lib = crate::c::build_rust_lib(root, toolchain, crate::c::POSIX, crate::c::Link::Static)?;
    let dir = root.join(out_dir(toolchain.guest));
    let out = dir.join(STATIC_START);
    mkdir(&dir)?;
    let rust_lld = LlvmTools::find()?.ar.with_file_name("rust-lld");
    let linked = output(&mut static_start_command(
        &rust_lld,
        &root.join(STATIC_START_SCRIPT),
        &lib,
        &out,
    ))
    .and_then(|_| fs::read(&out).map_err(|e| format!("{}: {e}", out.display())))
    .and_then(|elf| static_start_shape(&elf));
    if let Err(e) = linked {
        // No half-made start file for an image or the Mac's TCC to take.
        let _ = fs::remove_file(&out);
        return Err(format!("{STATIC_START}: {e}"));
    }
    Ok(out)
}

/// `ET_REL`.
const ET_REL: u16 = 1;
/// `SHT_SYMTAB`.
const SHT_SYMTAB: u32 = 2;

/// A section of an ELF file, as [`elf_sections`] reads it: `(name, sh_type, sh_link, offset,
/// size, sh_addr)`.
type Section = (String, u32, u32, usize, usize, u64);

/// The sections of the ELF file `elf`; an error if its section headers or their names lie
/// outside it.
fn elf_sections(elf: &[u8]) -> Result<Vec<Section>, String> {
    use sumi_elf::layout::bytes;
    let short = || "is cut short".to_string();
    let u16_at = |at: usize| bytes(elf, at).map(u16::from_le_bytes).ok_or_else(short);
    let u32_at = |at: usize| bytes(elf, at).map(u32::from_le_bytes).ok_or_else(short);
    let u64_at = |at: usize| {
        bytes(elf, at)
            .map(u64::from_le_bytes)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(short)
    };
    if elf.get(..6) != Some(b"\x7fELF\x02\x01") {
        return Err("is no 64-bit little-endian ELF file".into());
    }
    let (shoff, shentsize) = (u64_at(40)?, usize::from(u16_at(58)?));
    let (shnum, shstrndx) = (usize::from(u16_at(60)?), usize::from(u16_at(62)?));
    if shentsize < 64 {
        return Err(format!("has section headers of {shentsize} bytes"));
    }
    if shnum
        .checked_mul(shentsize)
        .and_then(|len| len.checked_add(shoff))
        .is_none_or(|end| end > elf.len())
    {
        return Err(short());
    }
    let header = |i: usize| -> Result<(u32, u32, u32, usize, usize, u64), String> {
        let at = shoff.checked_add(i * shentsize).ok_or_else(short)?;
        Ok((
            u32_at(at)?,
            u32_at(at + 4)?,
            u32_at(at + 40)?,
            u64_at(at + 24)?,
            u64_at(at + 32)?,
            bytes(elf, at + 16)
                .map(u64::from_le_bytes)
                .ok_or_else(short)?,
        ))
    };
    let (_, _, _, names_at, names_len, _) = header(shstrndx)?;
    let names = elf
        .get(names_at..)
        .and_then(|rest| rest.get(..names_len))
        .ok_or_else(short)?;
    (0..shnum)
        .map(|i| {
            let (name, kind, link, offset, size, addr) = header(i)?;
            let name = names
                .get(name as usize..)
                .and_then(|rest| rest.split(|&b| b == 0).next())
                .ok_or_else(short)?;
            Ok((
                String::from_utf8_lossy(name).into_owned(),
                kind,
                link,
                offset,
                size,
                addr,
            ))
        })
        .collect()
}

/// Checks that `elf` is a start file as [`static_start`] must make it: a relocatable object
/// (`ET_REL`) that defines `_start` and `sumi_interrupt_fd` (global symbols in a section:
/// [`STATIC_START_KEEPS`]), with one `.text` and no
/// `.text.<name>` section (the sections are merged: [`STATIC_START_SCRIPT`]), and no debug
/// section (`.debug_*`); the error says what is wrong.
pub fn static_start_shape(elf: &[u8]) -> Result<(), String> {
    let kind = sumi_elf::layout::bytes(elf, 16).map(u16::from_le_bytes);
    if elf.get(..4) != Some(b"\x7fELF") || kind != Some(ET_REL) {
        return Err("is not a relocatable object (ET_REL)".into());
    }
    let sections = elf_sections(elf)?;
    let texts = sections.iter().filter(|s| s.0 == ".text").count();
    if texts != 1 {
        return Err(format!("has {texts} sections named .text, not one"));
    }
    if let Some(s) = sections.iter().find(|s| s.0.starts_with(".text.")) {
        return Err(format!(
            "has the section {}: the sections are not merged",
            s.0
        ));
    }
    if let Some(s) = sections.iter().find(|s| s.0.starts_with(".debug")) {
        return Err(format!("has the debug section {}", s.0));
    }
    let short = || "has a symbol table cut short".to_string();
    // Whether the object defines the global `wanted`.
    let defines = |wanted: &str| {
        sections.iter().filter(|s| s.1 == SHT_SYMTAB).try_fold(
            false,
            |found, &(_, _, link, offset, size, _)| {
                let (_, _, _, str_at, str_len, _) =
                    sections.get(link as usize).ok_or_else(short)?;
                let strings = elf
                    .get(*str_at..)
                    .and_then(|rest| rest.get(..*str_len))
                    .ok_or_else(short)?;
                let table = elf
                    .get(offset..)
                    .and_then(|rest| rest.get(..size))
                    .ok_or_else(short)?;
                Ok::<_, String>(
                    found
                        || table.as_chunks::<24>().0.iter().any(|sym| {
                            let name = u32::from_le_bytes(sym[0..4].try_into().expect("4 bytes"));
                            let global = sym[4] >> 4 == 1;
                            let shndx = u16::from_le_bytes(sym[6..8].try_into().expect("2 bytes"));
                            global
                                && shndx != 0
                                && strings
                                    .get(name as usize..)
                                    .and_then(|rest| rest.split(|&b| b == 0).next())
                                    == Some(wanted.as_bytes())
                        }),
                )
            },
        )
    };
    // Check both public hooks even when the start file has no callers.
    for wanted in ["_start", "sumi_interrupt_fd", "sumi_window_v1"] {
        if !defines(wanted)? {
            return Err(format!("does not define {wanted}"));
        }
    }
    Ok(())
}

/// Writes musl's empty archives ([`EMPTY_ARCHIVES`]) into `dir`, each made anew by
/// `llvm-ar --format=gnu rcs` with no member (as musl's `Makefile` makes them with its `ar`);
/// their paths, in that order. Each must be [`EMPTY_ARCHIVE`] and nothing else.
pub fn empty_archives(ar: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    mkdir(dir)?;
    EMPTY_ARCHIVES
        .iter()
        .map(|name| {
            let path = dir.join(name);
            let _ = fs::remove_file(&path);
            output(Command::new(ar).args(["--format=gnu", "rcs"]).arg(&path))?;
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if bytes != EMPTY_ARCHIVE {
                return Err(format!(
                    "{} is not an empty archive ({} bytes)",
                    path.display(),
                    bytes.len()
                ));
            }
            Ok(path)
        })
        .collect()
}

/// Runs `cmd`; its standard output if it succeeds (its standard error, a compiler's warnings,
/// printed), else its standard error in the message.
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
    // What a compiler warns of is shown, not dropped.
    if !out.stderr.is_empty() {
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn mkdir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}

/// Copies the folder `from` into `to`, recursively, over what is there.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    mkdir(to)?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let path = entry
            .map_err(|e| format!("{}: {e}", from.display()))?
            .path();
        let name = path.file_name().expect("a folder entry has a name");
        if path.is_dir() {
            copy_tree(&path, &to.join(name))?;
        } else {
            copy(&path, &to.join(name))?;
        }
    }
    Ok(())
}

/// Builds TCC for Sumi, `libtcc1.a` and TCC for the Mac, the static set (phase 7.8 Task 11:
/// [`static_start`], [`empty_archives`]), and stages the Mac build's root
/// (`target/tcc/root/sys/`: `lib/{libc.so,crt1.o,crti.o,crtn.o}`, `lib/libc.a`,
/// `lib/crt1-static.o`, the empty archives in `lib/`, `lib/tcc/{libtcc1.a,include/}`,
/// `include/` with musl's headers and `sumi-posix`'s) from musl's `sysroot`. The three
/// compiles run at once. TCC for Sumi is checked as a dynamic program.
pub fn build(root: &Path, sysroot: &Sysroot) -> Result<Built, String> {
    let guest = sysroot.guest;
    let out = root.join(out_dir(guest));
    let toolchain = crate::std_toolchain::ensure_for(root, guest)?;
    let runtime = if guest == Guest::Arm {
        ARM_RUNTIME
    } else {
        &LIBTCC1
    };
    let static_start = static_start(root, &toolchain)?;
    let built = Built {
        tcc: out.join("tcc"),
        libtcc1: out.join("libtcc1.a"),
        include: root.join(SOURCE).join("include"),
        host: out.join("host/tcc"),
        host_root: out.join("root"),
        static_start,
        empty: Vec::new(),
    };
    let host_cmd = host_compile_for(guest, root, &built.host)?;
    let obj = out.join("obj");
    mkdir(&obj)?;
    mkdir(&out.join("host"))?;
    let tools = LlvmTools::find()?;
    let built = Built {
        empty: empty_archives(&tools.ar, &out.join("empty"))?,
        ..built
    };
    println!("xtask: building tcc into {}", out.display());

    let tcc_o = obj.join("tcc.o");
    let lib = root.join(SOURCE).join("lib");
    let posix = root.join(crate::c::POSIX_INCLUDE);
    let members: Vec<PathBuf> = runtime
        .iter()
        .map(|name| obj.join(Path::new(name).with_extension("o")))
        .collect();
    std::thread::scope(|scope| {
        let sumi = scope.spawn(|| output(&mut compile_command(root, sysroot, &tcc_o)));
        let mac = scope.spawn(move || {
            let mut cmd = host_cmd;
            output(&mut cmd)
        });
        let libtcc1 = scope.spawn(|| {
            runtime.iter().zip(&members).try_for_each(|(name, object)| {
                if *name == "armflush.c" {
                    return Ok(());
                }
                output(&mut crate::c::compile_command_for(
                    sysroot.guest,
                    &lib.join(name),
                    object,
                    &[sysroot.include.as_path(), posix.as_path()],
                    &LIBTCC1_FLAGS,
                ))
                .map(|_| ())
            })
        });
        for (what, worker) in [("tcc for Sumi", sumi), ("tcc for the Mac", mac)] {
            worker
                .join()
                .map_err(|_| format!("{what}: the compile thread panicked"))?
                .map_err(|e| format!("{what}: {e}"))?;
        }
        libtcc1
            .join()
            .map_err(|_| "libtcc1.a: the compile thread panicked".to_string())?
            .map_err(|e| format!("libtcc1.a: {e}"))
    })?;

    // armflush.c calls TCC's own AArch64 builtin. Compile it after the host
    // compiler has finished, without requiring the staged headers or libc.
    if guest == Guest::Arm {
        output(
            host(&built)
                .args(["-nostdinc", "-c", "-fPIC", "-I"])
                .arg(&built.include)
                .arg(lib.join("armflush.c"))
                .arg("-o")
                .arg(obj.join("armflush.o")),
        )?;
    }
    let _ = fs::remove_file(&built.libtcc1);
    output(
        Command::new(&tools.ar)
            .args(["--format=gnu", "rcs"])
            .arg(&built.libtcc1)
            .args(&members),
    )
    .map_err(|e| format!("libtcc1.a: {e}"))?;

    let rust_lld = tools.ar.with_file_name("rust-lld");
    let linked = output(&mut crate::c::dynamic_link_command_naming(
        &rust_lld,
        guest.interpreter(),
        &sysroot.crt,
        &[tcc_o],
        if guest == Guest::Arm {
            std::slice::from_ref(&built.libtcc1)
        } else {
            &[]
        },
        &sysroot.libc_so,
        &built.tcc,
    ));
    if let Err(e) = linked {
        let _ = fs::remove_file(&built.tcc);
        return Err(format!("tcc for Sumi: {e}"));
    }
    let elf = fs::read(&built.tcc).map_err(|e| format!("{}: {e}", built.tcc.display()))?;
    guest
        .layout(&elf, Kind::Dynamic)
        .map_err(|e| format!("{}: {e}", built.tcc.display()))?;

    // The Mac build's root: a copy of what the image holds under `/sys`, made anew.
    if built.host_root.exists() {
        fs::remove_dir_all(&built.host_root)
            .map_err(|e| format!("cannot remove {}: {e}", built.host_root.display()))?;
    }
    let sys = built.host_root.join("sys");
    mkdir(&sys.join("lib/tcc"))?;
    copy(&sysroot.libc_so, &sys.join("lib/libc.so"))?;
    for name in ["crt1.o", "crti.o", "crtn.o"] {
        copy(&sysroot.crt.join(name), &sys.join("lib").join(name))?;
    }
    copy(&sysroot.libc, &sys.join("lib/libc.a"))?;
    copy(&built.static_start, &sys.join("lib").join(STATIC_START))?;
    for (name, path) in EMPTY_ARCHIVES.iter().zip(&built.empty) {
        copy(path, &sys.join("lib").join(name))?;
    }
    copy(&built.libtcc1, &sys.join("lib/tcc/libtcc1.a"))?;
    copy_tree(&built.include, &sys.join("lib/tcc/include"))?;
    copy_tree(&sysroot.include, &sys.join("include"))?;
    copy_tree(&posix, &sys.join("include"))?;
    Ok(built)
}

/// The names the dynamic file `elf_path` leaves to be bound at run time (`llvm-nm -D -u`).
fn undefined_names(nm: &Path, elf_path: &Path) -> Result<Vec<String>, String> {
    Ok(output(Command::new(nm).args(["-D", "-u"]).arg(elf_path))?
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .map(|name| name.split('@').next().unwrap_or(name).to_owned())
        .collect())
}

/// The first name of [`NOT_IMPORTED`] among `undefined`, if any.
pub fn imports_for_run(undefined: &[String]) -> Option<&'static str> {
    NOT_IMPORTED
        .into_iter()
        .find(|name| undefined.iter().any(|u| u == name))
}

/// What `tcc_imports_nothing_for_run` says of `undefined`, the names TCC's file imports: an
/// error if one of [`SURELY_IMPORTED`] is missing (nothing was listed) or one of
/// [`NOT_IMPORTED`] is there.
pub fn run_imports_verdict(undefined: &[String]) -> Result<(), String> {
    if let Some(name) = SURELY_IMPORTED
        .into_iter()
        .find(|name| !undefined.iter().any(|u| u == name))
    {
        return Err(format!(
            "imports no {name}: its imports were not listed, nothing was checked"
        ));
    }
    match imports_for_run(undefined) {
        None => Ok(()),
        Some(name) => Err(format!(
            "imports {name}: TCC is built with -run (TCC_IS_NATIVE)"
        )),
    }
}

/// What `tcc_program_has_no_copy_relocation` says of `env.c`'s symbolic relocations
/// (`symbolic`, [`crate::pie::DynamicTable`]): an error for a copy relocation, or if one of
/// [`ENV_READS`] is not bound by an `R_X86_64_GLOB_DAT` (the tables were not read, or the
/// name is reached some other way).
#[cfg(test)]
pub fn copy_relocation_verdict(symbolic: &[(u32, String)]) -> Result<(), String> {
    copy_verdict(Guest::X86, symbolic)
}
fn copy_verdict(guest: Guest, symbolic: &[(u32, String)]) -> Result<(), String> {
    let (copy, glob, arch) = match guest {
        Guest::Arm => (1024, 1025, "AARCH64"),
        Guest::X86 => (R_COPY, R_GLOB_DAT, "X86_64"),
    };
    if let Some((_, name)) = symbolic.iter().find(|(kind, _)| *kind == copy) {
        return Err(format!(
            "has a copy relocation (R_{arch}_COPY) against {name}"
        ));
    }
    for read in ENV_READS {
        if !symbolic
            .iter()
            .any(|(kind, name)| *kind == glob && name == read)
        {
            return Err(format!(
                "binds {read} by no R_{arch}_GLOB_DAT: its relocations were not read as expected"
            ));
        }
    }
    Ok(())
}

/// Checks what [`build`] made ([`CHECKS`], every one, in order); a summary if all hold, else
/// every failure, one line each, by the check's name:
///
/// - `tcc_imports_nothing_for_run`: `target/tcc/tcc` imports none of [`NOT_IMPORTED`] (patch
///   1, on the build that runs on Sumi; the Mac build is never native, so its refusal of `-run`
///   shows nothing of it), and does import [`SURELY_IMPORTED`] ([`run_imports_verdict`]);
/// - `tcc_program_is_dynamic`: `hello.c`, linked by the Mac's build, passes
///   [`crate::pie::check_layout_dynamic`] (patches 2 and 3), and so does `relro.c`, whose
///   constant table of a function pointer needs a relocation; neither has a relocation in a
///   read-only segment (`DT_TEXTREL`, [`no_text_relocation`]);
/// - `tcc_library_is_a_library`: `t.c` with `-shared` passes
///   [`crate::pie::check_layout_library`] (patches 2 and 3), and so does `t.c` with `-shared
///   -nostdlib`: musl's start files carry `.note.GNU-stack` (musl is assembled with
///   `-Wa,--noexecstack`), so with them TCC writes `PT_GNU_STACK` unpatched; without any
///   input that has the note only patch 3 writes it; neither has `DT_TEXTREL`;
/// - `tcc_program_has_no_copy_relocation`: `env.c`, which reads `environ` and `stdout` of
///   `libc.so`, is `ET_DYN` and its dynamic table holds no `R_X86_64_COPY` (ruling 78-D12)
///   and binds both names by `R_X86_64_GLOB_DAT` ([`copy_relocation_verdict`]);
/// - `tcc_compiles_forty_headers`: `forty.c` compiles with `-c` (risk 1);
/// - `tcc_refuses_run`: the Mac's build with `-run` fails with [`RUN_REFUSED`];
/// - `tcc_static_is_fixed` (phase 7.8 Task 11, patches 4 to 6): `hello.c` linked `-static`
///   is `ET_EXEC` and passes [`crate::pie::check_layout_fixed`] (which also refuses an
///   interpreter), so does a program that calls `sumi_interrupt_fd` (it links: the start
///   file keeps the function, [`STATIC_START_KEEPS`]), and, linked with `-g` too (TCC writes a symbol table only then),
///   `__ehdr_start` is an absolute symbol at the first `PT_LOAD`'s address and there is no
///   PLT slot (nothing is bound at run time);
/// - `tcc_static_start_defines_no_library_name`: [`STATIC_START`] defines no global name
///   that `libtcc1.a` or `libc.a` defines (two strong definitions of one name stop TCC's
///   link when an archive member is pulled in for another name; ruling 78-B6);
/// - `tcc_static_links_an_archive`: `a.c` and `b.c` compiled with `-c`, archived with `tcc
///   -ar rcs libab.a`, and `ab.c` linked `-static -L<folder> -lab`, a fixed-address file;
/// - `tcc_links_libm`: `m.c` links `-static -lm` (a fixed-address file) and, dynamic, `-lm`
///   (a dynamic program): the empty `libm.a` is found and nothing is missing;
/// - `tcc_empty_relro_run_stays_empty`: a static `-nostdlib` link of an object with an empty
///   RELRO section (an empty `.init_array`) gets no RELRO run over another segment (patch 2
///   pads only a run that holds a byte; Task 9's review, m1);
/// - `static_data_rel_ro_is_in_relro` (phase 7.6 Task 10, patch 7): `hello.c` and
///   `relro_libc.c` linked `-static` have every `.data.rel.ro*` section that holds a byte (from
///   `libc.a` and [`STATIC_START`], clang's constant data that needs relocating) inside
///   `PT_GNU_RELRO` ([`data_rel_ro_in_relro`]), `relro_libc.c` musl's `.data.rel.ro.stdout`
///   among them (the section the fude-tcc-static boot's `s7` stores into);
/// - `tcc_reports_a_full_disk` (patch 8): an output that does not fit is an error that names
///   the file, and leaves no short file, for every kind of output ([`full_disk`]).
pub fn check(root: &Path, built: &Built) -> Result<String, String> {
    check_for(Guest::X86, root, built)
}
pub fn check_for(guest: Guest, root: &Path, built: &Built) -> Result<String, String> {
    let tools = LlvmTools::find()?;
    let tests = root.join(TESTS);
    let scratch = root.join(out_dir(guest)).join("check");
    if scratch.exists() {
        fs::remove_dir_all(&scratch)
            .map_err(|e| format!("cannot remove {}: {e}", scratch.display()))?;
    }
    mkdir(&scratch)?;

    // Compiles `input` (a test source, or a file of the scratch folder) with the Mac's build,
    // `args` before it and `after` after it, into `out` in the scratch folder; the file's
    // bytes.
    let tcc_with = |args: &[&str], input: &Path, after: &[&str], out: &str| {
        let path = scratch.join(out);
        output(
            host(built)
                .args(args)
                .arg("-o")
                .arg(&path)
                .arg(input)
                .args(after),
        )?;
        fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    // `tcc_with` for a test source and no arguments after it.
    let tcc =
        |args: &[&str], source: &str, out: &str| tcc_with(args, &tests.join(source), &[], out);
    let fixed = |elf: &[u8], what: &str| {
        guest
            .layout(elf, Kind::Fixed)
            .map_err(|e| format!("{what} {e}"))
    };
    let checks: [&dyn Fn() -> Result<(), String>; 13] = [
        &|| {
            let undefined = undefined_names(&tools.nm, &built.tcc)?;
            run_imports_verdict(&undefined).map_err(|e| format!("{} {e}", built.tcc.display()))
        },
        &|| {
            let hello = tcc(&[], "hello.c", "hello")?;
            guest
                .layout(&hello, Kind::Dynamic)
                .map_err(|e| format!("hello.c {e}"))?;
            no_text_relocation(guest, &hello, "hello.c")?;
            // A constant table of a function pointer: a relocation in read-only data, which
            // must land in the RELRO run, not in a read-only segment.
            let relro = tcc(&[], "relro.c", "relro")?;
            guest
                .layout(&relro, Kind::Dynamic)
                .map_err(|e| format!("relro.c {e}"))?;
            no_text_relocation(guest, &relro, "relro.c")
        },
        &|| {
            let library = tcc(&["-shared"], "t.c", "t.so")?;
            guest
                .layout(&library, Kind::Linker)
                .map_err(|e| format!("t.c -shared {e}"))?;
            no_text_relocation(guest, &library, "t.c -shared")?;
            // TCC's own object alone: no start file or library brings a `.note.GNU-stack`,
            // so only patch 3 gives it the header.
            let bare = tcc(&["-shared", "-nostdlib"], "t.c", "t0.so")?;
            guest
                .layout(&bare, Kind::Linker)
                .map_err(|e| format!("t.c -shared -nostdlib {e}"))?;
            no_text_relocation(guest, &bare, "t.c -shared -nostdlib")
        },
        &|| {
            let env = tcc(&[], "env.c", "env")?;
            let kind = sumi_elf::layout::headers_for(&env, guest.elf())
                .map_err(|e| format!("env.c {e}"))?
                .kind;
            if kind != sumi_elf::layout::ET_DYN {
                return Err(format!(
                    "env.c is not position-independent (e_type {kind}, not ET_DYN)"
                ));
            }
            let table =
                crate::pie::dynamic_table_for(guest, &env).map_err(|e| format!("env.c {e}"))?;
            copy_verdict(guest, &table.symbolic).map_err(|e| format!("env.c {e}"))
        },
        &|| tcc(&["-c"], "forty.c", "forty.o").map(|_| ()),
        &|| {
            let run = host(built)
                .arg("-run")
                .arg(tests.join("hello.c"))
                .output()
                .map_err(|e| format!("cannot run {}: {e}", built.host.display()))?;
            let said = String::from_utf8_lossy(&run.stderr);
            if run.status.success() || !said.contains(RUN_REFUSED) {
                return Err(format!(
                    "tcc -run hello.c ended with {} and said {:?}, not {RUN_REFUSED:?}",
                    run.status,
                    said.trim()
                ));
            }
            Ok(())
        },
        &|| {
            let hello = tcc(&["-static"], "hello.c", "hs")?;
            let kind = sumi_elf::layout::headers_for(&hello, guest.elf())
                .map_err(|e| format!("hello.c -static {e}"))?
                .kind;
            if kind != sumi_elf::layout::ET_EXEC {
                return Err(format!(
                    "hello.c -static is not a fixed-address file (e_type {kind}, not ET_EXEC)"
                ));
            }
            fixed(&hello, "hello.c -static")?;
            // `<sumi/interrupt.h>`'s function links into a static program too (Task 11's
            // review, m1: the start file keeps it).
            let int = scratch.join("int.c");
            fs::write(
                &int,
                "#include <sumi/interrupt.h>\nint main(void) { return sumi_interrupt_fd() < 0; }\n",
            )
            .map_err(|e| format!("{}: {e}", int.display()))?;
            let ints = tcc_with(&["-static"], &int, &[], "ints")?;
            fixed(&ints, "a program calling sumi_interrupt_fd, -static")?;
            // TCC writes a symbol table only with `-g`; the layout is the same.
            let with_symbols = tcc(&["-static", "-g"], "hello.c", "hsg")?;
            let first = sumi_elf::layout::headers_for(&with_symbols, guest.elf())
                .map_err(|e| format!("hello.c -static -g {e}"))?
                .phdrs
                .iter()
                .find(|p| p.kind == sumi_elf::layout::PT_LOAD)
                .map(|p| p.vaddr)
                .ok_or("hello.c -static -g has no PT_LOAD")?;
            let symbols = output(Command::new(&tools.nm).arg(scratch.join("hsg")))?;
            let ehdr = symbols
                .lines()
                .find(|l| l.split_whitespace().nth(2) == Some("__ehdr_start"))
                .ok_or("hello.c -static -g defines no __ehdr_start")?;
            let want = format!("{first:016x} A __ehdr_start");
            if ehdr.trim() != want {
                return Err(format!(
                    "hello.c -static -g has {:?}, not {want:?}: __ehdr_start is the first \
                     PT_LOAD's address, absolute",
                    ehdr.trim()
                ));
            }
            // Nothing is bound at run time in a static program: a PLT slot is a reference TCC
            // could not resolve (an undefined weak one, `_DYNAMIC` before the start file's
            // script defined it), and the code that takes its address gets code.
            if let Some(slot) = symbols.lines().find(|l| l.ends_with("@plt")) {
                return Err(format!(
                    "hello.c -static -g has a PLT slot ({:?}): a reference left to run time",
                    slot.trim()
                ));
            }
            Ok(())
        },
        &|| {
            let defined = |path: &Path| -> Result<Vec<String>, String> {
                // `--quiet`: no word for `libc.a`'s members that define nothing.
                Ok(output(
                    Command::new(&tools.nm)
                        .args(["--defined-only", "-g", "--quiet"])
                        .arg(path),
                )?
                .lines()
                .filter_map(|l| {
                    let mut words = l.split_whitespace();
                    let (_, kind, name) = (words.next()?, words.next()?, words.next()?);
                    // Weak definitions give way to a strong one: no clash.
                    (!matches!(kind, "W" | "V")).then(|| name.to_owned())
                })
                .collect())
            };
            let start = defined(&built.static_start)?;
            if !start.iter().any(|name| name == "_start") {
                return Err(format!("{STATIC_START} defines no _start"));
            }
            let libc = built.host_root.join("sys/lib/libc.a");
            for library in [&built.libtcc1, &libc] {
                let theirs = defined(library)?;
                if let Some(name) = start.iter().find(|name| theirs.contains(name)) {
                    return Err(format!(
                        "{STATIC_START} and {} both define {name}",
                        library.display()
                    ));
                }
            }
            Ok(())
        },
        &|| {
            tcc(&["-c"], "a.c", "a.o")?;
            tcc(&["-c"], "b.c", "b.o")?;
            let archive = scratch.join("libab.a");
            let _ = fs::remove_file(&archive);
            output(
                host(built)
                    .args(["-ar", "rcs"])
                    .arg(&archive)
                    .arg(scratch.join("a.o"))
                    .arg(scratch.join("b.o")),
            )?;
            let folder = format!("-L{}", scratch.display());
            let ab = tcc_with(&["-static", &folder], &tests.join("ab.c"), &["-lab"], "ab")?;
            fixed(&ab, "ab.c -static -lab")
        },
        &|| {
            let ms = tcc_with(&["-static"], &tests.join("m.c"), &["-lm"], "ms")?;
            fixed(&ms, "m.c -static -lm")?;
            let md = tcc_with(&[], &tests.join("m.c"), &["-lm"], "md")?;
            guest
                .layout(&md, Kind::Dynamic)
                .map_err(|e| format!("m.c -lm {e}"))
        },
        &|| {
            // An object (clang's: TCC's assembler writes no section type) whose only RELRO
            // section is empty, linked alone.
            let source = scratch.join("empty-relro.s");
            fs::write(
                &source,
                if guest == Guest::Arm {
                    EMPTY_RELRO_SOURCE
                        .replace("jmp _start", "b _start")
                        .replace("@init_array", "%init_array")
                } else {
                    EMPTY_RELRO_SOURCE.to_owned()
                },
            )
            .map_err(|e| format!("{}: {e}", source.display()))?;
            let object = scratch.join("empty-relro.o");
            output(
                Command::new(CLANG)
                    .arg(format!("--target={}", guest.c_target()))
                    .arg("-c")
                    .arg(&source)
                    .arg("-o")
                    .arg(&object),
            )?;
            let elf = tcc_with(&["-static", "-nostdlib"], &object, &[], "empty-relro")?;
            relro_run_in_writable_segment(guest, &elf).map_err(|e| format!("empty-relro.o {e}"))
        },
        &|| {
            let hello = tcc(&["-static"], "hello.c", "hsr")?;
            data_rel_ro_in_relro(guest, &hello).map_err(|e| format!("hello.c -static {e}"))?;
            let libc = tcc(&["-static"], "relro_libc.c", "rl")?;
            fixed(&libc, "relro_libc.c -static")?;
            let names = data_rel_ro_in_relro(guest, &libc)
                .map_err(|e| format!("relro_libc.c -static {e}"))?;
            if !names.iter().any(|name| name == ".data.rel.ro.stdout") {
                return Err(format!(
                    "relro_libc.c -static has no .data.rel.ro.stdout (it has {names:?}): the \
                     section its store is meant to fault in"
                ));
            }
            Ok(())
        },
        &|| full_disk(built, &scratch),
    ];
    let failed: Vec<String> = CHECKS
        .iter()
        .zip(checks)
        .filter_map(|(name, check)| check().err().map(|e| format!("{name}: {e}")))
        .collect();
    if !failed.is_empty() {
        return Err(failed.join("\n"));
    }
    Ok(format!(
        "{} imports none of {}; hello.c and relro.c dynamic, t.c a library, none with DT_TEXTREL, \
         env.c ET_DYN with no copy \
         relocation, forty headers compile, -run refused; hello.c, ab.c (an archive) and m.c \
         (-lm) static at fixed addresses, __ehdr_start the first segment's, {STATIC_START} \
         clashing with no library, an empty RELRO run left empty, .data.rel.ro inside the \
         RELRO run; every output that does not fit is an error ({})",
        built.tcc.display(),
        NOT_IMPORTED.join(", "),
        CHECKS.join(", ")
    ))
}

/// The check `tcc_reports_a_full_disk`: the Mac's build under a limit on the size of a file
/// (`ulimit -f`, with its signal ignored) gets a failed write, as on
/// a full disk. Each output (`-c`, both files `-ar` writes, a member `-ar x` takes out, `-E`,
/// `-MD`) must fail with a message that names the file, and leave no such file; with no limit
/// each must be written. What TCC did not make itself stays: a file standard output goes to,
/// and a link an output is written through.
fn full_disk(built: &Built, scratch: &Path) -> Result<(), String> {
    let dir = scratch.join("full");
    mkdir(&dir)?;
    let write = |name: &str, text: String| {
        fs::write(dir.join(name), text).map_err(|e| format!("cannot write {name}: {e}"))
    };
    write("big.c", "char big[20000] = { 1 };\n".into())?;
    write("lines.c", "int lines;\n".repeat(2000))?;
    // Many symbols: the archive is well over a block larger than the temporary file of its members.
    let functions = (0..40)
        .map(|i| format!("int a_function_with_quite_a_long_name_{i}(void) {{ return {i}; }}\n"));
    write("names.c", functions.collect())?;
    let mut includes = String::new();
    for i in 0..200 {
        let name = format!("a_header_with_quite_a_long_name_{i}.h");
        write(&name, String::new())?;
        includes += &format!("#include \"{name}\"\n");
    }
    write("deps.c", includes)?;

    // What `ulimit -f` counts in: 512 bytes in one `sh`, 1024 in another.
    Command::new("/bin/sh")
        .current_dir(&dir)
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 1; head -c 4096 /dev/zero > block",
        ])
        .output()
        .map_err(|e| format!("cannot run sh: {e}"))?;
    let block = fs::metadata(dir.join("block"))
        .map_err(|e| format!("block: {e}"))?
        .len();
    if !(1..4096).contains(&block) {
        return Err(format!("ulimit -f 1 let {block} bytes through"));
    }
    let small = 4096_u64.div_ceil(block);

    // Runs TCC in `dir`, a file of at most `blocks` blocks (0: no limit), standard output to
    // the file `to` if it is not empty; whether it succeeded, and what it said.
    let run = |blocks: u64, args: &[&str], to: &str| {
        let tcc = host(built);
        let mut sh = Command::new("/bin/sh");
        sh.current_dir(&dir)
            .arg("-c")
            .arg("trap '' XFSZ; [ $0 = 0 ] || ulimit -f $0 || exit 99; exec \"$@\"")
            .arg(blocks.to_string())
            .arg(tcc.get_program())
            .args(tcc.get_args())
            .args(args);
        if !to.is_empty() {
            let file = fs::File::create(dir.join(to)).map_err(|e| format!("{to}: {e}"))?;
            sh.stdout(file);
        }
        let done = sh.output().map_err(|e| format!("cannot run sh: {e}"))?;
        if done.status.code() == Some(99) {
            return Err("ulimit -f is refused".to_owned());
        }
        let said = String::from_utf8_lossy(&done.stderr).trim().to_owned();
        Ok((done.status.success(), said))
    };
    let made = |args: &[&str]| match run(0, args, "")? {
        (true, _) => Ok(()),
        (false, said) => Err(format!("tcc {} with room: {said:?}", args.join(" "))),
    };

    made(&["-c", "-o", "big-in.o", "big.c"])?;
    made(&["-c", "-o", "names.o", "names.c"])?;
    made(&["-ar", "rcs", "in.a", "names.o", "big-in.o"])?;
    // The members' temporary file fits, the archive does not.
    let members = fs::metadata(dir.join("names.o"))
        .map_err(|e| format!("names.o: {e}"))?
        .len()
        + 60;
    let fits = members.div_ceil(block);

    let mut wrong = Vec::new();
    // The arguments, the limit, the file that does not fit, and those that must not be left.
    let cases: [(&[&str], u64, &str, &[&str]); 6] = [
        (&["-c", "-o", "big.o", "big.c"], small, "big.o", &["big.o"]),
        (
            &["-ar", "rcs", "big.a", "names.o", "big-in.o"],
            small,
            "big.a.tmp",
            &["big.a", "big.a.tmp"],
        ),
        (
            &["-ar", "rcs", "names.a", "names.o"],
            fits,
            "names.a",
            &["names.a", "names.a.tmp"],
        ),
        (&["-ar", "x", "in.a"], small * 3, "big-in.o", &["big-in.o"]),
        (
            &["-E", "-o", "lines.i", "lines.c"],
            small,
            "lines.i",
            &["lines.i"],
        ),
        (
            &["-MD", "-c", "-o", "deps.o", "deps.c"],
            small,
            "deps.d",
            &["deps.d"],
        ),
    ];
    for (args, blocks, names, gone) in cases {
        let what = format!("tcc {}", args.join(" "));
        // With room first: what is written over is an earlier, whole output.
        made(args)?;
        for name in gone.iter().filter(|name| !name.ends_with(".tmp")) {
            if !dir.join(name).exists() {
                return Err(format!("{what} with room made no {name}"));
            }
        }
        let (ok, said) = run(blocks, args, "")?;
        if ok || !said.contains(names) {
            wrong.push(format!(
                "{what} without room for {names}: success {ok}, said {said:?}"
            ));
        }
        for name in gone.iter().filter(|name| dir.join(name).exists()) {
            wrong.push(format!("{what} without room left {name}"));
        }
    }

    // Not TCC's to remove.
    let (ok, said) = run(small, &["-E", "lines.c"], "stdout.i")?;
    if ok || !said.contains("standard output") || !dir.join("stdout.i").exists() {
        wrong.push(format!(
            "tcc -E to standard output without room: success {ok}, said {said:?}"
        ));
    }
    std::os::unix::fs::symlink("target.i", dir.join("link.i"))
        .map_err(|e| format!("link.i: {e}"))?;
    let (ok, said) = run(small, &["-E", "-o", "link.i", "lines.c"], "")?;
    if ok || !said.contains("link.i") || dir.join("link.i").symlink_metadata().is_err() {
        wrong.push(format!(
            "tcc -E through a link without room: success {ok}, said {said:?}"
        ));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// What `tcc_empty_relro_run_stays_empty` assembles (with clang) and links alone: an entry
/// point, and an `.init_array` with nothing in it (a RELRO section in TCC's layout: it
/// starts no segment of its own, being empty).
const EMPTY_RELRO_SOURCE: &str = "\t.section .init_array,\"aw\",@init_array\n\
                                  \t.text\n\
                                  \t.globl _start\n\
                                  _start:\n\
                                  \tjmp _start\n";

/// An error if `elf` has a RELRO run (`PT_GNU_RELRO`) with bytes that does not lie inside a
/// writable `PT_LOAD`: what would be made read-only there is part of another segment (code,
/// or read-only data), which patch 2 once stretched over an empty run (Task 9's review, m1).
/// An empty run marks nothing and passes.
fn relro_run_in_writable_segment(guest: Guest, elf: &[u8]) -> Result<(), String> {
    use sumi_elf::layout::{PF_W, PT_GNU_RELRO, PT_LOAD};
    let phdrs = sumi_elf::layout::headers_for(elf, guest.elf())?.phdrs;
    for run in phdrs
        .iter()
        .filter(|p| p.kind == PT_GNU_RELRO && p.memsz > 0)
    {
        let end = run.vaddr.saturating_add(run.memsz);
        let inside = phdrs.iter().any(|l| {
            l.kind == PT_LOAD
                && l.flags & PF_W != 0
                && l.vaddr <= run.vaddr
                && end <= l.vaddr.saturating_add(l.memsz)
        });
        if !inside {
            return Err(format!(
                "has a RELRO run at {:#x} with {:#x} bytes outside every writable segment: \
                 another segment's pages would be made read-only",
                run.vaddr, run.memsz
            ));
        }
    }
    Ok(())
}

/// The names of the `.data.rel.ro*` sections of `elf` that hold a byte, each inside the file's
/// RELRO run (`PT_GNU_RELRO`): constant data that needs relocating, which the start makes
/// read-only once relocated (patch 7). An error names the first one outside the run (it would
/// stay writable for the program's life), or says there is none: the check would pass for
/// nothing.
fn data_rel_ro_in_relro(guest: Guest, elf: &[u8]) -> Result<Vec<String>, String> {
    use sumi_elf::layout::PT_GNU_RELRO;
    let run = sumi_elf::layout::headers_for(elf, guest.elf())?
        .phdrs
        .iter()
        .find(|p| p.kind == PT_GNU_RELRO)
        .map(|p| (p.vaddr, p.vaddr.saturating_add(p.memsz)));
    let mut names = Vec::new();
    for (name, _, _, _, size, addr) in elf_sections(elf)?
        .into_iter()
        .filter(|s| s.0.starts_with(".data.rel.ro") && s.4 > 0)
    {
        let end = addr.saturating_add(size as u64);
        if !run.is_some_and(|(from, to)| from <= addr && end <= to) {
            let run = run.map_or("none".to_string(), |(from, to)| {
                format!("{from:#x}..{to:#x}")
            });
            return Err(format!(
                "has {name} at {addr:#x}..{end:#x} outside its RELRO run ({run}): it stays \
                 writable"
            ));
        }
        names.push(name);
    }
    if names.is_empty() {
        return Err("has no .data.rel.ro section with a byte: nothing was checked".into());
    }
    Ok(names)
}

/// `R_X86_64_COPY`.
const R_COPY: u32 = 5;
/// `R_X86_64_GLOB_DAT`.
const R_GLOB_DAT: u32 = 6;

/// An error if the dynamic file `elf` (`what`) has a relocation in a read-only segment
/// (`DT_TEXTREL`, or `DF_TEXTREL` in `DT_FLAGS`): its loader would have to write code or
/// read-only data (Task 9's review, m3).
fn no_text_relocation(guest: Guest, elf: &[u8], what: &str) -> Result<(), String> {
    let table = crate::pie::dynamic_table_for(guest, elf).map_err(|e| format!("{what} {e}"))?;
    if table.textrel {
        return Err(format!(
            "{what} has relocations in a read-only segment (DT_TEXTREL)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arguments of `cmd`, as strings.
    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn sysroot(dir: &Path) -> Sysroot {
        Sysroot {
            guest: crate::guest::Guest::X86,
            dir: dir.to_owned(),
            include: dir.join("include"),
            libc: dir.join("lib/libc.a"),
            libc_so: dir.join("lib/libc.so"),
            crt: dir.join("lib"),
        }
    }

    #[test]
    fn tcc_is_one_unit_with_our_config() {
        let root = Path::new("/r");
        let cmd = compile_command(
            root,
            &sysroot(&root.join("target/musl")),
            Path::new("/o/tcc.o"),
        );
        assert_eq!(cmd.get_program(), CLANG);
        let a = args(&cmd);
        assert!(
            a.contains(&"--target=x86_64-unknown-linux-musl".to_string()),
            "{a:?}"
        );
        for flag in crate::c::C_FLAGS {
            assert!(a.iter().any(|x| x == flag), "{flag} missing: {a:?}");
        }
        assert!(a.contains(&"-DONE_SOURCE=1".to_string()), "{a:?}");
        let i_dirs: Vec<&String> = a
            .windows(2)
            .filter(|w| w[0] == "-I")
            .map(|w| &w[1])
            .collect();
        assert_eq!(
            i_dirs,
            ["/r/third_party/tcc/sumi", "/r/third_party/tcc"],
            "Sumi's config.h first"
        );
        let sources: Vec<&String> = a
            .iter()
            .filter(|x| x.ends_with(".c") || x.ends_with(".S"))
            .collect();
        assert_eq!(sources, ["/r/third_party/tcc/tcc.c"], "one unit");
        let i = a.iter().position(|x| x == "-c").expect("-c");
        assert_eq!(a[i + 1], "/r/third_party/tcc/tcc.c");
        let systems: Vec<&String> = a
            .windows(2)
            .filter(|w| w[0] == "-isystem")
            .map(|w| &w[1])
            .collect();
        assert_eq!(
            systems,
            ["/r/target/musl/include", "/r/user-std/sumi-posix/include"]
        );
    }

    #[test]
    fn host_build_stages_a_root() {
        let root = Path::new("/r");
        let cmd = host_compile_command(root, Path::new("/r/target/tcc/host/tcc")).expect("a root");
        assert_eq!(cmd.get_program(), CLANG);
        let a = args(&cmd);
        assert!(
            !a.iter().any(|x| x.starts_with("--target")),
            "the host's own target: {a:?}"
        );
        assert!(a.contains(&"-O2".to_string()), "{a:?}");
        assert!(a.contains(&"-DONE_SOURCE=1".to_string()), "{a:?}");
        // One argument, its quotes its own: no shell reads it (pre-flight A13).
        assert!(
            a.contains(&"-DCONFIG_SYSROOT=\"/r/target/tcc/root\"".to_string()),
            "{a:?}"
        );
        let sysroot: Vec<&String> = a
            .iter()
            .filter(|x| x.starts_with("-DCONFIG_SYSROOT="))
            .collect();
        assert_eq!(sysroot.len(), 1);
        assert!(sysroot[0].ends_with("target/tcc/root\""));
        let i_dirs: Vec<&String> = a
            .windows(2)
            .filter(|w| w[0] == "-I")
            .map(|w| &w[1])
            .collect();
        assert_eq!(i_dirs, ["/r/third_party/tcc/sumi", "/r/third_party/tcc"]);
        let sources: Vec<&String> = a.iter().filter(|x| x.ends_with(".c")).collect();
        assert_eq!(sources, ["/r/third_party/tcc/tcc.c"]);
        let i = a.iter().position(|x| x == "-o").expect("-o");
        assert_eq!(a[i + 1], "/r/target/tcc/host/tcc");
        // A root that would end or escape the C string is refused.
        for bad in ["/a\"b", "/a\\b"] {
            let e = host_compile_command(Path::new(bad), Path::new("/o")).expect_err("refused");
            assert!(e.contains("C string"), "{e}");
        }
    }

    #[test]
    fn host_build_finds_its_folder_in_the_root() {
        let built = Built {
            tcc: "/r/target/tcc/tcc".into(),
            libtcc1: "/r/target/tcc/libtcc1.a".into(),
            include: "/r/third_party/tcc/include".into(),
            host: "/r/target/tcc/host/tcc".into(),
            host_root: "/r/target/tcc/root".into(),
            static_start: "/r/target/tcc/crt1-static.o".into(),
            empty: Vec::new(),
        };
        let cmd = host(&built);
        assert_eq!(cmd.get_program(), "/r/target/tcc/host/tcc");
        assert_eq!(args(&cmd), ["-B", "/r/target/tcc/root/sys/lib/tcc"]);
    }

    #[test]
    fn libtcc1_members() {
        assert_eq!(
            LIBTCC1,
            [
                "libtcc1.c",
                "stdatomic.c",
                "builtin.c",
                "va_list.c",
                "dsohandle.c",
                "alloca.S",
                "alloca-bt.S",
                "atomic.S",
            ]
        );
        for name in LIBTCC1 {
            for left_out in ["runmain", "tcov", "bt-", "bcheck"] {
                assert!(!name.contains(left_out), "{name}");
            }
            let path = crate::workspace_root().join(SOURCE).join("lib").join(name);
            assert!(path.is_file(), "{} is missing", path.display());
        }
    }

    #[test]
    fn config_h_is_as_pinned() {
        let text = fs::read_to_string(crate::workspace_root().join(SUMI).join("config.h"))
            .expect("config.h");
        // Everything outside the leading comment: the fourteen lines, nothing else.
        let body = &text[text.find("*/").expect("a leading comment") + 2..];
        let lines: Vec<&str> = body.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(
            lines,
            [
                "#define CONFIG_TCC_SUMI 1",
                "#define TCC_VERSION \"0.9.28rc\"",
                "#define TCC_TARGET_X86_64 1",
                "#define CONFIG_TCC_MUSL 1",
                "#define CONFIG_TCC_PIE 1",
                "#define CONFIG_TCC_BCHECK 0",
                "#define CONFIG_TCC_BACKTRACE 0",
                "#define CONFIG_TCC_SEMLOCK 0",
                "#define CONFIG_TCC_PREDEFS 0",
                "#define CONFIG_TCCDIR \"/sys/lib/tcc\"",
                "#define CONFIG_TCC_SYSINCLUDEPATHS \"{B}/include:{R}/sys/include\"",
                "#define CONFIG_TCC_LIBPATHS \"{B}:{R}/sys/lib\"",
                "#define CONFIG_TCC_CRTPREFIX \"{R}/sys/lib\"",
                "#define CONFIG_TCC_ELFINTERP \"/sys/lib/ld-musl-x86_64.so.1\"",
            ]
        );
        assert_eq!(
            "/sys/lib/ld-musl-x86_64.so.1",
            crate::pie::INTERP_PATH,
            "TCC's interpreter is the one Sumi has"
        );
        let version = fs::read_to_string(crate::workspace_root().join(SOURCE).join("VERSION"))
            .expect("VERSION");
        assert_eq!(version.trim(), "0.9.28rc", "TCC_VERSION is upstream's");
    }

    /// The numbers of the patches `SUMI.md` lists: the numbered entries of its "Patches"
    /// section.
    fn listed_patches(text: &str) -> Vec<u32> {
        let section = text.split("\n## Patches\n").nth(1).unwrap_or("");
        let section = section.split("\n## ").next().unwrap_or("");
        section
            .lines()
            .filter_map(|l| l.split_once(". ").and_then(|(n, _)| n.parse().ok()))
            .collect()
    }

    /// The patch number of each `CONFIG_TCC_SUMI` region of `text` (the line that opens it
    /// must say `Sumi patch <n>`), or the region's line if it does not say.
    fn marked_regions(text: &str) -> Vec<Result<u32, String>> {
        text.lines()
            .filter(|l| {
                let l = l.trim_start();
                (l.starts_with("#if") || l.starts_with("# if")) && l.contains("CONFIG_TCC_SUMI")
            })
            .map(|l| {
                l.split_once("Sumi patch ")
                    .and_then(|(_, rest)| {
                        rest.split(|c: char| !c.is_ascii_digit())
                            .next()
                            .and_then(|n| n.parse().ok())
                    })
                    .ok_or_else(|| l.to_owned())
            })
            .collect()
    }

    #[test]
    fn every_patch_is_marked_and_listed() {
        let root = crate::workspace_root().join(SOURCE);
        let mut regions = Vec::new();
        // Patch 4 (Task 11) lands in libtcc.c: counted from the start (pre-flight A11).
        for file in ["tcc.h", "libtcc.c", "tccelf.c", "tcc.c", "tcctools.c"] {
            let text = fs::read_to_string(root.join(file)).expect(file);
            for region in marked_regions(&text) {
                regions.push(
                    region
                        .map_err(|l| format!("{file}: {l:?} names no patch"))
                        .unwrap(),
                );
            }
        }
        regions.sort_unstable();
        // Patch 8 has a region at each place that closes an output; every other has one.
        assert!(
            regions
                .windows(2)
                .all(|pair| pair[0] != pair[1] || pair[0] == 8),
            "one region each: {regions:?}"
        );
        regions.dedup();
        let listed = listed_patches(&fs::read_to_string(root.join("SUMI.md")).expect("SUMI.md"));
        assert_eq!(
            regions, listed,
            "the CONFIG_TCC_SUMI regions of TCC's changed files, by patch number, against the \
             numbered patches of SUMI.md"
        );
        assert_eq!(
            listed,
            (1..=listed.len() as u32).collect::<Vec<_>>(),
            "numbered from 1"
        );
        // Patches 1 to 3 (7.8 Task 9), 4 to 6 (7.8 Task 11: `-static`), 7 (7.6 Task 10:
        // `.data.rel.ro` in the RELRO run) and 8 (an output that does not fit is an error).
        assert_eq!(listed.len(), 8, "eight patches");
    }

    #[test]
    fn patch_lists_are_read() {
        let md = "# x\n\n## Patches\n\n1. **One.** a\n   b\n2. **Two.** c\n\n## Check\n\n3. no\n";
        assert_eq!(listed_patches(md), [1, 2]);
        let c = "#ifndef CONFIG_TCC_SUMI /* Sumi patch 1: no -run */\n#endif\n\
                 #ifdef CONFIG_TCC_SUMI\n#if defined X\n";
        assert_eq!(
            marked_regions(c),
            [Ok(1), Err("#ifdef CONFIG_TCC_SUMI".to_string())]
        );
    }

    /// A relocatable object with the sections `names` (each empty, of type `PROGBITS`), a
    /// symbol table and its strings, and the symbols `symbols` (`(name, global, defined)`:
    /// defined ones in the first section), as `e_type` `kind`.
    fn object(kind: u16, names: &[&str], symbols: &[(&str, bool, bool)]) -> Vec<u8> {
        let mut strings = vec![0u8];
        let mut table = vec![0u8; 24];
        for &(name, global, defined) in symbols {
            let mut sym = [0u8; 24];
            sym[..4].copy_from_slice(&(strings.len() as u32).to_le_bytes());
            sym[4] = if global { 0x10 } else { 0 };
            sym[6..8].copy_from_slice(&u16::from(defined).to_le_bytes());
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
            table.extend_from_slice(&sym);
        }
        // The section names: the given ones, then the three tables'.
        let mut all: Vec<&str> = names.to_vec();
        all.extend([".symtab", ".strtab", ".shstrtab"]);
        let mut shstr = vec![0u8];
        let mut name_at = Vec::new();
        for name in &all {
            name_at.push(shstr.len() as u32);
            shstr.extend_from_slice(name.as_bytes());
            shstr.push(0);
        }
        let mut file = vec![0u8; 64];
        let place = |file: &mut Vec<u8>, bytes: &[u8]| {
            file.resize(file.len().next_multiple_of(8), 0);
            let at = file.len() as u64;
            file.extend_from_slice(bytes);
            at
        };
        let table_at = place(&mut file, &table);
        let strings_at = place(&mut file, &strings);
        let shstr_at = place(&mut file, &shstr);
        file.resize(file.len().next_multiple_of(8), 0);
        let shoff = file.len() as u64;
        // The null section, then each named one.
        let count = all.len() + 1;
        let symtab_index = names.len() + 1;
        file.extend_from_slice(&[0u8; 64]);
        for (i, name) in all.iter().enumerate() {
            let mut sh = [0u8; 64];
            sh[..4].copy_from_slice(&name_at[i].to_le_bytes());
            let (kind, link, offset, size) = match *name {
                ".symtab" => (2u32, symtab_index as u32 + 1, table_at, table.len() as u64),
                ".strtab" => (3, 0, strings_at, strings.len() as u64),
                ".shstrtab" => (3, 0, shstr_at, shstr.len() as u64),
                _ => (1, 0, 0, 0),
            };
            sh[4..8].copy_from_slice(&kind.to_le_bytes());
            sh[24..32].copy_from_slice(&offset.to_le_bytes());
            sh[32..40].copy_from_slice(&size.to_le_bytes());
            sh[40..44].copy_from_slice(&link.to_le_bytes());
            file.extend_from_slice(&sh);
        }
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[16..18].copy_from_slice(&kind.to_le_bytes());
        file[18..20].copy_from_slice(&62u16.to_le_bytes());
        file[40..48].copy_from_slice(&shoff.to_le_bytes());
        file[58..60].copy_from_slice(&64u16.to_le_bytes());
        file[60..62].copy_from_slice(&(count as u16).to_le_bytes());
        file[62..64].copy_from_slice(&(count as u16 - 1).to_le_bytes());
        file
    }

    /// Phase 7.8 Task 11: Sumi's static start file is one object, its sections merged.
    #[test]
    fn static_start_is_one_object() {
        let start = [
            ("_start", true, true),
            ("__sumi_syscall", true, true),
            ("sumi_interrupt_fd", true, true),
            ("sumi_window_v1", true, true),
        ];
        let good = [".text", ".rodata", ".data.rel.ro", ".data", ".bss"];
        assert_eq!(static_start_shape(&object(ET_REL, &good, &start)), Ok(()));
        // A section of one function left unmerged.
        let e = static_start_shape(&object(ET_REL, &[".text", ".text.f"], &start)).unwrap_err();
        assert_eq!(e, "has the section .text.f: the sections are not merged");
        // Two code sections of one name, or none.
        let e = static_start_shape(&object(ET_REL, &[".text", ".text"], &start)).unwrap_err();
        assert_eq!(e, "has 2 sections named .text, not one");
        let e = static_start_shape(&object(ET_REL, &[".data"], &start)).unwrap_err();
        assert_eq!(e, "has 0 sections named .text, not one");
        // Debug information kept.
        let e = static_start_shape(&object(ET_REL, &[".text", ".debug_info"], &start)).unwrap_err();
        assert_eq!(e, "has the debug section .debug_info");
        // No `_start`: missing, only referred to, or local.
        for symbols in [
            &[
                ("__sumi_syscall", true, true),
                ("sumi_interrupt_fd", true, true),
            ][..],
            &[("_start", true, false), ("sumi_interrupt_fd", true, true)],
            &[("_start", false, true), ("sumi_interrupt_fd", true, true)],
        ] {
            let e = static_start_shape(&object(ET_REL, &good, symbols)).unwrap_err();
            assert_eq!(e, "does not define _start", "{symbols:?}");
        }
        // Task 11's review, m1: `<sumi/interrupt.h>`'s one function is kept for a static
        // program to call, as a dynamic one can.
        let e = static_start_shape(&object(ET_REL, &good, &start[..2])).unwrap_err();
        assert_eq!(e, "does not define sumi_interrupt_fd");
        let e = static_start_shape(&object(ET_REL, &good, &start[..3])).unwrap_err();
        assert_eq!(e, "does not define sumi_window_v1");
        // Not a relocatable object.
        let e = static_start_shape(&object(3, &good, &start)).unwrap_err();
        assert_eq!(e, "is not a relocatable object (ET_REL)");
        let e = static_start_shape(b"\x7fELF").unwrap_err();
        assert_eq!(e, "is not a relocatable object (ET_REL)");
        // Cut short anywhere: an error, never a panic.
        let file = object(ET_REL, &good, &start);
        for len in 0..file.len() {
            assert!(static_start_shape(&file[..len]).is_err(), "{len}");
        }
    }

    /// Phase 7.8 Task 11: the start file's prelink, as the spec's starting point gives it.
    #[test]
    fn static_start_is_prelinked_so() {
        let cmd = static_start_command(
            Path::new("/t/rust-lld"),
            Path::new("/r/third_party/musl/sumi/crt1-static.ld"),
            Path::new("/r/target/user-c/libsumi_posix.a"),
            Path::new("/r/target/tcc/crt1-static.o"),
        );
        assert_eq!(cmd.get_program(), "/t/rust-lld");
        assert_eq!(
            args(&cmd),
            [
                "-flavor",
                "gnu",
                "-r",
                "--gc-sections",
                "-e",
                "_start",
                "-u",
                "__sumi_syscall",
                "-u",
                "sumi_interrupt_fd",
                "-u",
                "sumi_window_v1",
                "--strip-debug",
                "--discard-all",
                "-T",
                "/r/third_party/musl/sumi/crt1-static.ld",
                "-o",
                "/r/target/tcc/crt1-static.o",
                "/r/target/user-c/libsumi_posix.a",
            ]
        );
        assert_eq!(STATIC_START_SCRIPT, "third_party/musl/sumi/crt1-static.ld");
        assert!(crate::workspace_root().join(STATIC_START_SCRIPT).is_file());
    }

    /// Phase 7.8 Task 11: musl's eight empty archives, each its magic and nothing else, made
    /// by the same `llvm-ar` as `libtcc1.a`.
    #[test]
    fn the_empty_archives_are_archives() {
        assert_eq!(EMPTY_ARCHIVE, b"!<arch>\n");
        let dir = crate::workspace_root().join("target/xtask-tests/tcc/empty");
        let _ = fs::remove_dir_all(&dir);
        let ar = LlvmTools::find().expect("llvm-ar").ar;
        let made = empty_archives(&ar, &dir).expect("made");
        assert_eq!(made.len(), 8);
        for (path, name) in made.iter().zip(EMPTY_ARCHIVES) {
            assert_eq!(path, &dir.join(name));
            assert_eq!(fs::read(path).unwrap(), EMPTY_ARCHIVE, "{name}");
        }
        // Made anew: a file that was there is replaced, not added to.
        fs::write(&made[0], b"not an archive").unwrap();
        empty_archives(&ar, &dir).expect("made again");
        assert_eq!(fs::read(&made[0]).unwrap(), EMPTY_ARCHIVE);
    }

    /// The headers `phdrs` (`(type, flags, vaddr, memsz)`) alone, as `sumi_elf::layout::headers`
    /// reads them.
    fn with_headers(phdrs: &[(u32, u32, u64, u64)]) -> Vec<u8> {
        let mut file = vec![0u8; 64];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[16..18].copy_from_slice(&2u16.to_le_bytes());
        file[18..20].copy_from_slice(&62u16.to_le_bytes());
        file[32..40].copy_from_slice(&64u64.to_le_bytes());
        file[54..56].copy_from_slice(&56u16.to_le_bytes());
        file[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for &(kind, flags, vaddr, memsz) in phdrs {
            let mut ph = [0u8; 56];
            ph[..4].copy_from_slice(&kind.to_le_bytes());
            ph[4..8].copy_from_slice(&flags.to_le_bytes());
            ph[16..24].copy_from_slice(&vaddr.to_le_bytes());
            ph[40..48].copy_from_slice(&memsz.to_le_bytes());
            file.extend_from_slice(&ph);
        }
        file
    }

    /// Task 9's review, m1: an empty RELRO run passes; one stretched over a read-only segment
    /// (what patch 2 did before it padded only a run with bytes) fails.
    #[test]
    fn an_empty_relro_run_marks_nothing() {
        use sumi_elf::layout::{PT_GNU_RELRO, PT_LOAD};
        let (r, w, x) = (4, 2, 1);
        let code = (PT_LOAD, r | x, 0x40_0000, 0x328);
        let data = (PT_LOAD, r, 0x40_1328, 0x18);
        // Upstream: an empty header where the run would have begun.
        let empty = with_headers(&[code, data, (PT_GNU_RELRO, r | w, 0x40_1340, 0)]);
        assert_eq!(relro_run_in_writable_segment(Guest::X86, &empty), Ok(()));
        // Padded to the page's end: it covers the read-only segment's tail.
        let stretched = with_headers(&[
            code,
            (PT_LOAD, r, 0x40_1328, 0xcd8),
            (PT_GNU_RELRO, r | w, 0x40_1340, 0xcc0),
        ]);
        let e = relro_run_in_writable_segment(Guest::X86, &stretched).unwrap_err();
        assert!(e.contains("outside every writable segment"), "{e}");
        // A run in its writable segment, as every program has one.
        let good = with_headers(&[
            code,
            (PT_LOAD, r | w, 0x40_2d18, 0x12e8),
            (PT_GNU_RELRO, r | w, 0x40_2d18, 0x12e8),
        ]);
        assert_eq!(relro_run_in_writable_segment(Guest::X86, &good), Ok(()));
    }

    #[test]
    fn run_imports_are_found() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(imports_for_run(&names(&["printf", "malloc"])), None);
        assert_eq!(
            imports_for_run(&names(&["printf", "mprotect"])),
            Some("mprotect")
        );
        assert_eq!(imports_for_run(&names(&["dlopen"])), Some("dlopen"));
        // Task 9's review, m5: a listing with nothing to look at is no pass.
        let usual = names(&["open", "printf", "realloc"]);
        assert_eq!(run_imports_verdict(&usual), Ok(()));
        let e = run_imports_verdict(&[]).unwrap_err();
        assert!(e.starts_with("imports no open:"), "{e}");
        let e = run_imports_verdict(&names(&["open", "printf"])).unwrap_err();
        assert!(e.starts_with("imports no realloc:"), "{e}");
        let e = run_imports_verdict(&names(&["open", "realloc", "dlsym"])).unwrap_err();
        assert_eq!(e, "imports dlsym: TCC is built with -run (TCC_IS_NATIVE)");
    }

    /// Task 9's review, m5: `tcc_program_has_no_copy_relocation` passes only a table that
    /// shows what `env.c` reads from `libc.so`, bound through the GOT, and no copy.
    #[test]
    fn copy_relocations_are_found() {
        let table = |v: &[(u32, &str)]| {
            v.iter()
                .map(|&(k, n)| (k, n.to_string()))
                .collect::<Vec<_>>()
        };
        let good = table(&[(6, "environ"), (6, "stdout"), (7, "fprintf")]);
        assert_eq!(copy_relocation_verdict(&good), Ok(()));
        let e = copy_relocation_verdict(&table(&[(5, "environ"), (6, "stdout")])).unwrap_err();
        assert_eq!(e, "has a copy relocation (R_X86_64_COPY) against environ");
        let arm = table(&[(1025, "environ"), (1025, "stdout")]);
        assert_eq!(copy_verdict(Guest::Arm, &arm), Ok(()));
        assert!(copy_verdict(Guest::Arm, &good).is_err());
        assert!(
            copy_verdict(Guest::Arm, &table(&[(1024, "stdout")]))
                .unwrap_err()
                .contains("R_AARCH64_COPY")
        );
        // Nothing read, or a name reached another way: no evidence, no pass.
        let e = copy_relocation_verdict(&[]).unwrap_err();
        assert!(
            e.starts_with("binds environ by no R_X86_64_GLOB_DAT"),
            "{e}"
        );
        let e = copy_relocation_verdict(&table(&[(6, "environ"), (1, "stdout")])).unwrap_err();
        assert!(e.starts_with("binds stdout by no R_X86_64_GLOB_DAT"), "{e}");
    }
}
