//! musl for Sumi (consoles spec §18.2, plan 7.5 Task 1): xtask builds the vendored release
//! (`third_party/musl`; its `SUMI.md` names the release and Sumi's changes) into a sysroot,
//! `target/musl/include/` and `target/musl/lib/libc.a`, as musl's own `Makefile` would for
//! x86_64, but with no `make` or `configure`: xtask drives the Mac's clang and the stable
//! toolchain's `llvm-ar` directly (spec §18.6).
//!
//! - **Generated headers**, as the `Makefile` makes them: `obj/include/bits/alltypes.h` from
//!   `arch/x86_64/bits/alltypes.h.in` and `include/alltypes.h.in` with the rules of
//!   `tools/mkalltypes.sed` ([`alltypes`]); `obj/include/bits/syscall.h`, every `__NR_` name
//!   also as `SYS_` ([`syscall_h`]); `obj/src/internal/version.h` from `VERSION`.
//! - **Sources** ([`sources`]): `src/*/*.c` and `src/malloc/mallocng/*.c`; a directory's
//!   `x86_64/*.[csS]` replaces the same-named `.c`; `sumi/<dir>/<name>.c` replaces both
//!   (`src/<dir>/<name>`). `crt/` and `ldso/` are not in `libc.a`.
//! - **Compiled** in parallel with [`CFLAGS`], archived with `llvm-ar` (GNU format) into
//!   `lib/libc.a`, each object named by its whole path ([`object_name`]: musl has two `free`
//!   and two `clone`); the headers are installed into `include/` (`include/`, then
//!   `arch/generic/bits/` with `arch/x86_64/bits/` over it, then the generated two).
//! - **Rebuilt only when the inputs change**: a stamp file holds the hash of the source tree,
//!   the flags, clang's version and this file.
//! - **Checked** ([`check`], also in `cargo xtask test`): `no_raw_syscalls` (no object issues
//!   `syscall`, `sysenter` or `int $0x80` itself: invariant T5), `__sumi_syscall` is called,
//!   and `malloc` and `__libc_start_main` are defined.
//!
//! **`libc.so` and the start files** (phase 7.7 Task 6). The same build also makes what a
//! dynamic C program needs:
//!
//! - **`obj-pic/`**: every source of `libc.a` again, as position-independent code (`-fPIC`
//!   where `libc.a` has `-fPIE`: [`cflags`]), and musl's run-time linker, `ldso/dynlink.c`
//!   ([`pic_sources`]). musl's own first linker stage (`ldso/dlstart.c`) is not built: it
//!   expects Linux's stack, and `sumi-posix`'s `_dlstart` stands in its place.
//! - **`lib/libc.so`** ([`libc_so_link_command`]): those objects ([`libc_so_objects`]) and
//!   `sumi-posix` built for it (`c::Link::Dynamic`: the feature `dso`, position-independent,
//!   in `target/user-c-dso`), linked as a shared object whose entry is `_dlstart`. Nothing
//!   in it is bound outside it but the symbols of musl's `dynamic.list` (`environ`, `malloc`
//!   and the like, which a program may define itself): the linker treats the list as
//!   `-Bsymbolic` for everything else. It is linked anew on every build (the Rust library
//!   is cargo's to keep fresh, and the link takes a twentieth of a second). The Rust
//!   library's own copies of names musl defines (`compiler_builtins`' weak, hidden math
//!   functions: `sqrt`, `sin` and 82 more) are made local in a copy of it first
//!   ([`shadowed`], [`SHADOWED`]): a hidden definition anywhere in the link hides the name,
//!   and so took musl's own exported `sqrt` out of the dynamic symbols (phase 7.8 Task 11).
//! - **`lib/{Scrt1.o,crt1.o,crti.o,crtn.o}`** ([`START_FILES`]): musl's own `crt/`, as its
//!   `Makefile` builds them. A dynamic program is linked between them.
//! - **Checked** ([`check`], after the link, for every image that holds the library):
//!   `no_raw_syscalls` also over `obj-pic/`, the objects as they are before the link
//!   (`sumi-posix` inside `libc.so` does hold `syscall` instructions: it is the one place
//!   that may), and over the four start files; `libc_so_binds_inside` ([`libc_so_binds_inside`]: every relocation of
//!   `libc.so` that is not relative names a symbol of `dynamic.list`, no `DT_NEEDED`, no
//!   `DT_TEXTREL`); the file's layout ([`crate::pie::check_layout_linker`]), its entry
//!   point, and the symbols musl's second linker stage looks up by name.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::doctor::{CLANG, LlvmTools};
use crate::guest::Guest;

use crate::std_toolchain;

/// The vendored release, relative to the repository root.
pub const SOURCE: &str = "third_party/musl";
/// The sysroot and its build folder, relative to the repository root.
pub const OUT: &str = "target/musl";
/// musl's name for the architecture.
pub const ARM_OUT: &str = "target/sumi/aarch64/musl";
/// The stamp a finished build leaves: the hash of what it was built from.
const STAMP: &str = ".stamp";

/// clang's flags for every musl source, besides the include folders: the plan's (target,
/// C99, freestanding, no stack protector, `-O2`, `-fPIE`, SSE2; phase 7.5b adds
/// `-fstack-clash-protection`, as the C programs have it), then what musl's `Makefile`
/// and `configure` add for clang (ruling 75-L7): `_XOPEN_SOURCE`, the floating-point and
/// aliasing rules, no unwind tables, a section per function, `-w` (clang starts from a clean
/// slate, as `configure` does) and the constraint violations that stay errors.
pub const CFLAGS: &[&str] = &[
    "-std=c99",
    "-nostdinc",
    "-ffreestanding",
    "-fno-stack-protector",
    "-O2",
    "-fPIE",
    "-fstack-clash-protection",
    "-msse2",
    "-D_XOPEN_SOURCE=700",
    "-fexcess-precision=standard",
    "-frounding-math",
    "-fno-strict-aliasing",
    "-Wa,--noexecstack",
    "-fomit-frame-pointer",
    "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables",
    "-ffunction-sections",
    "-fdata-sections",
    "-w",
    "-Werror=implicit-function-declaration",
    "-Werror=implicit-int",
    "-Werror=pointer-sign",
    "-Werror=pointer-arith",
    "-Werror=int-conversion",
    "-Werror=incompatible-pointer-types",
    "-Qunused-arguments",
];

/// [`CFLAGS`], or with `pic` the same for the objects of `libc.so` and for `Scrt1.o`:
/// `-fPIC` in place of `-fPIE` (musl's `Makefile`: `$(LOBJS) $(LDSO_OBJS): CFLAGS_ALL +=
/// -fPIC`), so that a symbol a program may define itself is reached through the table of
/// addresses.
#[cfg(test)]
pub fn cflags(pic: bool) -> Vec<&'static str> {
    cflags_for(Guest::X86, pic)
}

pub fn cflags_for(guest: Guest, pic: bool) -> Vec<&'static str> {
    CFLAGS
        .iter()
        .filter(|&&f| guest == Guest::X86 || f != "-msse2")
        .map(|&flag| {
            if pic && flag == "-fPIE" {
                "-fPIC"
            } else {
                flag
            }
        })
        .collect()
}

/// The folder of the position-independent objects, in the sysroot's folder.
pub const OBJ_PIC: &str = "obj-pic";
/// musl's run-time linker, built into `libc.so` beside the sources of `libc.a`. Its first
/// stage, `ldso/dlstart.c`, is left out: `sumi-posix`'s `_dlstart` is `libc.so`'s entry.
const LDSO: &str = "ldso/dynlink.c";
/// The sources compiled for `libc.so` and checked, but not linked into it: `cpowl` calls
/// `__mulxc3` (the product of two `long double` complex numbers), which the compiler's
/// run-time library has and nothing Sumi builds does (Rust's `compiler_builtins` gives
/// `__muldc3` and `__mulsc3` only). In `libc.a` the member is never pulled in; in
/// `libc.so`, where every relocation is bound at start, the missing symbol would stop every
/// dynamic program (musl's linker exits with 127). A program that calls `cpowl` does not
/// link, dynamic or static.
pub const NOT_IN_LIBC_SO: [&str; 1] = ["src/complex/cpowl.c"];
/// musl's list of the symbols of `libc.so` that may be bound outside it, relative to the
/// repository root.
pub const DYNAMIC_LIST: &str = "third_party/musl/dynamic.list";
/// The start files, in `lib/`: each one's name, its source in musl's tree, and whether it is
/// compiled as position-independent code (musl's `Makefile`: the architecture's `crti.s` and
/// `crtn.s` over `crt/crti.c`; `-DCRT` for all; `-fPIC` for `Scrt1.o`).
pub const START_FILES: [(&str, &str, bool); 4] = [
    ("Scrt1.o", "crt/Scrt1.c", true),
    ("crt1.o", "crt/crt1.c", false),
    ("crti.o", "crt/x86_64/crti.s", false),
    ("crtn.o", "crt/x86_64/crtn.s", false),
];

/// What `no_raw_syscalls` calls the start files ([`START_FILES`]) in its messages: musl's
/// folder of them.
const START: &str = "crt";

/// A built sysroot.
pub struct Sysroot {
    pub guest: Guest,
    /// Its folder (`target/musl`).
    pub dir: PathBuf,
    /// The headers C programs compile against.
    pub include: PathBuf,
    /// `libc.a`.
    pub libc: PathBuf,
    /// `libc.so`: musl and `sumi-posix` as one shared object, and the run-time linker.
    pub libc_so: PathBuf,
    /// The folder of the start files ([`START_FILES`]).
    pub crt: PathBuf,
}

/// Runs `cmd`; its standard output if it succeeds.
fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {cmd:?}: {e} (see `cargo xtask doctor`)"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn mkdir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// The files in `dir` (not below it), sorted; none if `dir` does not exist.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The folders in `dir`, sorted.
fn dirs_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.contains(&e))
}

/// The sources of `libc.a` in the musl tree at `tree`, relative to it and sorted, chosen as
/// musl's `Makefile` chooses them for x86_64, with Sumi's `sumi/` files over both.
#[cfg(test)]
pub fn sources(tree: &Path) -> Result<Vec<PathBuf>, String> {
    sources_for(Guest::X86, tree)
}

pub fn sources_for(guest: Guest, tree: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = dirs_in(&tree.join("src"))?;
    dirs.push(tree.join("src/malloc/mallocng"));
    // Keyed by (folder below the tree, name without extension): later entries replace.
    let mut chosen: BTreeMap<(PathBuf, String), PathBuf> = BTreeMap::new();
    let stem = |p: &Path| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("{}: a name that is not UTF-8", p.display()))
    };
    let rel = |p: &Path| {
        p.strip_prefix(tree)
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    for dir in &dirs {
        for file in files_in(dir)?
            .into_iter()
            .filter(|f| has_extension(f, &["c"]))
        {
            chosen.insert((rel(dir), stem(&file)?), rel(&file));
        }
    }
    for dir in &dirs {
        for file in files_in(&dir.join(guest.name()))?
            .into_iter()
            .filter(|f| has_extension(f, &["c", "s", "S"]))
        {
            chosen.insert((rel(dir), stem(&file)?), rel(&file));
        }
    }
    // `sumi/<dir>/<name>.c` stands for `src/<dir>/<name>`, at any depth.
    let sumi = tree.join("sumi");
    let mut stack = vec![sumi.clone()];
    while let Some(dir) = stack.pop() {
        if !dir.is_dir() {
            continue;
        }
        stack.extend(dirs_in(&dir)?);
        for file in files_in(&dir)?
            .into_iter()
            .filter(|f| has_extension(f, &["c"]))
        {
            // The upstream arm64 routine writes TPIDR_EL0 without a Linux syscall.
            if guest == Guest::Arm && file == sumi.join("thread/__set_thread_area.c") {
                continue;
            }
            let below = dir.strip_prefix(&sumi).unwrap_or(Path::new(""));
            chosen.insert((Path::new("src").join(below), stem(&file)?), rel(&file));
        }
    }
    let mut out: Vec<PathBuf> = chosen.into_values().collect();
    out.sort();
    Ok(out)
}

/// The sources of `libc.so`'s objects in the musl tree at `tree`, relative to it and sorted:
/// those of `libc.a` ([`sources`]) and musl's run-time linker (`ldso/dynlink.c`).
#[cfg(test)]
pub fn pic_sources(tree: &Path) -> Result<Vec<PathBuf>, String> {
    pic_sources_for(Guest::X86, tree)
}

pub fn pic_sources_for(guest: Guest, tree: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = sources_for(guest, tree)?;
    out.push(PathBuf::from(LDSO));
    out.sort();
    Ok(out)
}

/// The objects `libc.so` is linked from, by name ([`object_name`]), of the sources
/// `pic_sources` ([`pic_sources`]): all but [`NOT_IN_LIBC_SO`].
pub fn libc_so_objects(pic_sources: &[PathBuf]) -> Vec<String> {
    pic_sources
        .iter()
        .filter(|s| {
            !NOT_IN_LIBC_SO
                .iter()
                .any(|left| Path::new(left) == s.as_path())
        })
        .map(|s| object_name(s))
        .collect()
}

/// The link of `libc.so` with `rust_lld` (`ld.lld`), run in the folder of `objects`
/// ([`libc_so_objects`]): a shared object named `libc.so` whose entry is `sumi-posix`'s
/// `_dlstart`, from the objects and `rust_lib` (`sumi-posix` built for it, whose symbols
/// stay inside: `--exclude-libs=ALL`). `--dynamic-list` names the only symbols a program
/// may bind elsewhere (`list`: musl's `dynamic.list`) and binds every other reference
/// inside the file, so the start code and musl's second linker stage run before anything
/// is looked up. No text relocations, the RELRO run marked, every symbol bound at start,
/// the relative relocations packed, unused sections dropped, and no symbol left undefined
/// (as musl's `configure` asks: a missing one would otherwise stop every program at start).
/// `--strip-all` leaves out the static symbol table and its strings (about 250 KiB that
/// nothing reads at run time; ruling 77-T6-headers, for the image's size): the dynamic
/// symbols, which musl's linker and every program bind by, are not touched by it.
pub fn libc_so_link_command(
    rust_lld: &Path,
    list: &Path,
    objects: &[String],
    rust_lib: &Path,
    out: &Path,
) -> Command {
    let mut cmd = Command::new(rust_lld);
    cmd.args(["-flavor", "gnu", "-shared", "-e", "_dlstart"])
        .arg(format!("--dynamic-list={}", list.display()))
        .arg(format!(
            "--defsym={}={}",
            INTERRUPT_EXPORT.0, INTERRUPT_EXPORT.1
        ))
        .arg("--defsym=sumi_window_v1=__sumi_window_v1")
        .args([
            "--exclude-libs=ALL",
            "-z",
            "text",
            "-z",
            "relro",
            "-z",
            "now",
        ])
        .args([
            "-z",
            "pack-relative-relocs",
            "--gc-sections",
            "--no-undefined",
            "--strip-all",
        ])
        .args(["-soname=libc.so", "-o"])
        .arg(out)
        .args(objects)
        .arg(rust_lib);
    cmd
}

/// The clang command that compiles the start file `source` (of the musl tree at `tree`, with
/// the generated headers under `generated`) into `out`: [`cflags`] and `-DCRT`.
#[cfg(test)]
pub fn start_file_command(
    tree: &Path,
    generated: &Path,
    source: &str,
    pic: bool,
    out: &Path,
) -> Command {
    start_file_command_for(Guest::X86, tree, generated, source, pic, out)
}

pub fn start_file_command_for(
    guest: Guest,
    tree: &Path,
    generated: &Path,
    source: &str,
    pic: bool,
    out: &Path,
) -> Command {
    let mut cmd = Command::new(CLANG);
    cmd.arg(format!("--target={}", guest.c_target()))
        .args(cflags_for(guest, pic))
        .arg("-DCRT");
    for dir in include_dirs(guest, tree, generated) {
        cmd.arg("-I").arg(dir);
    }
    cmd.arg("-c").arg(tree.join(source)).arg("-o").arg(out);
    cmd
}

/// The names in musl's `dynamic.list` (`text`: `{ name; name; };`).
pub fn dynamic_list(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c == ';' || c == '{' || c == '}' || c.is_whitespace())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `libc_so_binds_inside` (phase 7.7 Task 6, invariant T5): checks that `elf`, `libc.so`,
/// leaves nothing to be found at run time but the symbols of `list` (musl's
/// `dynamic.list`). Every relocation that is not relative must be against one of them;
/// the file needs no other library (`DT_NEEDED`) and has no relocations in read-only
/// segments (`DT_TEXTREL`). So `sumi-posix`'s `_dlstart` can run on the relative
/// relocations alone, and musl's second linker stage finds every other symbol in
/// `libc.so` itself. And it must have found both kinds, at least one relocation against a
/// symbol and one relative one (plain or packed): a file in which none was found is one
/// whose tables were not read. A summary if so: the relocations by type.
#[cfg(test)]
pub fn libc_so_binds_inside(elf: &[u8], list: &BTreeSet<String>) -> Result<String, String> {
    libc_so_binds_inside_for(Guest::X86, elf, list)
}

pub fn libc_so_binds_inside_for(
    guest: Guest,
    elf: &[u8],
    list: &BTreeSet<String>,
) -> Result<String, String> {
    let table = crate::pie::dynamic_table_for(guest, elf).map_err(|e| format!("libc.so {e}"))?;
    if !table.needed.is_empty() {
        return Err(format!(
            "libc_so_binds_inside: libc.so needs other libraries (DT_NEEDED): {}",
            table.needed.join(", ")
        ));
    }
    if table.textrel {
        return Err(
            "libc_so_binds_inside: libc.so has relocations in read-only segments (DT_TEXTREL)"
                .into(),
        );
    }
    let outside: Vec<String> = table
        .symbolic
        .iter()
        .filter(|(_, symbol)| !list.contains(symbol))
        .map(|(kind, symbol)| {
            let kind = crate::pie::relocation_name(*kind);
            if symbol.is_empty() {
                format!("{kind} against no symbol")
            } else {
                format!("{kind} against {symbol}")
            }
        })
        .collect();
    if !outside.is_empty() {
        return Err(format!(
            "libc_so_binds_inside: {} relocations of libc.so are neither relative nor against a \
             symbol of musl's dynamic.list:\n{}",
            outside.len(),
            outside
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    // The lower bound (the 7.7 fix wave; Task 6's review, m4): a reader that found no
    // relocation table would have found nothing wrong either. `libc.so` has both kinds.
    if table.symbolic.is_empty() {
        return Err(
            "libc_so_binds_inside: no relocation against a symbol was found in libc.so, which \
             has some (environ, at least): its relocation tables were not read, so nothing \
             was checked"
                .into(),
        );
    }
    if table.relative == 0 && table.relr_words == 0 {
        return Err(
            "libc_so_binds_inside: no relative relocation, plain or packed, was found in \
             libc.so, which has thousands: its relocation tables were not read, so nothing \
             was checked"
                .into(),
        );
    }
    let mut by_kind: BTreeMap<u32, usize> = BTreeMap::new();
    for (kind, _) in &table.symbolic {
        *by_kind.entry(*kind).or_default() += 1;
    }
    let kinds: Vec<String> = by_kind
        .iter()
        .map(|(kind, n)| format!("{n} {}", crate::pie::relocation_name(*kind)))
        .collect();
    Ok(format!(
        "libc_so_binds_inside: {} relocations against symbols ({}), each of dynamic.list; {} \
         relative and {} words of packed relative ones; no DT_NEEDED, no DT_TEXTREL",
        table.symbolic.len(),
        kinds.join(", "),
        table.relative,
        table.relr_words
    ))
}

/// The archive member a source becomes: its whole path, `/` as `_`, so that musl's two
/// `free.c` (and two `clone.c`) stay two members.
pub fn object_name(source: &Path) -> String {
    let without = source.with_extension("");
    format!("{}.o", without.to_string_lossy().replace('/', "_"))
}

/// One line of `alltypes.h.in` under `tools/mkalltypes.sed`: `TYPEDEF <type> <name>;`,
/// `STRUCT <name> <body>;` and `UNION <name> <body>;` each become a guarded definition
/// followed by an empty line; anything else is kept.
fn alltypes_line(line: &str, out: &mut String) {
    let guard = |out: &mut String, key: &str, definition: &str| {
        out.push_str(&format!(
            "#if defined(__NEED_{key}) && !defined(__DEFINED_{key})\n{definition}\n#define __DEFINED_{key}\n#endif\n\n"
        ));
    };
    if let Some(body) = line
        .strip_prefix("TYPEDEF ")
        .and_then(|b| b.strip_suffix(';'))
        && let Some((ty, name)) = body.rsplit_once(' ')
    {
        guard(out, name, &format!("typedef {ty} {name};"));
        return;
    }
    for (word, kind) in [("STRUCT ", "struct"), ("UNION ", "union")] {
        if let Some(body) = line
            .strip_prefix(word)
            .map(|b| b.trim_start_matches(' '))
            .and_then(|b| b.strip_suffix(';'))
            && let Some((name, rest)) = body.split_once(' ')
        {
            guard(
                out,
                &format!("{kind}_{name}"),
                &format!("{kind} {name} {rest};"),
            );
            return;
        }
    }
    out.push_str(line);
    out.push('\n');
}

/// `bits/alltypes.h`: the architecture's `alltypes.h.in`, then the generic one, through the
/// rules of `tools/mkalltypes.sed`.
pub fn alltypes(arch_in: &str, generic_in: &str) -> String {
    let mut out = String::new();
    for line in arch_in.lines().chain(generic_in.lines()) {
        alltypes_line(line, &mut out);
    }
    out
}

/// `bits/syscall.h`: `syscall.h.in`, then each of its lines that names `__NR_` again with
/// the first `__NR_` as `SYS_` (the `Makefile`'s `sed -n -e s/__NR_/SYS_/p`).
pub fn syscall_h(input: &str) -> String {
    let mut out = input.to_owned();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for line in input.lines().filter(|l| l.contains("__NR_")) {
        out.push_str(&line.replacen("__NR_", "SYS_", 1));
        out.push('\n');
    }
    out
}

/// Copies the `.h` files of `from` (and, with `deep`, of its folders) into `to`.
fn install_headers(from: &Path, to: &Path, deep: bool) -> Result<(), String> {
    mkdir(to)?;
    for file in files_in(from)?
        .into_iter()
        .filter(|f| has_extension(f, &["h"]))
    {
        let name = file.file_name().unwrap_or_default();
        fs::copy(&file, to.join(name))
            .map_err(|e| format!("cannot copy {}: {e}", file.display()))?;
    }
    if deep {
        for dir in dirs_in(from)? {
            install_headers(&dir, &to.join(dir.file_name().unwrap_or_default()), true)?;
        }
    }
    Ok(())
}

/// The folders musl's own sources find their headers in, in order: the tree's (`tree`) and
/// the generated ones (under `generated`).
fn include_dirs(guest: Guest, tree: &Path, generated: &Path) -> [PathBuf; 7] {
    [
        tree.join("arch").join(guest.name()),
        tree.join("arch/generic"),
        generated.join("src/internal"),
        tree.join("src/include"),
        tree.join("src/internal"),
        generated.join("include"),
        tree.join("include"),
    ]
}

/// Compiles every source into `obj` with `flags` (the generated headers are under
/// `generated`), on as many threads as the Mac has cores.
fn compile_all(
    guest: Guest,
    tree: &Path,
    generated: &Path,
    obj: &Path,
    sources: &[PathBuf],
    flags: &[&str],
) -> Result<(), String> {
    let includes = include_dirs(guest, tree, generated);
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    // Only a counter: which thread takes which source does not matter.
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = sources.get(i) else { break };
                    let mut cmd = Command::new(CLANG);
                    cmd.arg(format!("--target={}", guest.c_target()))
                        .args(flags);
                    for dir in &includes {
                        cmd.arg("-I").arg(dir);
                    }
                    cmd.arg("-c")
                        .arg(tree.join(source))
                        .arg("-o")
                        .arg(obj.join(object_name(source)));
                    let result = cmd.output();
                    let failure = match result {
                        Ok(out) if out.status.success() && out.stderr.is_empty() => None,
                        Ok(out) => Some(format!(
                            "{} ({}): {}",
                            source.display(),
                            out.status,
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        Err(e) => Some(format!(
                            "{}: cannot run {CLANG}: {e} (see `cargo xtask doctor`)",
                            source.display()
                        )),
                    };
                    if let Some(f) = failure {
                        failures
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(f);
                    }
                }
            });
        }
    });
    let failures = failures
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} musl sources did not compile cleanly; the first:\n{}",
            failures.len(),
            sources.len(),
            failures
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ))
    }
}

/// Builds the sysroot into `out` (`target/musl`) from the vendored release: what clang
/// makes ([`build_c_parts`]: `libc.a`, the headers, `obj-pic/`, the start files) unless the
/// stamp says it is built from the same inputs already, then `sumi-posix` for `libc.so`
/// (cargo's to keep fresh) and `libc.so` itself, linked anew each time.
pub fn build(out: &Path) -> Result<Sysroot, String> {
    build_for(Guest::X86, out)
}

pub fn build_for(guest: Guest, out: &Path) -> Result<Sysroot, String> {
    let root = crate::workspace_root();
    let sysroot = build_c_parts(guest, out)?;
    let toolchain = std_toolchain::ensure_for(&root, guest)?;
    let built_lib =
        crate::c::build_rust_lib(&root, &toolchain, crate::c::POSIX, crate::c::Link::Dynamic)?;
    let objects = libc_so_objects(&pic_sources_for(guest, &root.join(SOURCE))?);
    let tools = LlvmTools::find()?;
    let rust_lld = tools.ar.with_file_name("rust-lld");
    // The Rust library, without its own copies of musl's names (see the module's docs).
    let names = shadowed(
        &output(
            Command::new(&tools.nm)
                .args(["--defined-only", "-g"])
                .arg(&built_lib),
        )?,
        &output(
            Command::new(&tools.nm)
                .current_dir(out.join(OBJ_PIC))
                .args(["--defined-only", "-g"])
                .args(&objects),
        )?,
    );
    let list = out.join(SHADOWED);
    write(
        &list,
        &names.iter().map(|n| format!("{n}\n")).collect::<String>(),
    )?;
    let rust_lib = out.join(POSIX_SO_LIB);
    output(
        Command::new(tools.ar.with_file_name("llvm-objcopy"))
            .arg(format!("--localize-symbols={}", list.display()))
            .arg(&built_lib)
            .arg(&rust_lib),
    )
    .map_err(|e| format!("libc.so: {e}"))?;
    let linked = output(
        libc_so_link_command(
            &rust_lld,
            &root.join(DYNAMIC_LIST),
            &objects,
            &rust_lib,
            &sysroot.libc_so,
        )
        .current_dir(out.join(OBJ_PIC)),
    );
    if let Err(e) = linked {
        // No half-made or stale `libc.so` for an image to take.
        let _ = fs::remove_file(&sysroot.libc_so);
        return Err(format!("libc.so: {e}"));
    }
    Ok(sysroot)
}

/// The file, in the sysroot's folder, that names the Rust library's copies of musl's names
/// ([`shadowed`]), one a line: [`build`] makes them local in [`POSIX_SO_LIB`], and [`check`]
/// asks that `libc.so` exports each.
pub const SHADOWED: &str = "posix-shadowed.txt";
/// The copy of `sumi-posix`'s library for `libc.so` that [`build`] links, in the sysroot's
/// folder: the built one with the names of [`SHADOWED`] local.
const POSIX_SO_LIB: &str = "libsumi_posix_so.a";

/// The names the Rust library defines that musl's objects define too, sorted, from two
/// listings of `llvm-nm --defined-only -g` (`rust`: the library's, `musl`: the objects').
/// They are `compiler_builtins`' weak copies of musl's math functions: musl's definition
/// wins the link, but the copy is hidden, and a hidden definition anywhere hides the name, so
/// `libc.so` would not export musl's `sqrt` (phase 7.8 Task 11). Made local in the library,
/// they take no part in the link: musl's are bound, and exported.
pub fn shadowed(rust: &str, musl: &str) -> Vec<String> {
    let names = |listing: &str| -> BTreeSet<String> {
        listing
            .lines()
            .filter_map(|l| {
                let mut words = l.split_whitespace();
                let (_, _, name) = (words.next()?, words.next()?, words.next()?);
                Some(name.to_owned())
            })
            .collect()
    };
    let musl = names(musl);
    names(rust)
        .into_iter()
        .filter(|n| musl.contains(n))
        .collect()
}

/// The parts of the sysroot clang makes (see [`build`]).
fn build_c_parts(guest: Guest, out: &Path) -> Result<Sysroot, String> {
    let root = crate::workspace_root();
    let tree = root.join(SOURCE);
    let tools = LlvmTools::find()?;
    let clang = output(Command::new(CLANG).arg("--version"))?;
    let salt = format!(
        "{} {}\n{clang}\n{}",
        guest.c_target(),
        CFLAGS.join(" "),
        include_str!("musl.rs")
    );
    let hash = format!(
        "{:016x}",
        std_toolchain::tree_hash("musl", &salt, &root, std::slice::from_ref(&tree))?
    );
    let sysroot = Sysroot {
        guest,
        dir: out.to_owned(),
        include: out.join("include"),
        libc: out.join("lib/libc.a"),
        libc_so: out.join("lib/libc.so"),
        crt: out.join("lib"),
    };
    let stamp = out.join(STAMP);
    if sysroot.libc.is_file() && fs::read_to_string(&stamp).is_ok_and(|s| s == hash) {
        return Ok(sysroot);
    }

    println!("xtask: building musl into {}", out.display());
    if out.exists() {
        fs::remove_dir_all(out).map_err(|e| format!("cannot remove {}: {e}", out.display()))?;
    }
    let obj = out.join("obj");
    mkdir(&obj.join("include/bits"))?;
    mkdir(&obj.join("src/internal"))?;
    let arch = tree.join("arch").join(guest.name());
    write(
        &obj.join("include/bits/alltypes.h"),
        &alltypes(
            &read(&arch.join("bits/alltypes.h.in"))?,
            &read(&tree.join("include/alltypes.h.in"))?,
        ),
    )?;
    write(
        &obj.join("include/bits/syscall.h"),
        &syscall_h(&read(&arch.join("bits/syscall.h.in"))?),
    )?;
    write(
        &obj.join("src/internal/version.h"),
        &format!(
            "#define VERSION \"{}\"\n",
            read(&tree.join("VERSION"))?.trim()
        ),
    )?;

    let sources = sources_for(guest, &tree)?;
    let names: Vec<String> = sources.iter().map(|s| object_name(s)).collect();
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        return Err("two musl sources would make the same archive member".into());
    }
    compile_all(
        guest,
        &tree,
        &obj,
        &obj,
        &sources,
        &cflags_for(guest, false),
    )?;

    // The same again as position-independent code, with the run-time linker, for `libc.so`.
    let obj_pic = out.join(OBJ_PIC);
    mkdir(&obj_pic)?;
    let pic = pic_sources_for(guest, &tree)?;
    let pic_names: BTreeSet<String> = pic.iter().map(|s| object_name(s)).collect();
    if pic_names.len() != pic.len() {
        return Err("two musl sources would make the same object of libc.so".into());
    }
    compile_all(guest, &tree, &obj, &obj_pic, &pic, &cflags_for(guest, true))?;

    mkdir(&out.join("lib"))?;
    for (name, source, pic) in START_FILES {
        output(&mut start_file_command_for(
            guest,
            &tree,
            &obj,
            &source.replace("x86_64", guest.name()),
            pic,
            &sysroot.crt.join(name),
        ))?;
    }
    output(
        Command::new(&tools.ar)
            .current_dir(&obj)
            .args(["--format=gnu", "rcs"])
            .arg(&sysroot.libc)
            .args(&names),
    )?;

    install_headers(&tree.join("include"), &sysroot.include, true)?;
    install_headers(
        &tree.join("arch/generic/bits"),
        &sysroot.include.join("bits"),
        false,
    )?;
    install_headers(&arch.join("bits"), &sysroot.include.join("bits"), false)?;
    install_headers(
        &obj.join("include/bits"),
        &sysroot.include.join("bits"),
        false,
    )?;

    write(&stamp, &hash)?;
    println!(
        "xtask: musl {} built: {} objects in {}, {} for libc.so in {}, {} start files",
        read(&tree.join("VERSION"))?.trim(),
        names.len(),
        sysroot.libc.display(),
        pic.len(),
        obj_pic.display(),
        START_FILES.len()
    );
    Ok(sysroot)
}

/// A C file the installed headers must compile, with the types C on x86_64 expects.
const PROBE: &str = "#include <stddef.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <unistd.h>\n#include <errno.h>\n#include <sys/syscall.h>\n\
_Static_assert(sizeof(size_t) == 8 && (size_t)-1 > 0, \"size_t is unsigned long\");\n\
_Static_assert(sizeof(long) == 8 && sizeof(void *) == 8, \"LP64\");\n\
_Static_assert(SYS_read == 0 && SYS_arch_prctl == 158, \"Linux numbers\");\n";

/// The instructions in an `llvm-objdump -d --no-show-raw-insn` listing that enter the kernel
/// themselves (`syscall`, `sysenter`, `int $0x80`), each as `<member> <function>: <insn>`.
pub fn raw_syscalls(dump: &str) -> Vec<String> {
    let mut member = "";
    let mut function = "";
    let mut found = Vec::new();
    for line in dump.lines() {
        if let Some(head) = line
            .strip_suffix("file format elf64-x86-64")
            .or_else(|| line.strip_suffix("file format elf64-littleaarch64"))
        {
            let head = head.trim_end().trim_end_matches(':');
            member = match (head.find('('), head.rfind(')')) {
                (Some(a), Some(b)) if a < b => &head[a + 1..b],
                _ => head,
            };
        } else if !line.starts_with(char::is_whitespace) && line.ends_with(">:") {
            function = line
                .split_once(' ')
                .map_or(line, |(_, f)| f)
                .trim_end_matches(':');
        } else if line.starts_with(char::is_whitespace)
            && let Some((_, insn)) = line.split_once(':')
        {
            let insn = insn.trim();
            let mut words = insn.split_whitespace();
            let raw = match words.next() {
                Some("syscall" | "sysenter" | "svc") => true,
                Some("int") => words.next() == Some("$0x80"),
                _ => false,
            };
            if raw {
                found.push(format!("{member} {function}: {insn}"));
            }
        }
    }
    found
}

/// How many objects `dump` (`llvm-objdump -d` of the build `what`: an archive, or a folder's
/// objects) disassembled: exactly as many as the build has (`members`: an archive's `llvm-ar
/// t` listing or the folder's object names, one a line), or an error. An object objdump
/// skipped would be one `no_raw_syscalls` never looked at.
#[cfg(test)]
pub fn scanned_all(what: &str, dump: &str, members: &str) -> Result<usize, String> {
    scanned_all_for(Guest::X86, what, dump, members)
}

pub fn scanned_all_for(
    guest: Guest,
    what: &str,
    dump: &str,
    members: &str,
) -> Result<usize, String> {
    let objects = dump
        .lines()
        .filter(|l| {
            l.ends_with(match guest {
                Guest::X86 => "file format elf64-x86-64",
                Guest::Arm => "file format elf64-littleaarch64",
            })
        })
        .count();
    let listed = members.lines().filter(|l| !l.trim().is_empty()).count();
    if objects != listed {
        return Err(format!(
            "no_raw_syscalls: llvm-objdump disassembled {objects} of {what}'s {listed} objects"
        ));
    }
    Ok(objects)
}

/// `no_raw_syscalls` (invariant T5) for one build of musl, `what` (`libc.a`, or `obj-pic`,
/// the objects of `libc.so`): `dump` is `llvm-objdump -d --no-show-raw-insn` of all of it
/// and `members` its objects, one a line. Every object was disassembled ([`scanned_all`])
/// and none enters the kernel itself ([`raw_syscalls`]). How many objects, if so.
#[cfg(test)]
pub fn no_raw_syscalls(what: &str, dump: &str, members: &str) -> Result<usize, String> {
    no_raw_syscalls_for(Guest::X86, what, dump, members)
}

pub fn no_raw_syscalls_for(
    guest: Guest,
    what: &str,
    dump: &str,
    members: &str,
) -> Result<usize, String> {
    let objects = scanned_all_for(guest, what, dump, members)?;
    let raw = raw_syscalls(dump);
    if !raw.is_empty() {
        return Err(format!(
            "no_raw_syscalls: {} instructions in {what} enter the kernel themselves (only __sumi_syscall may):\n{}",
            raw.len(),
            raw.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
        ));
    }
    Ok(objects)
}

/// What `libc.so` exports of `sumi-posix` besides what musl's own `dynamic.list` names
/// (phase 7.7 Task 9): `(the symbol a program calls, the symbol of `sumi-posix` it is)`.
/// `--exclude-libs=ALL` marks every symbol of `libsumi_posix.a` local to the link, which is
/// what keeps `__sumi_syscall` private, and no list or version script brings one back; but a
/// symbol made by `--defsym` belongs to no archive. So `sumi-posix` built for `libc.so` (the
/// feature `dso`) names `sumi_interrupt_fd` (`<sumi/interrupt.h>`, which `cterm` calls) as
/// `__sumi_interrupt_fd`, and the link defines the first as the second. The static programs
/// have the first from the archive, as before. musl's own file, `dynamic.list`, is not edited.
pub const INTERRUPT_EXPORT: (&str, &str) = ("sumi_interrupt_fd", "__sumi_interrupt_fd");

/// The dynamic symbols of `libc.so` that must be there by name: musl's second linker stage
/// looks up the two it goes on to (`__dls2b`, `__dls3`) in `libc.so`'s own symbol table,
/// a program's start file calls `__libc_start_main`, and `cterm` calls `sumi_interrupt_fd`
/// ([`INTERRUPT_EXPORT`]); and `sqrt`, one of musl's math functions, which `sumi-posix`'s
/// weak hidden copies of the same names once kept out of the dynamic symbols (phase 7.8
/// Task 11: a dynamic `-lm` program did not link).
const LIBC_SO_EXPORTS: [&str; 7] = [
    "__dls2b",
    "__dls3",
    "__libc_start_main",
    "malloc",
    "sqrt",
    "sumi_interrupt_fd",
    "sumi_window_v1",
];

/// Checks a built sysroot. `libc.a`: `no_raw_syscalls` (invariant T5), that it calls
/// `__sumi_syscall`, and that it defines `malloc` and `__libc_start_main`. The objects of
/// `libc.so` (`obj-pic/`): `no_raw_syscalls` again, over every one, as they are before the
/// link with `sumi-posix` (which is where the `syscall` instructions are; the objects stay
/// on disk, and the check reads them after `libc.so` is linked: [`build`] links, then
/// this runs). The start files ([`START_FILES`]): `no_raw_syscalls` over the four (the 7.7
/// fix wave). `libc.so` itself: its layout ([`crate::pie::check_layout_linker`]), an entry
/// point (`_dlstart`), `libc_so_binds_inside` ([`libc_so_binds_inside`]) and the symbols it
/// must export. The headers compile. A summary if so.
///
/// When it runs: in `cargo xtask test` (before the kernel's tests) and `cargo xtask musl`,
/// and for every image that holds the C library (`image::c_library`: `cargo xtask build`
/// and `run`, the boots of `cargo xtask test` and `test --boots`, the Doom boot).
pub fn check(sysroot: &Sysroot) -> Result<String, String> {
    check_for(Guest::X86, sysroot)
}

pub fn check_for(guest: Guest, sysroot: &Sysroot) -> Result<String, String> {
    let tools = LlvmTools::find()?;
    let root = crate::workspace_root();
    let dump = output(
        Command::new(&tools.objdump)
            .args(["-d", "--no-show-raw-insn"])
            .arg(&sysroot.libc),
    )?;
    let members = output(Command::new(&tools.ar).arg("t").arg(&sysroot.libc))?;
    let objects = no_raw_syscalls_for(guest, "libc.a", &dump, &members)?;
    // The other build: every object `libc.so` could be linked from, by the names the
    // sources give (an object that is missing fails the disassembly).
    let pic: Vec<String> = pic_sources_for(guest, &root.join(SOURCE))?
        .iter()
        .map(|s| object_name(s))
        .collect();
    let pic_dump = output(
        Command::new(&tools.objdump)
            .current_dir(sysroot.dir.join(OBJ_PIC))
            .args(["-d", "--no-show-raw-insn"])
            .args(&pic),
    )?;
    let pic_objects = no_raw_syscalls_for(guest, OBJ_PIC, &pic_dump, &pic.join("\n"))?;

    let shared = fs::read(&sysroot.libc_so)
        .map_err(|e| format!("cannot read {}: {e}", sysroot.libc_so.display()))?;
    guest
        .layout(&shared, sumi_elf::layout::Kind::Linker)
        .map_err(|e| format!("libc.so {e}"))?;
    if shared.get(24..32).is_none_or(|entry| entry == [0; 8]) {
        return Err("libc.so has no entry point: sumi-posix's _dlstart is not in it".into());
    }
    let bound = libc_so_binds_inside_for(
        guest,
        &shared,
        &dynamic_list(&read(&root.join(DYNAMIC_LIST))?),
    )?;
    let exported = output(
        Command::new(&tools.nm)
            .args(["-D", "--defined-only"])
            .arg(&sysroot.libc_so),
    )?;
    // The pinned names, and every name the Rust library also defines (`SHADOWED`, written
    // by `build`: musl's math functions), which must be musl's, exported.
    let shadowed = read(&sysroot.dir.join(SHADOWED))?;
    for name in LIBC_SO_EXPORTS
        .into_iter()
        .chain(shadowed.lines().filter(|l| !l.is_empty()))
    {
        if !exported
            .lines()
            .any(|l| l.split_whitespace().nth(2) == Some(name))
        {
            return Err(format!("libc.so does not export {name}"));
        }
    }
    for (name, _, _) in START_FILES {
        if !sysroot.crt.join(name).is_file() {
            return Err(format!("the start file {name} is missing"));
        }
    }
    // The start files are linked into every C program and are in neither build above.
    let start: Vec<&str> = START_FILES.iter().map(|(name, _, _)| *name).collect();
    let start_dump = output(
        Command::new(&tools.objdump)
            .current_dir(&sysroot.crt)
            .args(["-d", "--no-show-raw-insn"])
            .args(&start),
    )?;
    let start_objects = no_raw_syscalls_for(guest, START, &start_dump, &start.join("\n"))?;

    let symbols = output(Command::new(&tools.nm).arg(&sysroot.libc))?;
    let callers = symbols
        .lines()
        .filter(|l| l.trim_start() == "U __sumi_syscall")
        .count();
    if callers == 0 {
        return Err("libc.a never calls __sumi_syscall".into());
    }
    for name in ["malloc", "__libc_start_main"] {
        let defined = symbols.lines().any(|l| {
            let mut words = l.split_whitespace();
            matches!(
                (words.next(), words.next(), words.next()),
                (Some(_), Some("T" | "W"), Some(n)) if n == name
            )
        });
        if !defined {
            return Err(format!("libc.a does not define {name}"));
        }
    }
    // The installed headers work on their own, and `size_t` is what C on x86_64 expects.
    let probe = sysroot.dir.join("probe");
    mkdir(&probe)?;
    let c = probe.join("probe.c");
    let arm_probe = PROBE.replace(
        "SYS_read == 0 && SYS_arch_prctl == 158",
        "SYS_read == 63 && SYS_clone == 220",
    );
    write(
        &c,
        if guest == Guest::Arm {
            &arm_probe
        } else {
            PROBE
        },
    )?;
    output(
        Command::new(CLANG)
            .arg(format!("--target={}", guest.c_target()))
            .args(["-std=c99", "-nostdinc", "-ffreestanding", "-fsyntax-only"])
            .arg("-isystem")
            .arg(&sysroot.include)
            .arg(&c),
    )
    .map_err(|e| format!("the sysroot's headers: {e}"))?;
    Ok(check_summary(
        objects,
        pic_objects,
        start_objects,
        callers,
        &bound,
    ))
}

/// The line [`check`] gives, which the suite prints: it names the check
/// `libc_so_has_no_raw_syscall` ([`crate::pie::IMAGE_CHECKS`]; invariant T5, `no_raw_syscalls`
/// over the objects of `libc.a` and of `libc.so`).
fn check_summary(
    objects: usize,
    pic_objects: usize,
    start_objects: usize,
    callers: usize,
    bound: &str,
) -> String {
    format!(
        "libc_so_has_no_raw_syscall: no object of libc.a's {objects} or of libc.so's {pic_objects}, and none of the {start_objects} start files, enters the kernel itself; {callers} call __sumi_syscall; malloc and __libc_start_main are defined; the headers compile\nxtask: musl: {bound}"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn arm_scan_requires_arm_objects_and_rejects_svc() {
        let listing =
            "a.o: file format elf64-littleaarch64\n0000000000000000 <entry>:\n  0: svc #0\n";
        assert!(
            no_raw_syscalls_for(Guest::Arm, START, listing, "a.o")
                .unwrap_err()
                .contains("<entry>: svc")
        );
        let clean = listing.replace("svc #0", "ret");
        assert_eq!(no_raw_syscalls_for(Guest::Arm, START, &clean, "a.o"), Ok(1));
        assert!(no_raw_syscalls_for(Guest::X86, START, &clean, "a.o").is_err());
    }

    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// A fake musl tree under the system's temp folder, removed when dropped.
    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str, files: &[&str]) -> Tree {
            let dir =
                std::env::temp_dir().join(format!("sumi-xtask-musl-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for f in files {
                let path = dir.join(f);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, "").unwrap();
            }
            Tree(dir)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn musl_sources_select_arch_overrides() {
        let tree = Tree::new(
            "select",
            &[
                "src/string/memcpy.c",
                "src/string/x86_64/memcpy.s",
                "src/string/aarch64/memcpy.S",
                "src/string/strlen.c",
                "src/string/x86_64/notes.txt",
                "src/malloc/free.c",
                "src/malloc/mallocng/free.c",
                "src/malloc/mallocng/meta.h",
                "src/malloc/oldmalloc/malloc.c",
                "src/math/x86_64/fabs.c",
                "src/math/fabs.c",
                "src/thread/clone.c",
                "src/thread/x86_64/clone.s",
                "src/thread/x86_64/syscall_cp.s",
                "src/include/stdio.h",
                "crt/crt1.c",
                "ldso/dynlink.c",
                "sumi/thread/clone.c",
                "sumi/thread/syscall_cp.c",
                "sumi/c.ld",
            ],
        );
        let got = sources(&tree.0).unwrap();
        let want: Vec<PathBuf> = [
            "src/malloc/free.c",
            "src/malloc/mallocng/free.c",
            "src/math/x86_64/fabs.c",
            "src/string/strlen.c",
            "src/string/x86_64/memcpy.s",
            "sumi/thread/clone.c",
            "sumi/thread/syscall_cp.c",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(got, want);
        // Each becomes an archive member of its own name: musl has two `free` and two `clone`.
        let names: Vec<String> = got.iter().map(|p| object_name(p)).collect();
        assert_eq!(names[0], "src_malloc_free.o");
        assert_eq!(names[1], "src_malloc_mallocng_free.o");
        assert_eq!(names[5], "sumi_thread_clone.o");
    }

    #[test]
    fn alltypes_generated() {
        let musl = crate::workspace_root().join(SOURCE);
        let read = |p: &str| fs::read_to_string(musl.join(p)).unwrap();
        let out = alltypes(
            &read("arch/x86_64/bits/alltypes.h.in"),
            &read("include/alltypes.h.in"),
        );
        // `size_t` is `unsigned _Addr`, and `_Addr` is `long` on x86_64: `unsigned long`.
        assert!(out.starts_with("#define _Addr long\n"), "{out}");
        assert!(out.contains(
            "#if defined(__NEED_size_t) && !defined(__DEFINED_size_t)\ntypedef unsigned _Addr size_t;\n#define __DEFINED_size_t\n#endif\n"
        ), "{out}");
        assert!(!out.contains("TYPEDEF") && !out.contains("STRUCT ") && !out.contains("UNION "));
        // The rules of tools/mkalltypes.sed, line by line.
        assert_eq!(
            alltypes(
                "#define _Addr long\nTYPEDEF unsigned _Addr size_t;\n",
                "STRUCT timespec { time_t tv_sec; long tv_nsec; };\nUNION u { int a; };\n"
            ),
            "#define _Addr long\n\
             #if defined(__NEED_size_t) && !defined(__DEFINED_size_t)\ntypedef unsigned _Addr size_t;\n#define __DEFINED_size_t\n#endif\n\n\
             #if defined(__NEED_struct_timespec) && !defined(__DEFINED_struct_timespec)\nstruct timespec { time_t tv_sec; long tv_nsec; };\n#define __DEFINED_struct_timespec\n#endif\n\n\
             #if defined(__NEED_union_u) && !defined(__DEFINED_union_u)\nunion u { int a; };\n#define __DEFINED_union_u\n#endif\n\n"
        );
    }

    #[test]
    fn syscall_h_also_defines_sys_names() {
        assert_eq!(
            syscall_h("#define __NR_read 0\n#define __NR_write\t1\n"),
            "#define __NR_read 0\n#define __NR_write\t1\n#define SYS_read 0\n#define SYS_write\t1\n"
        );
    }

    #[test]
    fn raw_syscalls_are_found_in_a_disassembly() {
        let dump = "\nlibc.a(src_a.o):\tfile format elf64-x86-64\n\nDisassembly of section .text.f:\n\n0000000000000000 <syscall>:\n       0: \tcallq\t0x5 <__sumi_syscall>\n       5: \tsyscall\n\nlibc.a(src_b.o):\tfile format elf64-x86-64\n\n0000000000000000 <g>:\n       0: \tsysenter\n       2: \tint\t$0x80\n       4: \tint3\n       5: \tretq\n";
        assert_eq!(
            raw_syscalls(dump),
            [
                "src_a.o <syscall>: syscall",
                "src_b.o <g>: sysenter",
                "src_b.o <g>: int\t$0x80"
            ]
        );
        let _ = Path::new("");
    }

    /// Final review F-M6: `no_raw_syscalls` holds only if every member of `libc.a` was
    /// disassembled.
    #[test]
    fn no_raw_syscalls_scans_every_member() {
        let dump = "\nlibc.a(src_a.o):\tfile format elf64-x86-64\n\nDisassembly of section .text:\n\nlibc.a(src_b.o):\tfile format elf64-x86-64\n";
        assert_eq!(scanned_all("libc.a", dump, "src_a.o\nsrc_b.o\n"), Ok(2));
        let e = scanned_all("libc.a", dump, "src_a.o\nsrc_b.o\nsrc_c.o\n").unwrap_err();
        assert!(e.contains("2 of libc.a's 3 objects"), "{e}");
        assert!(scanned_all("libc.a", "", "src_a.o\n").is_err());
        assert!(scanned_all("libc.a", dump, "src_a.o\n").is_err());
    }

    /// Phase 7.7 Task 6 (invariant T5 restated): the check runs over both builds of musl,
    /// the members of `libc.a` and the objects of `obj-pic/` that `libc.so` is linked from,
    /// and holds for a build only if every object of it was disassembled.
    #[test]
    fn raw_syscalls_checked_for_both_builds() {
        // An archive's listing names each member in brackets; a folder's objects come by
        // their file names.
        let archive = "\nlibc.a(src_a.o):\tfile format elf64-x86-64\n\n0000000000000000 <f>:\n       0: \tretq\n\nlibc.a(src_b.o):\tfile format elf64-x86-64\n";
        let folder = "\nsrc_a.o:\tfile format elf64-x86-64\n\n0000000000000000 <f>:\n       0: \tretq\n\nldso_dynlink.o:\tfile format elf64-x86-64\n\n0000000000000000 <__dls3>:\n       0: \tretq\n";
        assert_eq!(
            no_raw_syscalls("libc.a", archive, "src_a.o\nsrc_b.o\n"),
            Ok(2)
        );
        assert_eq!(
            no_raw_syscalls("obj-pic", folder, "src_a.o\nldso_dynlink.o\n"),
            Ok(2)
        );
        // An object of the second build that was not looked at fails it, by its name.
        let e =
            no_raw_syscalls("obj-pic", folder, "src_a.o\nldso_dynlink.o\nsrc_c.o\n").unwrap_err();
        assert!(e.contains("2 of obj-pic's 3 objects"), "{e}");
        // A raw instruction in the second build is found and named with its build.
        let raw =
            "\nsrc_a.o:\tfile format elf64-x86-64\n\n0000000000000000 <f>:\n       0: \tsyscall\n";
        let e = no_raw_syscalls("obj-pic", raw, "src_a.o\n").unwrap_err();
        assert!(e.contains("in obj-pic enter the kernel themselves"), "{e}");
        assert!(e.contains("src_a.o <f>: syscall"), "{e}");
        // The check itself names both builds, the second before `libc.so` is linked from it.
        let source = include_str!("musl.rs");
        let check = &source[source.find("pub fn check_for(").expect("check")..];
        let check = &check[..check.find("\n}\n").expect("its end")];
        assert!(
            check
                .replace(' ', "")
                .contains("no_raw_syscalls_for(guest,\"libc.a\"")
                && check
                    .replace(' ', "")
                    .contains("no_raw_syscalls_for(guest,OBJ_PIC"),
            "{check}"
        );
        assert_eq!(OBJ_PIC, "obj-pic");
    }

    /// Phase 7.8 Task 11: the Rust library's copies of musl's names are found by name, weak
    /// or not, whatever the listing's addresses and kinds; names only one side defines are not.
    #[test]
    fn shadowed_names_are_both_sides() {
        let rust = "\nlibsumi_posix.a(cb.o):\n0000000000000000 W sqrt\n0000000000000000 W sin\n\
                    0000000000000000 T __sumi_syscall\n0000000000000000 W fminf\n";
        let musl = "\nsrc_math_x86_64_sqrt.o:\n0000000000000000 T sqrt\n\
                    src_math_sin.o:\n0000000000000000 T sin\n0000000000000000 T printf\n";
        assert_eq!(shadowed(rust, musl), ["sin", "sqrt"]);
        assert!(shadowed(rust, "").is_empty());
        assert!(shadowed("", musl).is_empty());
        assert_eq!(SHADOWED, "posix-shadowed.txt");
    }

    /// The 7.7 fix wave (Task 6's review, m7): the start files, which are linked into every
    /// C program and are in neither `libc.a` nor `obj-pic/`, are scanned by the same check,
    /// all four of them; a `syscall` instruction in one is found and named.
    #[test]
    fn the_start_files_are_scanned_too() {
        let names: Vec<&str> = START_FILES.iter().map(|(name, _, _)| *name).collect();
        let listed = names.join("\n");
        // As `llvm-objdump -d` prints them: each file by its name.
        let dump: String = names
            .iter()
            .map(|n| format!("\n{n}:\tfile format elf64-x86-64\n\n0000000000000000 <_start>:\n       0: \tretq\n"))
            .collect();
        assert_eq!(no_raw_syscalls(START, &dump, &listed), Ok(4));
        // One that objdump skipped fails the check.
        let three = &dump[..dump.rfind("\ncrtn.o").expect("the last file")];
        let e = no_raw_syscalls(START, three, &listed).unwrap_err();
        assert!(e.contains("3 of crt's 4 objects"), "{e}");
        // A raw instruction in a start file is found and named with its file.
        let raw = dump.replacen("retq", "syscall", 1);
        let e = no_raw_syscalls(START, &raw, &listed).unwrap_err();
        assert!(e.contains("in crt enter the kernel themselves"), "{e}");
        assert!(e.contains("Scrt1.o <_start>: syscall"), "{e}");
        // The check itself scans them.
        let source = include_str!("musl.rs");
        let check = &source[source.find("pub fn check_for(").expect("check")..];
        let check = &check[..check.find("\n}\n").expect("its end")];
        assert!(
            check
                .replace(' ', "")
                .contains("no_raw_syscalls_for(guest,START,"),
            "{check}"
        );
    }

    /// Phase 7.7 Task 6: what goes into `libc.so`. musl's sources of `libc.a` and its
    /// run-time linker, never musl's own first stage (`ldso/dlstart.c`: Sumi's `_dlstart`
    /// stands in its place), linked as a shared object that binds everything inside itself
    /// but the symbols of musl's `dynamic.list`.
    #[test]
    fn libc_so_link_command() {
        let tree = Tree::new(
            "pic",
            &[
                "src/string/strlen.c",
                "src/complex/cpowl.c",
                "src/complex/cpow.c",
                "ldso/dynlink.c",
                "ldso/dlstart.c",
                "crt/crt1.c",
                "crt/Scrt1.c",
            ],
        );
        let sources = pic_sources(&tree.0).unwrap();
        let want: Vec<PathBuf> = [
            "ldso/dynlink.c",
            "src/complex/cpow.c",
            "src/complex/cpowl.c",
            "src/string/strlen.c",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(sources, want);
        // Every one is compiled and checked; `cpowl` alone is not linked in (it needs
        // `__mulxc3`, which nothing Sumi builds has).
        let objects = libc_so_objects(&sources);
        assert_eq!(
            objects,
            [
                "ldso_dynlink.o",
                "src_complex_cpow.o",
                "src_string_strlen.o"
            ]
        );
        assert_eq!(NOT_IN_LIBC_SO, ["src/complex/cpowl.c"]);
        // The real tree: the linker is there, its first stage is not.
        let real = pic_sources(&crate::workspace_root().join(SOURCE)).unwrap();
        assert!(real.contains(&PathBuf::from("ldso/dynlink.c")));
        assert!(!real.iter().any(|s| s.to_string_lossy().contains("dlstart")));
        assert!(!real.iter().any(|s| s.starts_with("crt")));

        let cmd = super::libc_so_link_command(
            Path::new("/t/rust-lld"),
            Path::new("/r/third_party/musl/dynamic.list"),
            &objects,
            Path::new("/d/libsumi_posix.a"),
            Path::new("/m/lib/libc.so"),
        );
        let a: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(cmd.get_program(), "/t/rust-lld");
        assert_eq!(&a[..3], ["-flavor", "gnu", "-shared"], "{a:?}");
        let at = |s: &str| {
            a.iter()
                .position(|x| x == s)
                .unwrap_or_else(|| panic!("{s}: {a:?}"))
        };
        assert_eq!(a[at("-e") + 1], "_dlstart");
        for flag in [
            "--dynamic-list=/r/third_party/musl/dynamic.list",
            "--exclude-libs=ALL",
            // Phase 7.7 Task 9: the one symbol of `sumi-posix` a program binds by name.
            "--defsym=sumi_interrupt_fd=__sumi_interrupt_fd",
            "--defsym=sumi_window_v1=__sumi_window_v1",
            "--gc-sections",
            "--no-undefined",
            // Ruling 77-T6-headers: only the dynamic symbols stay, the ones musl's linker
            // and the programs bind by; the image has no room for a table nothing reads.
            "--strip-all",
            "-soname=libc.so",
        ] {
            at(flag);
        }
        let z: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "-z")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(z, ["text", "relro", "now", "pack-relative-relocs"], "{a:?}");
        for never in ["-pie", "-static", "-T", "--no-dynamic-linker", "-Bsymbolic"] {
            assert!(!a.iter().any(|x| x == never), "{never}: {a:?}");
        }
        assert_eq!(a[at("-o") + 1], "/m/lib/libc.so");
        // The inputs: the objects, then `sumi-posix` built for `libc.so`; no first stage of
        // musl's among them.
        let inputs = &a[at("-o") + 2..];
        assert_eq!(
            inputs,
            [
                "ldso_dynlink.o",
                "src_complex_cpow.o",
                "src_string_strlen.o",
                "/d/libsumi_posix.a"
            ]
        );
        assert!(!a.iter().any(|x| x.contains("dlstart.o")), "{a:?}");

        // Pre-flight A19: that build of `sumi-posix` is position-independent code with the
        // feature `dso`, in a target folder of its own.
        let toolchain = crate::std_toolchain::Toolchain {
            guest: crate::guest::Guest::X86,
            nightly: "nightly-x".into(),
            sysroot: PathBuf::from("/tc"),
        };
        let lib = crate::c::rust_lib_command(
            Path::new("/r"),
            &toolchain,
            crate::c::POSIX,
            crate::c::Link::Dynamic,
        );
        let flags = lib
            .get_envs()
            .find(|(k, _)| *k == "RUSTFLAGS")
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
        assert_eq!(flags.as_deref(), Some("-C relocation-model=pic"));
        let a: Vec<String> = lib
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let f = a
            .iter()
            .position(|x| x == "--features")
            .expect("--features");
        assert_eq!(a[f + 1], "dso");
        let t = a
            .iter()
            .position(|x| x == "--target-dir")
            .expect("--target-dir");
        assert_eq!(a[t + 1], "target/user-c-dso");
    }

    /// The start files are musl's own `crt/`, compiled as its `Makefile` compiles them:
    /// `-DCRT`, and `Scrt1.o` as position-independent code.
    #[test]
    fn start_files_are_musls_own() {
        assert_eq!(
            START_FILES,
            [
                ("Scrt1.o", "crt/Scrt1.c", true),
                ("crt1.o", "crt/crt1.c", false),
                ("crti.o", "crt/x86_64/crti.s", false),
                ("crtn.o", "crt/x86_64/crtn.s", false),
            ]
        );
        let tree = crate::workspace_root().join(SOURCE);
        for (_, source, _) in START_FILES {
            assert!(tree.join(source).is_file(), "{source}");
        }
        let args = |pic: bool| -> Vec<String> {
            start_file_command(
                Path::new("/m"),
                Path::new("/o"),
                "crt/Scrt1.c",
                pic,
                Path::new("/o/lib/Scrt1.o"),
            )
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
        };
        let (pic, pie) = (args(true), args(false));
        assert!(pic.contains(&"-DCRT".into()) && pie.contains(&"-DCRT".into()));
        assert!(
            pic.contains(&"-fPIC".into()) && !pic.contains(&"-fPIE".into()),
            "{pic:?}"
        );
        assert!(
            pie.contains(&"-fPIE".into()) && !pie.contains(&"-fPIC".into()),
            "{pie:?}"
        );
        assert!(pic.contains(&"/m/crt/Scrt1.c".into()) && pic.contains(&"/o/lib/Scrt1.o".into()));
        // The position-independent build of musl differs from `libc.a`'s in that one flag.
        let (a, b) = (cflags(false), cflags(true));
        assert_eq!(a, CFLAGS);
        assert_eq!(a.len(), b.len());
        let differ: Vec<(&&str, &&str)> = a.iter().zip(&b).filter(|(x, y)| x != y).collect();
        assert_eq!(differ, [(&"-fPIE", &"-fPIC")]);
    }

    /// Phase 7.7 Task 9: `--exclude-libs=ALL` keeps every symbol of `sumi-posix` out of
    /// `libc.so`'s dynamic symbols, `sumi_interrupt_fd` too, which `cterm` calls; the link
    /// gives it a name outside the archive instead (`--defsym`: a symbol of no archive is not
    /// excluded), for the `__sumi_interrupt_fd` that `sumi-posix` has in `libc.so` (the
    /// feature `dso`), and the check of the built file wants it exported.
    #[test]
    fn libc_so_exports_sumi_interrupt_fd_by_name() {
        assert!(LIBC_SO_EXPORTS.contains(&"sumi_interrupt_fd"));
        assert_eq!(
            INTERRUPT_EXPORT,
            ("sumi_interrupt_fd", "__sumi_interrupt_fd")
        );
        let source = include_str!("../../user-std/sumi-posix/src/sys.rs");
        assert!(
            source.contains(&format!("export_name = \"{}\"", INTERRUPT_EXPORT.1)),
            "sumi-posix does not have {} in libc.so",
            INTERRUPT_EXPORT.1
        );
    }

    /// Phase 7.7 Task 9: the summary of the sysroot's check, which the suite prints, names
    /// `libc_so_has_no_raw_syscall` (invariant T5, restated for `libc.so`).
    #[test]
    fn the_sysroot_summary_names_the_check() {
        let line = check_summary(100, 90, 4, 12, "22 relocations");
        assert!(
            line.starts_with("libc_so_has_no_raw_syscall: ")
                && line.contains("no object of libc.a's 100 or of libc.so's 90")
                && line.contains("none of the 4 start files")
                && line.contains("22 relocations"),
            "{line}"
        );
        assert!(line.contains(crate::pie::IMAGE_CHECKS[2]));
    }

    #[test]
    fn dynamic_list_is_parsed() {
        assert_eq!(
            dynamic_list("{\nenviron;\n__environ;\n\tmalloc ;\n};\n"),
            ["__environ", "environ", "malloc"].map(String::from).into()
        );
        let real = dynamic_list(include_str!("../../third_party/musl/dynamic.list"));
        for name in ["environ", "malloc", "free", "stdout", "__stack_chk_guard"] {
            assert!(real.contains(name), "{name}");
        }
        assert!(!real.contains("") && !real.iter().any(|n| n.contains(['{', '}', ';', ' '])));
    }

    /// Phase 7.7 Task 6 (`libc_so_binds_inside`; pre-flight A8: over a made-up file, read
    /// by xtask itself): every relocation of `libc.so` that is not relative names a symbol
    /// of musl's `dynamic.list`, and the file needs no library and has no text relocations.
    #[test]
    fn non_relative_relocations_need_the_list() {
        use crate::pie::testing::shared_object;
        let list = dynamic_list("{\nenviron;\nmalloc;\n};\n");
        // Relative relocations, and others against symbols of the list: bound inside.
        let good = shared_object(
            &[(8, ""), (6, "environ"), (8, "")],
            &[(7, "malloc")],
            &[],
            false,
        );
        let said = libc_so_binds_inside(&good, &list).unwrap();
        assert!(said.contains("2 relocations against symbols"), "{said}");
        assert!(
            said.contains("1 R_X86_64_GLOB_DAT") && said.contains("1 R_X86_64_JUMP_SLOT"),
            "{said}"
        );
        // Against a symbol outside the list, in either table.
        for file in [
            shared_object(&[(6, "environ"), (6, "foo")], &[], &[], false),
            shared_object(&[], &[(7, "malloc"), (7, "foo")], &[], false),
        ] {
            let e = libc_so_binds_inside(&file, &list).unwrap_err();
            assert!(e.contains("foo") && e.contains("dynamic.list"), "{e}");
            assert!(!e.contains("environ") && !e.contains("malloc"), "{e}");
        }
        // Against no symbol at all, and not relative (a thread-local's, say).
        let e =
            libc_so_binds_inside(&shared_object(&[(16, "")], &[], &[], false), &list).unwrap_err();
        assert!(e.contains("R_X86_64_DTPMOD64"), "{e}");
        // A needed library; text relocations.
        let e = libc_so_binds_inside(&shared_object(&[], &[], &["libgcc_s.so.1"], false), &list)
            .unwrap_err();
        assert!(
            e.contains("DT_NEEDED") && e.contains("libgcc_s.so.1"),
            "{e}"
        );
        let e = libc_so_binds_inside(&shared_object(&[], &[], &[], true), &list).unwrap_err();
        assert!(e.contains("DT_TEXTREL"), "{e}");
        // No ELF file.
        assert!(libc_so_binds_inside(b"not an elf", &list).is_err());
    }

    /// The made-up file `file` with every entry of its dynamic section that has the tag
    /// `tag` given a tag no reader knows: the table that entry names is then not found.
    fn without_tag(mut file: Vec<u8>, tag: u64) -> Vec<u8> {
        // The dynamic section is the second program header's (`shared_object`).
        let word =
            |file: &[u8], at: usize| u64::from_le_bytes(file[at..at + 8].try_into().unwrap());
        let (at, len) = (
            word(&file, 64 + 56 + 8) as usize,
            word(&file, 64 + 56 + 32) as usize,
        );
        let mut found = false;
        for entry in (at..at + len).step_by(16) {
            if word(&file, entry) == tag {
                file[entry..entry + 8].copy_from_slice(&0x6000_0000u64.to_le_bytes());
                found = true;
            }
        }
        assert!(found, "no entry with the tag {tag}");
        file
    }

    /// The 7.7 fix wave (Task 6's review, m4): the check has a lower bound. `libc.so` always
    /// has relative relocations (plain or packed) and relocations against the list's symbols
    /// (`environ` at least), so a file in which the reader finds none of one kind is a file
    /// whose tables it did not find, and "everything binds inside" would be said of nothing.
    #[test]
    fn a_table_that_was_not_found_fails_the_check() {
        use crate::pie::testing::shared_object;
        let list = dynamic_list("{\nenviron;\nmalloc;\n};\n");
        let good = shared_object(&[(8, ""), (6, "environ")], &[(7, "malloc")], &[], false);
        assert!(libc_so_binds_inside(&good, &list).is_ok());
        // Neither relocation table is found (`DT_RELA` 7, `DT_JMPREL` 23): the packed
        // relative ones are, and nothing against a symbol.
        let no_tables = without_tag(without_tag(good.clone(), 7), 23);
        let e = libc_so_binds_inside(&no_tables, &list).unwrap_err();
        assert!(
            e.contains("libc_so_binds_inside") && e.contains("no relocation against a symbol"),
            "{e}"
        );
        // No relative relocation of either kind: none in `DT_RELA`, and the packed ones'
        // size (`DT_RELRSZ` 35) is not found.
        let symbols_only = shared_object(&[(6, "environ")], &[(7, "malloc")], &[], false);
        assert!(libc_so_binds_inside(&symbols_only, &list).is_ok());
        let e = libc_so_binds_inside(&without_tag(symbols_only, 35), &list).unwrap_err();
        assert!(
            e.contains("libc_so_binds_inside") && e.contains("no relative relocation"),
            "{e}"
        );
        // Packed relative ones alone count as relative (the built `libc.so` has only those).
        let packed = shared_object(&[(6, "environ")], &[], &[], false);
        let said = libc_so_binds_inside(&packed, &list).unwrap();
        assert!(said.contains("0 relative and 3 words of packed"), "{said}");
        // A file with a dynamic section and nothing in it.
        let empty = without_tag(shared_object(&[], &[], &[], false), 35);
        assert!(libc_so_binds_inside(&empty, &list).is_err());
    }
}
