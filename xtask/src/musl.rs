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

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::doctor::{C_TARGET, CLANG, LlvmTools};
use crate::std_toolchain;

/// The vendored release, relative to the repository root.
pub const SOURCE: &str = "third_party/musl";
/// The sysroot and its build folder, relative to the repository root.
pub const OUT: &str = "target/musl";
/// musl's name for the architecture.
const ARCH: &str = "x86_64";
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

/// A built sysroot.
pub struct Sysroot {
    /// Its folder (`target/musl`).
    pub dir: PathBuf,
    /// The headers C programs compile against.
    pub include: PathBuf,
    /// `libc.a`.
    pub libc: PathBuf,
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
pub fn sources(tree: &Path) -> Result<Vec<PathBuf>, String> {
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
        for file in files_in(&dir.join(ARCH))?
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
            let below = dir.strip_prefix(&sumi).unwrap_or(Path::new(""));
            chosen.insert((Path::new("src").join(below), stem(&file)?), rel(&file));
        }
    }
    let mut out: Vec<PathBuf> = chosen.into_values().collect();
    out.sort();
    Ok(out)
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

/// Compiles every source into `obj`, on as many threads as the Mac has cores.
fn compile_all(tree: &Path, obj: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let includes = [
        tree.join("arch").join(ARCH),
        tree.join("arch/generic"),
        obj.join("src/internal"),
        tree.join("src/include"),
        tree.join("src/internal"),
        obj.join("include"),
        tree.join("include"),
    ];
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
                    cmd.arg(format!("--target={C_TARGET}")).args(CFLAGS);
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

/// Builds the sysroot into `out` (`target/musl`) from the vendored release, unless the stamp
/// says it is built from the same inputs already.
pub fn build(out: &Path) -> Result<Sysroot, String> {
    let root = crate::workspace_root();
    let tree = root.join(SOURCE);
    let tools = LlvmTools::find()?;
    let clang = output(Command::new(CLANG).arg("--version"))?;
    let salt = format!(
        "{C_TARGET} {}\n{clang}\n{}",
        CFLAGS.join(" "),
        include_str!("musl.rs")
    );
    let hash = format!(
        "{:016x}",
        std_toolchain::tree_hash("musl", &salt, &root, std::slice::from_ref(&tree))?
    );
    let sysroot = Sysroot {
        dir: out.to_owned(),
        include: out.join("include"),
        libc: out.join("lib/libc.a"),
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
    let arch = tree.join("arch").join(ARCH);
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

    let sources = sources(&tree)?;
    let names: Vec<String> = sources.iter().map(|s| object_name(s)).collect();
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        return Err("two musl sources would make the same archive member".into());
    }
    compile_all(&tree, &obj, &sources)?;

    mkdir(&out.join("lib"))?;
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
        "xtask: musl {} built: {} objects in {}",
        read(&tree.join("VERSION"))?.trim(),
        names.len(),
        sysroot.libc.display()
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
        if let Some(head) = line.strip_suffix("file format elf64-x86-64") {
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
                Some("syscall" | "sysenter") => true,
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

/// How many objects `dump` (`llvm-objdump -d` of an archive) disassembled: exactly as many as
/// the archive has members (`members`, its `llvm-ar t` listing, one a line), or an error. A
/// member objdump skipped would be one `no_raw_syscalls` never looked at.
pub fn scanned_all(dump: &str, members: &str) -> Result<usize, String> {
    let objects = dump
        .lines()
        .filter(|l| l.ends_with("file format elf64-x86-64"))
        .count();
    let listed = members.lines().filter(|l| !l.trim().is_empty()).count();
    if objects != listed {
        return Err(format!(
            "no_raw_syscalls: llvm-objdump disassembled {objects} of libc.a's {listed} members"
        ));
    }
    Ok(objects)
}

/// Checks a built `libc.a`: `no_raw_syscalls` (invariant T5), that it calls
/// `__sumi_syscall`, and that it defines `malloc` and `__libc_start_main`. A summary if so.
pub fn check(sysroot: &Sysroot) -> Result<String, String> {
    let tools = LlvmTools::find()?;
    let dump = output(
        Command::new(&tools.objdump)
            .args(["-d", "--no-show-raw-insn"])
            .arg(&sysroot.libc),
    )?;
    let members = output(Command::new(&tools.ar).arg("t").arg(&sysroot.libc))?;
    let objects = scanned_all(&dump, &members)?;
    let raw = raw_syscalls(&dump);
    if !raw.is_empty() {
        return Err(format!(
            "no_raw_syscalls: {} instructions in libc.a enter the kernel themselves (only __sumi_syscall may):\n{}",
            raw.len(),
            raw.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
        ));
    }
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
    write(&c, PROBE)?;
    output(
        Command::new(CLANG)
            .arg(format!("--target={C_TARGET}"))
            .args(["-std=c99", "-nostdinc", "-ffreestanding", "-fsyntax-only"])
            .arg("-isystem")
            .arg(&sysroot.include)
            .arg(&c),
    )
    .map_err(|e| format!("the sysroot's headers: {e}"))?;
    Ok(format!(
        "no_raw_syscalls: no object of {objects} enters the kernel itself; {callers} call __sumi_syscall; malloc and __libc_start_main are defined; the headers compile"
    ))
}

#[cfg(test)]
mod tests {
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
        assert_eq!(scanned_all(dump, "src_a.o\nsrc_b.o\n"), Ok(2));
        let e = scanned_all(dump, "src_a.o\nsrc_b.o\nsrc_c.o\n").unwrap_err();
        assert!(e.contains("2 of libc.a's 3 members"), "{e}");
        assert!(scanned_all("", "src_a.o\n").is_err());
        assert!(scanned_all(dump, "src_a.o\n").is_err());
    }
}
