//! The second toolchain, for `std` programs (consoles spec §15.2, plan 7b Task 4): the pinned
//! nightly (`third_party/rust-std-sumi/NIGHTLY`) with Sumi's overlay laid over a copy of its
//! library sources, and the build of `user-std/` with it for `x86_64-unknown-sumi`.
//!
//! [`ensure`] makes the copy once per overlay: `target/sumi/toolchain/<nightly>-<hash>/`, the
//! nightly's whole sysroot cloned (`cp -c` on APFS; a plain copy, about 514 MB, elsewhere),
//! with Sumi's five crates beside the library (`lib/rustlib/src/rust/sumi/`, the repository's
//! layout, under a generated workspace manifest), `files/` laid over the library and
//! `patches/` applied to it. A copied `rustc` finds its sysroot next to itself, so
//! `-Zbuild-std` builds the overlaid sources. The hash covers everything laid in, so an edit
//! to the overlay or to one of the crates makes a fresh copy (the stale one is removed).
//!
//! xtask never runs `rustup` to install anything: without the nightly (or its `rust-src`) it
//! fails with the command that installs it.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::doctor::{CLANG, LlvmTools};

/// The overlay, relative to the repository root.
const OVERLAY: &str = "third_party/rust-std-sumi";
/// The repository's crates `std` depends on, by their paths in the repository (the copy keeps
/// them under the same paths below `lib/rustlib/src/rust/sumi/`).
const CRATES: [&str; 5] = [
    "crates/sumi-abi",
    "crates/sumi-proto",
    "user/sumi-sys",
    // The start's self-relocation and `Command::spawn`'s header check (phase 7.5b Task 3).
    "crates/sumi-elf",
    // The client of `netd` and `dnsd` behind `std::net` (phase 11 milestone 5).
    "crates/sumi-net",
];
/// The library sources in a sysroot.
const LIBRARY: &str = "lib/rustlib/src/rust/library";
/// Where the crates go in the copy, beside the library.
const SUMI_CRATES: &str = "lib/rustlib/src/rust/sumi";
/// The stamp a finished copy holds.
const DONE: &str = ".done";

/// A ready copy of the nightly with Sumi's overlay.
pub struct Toolchain {
    pub guest: crate::guest::Guest,
    /// The nightly's name (`nightly-2026-12-01`), for `rustup run`.
    pub nightly: String,
    /// The copy's sysroot.
    pub sysroot: PathBuf,
}

impl Toolchain {
    /// The copy's `rustc`.
    pub fn rustc(&self) -> PathBuf {
        self.sysroot.join("bin/rustc")
    }
}

/// The command that installs `nightly` the way Sumi needs it.
fn install_command(nightly: &str) -> String {
    format!("rustup toolchain install {nightly} --profile minimal --component rust-src")
}

/// Runs `cmd`; its standard output, trimmed, if it succeeds.
fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Runs `cmd`; an error naming it if it fails.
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

/// The pinned nightly (`NIGHTLY`) and its sysroot, if it is installed with its library
/// sources (`rust-src`); otherwise an error with the command that installs it. Also
/// `cargo xtask doctor`'s check.
pub fn find_nightly(root: &Path) -> Result<(String, PathBuf), String> {
    let pinned = root.join(OVERLAY).join("NIGHTLY");
    let nightly = fs::read_to_string(&pinned)
        .map_err(|e| format!("cannot read {}: {e}", pinned.display()))?
        .trim()
        .to_owned();
    let rustup = |args: &[&str]| {
        let mut cmd = Command::new("rustup");
        cmd.arg("run").arg(&nightly).args(args);
        output(&mut cmd)
    };
    rustup(&["rustc", "--version"]).map_err(|e| {
        format!(
            "the pinned nightly {nightly} is not installed ({e}); install it: {}",
            install_command(&nightly)
        )
    })?;
    let sysroot = PathBuf::from(rustup(&["rustc", "--print", "sysroot"])?);
    if !sysroot.join(LIBRARY).join("std/src/lib.rs").is_file() {
        return Err(format!(
            "{nightly} has no library sources (rust-src); install them: {}",
            install_command(&nightly)
        ));
    }
    Ok((nightly, sysroot))
}

/// Makes (or finds) the copy of the pinned nightly with Sumi's overlay.
pub fn ensure_for(root: &Path, guest: crate::guest::Guest) -> Result<Toolchain, String> {
    prepare(root, guest, None)
}

/// Resolve the same overlay for an offline build-plan probe. A cold probe
/// must neither evict a cached toolchain nor publish a new one. The caller
/// keeps the private scratch directory alive through Cargo resolution.
pub(crate) fn for_preflight(
    root: &Path,
    guest: crate::guest::Guest,
    scratch: &tempfile::TempDir,
) -> Result<Toolchain, String> {
    prepare(root, guest, Some(scratch.path()))
}

fn prepare(
    root: &Path,
    guest: crate::guest::Guest,
    scratch: Option<&Path>,
) -> Result<Toolchain, String> {
    let overlay = root.join(OVERLAY);
    let (nightly, sysroot) = find_nightly(root)?;

    let mut inputs = vec![overlay.clone()];
    inputs.extend(CRATES.iter().map(|c| root.join(c)));
    // The manifest the copy's crates workspace gets is made from the root manifest, which is no
    // input directory, so it goes into the hash as text.
    let manifest = crates_manifest(
        &fs::read_to_string(root.join("Cargo.toml"))
            .map_err(|e| format!("cannot read the root Cargo.toml: {e}"))?,
    )?;
    let hash = tree_hash(&nightly, &manifest, root, &inputs)?;
    let parent = root.join(match guest {
        crate::guest::Guest::X86 => "target/sumi/toolchain",
        crate::guest::Guest::Arm => "target/sumi/aarch64/toolchain",
    });
    // GPU checks and desktop boots have separate image locks but share
    // this sysroot. Serialize construction before checking the stamp.
    let _build = if scratch.is_none() {
        Some(crate::lock_dir(parent.with_file_name("toolchain-lock"))?)
    } else {
        None
    };
    let cached = parent.join(format!("{nightly}-{hash:016x}"));
    if cached.join(DONE).is_file() {
        return Ok(Toolchain {
            guest,
            nightly,
            sysroot: cached,
        });
    }
    let copy = if let Some(dir) = scratch {
        dir.join("sysroot")
    } else {
        // Only a real build can retire stale or incomplete copies.
        fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        for entry in fs::read_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))? {
            let path = entry
                .map_err(|e| format!("{}: {e}", parent.display()))?
                .path();
            fs::remove_dir_all(&path)
                .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        }
        cached
    };
    println!("xtask: making the std toolchain {}", copy.display());
    copy_tree(&sysroot, &copy)?;

    // Sumi's crates, as laid out in the repository, under a workspace that gives them what
    // they inherit (`version`, `edition`, `license`) from the root manifest.
    let crates = copy.join(SUMI_CRATES);
    for c in CRATES {
        let to = crates.join(c);
        fs::create_dir_all(to.parent().expect("a crate path has a parent"))
            .map_err(|e| format!("{}: {e}", to.display()))?;
        copy_tree(&root.join(c), &to)?;
    }
    fs::write(crates.join("Cargo.toml"), &manifest)
        .map_err(|e| format!("{}: {e}", crates.display()))?;

    let library = copy.join(LIBRARY);
    lay_files(&overlay.join("files"), &library)?;
    apply_patches(&overlay.join("patches"), &library)?;
    fs::write(copy.join(DONE), "").map_err(|e| format!("{}: {e}", copy.display()))?;
    Ok(Toolchain {
        guest,
        nightly,
        sysroot: copy,
    })
}

/// Copies the directory `from` to `to` (which must not exist): cloned with `cp -c` where the
/// file system can (APFS), else a plain copy, which it says.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    let cloned = Command::new("cp")
        .arg("-cR")
        .arg(from)
        .arg(to)
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("failed to run cp: {e}"))?;
    if cloned.success() {
        return Ok(());
    }
    println!(
        "xtask: cannot clone {} (not APFS?): copying it instead",
        from.display()
    );
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| format!("cannot remove {}: {e}", to.display()))?;
    }
    run(Command::new("cp").arg("-R").arg(from).arg(to))
}

/// The manifest of the workspace Sumi's crates sit in, in the copy: those crates as members,
/// and the root manifest's `[workspace.package]` table (`root_manifest`), which they inherit
/// from.
fn crates_manifest(root_manifest: &str) -> Result<String, String> {
    let mut lines = root_manifest
        .lines()
        .skip_while(|l| l.trim() != "[workspace.package]");
    let header = lines
        .next()
        .ok_or("the root Cargo.toml has no [workspace.package]")?;
    let table: Vec<&str> = lines
        .take_while(|l| !l.trim_start().starts_with('['))
        .collect();
    let members: Vec<String> = CRATES.iter().map(|c| format!("\"{c}\"")).collect();
    Ok(format!(
        "# Made by xtask (std_toolchain.rs): Sumi's crates that std depends on.\n[workspace]\nresolver = \"3\"\nmembers = [{}]\n\n{header}\n{}\n",
        members.join(", "),
        table.join("\n").trim_end()
    ))
}

/// Copies every file under `files` to the same path under `library`, where none may exist
/// yet (the overlay only adds files; changes to existing ones are patches).
fn lay_files(files: &Path, library: &Path) -> Result<(), String> {
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = files.join(&rel);
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let rel = rel.join(entry.file_name());
            let kind = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
            if kind.is_dir() {
                stack.push(rel);
                continue;
            }
            let to = library.join(&rel);
            if to.exists() {
                return Err(format!(
                    "the overlay's {} would replace a library file: make it a patch",
                    rel.display()
                ));
            }
            fs::create_dir_all(to.parent().expect("a file has a parent"))
                .map_err(|e| format!("{}: {e}", to.display()))?;
            fs::copy(entry.path(), &to).map_err(|e| format!("{}: {e}", to.display()))?;
        }
    }
    Ok(())
}

/// Applies every `*.patch` in `patches`, in name order, with `git apply` inside `library`.
/// The copy lies inside the repository's `target/`: `GIT_CEILING_DIRECTORIES` keeps git from
/// finding the repository, so the patch's paths are taken from `library` (in a repository git
/// would take them from its root and skip the files outside the current directory).
pub(crate) fn apply_patches(patches: &Path, library: &Path) -> Result<(), String> {
    let mut names: Vec<PathBuf> = fs::read_dir(patches)
        .map_err(|e| format!("{}: {e}", patches.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "patch"))
        .collect();
    names.sort();
    let ceiling = library.parent().expect("the library has a parent");
    for patch in names {
        run(Command::new("git")
            .current_dir(library)
            .env("GIT_CEILING_DIRECTORIES", ceiling)
            .args(["apply", "--whitespace=nowarn"])
            .arg(&patch))
        .map_err(|e| format!("cannot apply {}: {e}", patch.display()))?;
    }
    Ok(())
}

/// A 64-bit FNV-1a hash over `nightly`, the generated crates manifest `manifest` and every
/// file under `inputs` (their paths relative to `root`, lengths and bytes, in path order), so
/// any change to what the copy is made from names a new copy. The musl sysroot's stamp uses it
/// too (`musl::build`), with its own two strings in place of the nightly and the manifest.
pub fn tree_hash(
    nightly: &str,
    manifest: &str,
    root: &Path,
    inputs: &[PathBuf],
) -> Result<u64, String> {
    let mut files = Vec::new();
    for input in inputs {
        let mut stack = vec![input.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
                let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    let mut h = Fnv::new();
    h.write(nightly.as_bytes());
    h.write(&[0]);
    h.write(manifest.as_bytes());
    for path in files {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        h.write(rel.to_string_lossy().as_bytes());
        h.write(&[0]);
        h.write(&(bytes.len() as u64).to_le_bytes());
        h.write(&bytes);
    }
    Ok(h.0)
}

/// 64-bit FNV-1a: stable across Rust releases, unlike `DefaultHasher`.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// The cargo command that builds `user-std/` with `toolchain` for `x86_64-unknown-sumi`,
/// release, without debuginfo, into `target/user-std` (position-independent, linked by
/// `user-std.ld`); the caller adds what to build. The compilers, archivers and flags that a
/// developer set for the `cc` crate do not reach it, as they do an app that `cargo sumi` builds.
fn cargo_build(root: &Path, toolchain: &Toolchain) -> Result<Command, String> {
    let mut cmd = build_command(
        root,
        toolchain,
        Path::new("user-std/Cargo.toml"),
        &toolchain.guest.cargo_dir("target/user-std"),
    )?;
    for name in other_c_variables(toolchain.guest) {
        cmd.env_remove(name);
    }
    Ok(cmd)
}

/// What the `cc` crate reads to compile the C and assembly of a crate's build script (`ring`'s:
/// `third_party/ring/SUMI.md`) for `<arch>-unknown-sumi`: the compiler, its flags and the
/// archiver. The Mac's clang knows no Sumi, so it compiles for [`Guest::c_target`], as it does
/// Sumi's other C (`crate::c`). `-U__musl__`: where that is defined, clang's own `<stddef.h>`
/// looks for the system's, which a freestanding build does not have.
/// `-fstack-clash-protection`: a function with a large frame touches each page of it in turn,
/// so the guard page below the stack cannot be jumped over (invariant M10). clang drops that
/// flag for targets it does not support it on (`-none-elf`, say) with only a warning, which
/// cargo hides: `-Werror=unused-command-line-argument` makes that an error. No red zone on x86,
/// as in Sumi's Rust target.
///
/// [`Guest::c_target`]: crate::guest::Guest::c_target
pub fn c_compiler(guest: crate::guest::Guest, tools: &LlvmTools) -> Vec<(String, OsString)> {
    let mut flags = format!(
        "--target={} -U__musl__ -ffreestanding -fPIC -fstack-clash-protection -Werror=unused-command-line-argument",
        guest.c_target()
    );
    if guest == crate::guest::Guest::X86 {
        flags.push_str(" -mno-red-zone");
    }
    let name = |var: &str| format!("{var}_{}_unknown_sumi", guest.name());
    vec![
        (name("CC"), CLANG.into()),
        (name("CFLAGS"), flags.into()),
        (name("AR"), tools.ar.clone().into()),
    ]
}

/// The other variables with which the `cc` crate (1.11.3, `target_envs`) could change `ring`'s
/// build, and which a developer may have set: it adds up the flags of a name's four forms, and
/// takes a program from the first form there is, the one with hyphens.
fn other_c_variables(guest: crate::guest::Guest) -> Vec<String> {
    let arch = guest.name();
    let mut names = vec![
        "CRATE_CC_NO_DEFAULTS".into(),
        // The one name whose form with underscores `c_compiler` does not set.
        format!("ARFLAGS_{arch}_unknown_sumi"),
    ];
    for var in ["CC", "CFLAGS", "AR", "ARFLAGS"] {
        names.extend([
            format!("{var}_{arch}-unknown-sumi"),
            format!("TARGET_{var}"),
            var.into(),
        ]);
    }
    names
}

/// The cargo command that builds the workspace or package of `manifest` with `toolchain` into
/// `output`, as [`cargo_build`] builds `user-std/`; an error if the LLVM tools are missing
/// ([`c_compiler`]).
pub(crate) fn build_command(
    root: &Path,
    toolchain: &Toolchain,
    manifest: &Path,
    output: &Path,
) -> Result<Command, String> {
    let script = root.join(OVERLAY).join("user-std.ld");
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root)
        .args(["run", &toolchain.nightly, "cargo", "build"])
        // Cargo loads a `.json` target only with it (plan 7b ruling G1).
        .arg("-Zjson-target-spec")
        .args([
            "-Zbuild-std=std,panic_abort",
            "-Zbuild-std-features=compiler-builtins-mem",
        ])
        .args(["--release", "--target"])
        .arg(format!(
            "{OVERLAY}/{}-unknown-sumi.json",
            toolchain.guest.name()
        ))
        .arg("--manifest-path")
        .arg(manifest)
        .arg("--target-dir")
        .arg(output)
        .env("RUSTC", toolchain.rustc())
        // Position-independent programs (the target's `pie`) pack the relative relocations
        // their start applies (`DT_RELR`), as `sumi-rt`'s do (phase 7.5b Task 3).
        .env(
            "RUSTFLAGS",
            format!(
                "-C link-arg=-T{} -C link-arg=-zpack-relative-relocs",
                script.display()
            ),
        )
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        .env("CARGO_PROFILE_RELEASE_STRIP", "debuginfo")
        .envs(c_compiler(toolchain.guest, &LlvmTools::find()?))
        // The stable toolchain's, from `cargo xtask`: not for this cargo.
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    Ok(cmd)
}

/// Builds the `std` programs `packages` (`(package, bin)` pairs) of `user-std/` for
/// `x86_64-unknown-sumi` (see [`cargo_build`]), and then the libraries `libs` (the crates of
/// its `default-members`, [`library_packages`]; ruling H18: a library nothing on the target
/// uses would otherwise first be built for it by the task that uses it); returns the folder
/// the ELFs are in.
pub fn build(
    root: &Path,
    toolchain: &Toolchain,
    packages: &[(&str, &str)],
    libs: &[String],
    image: crate::image::Ramdisk,
) -> Result<PathBuf, String> {
    let mut cmd = cargo_build(root, toolchain)?;
    if crate::sdk::acceptance::enabled() && packages.contains(&("appd", "appd")) {
        cmd.args(["--features", "appd/application-check"]);
    }
    if image == crate::image::Ramdisk::Desktop && packages.contains(&("windowd", "windowd")) {
        cmd.args(["--features", "windowd/desktop-tests,dispd/desktop-tests,appd/desktop-tests"]);
    }
    if image == crate::image::Ramdisk::Terminal && packages.contains(&("appd", "appd")) {
        cmd.args(["--features", "appd/desktop-tests"]);
    }
    let mut names: Vec<&str> = packages.iter().map(|&(p, _)| p).collect();
    names.sort_unstable();
    names.dedup();
    for p in names {
        cmd.args(["-p", p]);
    }
    for &(_, bin) in packages {
        cmd.args(["--bin", bin]);
    }
    run(&mut cmd)?;
    if !libs.is_empty() {
        let mut cmd = cargo_build(root, toolchain)?;
        for p in libs {
            cmd.args(["-p", p]);
        }
        cmd.arg("--lib");
        run(&mut cmd)?;
    }
    Ok(root
        .join(toolchain.guest.cargo_dir("target/user-std"))
        .join(format!("{}-unknown-sumi/release", toolchain.guest.name())))
}

/// Where Fude and brush are built for Sumi: `target/fude-sumi`, its own `std` build (plan 7e).
const FUDE_TARGET_DIR: &str = "target/fude-sumi";
/// What `cargo xtask fude-check` checks for Sumi, in `third_party/brush` (plan 7e Task 1):
/// brush's `sumi` platform branch and the builtins Fude uses.
const FUDE_CHECK_PACKAGES: [&str; 2] = ["brush-core", "brush-builtins"];
/// The `RUSTFLAGS` of every Sumi build of brush or Fude: `getrandom` (through `rand`, for
/// `$RANDOM`) has no Sumi backend of its own, and refuses an unknown OS at compile time unless
/// told which to use; Fude defines the custom one over `random_get` (ruling L2).
const FUDE_RUSTFLAGS: &str = "--cfg getrandom_backend=\"custom\"";

/// The cargo command that checks brush's crates for `x86_64-unknown-sumi` with `toolchain`
/// (`cargo xtask fude-check`): offline (every crate is in the cache, plan 7e), into
/// [`FUDE_TARGET_DIR`]. `rustup run` overrides brush's own `rust-toolchain.toml`.
fn cargo_check_brush(root: &Path, toolchain: &Toolchain) -> Command {
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root.join("third_party/brush"))
        .args(["run", &toolchain.nightly, "cargo", "check", "--offline"])
        .arg("-Zjson-target-spec")
        .args([
            "-Zbuild-std=std,panic_abort",
            "-Zbuild-std-features=compiler-builtins-mem",
        ])
        .args(["--release", "--target"])
        .arg(
            root.join(OVERLAY)
                .join(format!("{}-unknown-sumi.json", toolchain.guest.name())),
        )
        .arg("--target-dir")
        .arg(root.join(toolchain.guest.cargo_dir(FUDE_TARGET_DIR)));
    for p in FUDE_CHECK_PACKAGES {
        cmd.args(["-p", p]);
    }
    cmd.env("RUSTC", toolchain.rustc())
        .env("RUSTFLAGS", FUDE_RUSTFLAGS)
        // The stable toolchain's, from `cargo xtask`: not for this cargo.
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    cmd
}

/// Fude's manifest, relative to the repository root.
const FUDE_MANIFEST: &str = "fude/Cargo.toml";

/// The cargo command that checks Fude for `x86_64-unknown-sumi` with `toolchain` (`cargo xtask
/// fude-check`, plan 7e Task 2): as [`cargo_check_brush`], on Fude's own workspace.
fn cargo_check_fude(root: &Path, toolchain: &Toolchain) -> Command {
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root)
        .args(["run", &toolchain.nightly, "cargo", "check", "--offline"])
        .arg("-Zjson-target-spec")
        .args([
            "-Zbuild-std=std,panic_abort",
            "-Zbuild-std-features=compiler-builtins-mem",
        ])
        .args(["--release", "--target"])
        .arg(
            root.join(OVERLAY)
                .join(format!("{}-unknown-sumi.json", toolchain.guest.name())),
        )
        .arg("--manifest-path")
        .arg(root.join(FUDE_MANIFEST))
        .arg("--target-dir")
        .arg(root.join(toolchain.guest.cargo_dir(FUDE_TARGET_DIR)))
        .env("RUSTC", toolchain.rustc())
        .env("RUSTFLAGS", FUDE_RUSTFLAGS)
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    cmd
}

/// `cargo xtask fude-check`: checks that brush's crates (plan 7e Task 1) and Fude (Task 2)
/// build for Sumi.
pub fn fude_check(root: &Path, guest: crate::guest::Guest) -> Result<(), String> {
    let toolchain = ensure_for(root, guest)?;
    run(&mut cargo_check_brush(root, &toolchain))?;
    run(&mut cargo_check_fude(root, &toolchain))
}

/// The cargo command that builds Fude for `x86_64-unknown-sumi` with `toolchain` (plan 7e
/// Task 2): offline, into [`FUDE_TARGET_DIR`], position-independent by `user-std.ld` as every
/// `std` program is, with `getrandom`'s custom backend ([`FUDE_RUSTFLAGS`]). Fude is the
/// largest program a session starts, and a spawn copies the whole ELF (into the starter's
/// kernel heap, and into the child's memory), so it is built small: optimised for size, as one
/// unit, whole-program (LTO), without symbols or debuginfo (8.3 MB as `user-std`'s release
/// profile builds it; 3.3 MB so at its first build, 3.7 MB at `opt-level = "s"`).
fn cargo_build_fude(root: &Path, toolchain: &Toolchain) -> Command {
    cargo_build_small(root, toolchain, FUDE_MANIFEST, FUDE_TARGET_DIR, Some(FUDE_RUSTFLAGS))
}

/// The cargo command that builds the `std` program of `manifest` for `x86_64-unknown-sumi`
/// with `toolchain`, offline, into `target_dir`, as Fude is built ([`cargo_build_fude`]):
/// position-independent by `user-std.ld`, optimised for size, as one unit, whole-program,
/// without symbols or debuginfo; `flags` are added to `RUSTFLAGS`.
fn cargo_build_small(
    root: &Path,
    toolchain: &Toolchain,
    manifest: &str,
    target_dir: &str,
    flags: Option<&str>,
) -> Command {
    let script = root.join(OVERLAY).join("user-std.ld");
    let mut rustflags = format!(
        "-C link-arg=-T{} -C link-arg=-zpack-relative-relocs",
        script.display()
    );
    if let Some(flags) = flags {
        rustflags.push(' ');
        rustflags.push_str(flags);
    }
    let mut cmd = Command::new("rustup");
    cmd.current_dir(root)
        .args(["run", &toolchain.nightly, "cargo", "build", "--offline"])
        .arg("-Zjson-target-spec")
        .args([
            "-Zbuild-std=std,panic_abort",
            "-Zbuild-std-features=compiler-builtins-mem",
        ])
        .args(["--release", "--target"])
        .arg(
            root.join(OVERLAY)
                .join(format!("{}-unknown-sumi.json", toolchain.guest.name())),
        )
        .arg("--manifest-path")
        .arg(root.join(manifest))
        .arg("--target-dir")
        .arg(root.join(toolchain.guest.cargo_dir(target_dir)))
        .env("RUSTC", toolchain.rustc())
        .env("RUSTFLAGS", rustflags)
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z")
        .env("CARGO_PROFILE_RELEASE_LTO", "fat")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        // The stable toolchain's, from `cargo xtask`: not for this cargo.
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    cmd
}

/// kibi, the default text editor (phase 7.6; `third_party/kibi/SUMI.md`): its own manifest.
const KIBI_MANIFEST: &str = "third_party/kibi/Cargo.toml";
/// Where kibi's Sumi build goes.
const KIBI_TARGET_DIR: &str = "target/kibi";

/// The cargo command that builds kibi for Sumi, as Fude is built ([`cargo_build_small`]).
fn cargo_build_kibi(root: &Path, toolchain: &Toolchain) -> Command {
    cargo_build_small(root, toolchain, KIBI_MANIFEST, KIBI_TARGET_DIR, None)
}

/// The folder kibi's Sumi build puts its ELF, `kibi`, in.
fn kibi_out(root: &Path, guest: crate::guest::Guest) -> PathBuf {
    root.join(guest.cargo_dir(KIBI_TARGET_DIR))
        .join(format!("{}-unknown-sumi/release", guest.name()))
}

/// Builds kibi for Sumi ([`cargo_build_kibi`]); returns the folder its ELF, `kibi`, is in.
pub fn build_kibi(root: &Path, toolchain: &Toolchain) -> Result<PathBuf, String> {
    run(&mut cargo_build_kibi(root, toolchain))?;
    Ok(kibi_out(root, toolchain.guest))
}

/// `cargo xtask kibi-check`: builds kibi for Sumi (phase 7.6), to see it build without the
/// rest of the images.
pub fn kibi_check(root: &Path, guest: crate::guest::Guest) -> Result<(), String> {
    let toolchain = ensure_for(root, guest)?;
    build_kibi(root, &toolchain).map(drop)
}

/// The folder Fude's Sumi build puts its ELF in.
fn fude_out(root: &Path, guest: crate::guest::Guest) -> PathBuf {
    root.join(guest.cargo_dir(FUDE_TARGET_DIR))
        .join(format!("{}-unknown-sumi/release", guest.name()))
}

/// Builds Fude for Sumi (plan 7e Task 2; [`cargo_build_fude`]); returns the folder its ELF,
/// `fude`, is in.
pub fn build_fude(root: &Path, toolchain: &Toolchain) -> Result<PathBuf, String> {
    run(&mut cargo_build_fude(root, toolchain))?;
    Ok(fude_out(root, toolchain.guest))
}

/// The packages of the `user-std` workspace manifest `manifest`'s `default-members` (the
/// host-testable libraries), by directory name, which is the package name there. Comments
/// and blank entries are skipped; no `default-members` is none.
pub fn library_packages(manifest: &str) -> Vec<String> {
    let Some(start) = manifest
        .lines()
        .position(|l| l.trim_start().starts_with("default-members"))
    else {
        return Vec::new();
    };
    let rest: String = manifest
        .lines()
        .skip(start)
        .map(|l| l.split('#').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let Some(open) = rest.find('[') else {
        return Vec::new();
    };
    let list = &rest[open + 1..];
    let list = &list[..list.find(']').unwrap_or(list.len())];
    list.split(',')
        .map(|e| e.trim().trim_matches('"'))
        .filter(|e| !e.is_empty())
        .map(|e| e.rsplit('/').next().unwrap_or(e).to_string())
        .collect()
}

/// Whether the `user-std` workspace manifest `manifest` names host-testable crates: a
/// non-empty `default-members` (plan 7b ruling G4: without one, `cargo test` there would build
/// the target programs for the host, and an empty one is an error).
pub fn has_host_tests(manifest: &str) -> bool {
    !library_packages(manifest).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_tests_need_a_nonempty_default_members() {
        assert!(!has_host_tests("[workspace]\nmembers = [\"hello-std\"]\n"));
        assert!(!has_host_tests(
            "[workspace]\nmembers = [\"a\"]\ndefault-members = []\n"
        ));
        assert!(!has_host_tests("default-members = [\n  # none yet\n]\n"));
        assert!(has_host_tests("default-members = [\"crates/x\"]\n"));
        assert!(has_host_tests("default-members = [\n  \"crates/x\",\n]\n"));
    }

    #[test]
    fn the_libraries_built_for_the_target_are_the_default_members() {
        assert!(library_packages("[workspace]\nmembers = [\"a\"]\n").is_empty());
        assert!(library_packages("default-members = []\n").is_empty());
        assert_eq!(
            library_packages(
                "members = [\"x\", \"sumi-glyphs\"]\ndefault-members = [\"sumi-glyphs\", \"sumi-term\"]\n[profile.release]\n"
            ),
            ["sumi-glyphs", "sumi-term"]
        );
        assert_eq!(
            library_packages(
                "default-members = [\n  \"sumi-glyphs\", # text\n  # \"gone\",\n  \"crates/sumi-term\",\n]\n"
            ),
            ["sumi-glyphs", "sumi-term"]
        );
        // The real manifest names the crates this task adds, and `has_host_tests` agrees.
        let real = include_str!("../../user-std/Cargo.toml");
        assert!(has_host_tests(real));
        let libs = library_packages(real);
        assert!(
            libs.contains(&"sumi-glyphs".to_string()) && libs.contains(&"sumi-term".to_string())
        );
    }

    #[test]
    fn the_crates_manifest_inherits_the_root_package_table() {
        let root = "[workspace]\nmembers = [\"x\"]\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\n\n[profile.release]\npanic = \"abort\"\n";
        let m = crates_manifest(root).unwrap();
        assert!(
            m.contains("members = [\"crates/sumi-abi\", \"crates/sumi-proto\", \"user/sumi-sys\", \"crates/sumi-elf\", \"crates/sumi-net\"]")
        );
        assert!(m.ends_with(
            "[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\n"
        ));
        assert!(!m.contains("profile"));
        assert!(crates_manifest("[workspace]\n").is_err());
    }

    /// Phase 7.5b Task 3: `std` programs link with `user-std.ld` and pack their relative
    /// relocations (`DT_RELR`), which `std`'s start applies (`sumi_elf::reloc`), as `sumi-rt`
    /// programs do.
    #[test]
    fn std_programs_link_with_packed_relocations() {
        let root = Path::new("/repo");
        let toolchain = Toolchain {
            guest: crate::guest::Guest::X86,
            nightly: "nightly-2026-12-01".into(),
            sysroot: PathBuf::from("/repo/target/sumi/toolchain/copy"),
        };
        let cmd = cargo_build(root, &toolchain).unwrap();
        let rustflags = cmd
            .get_envs()
            .find(|(k, _)| *k == "RUSTFLAGS")
            .and_then(|(_, v)| v)
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_owned();
        assert_eq!(
            rustflags,
            "-C link-arg=-T/repo/third_party/rust-std-sumi/user-std.ld -C link-arg=-zpack-relative-relocs"
        );
    }

    /// Phase 12 part B: C and assembly in a `user-std` crate's build script (`ring`'s) are
    /// compiled as Sumi's other C is: for the guest, position-independent, with every page of a
    /// large frame touched (M10), and no flag dropped without an error.
    #[test]
    fn c_compiler_is_set_for_both_targets() {
        let tools = LlvmTools {
            ar: "/llvm/llvm-ar".into(),
            nm: "/llvm/llvm-nm".into(),
            objdump: "/llvm/llvm-objdump".into(),
        };
        let set = |guest| {
            c_compiler(guest, &tools)
                .into_iter()
                .map(|(k, v)| (k, v.into_string().unwrap()))
                .collect::<Vec<_>>()
        };
        let want = |arch: &str, flags: &str| {
            [("CC", "clang"), ("CFLAGS", flags), ("AR", "/llvm/llvm-ar")]
                .map(|(k, v)| (format!("{k}_{arch}_unknown_sumi"), v.to_string()))
        };
        assert_eq!(
            set(crate::guest::Guest::X86),
            want(
                "x86_64",
                "--target=x86_64-unknown-linux-musl -U__musl__ -ffreestanding -fPIC -fstack-clash-protection -Werror=unused-command-line-argument -mno-red-zone"
            )
        );
        assert_eq!(
            set(crate::guest::Guest::Arm),
            want(
                "aarch64",
                "--target=aarch64-unknown-linux-musl -U__musl__ -ffreestanding -fPIC -fstack-clash-protection -Werror=unused-command-line-argument"
            )
        );
        // Every `user-std` build has them.
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            let toolchain = Toolchain {
                guest,
                ..toolchain()
            };
            let cmd = cargo_build(Path::new("/repo"), &toolchain).unwrap();
            let (_, env) = parts(&cmd);
            for (key, value) in c_compiler(guest, &LlvmTools::find().unwrap()) {
                let value = value.into_string().unwrap();
                assert!(env.contains(&(key.clone(), Some(value))), "{key}: {env:?}");
            }
        }
    }

    /// No compiler, archiver or flags that a developer set for the `cc` crate reach `user-std`.
    #[test]
    fn no_other_c_settings_are_read() {
        for (guest, arch) in [
            (crate::guest::Guest::X86, "x86_64"),
            (crate::guest::Guest::Arm, "aarch64"),
        ] {
            let toolchain = Toolchain {
                guest,
                ..toolchain()
            };
            let cmd = cargo_build(Path::new("/repo"), &toolchain).unwrap();
            let (_, env) = parts(&cmd);
            for var in ["CC", "CFLAGS", "AR", "ARFLAGS"] {
                for name in [
                    format!("{var}_{arch}-unknown-sumi"),
                    format!("TARGET_{var}"),
                    var.into(),
                ] {
                    assert!(env.contains(&(name.clone(), None)), "{name}: {env:?}");
                }
            }
            for name in [
                format!("ARFLAGS_{arch}_unknown_sumi"),
                "CRATE_CC_NO_DEFAULTS".into(),
            ] {
                assert!(env.contains(&(name.clone(), None)), "{name}: {env:?}");
            }
        }
    }

    /// `fude-check` checks brush-core and brush-builtins for Sumi offline, with `getrandom`'s
    /// custom backend, into Fude's target folder, with the toolchain copy's `rustc`.
    #[test]
    fn fude_check_checks_brush_for_sumi_offline() {
        let root = Path::new("/repo");
        let toolchain = Toolchain {
            guest: crate::guest::Guest::X86,
            nightly: "nightly-2026-12-01".into(),
            sysroot: PathBuf::from("/repo/target/sumi/toolchain/copy"),
        };
        let cmd = cargo_check_brush(root, &toolchain);
        assert_eq!(cmd.get_program(), "rustup");
        assert_eq!(
            cmd.get_current_dir(),
            Some(Path::new("/repo/third_party/brush"))
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args[..5],
            ["run", "nightly-2026-12-01", "cargo", "check", "--offline"]
        );
        let after = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(
            after("--target"),
            "/repo/third_party/rust-std-sumi/x86_64-unknown-sumi.json"
        );
        assert_eq!(after("--target-dir"), "/repo/target/fude-sumi");
        let packages: Vec<&String> = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(f, _)| *f == "-p")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(packages, ["brush-core", "brush-builtins"]);
        assert!(args.contains(&"-Zbuild-std=std,panic_abort".to_string()));
        let env: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(env.contains(&(
            "RUSTFLAGS".into(),
            Some("--cfg getrandom_backend=\"custom\"".into())
        )));
        assert!(env.contains(&(
            "RUSTC".into(),
            Some("/repo/target/sumi/toolchain/copy/bin/rustc".into())
        )));
        assert!(env.contains(&("RUSTUP_TOOLCHAIN".into(), None)));
    }

    /// The arguments and environment of `cmd`, as strings.
    fn parts(cmd: &Command) -> (Vec<String>, Vec<(String, Option<String>)>) {
        let args = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let env = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        (args, env)
    }

    fn toolchain() -> Toolchain {
        Toolchain {
            guest: crate::guest::Guest::X86,
            nightly: "nightly-2026-12-01".into(),
            sysroot: PathBuf::from("/repo/target/sumi/toolchain/copy"),
        }
    }

    /// Plan 7e Task 2: `fude-check` checks Fude for Sumi too, offline, in its own target
    /// folder, with `getrandom`'s custom backend.
    #[test]
    fn fude_check_checks_fude_too() {
        let root = Path::new("/repo");
        let cmd = cargo_check_fude(root, &toolchain());
        assert_eq!(cmd.get_program(), "rustup");
        assert_eq!(cmd.get_current_dir(), Some(root));
        let (args, env) = parts(&cmd);
        assert_eq!(
            args[..5],
            ["run", "nightly-2026-12-01", "cargo", "check", "--offline"]
        );
        let after = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(after("--manifest-path"), "/repo/fude/Cargo.toml");
        assert_eq!(after("--target-dir"), "/repo/target/fude-sumi");
        assert!(env.contains(&(
            "RUSTFLAGS".into(),
            Some("--cfg getrandom_backend=\"custom\"".into())
        )));
        assert!(env.contains(&("RUSTUP_TOOLCHAIN".into(), None)));
    }

    /// Plan 7e Task 2: Fude is built for Sumi offline, linked as every `std` program is, with
    /// `getrandom`'s custom backend, and small (its ELF is the largest program a session
    /// starts: optimised for size, one unit, whole-program, no symbols).
    #[test]
    fn fude_builds_for_sumi_small() {
        let root = Path::new("/repo");
        let cmd = cargo_build_fude(root, &toolchain());
        assert_eq!(cmd.get_program(), "rustup");
        let (args, env) = parts(&cmd);
        assert_eq!(
            args[..5],
            ["run", "nightly-2026-12-01", "cargo", "build", "--offline"]
        );
        let after = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(after("--manifest-path"), "/repo/fude/Cargo.toml");
        assert_eq!(after("--target-dir"), "/repo/target/fude-sumi");
        assert_eq!(
            after("--target"),
            "/repo/third_party/rust-std-sumi/x86_64-unknown-sumi.json"
        );
        assert!(args.contains(&"--release".to_string()));
        assert!(args.contains(&"-Zbuild-std=std,panic_abort".to_string()));
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .and_then(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("{k} not set"))
        };
        assert_eq!(
            get("RUSTFLAGS"),
            "-C link-arg=-T/repo/third_party/rust-std-sumi/user-std.ld -C link-arg=-zpack-relative-relocs --cfg getrandom_backend=\"custom\""
        );
        assert_eq!(get("CARGO_PROFILE_RELEASE_OPT_LEVEL"), "z");
        assert_eq!(get("CARGO_PROFILE_RELEASE_LTO"), "fat");
        assert_eq!(get("CARGO_PROFILE_RELEASE_CODEGEN_UNITS"), "1");
        assert_eq!(get("CARGO_PROFILE_RELEASE_STRIP"), "symbols");
        assert_eq!(get("CARGO_PROFILE_RELEASE_DEBUG"), "false");
        assert_eq!(get("RUSTC"), "/repo/target/sumi/toolchain/copy/bin/rustc");
        assert!(env.contains(&("CARGO".into(), None)));
        assert_eq!(
            fude_out(root, crate::guest::Guest::X86),
            Path::new("/repo/target/fude-sumi/x86_64-unknown-sumi/release")
        );
    }

    /// Phase 7.6 (kibi) Task 2: kibi is built for Sumi as Fude is (offline, linked as every
    /// `std` program is, small), from its own manifest into its own folder, and without
    /// Fude's `getrandom` flag (kibi has no `getrandom`).
    #[test]
    fn kibi_is_built_like_fude() {
        let root = Path::new("/repo");
        let cmd = cargo_build_kibi(root, &toolchain());
        assert_eq!(cmd.get_program(), "rustup");
        let (args, env) = parts(&cmd);
        assert_eq!(
            args[..5],
            ["run", "nightly-2026-12-01", "cargo", "build", "--offline"]
        );
        let after = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(after("--manifest-path"), "/repo/third_party/kibi/Cargo.toml");
        assert_eq!(after("--target-dir"), "/repo/target/kibi");
        assert_eq!(
            after("--target"),
            "/repo/third_party/rust-std-sumi/x86_64-unknown-sumi.json"
        );
        assert!(args.contains(&"--release".to_string()));
        assert!(args.contains(&"-Zbuild-std=std,panic_abort".to_string()));
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .and_then(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("{k} not set"))
        };
        assert_eq!(
            get("RUSTFLAGS"),
            "-C link-arg=-T/repo/third_party/rust-std-sumi/user-std.ld -C link-arg=-zpack-relative-relocs"
        );
        assert_eq!(get("CARGO_PROFILE_RELEASE_OPT_LEVEL"), "z");
        assert_eq!(get("CARGO_PROFILE_RELEASE_LTO"), "fat");
        assert_eq!(get("CARGO_PROFILE_RELEASE_CODEGEN_UNITS"), "1");
        assert_eq!(get("CARGO_PROFILE_RELEASE_STRIP"), "symbols");
        assert_eq!(get("CARGO_PROFILE_RELEASE_DEBUG"), "false");
        assert_eq!(get("RUSTC"), "/repo/target/sumi/toolchain/copy/bin/rustc");
        assert!(env.contains(&("CARGO".into(), None)));
        assert!(env.contains(&("RUSTUP_TOOLCHAIN".into(), None)));
        assert_eq!(
            kibi_out(root, crate::guest::Guest::X86),
            Path::new("/repo/target/kibi/x86_64-unknown-sumi/release")
        );
    }

    #[test]
    fn the_hash_follows_names_and_bytes() {
        let dir = std::env::temp_dir().join(format!("sumi-xtask-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::write(dir.join("a/f"), "one").unwrap();
        let inputs = [dir.join("a")];
        let first = tree_hash("n", "m1", &dir, &inputs).unwrap();
        assert_eq!(first, tree_hash("n", "m1", &dir, &inputs).unwrap());
        assert_ne!(first, tree_hash("m", "m1", &dir, &inputs).unwrap());
        // The generated crates manifest is an input too: an edition bump in the root
        // manifest must not reuse a stale copy.
        assert_ne!(first, tree_hash("n", "m2", &dir, &inputs).unwrap());
        fs::write(dir.join("a/f"), "two").unwrap();
        let second = tree_hash("n", "m1", &dir, &inputs).unwrap();
        assert_ne!(first, second);
        fs::rename(dir.join("a/f"), dir.join("a/g")).unwrap();
        assert_ne!(second, tree_hash("n", "m1", &dir, &inputs).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
