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
//! [`check`] then compiles the test sources of `user/c/tcctest` with the Mac's build and runs
//! the layout checks on what it wrote ([`CHECKS`]). `cargo xtask tcc` builds both and checks;
//! `cargo xtask test` runs the check once, after musl's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::doctor::{CLANG, LlvmTools};
use crate::musl::Sysroot;

/// TCC's vendored source, relative to the repository root.
pub const SOURCE: &str = "third_party/tcc";
/// Where TCC is built, relative to the repository root.
pub const OUT: &str = "target/tcc";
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
/// What TCC says of `-run` when it is not built in: the text the fude-tcc boot looks for.
pub const RUN_REFUSED: &str = "-run is not available in a cross compiler";
/// The checks [`check`] makes, by name; each is named in its own error (invariant T8).
pub const CHECKS: [&str; 6] = [
    "tcc_imports_nothing_for_run",
    "tcc_program_is_dynamic",
    "tcc_library_is_a_library",
    "tcc_program_has_no_copy_relocation",
    "tcc_compiles_forty_headers",
    "tcc_refuses_run",
];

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
}

/// The clang command that compiles TCC for Sumi into the object `out`: one unit, `tcc.c`
/// (`ONE_SOURCE`), with Sumi's `config.h` found first (`-I third_party/tcc/sumi`), against
/// musl's headers in `sysroot` and `sumi-posix`'s, with the C programs' flags.
pub fn compile_command(root: &Path, sysroot: &Sysroot, out: &Path) -> Command {
    let sumi = root.join(SUMI);
    let source = root.join(SOURCE);
    let (sumi, source_dir) = (sumi.to_string_lossy(), source.to_string_lossy());
    let posix = root.join(crate::c::POSIX_INCLUDE);
    crate::c::compile_command(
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
pub fn host_compile_command(root: &Path, out: &Path) -> Result<Command, String> {
    let source = root.join(SOURCE);
    let mut cmd = Command::new(CLANG);
    // `-Wno-pointer-sign`: upstream's fold of an x86 `long double` constant on an AArch64
    // host (`tccgen.c`, the "quad -> extended" case, compiled only in a cross build there)
    // passes a `char *` where `unsigned char *` is declared. Upstream's code, left as it is.
    cmd.args(["-O2", "-DONE_SOURCE=1", "-Wno-pointer-sign"])
        .arg("-I")
        .arg(root.join(SUMI))
        .arg("-I")
        .arg(&source)
        .arg(sysroot_define(&root.join(OUT).join("root"))?)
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

/// Builds TCC for Sumi, `libtcc1.a` and TCC for the Mac, and stages the Mac build's root
/// (`target/tcc/root/sys/`: `lib/{libc.so,crt1.o,crti.o,crtn.o}`, `lib/tcc/{libtcc1.a,include/}`,
/// `include/` with musl's headers and `sumi-posix`'s) from musl's `sysroot`. The three
/// compiles run at once. TCC for Sumi is checked as a dynamic program.
pub fn build(root: &Path, sysroot: &Sysroot) -> Result<Built, String> {
    let out = root.join(OUT);
    let built = Built {
        tcc: out.join("tcc"),
        libtcc1: out.join("libtcc1.a"),
        include: root.join(SOURCE).join("include"),
        host: out.join("host/tcc"),
        host_root: out.join("root"),
    };
    let host_cmd = host_compile_command(root, &built.host)?;
    let obj = out.join("obj");
    mkdir(&obj)?;
    mkdir(&out.join("host"))?;
    let tools = LlvmTools::find()?;
    println!("xtask: building tcc into {}", out.display());

    let tcc_o = obj.join("tcc.o");
    let lib = root.join(SOURCE).join("lib");
    let posix = root.join(crate::c::POSIX_INCLUDE);
    let members: Vec<PathBuf> = LIBTCC1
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
            LIBTCC1.iter().zip(&members).try_for_each(|(name, object)| {
                output(&mut crate::c::compile_command(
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

    let _ = fs::remove_file(&built.libtcc1);
    output(
        Command::new(&tools.ar)
            .args(["--format=gnu", "rcs"])
            .arg(&built.libtcc1)
            .args(&members),
    )
    .map_err(|e| format!("libtcc1.a: {e}"))?;

    let rust_lld = tools.ar.with_file_name("rust-lld");
    let linked = output(&mut crate::c::dynamic_link_command(
        &rust_lld,
        &sysroot.crt,
        &[tcc_o],
        &[],
        &sysroot.libc_so,
        &built.tcc,
    ));
    if let Err(e) = linked {
        let _ = fs::remove_file(&built.tcc);
        return Err(format!("tcc for Sumi: {e}"));
    }
    let elf = fs::read(&built.tcc).map_err(|e| format!("{}: {e}", built.tcc.display()))?;
    crate::pie::check_layout_dynamic(&elf).map_err(|e| format!("{}: {e}", built.tcc.display()))?;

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

/// Checks what [`build`] made ([`CHECKS`], every one, in order); a summary if all hold, else
/// every failure, one line each, by the check's name:
///
/// - `tcc_imports_nothing_for_run`: `target/tcc/tcc` imports none of [`NOT_IMPORTED`] (patch
///   1, on the build that runs on Sumi; the Mac build is never native, so its refusal of `-run`
///   shows nothing of it);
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
///   `libc.so`, is `ET_DYN` and its dynamic table holds no `R_X86_64_COPY` (ruling 78-D12);
/// - `tcc_compiles_forty_headers`: `forty.c` compiles with `-c` (risk 1);
/// - `tcc_refuses_run`: the Mac's build with `-run` fails with [`RUN_REFUSED`].
pub fn check(root: &Path, built: &Built) -> Result<String, String> {
    let tools = LlvmTools::find()?;
    let tests = root.join(TESTS);
    let scratch = root.join(OUT).join("check");
    if scratch.exists() {
        fs::remove_dir_all(&scratch)
            .map_err(|e| format!("cannot remove {}: {e}", scratch.display()))?;
    }
    mkdir(&scratch)?;

    // Compiles `source` of the tests with the Mac's build and `args` into `out` in the
    // scratch folder; the file's bytes.
    let tcc = |args: &[&str], source: &str, out: &str| {
        let path = scratch.join(out);
        output(
            host(built)
                .args(args)
                .arg("-o")
                .arg(&path)
                .arg(tests.join(source)),
        )?;
        fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let checks: [&dyn Fn() -> Result<(), String>; 6] = [
        &|| {
            let undefined = undefined_names(&tools.nm, &built.tcc)?;
            match imports_for_run(&undefined) {
                None => Ok(()),
                Some(name) => Err(format!(
                    "{} imports {name}: TCC is built with -run (TCC_IS_NATIVE)",
                    built.tcc.display()
                )),
            }
        },
        &|| {
            let hello = tcc(&[], "hello.c", "hello")?;
            crate::pie::check_layout_dynamic(&hello).map_err(|e| format!("hello.c {e}"))?;
            no_text_relocation(&hello, "hello.c")?;
            // A constant table of a function pointer: a relocation in read-only data, which
            // must land in the RELRO run, not in a read-only segment.
            let relro = tcc(&[], "relro.c", "relro")?;
            crate::pie::check_layout_dynamic(&relro).map_err(|e| format!("relro.c {e}"))?;
            no_text_relocation(&relro, "relro.c")
        },
        &|| {
            let library = tcc(&["-shared"], "t.c", "t.so")?;
            crate::pie::check_layout_library(&library).map_err(|e| format!("t.c -shared {e}"))?;
            no_text_relocation(&library, "t.c -shared")?;
            // TCC's own object alone: no start file or library brings a `.note.GNU-stack`,
            // so only patch 3 gives it the header.
            let bare = tcc(&["-shared", "-nostdlib"], "t.c", "t0.so")?;
            crate::pie::check_layout_library(&bare)
                .map_err(|e| format!("t.c -shared -nostdlib {e}"))?;
            no_text_relocation(&bare, "t.c -shared -nostdlib")
        },
        &|| {
            let env = tcc(&[], "env.c", "env")?;
            let kind = sumi_elf::layout::headers(&env)
                .map_err(|e| format!("env.c {e}"))?
                .kind;
            if kind != sumi_elf::layout::ET_DYN {
                return Err(format!(
                    "env.c is not position-independent (e_type {kind}, not ET_DYN)"
                ));
            }
            let table = crate::pie::dynamic_table(&env).map_err(|e| format!("env.c {e}"))?;
            match table.symbolic.iter().find(|(kind, _)| *kind == R_COPY) {
                None => Ok(()),
                Some((_, name)) => Err(format!(
                    "env.c has a copy relocation (R_X86_64_COPY) against {name}"
                )),
            }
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
         relocation, forty headers compile, -run refused ({})",
        built.tcc.display(),
        NOT_IMPORTED.join(", "),
        CHECKS.join(", ")
    ))
}

/// `R_X86_64_COPY`.
const R_COPY: u32 = 5;

/// An error if the dynamic file `elf` (`what`) has a relocation in a read-only segment
/// (`DT_TEXTREL`, or `DF_TEXTREL` in `DT_FLAGS`): its loader would have to write code or
/// read-only data (Task 9's review, m3).
fn no_text_relocation(elf: &[u8], what: &str) -> Result<(), String> {
    let table = crate::pie::dynamic_table(elf).map_err(|e| format!("{what} {e}"))?;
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
        for file in ["tcc.h", "libtcc.c", "tccelf.c"] {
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
        let listed = listed_patches(&fs::read_to_string(root.join("SUMI.md")).expect("SUMI.md"));
        assert_eq!(
            regions, listed,
            "the CONFIG_TCC_SUMI regions of tcc.h, libtcc.c and tccelf.c, by patch number, \
             against the numbered patches of SUMI.md"
        );
        assert_eq!(
            listed,
            (1..=listed.len() as u32).collect::<Vec<_>>(),
            "numbered from 1"
        );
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

    #[test]
    fn run_imports_are_found() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(imports_for_run(&names(&["printf", "malloc"])), None);
        assert_eq!(
            imports_for_run(&names(&["printf", "mprotect"])),
            Some("mprotect")
        );
        assert_eq!(imports_for_run(&names(&["dlopen"])), Some("dlopen"));
    }
}
