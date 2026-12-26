//! Builds the kernel and assembles the UEFI boot directory (ESP) with Limine and the initial
//! ramdisk.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sumi_initrd::Writer;

mod desktop;

use crate::qemu::Files;

const LIMINE_TAG: &str = "v11.2.1-binary";
const LIMINE_URL: &str = "https://codeberg.org/Limine/Limine.git";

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

/// The ramdisk's path in the ESP (and so `boot():/boot/sumi.initrd` for Limine).
const INITRD: &str = "boot/sumi.initrd";

/// The C library as a system image holds it (phase 7.7 Task 6), and the compiler that goes
/// with it (phase 7.8 Task 10, ruling 78-D16: wherever the library is).
pub(crate) struct CLibrary {
    /// `libc.so`: musl and `sumi-posix`, and the run-time linker of every dynamic program.
    so: PathBuf,
    /// Its other files, `(image path, built file)`: the start files and the headers
    /// ([`library_files`]), then TCC's own files ([`compiler_files`]) and what `tcc -static`
    /// links ([`static_files`]).
    files: Vec<(String, PathBuf)>,
    /// TCC for Sumi ([`crate::tcc::Built::tcc`]): `bin/tcc`, and `bin/cc` as its second name.
    tcc: PathBuf,
}

/// A C library of the files `so`, `files` and `tcc`, for other modules' tests of
/// [`sys_files`] (the installation manifest's, KuraFS 6M-1).
#[cfg(test)]
pub(crate) fn testing_library(
    so: PathBuf,
    files: Vec<(String, PathBuf)>,
    tcc: PathBuf,
) -> CLibrary {
    CLibrary { so, files, tcc }
}

/// TCC's path in the image (`/bin/tcc`).
const TCC: &str = "bin/tcc";
/// Its second name there (ruling 78-D11): `cc` is `tcc`, one file stored once.
const CC: &str = "bin/cc";
/// The compiler's paths in `bin/`: what `ls /bin` lists of it in an image that holds the C
/// library ([`crate::user::bin_names`]).
pub(crate) const COMPILER: [&str; 2] = [CC, TCC];
/// TCC's own folder in the image (`{B}`, `/sys/lib/tcc`): `libtcc1.a` and TCC's headers in
/// `include/`.
const TCC_DIR: &str = "lib/tcc";

/// `libc.so`'s path in the image.
const LIBC_SO: &str = "lib/libc.so";
/// Its second name there: the one a dynamic program asks for as its run-time linker
/// (`/sys/lib/ld-musl-x86_64.so.1`, [`crate::pie::INTERP_PATH`]).
const LINKER: &str = "lib/ld-musl-x86_64.so.1";
/// The file musl's linker reads the folders it looks for libraries in from (it takes the
/// name from its own: `<two folders up>/etc/ld-musl-x86_64.path`), and what it says.
/// Without the file musl would look in `/lib`, `/usr/local/lib` and `/usr/lib`.
const LINKER_PATH_FILE: (&str, &[u8]) = ("etc/ld-musl-x86_64.path", b"/sys/lib\n/usr/local/lib\n/usr/lib\n");

/// Whether the system image of the build `which` (with the kernel's tests or not) holds the
/// C library, and with it (phase 7.8 Task 10, ruling 78-D16) its headers and the compiler:
/// every image with a session to run C programs in (the shipped one, the login boots' and
/// Doom's), and not the kernel's test build or the two boots without a shell.
/// (The kernel's test build takes the shipped image's programs without the library: it starts
/// nothing from its image. Since the shipped image carries no example program it holds no C
/// program either; the library and the compiler are there for the programs people build.)
pub(crate) fn holds_c_library(which: Ramdisk, ktest: bool) -> bool {
    !ktest
        && matches!(
            which,
            Ramdisk::Normal
                | Ramdisk::Login
                | Ramdisk::Doom
                | Ramdisk::Desktop
                | Ramdisk::Terminal
                | Ramdisk::Graphical
                | Ramdisk::DesktopControl
        )
}

/// The files of the C library beside `libc.so`, as `(image path, file)`: the start files of
/// the folder `crt` (`lib/Scrt1.o` and the other three, [`crate::musl::START_FILES`]) and
/// every file of the header folders `includes` (musl's installed headers, then
/// `sumi-posix`'s own), at any depth, under `include/`.
fn library_files(crt: &Path, includes: &[PathBuf]) -> Result<Vec<(String, PathBuf)>, String> {
    let mut files: Vec<(String, PathBuf)> = crate::musl::START_FILES
        .iter()
        .map(|(name, _, _)| (format!("lib/{name}"), crt.join(name)))
        .collect();
    let mut headers = Vec::new();
    for include in includes {
        headers.extend(folder_files(include, "include")?);
    }
    headers.sort();
    files.extend(headers);
    Ok(files)
}

/// Every file of the folder `folder`, at any depth, as `(<under>/<its path in the folder>,
/// file)`, sorted.
fn folder_files(folder: &Path, under: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(below) = path.strip_prefix(folder) {
                files.push((format!("{under}/{}", below.to_string_lossy()), path.clone()));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// TCC's own files in the image, as `(image path, file)` (phase 7.8 Task 10; spec §5.7): its
/// run-time library `lib/tcc/libtcc1.a` and its headers (`tccdefs.h` among them, read at
/// every compile: `CONFIG_TCC_PREDEFS` is off) under `lib/tcc/include/`.
fn compiler_files(built: &crate::tcc::Built) -> Result<Vec<(String, PathBuf)>, String> {
    let mut files = vec![(format!("{TCC_DIR}/libtcc1.a"), built.libtcc1.clone())];
    files.extend(folder_files(&built.include, &format!("{TCC_DIR}/include"))?);
    Ok(files)
}

/// What `tcc -static` links besides the start files the dynamic programs share, as `(image
/// path, file)` (phase 7.8 Task 11; spec §5.7, ruling 78-B1): musl's `lib/libc.a` from
/// `libc`, Sumi's static start file `lib/crt1-static.o` ([`crate::tcc::static_start`]) and
/// musl's eight empty archives in `lib/` (`libm.a` and its kin,
/// [`crate::tcc::EMPTY_ARCHIVES`]), so that `-lm` finds one.
fn static_files(libc: &Path, built: &crate::tcc::Built) -> Vec<(String, PathBuf)> {
    let mut files = vec![
        ("lib/libc.a".to_string(), libc.to_path_buf()),
        (
            format!("lib/{}", crate::tcc::STATIC_START),
            built.static_start.clone(),
        ),
    ];
    files.extend(
        crate::tcc::EMPTY_ARCHIVES
            .iter()
            .zip(&built.empty)
            .map(|(name, path)| (format!("lib/{name}"), path.clone())),
    );
    files
}

/// The C library and the compiler as an image holds them, from musl's `sysroot` and TCC's
/// build `tcc`: `libc.so`, the start files, the headers, musl's and `sumi-posix`'s own
/// (`include/`: 218 files, 276 pages; in every image that holds the library since phase 7.8
/// Task 10, where 7.7 left them out), and TCC with its files.
fn c_library_from(
    root: &Path,
    sysroot: &crate::musl::Sysroot,
    tcc: &crate::tcc::Built,
) -> Result<CLibrary, String> {
    let includes = [sysroot.include.clone(), root.join(crate::c::POSIX_INCLUDE)];
    let mut files = library_files(&sysroot.crt, &includes)?;
    files.extend(compiler_files(tcc)?);
    files.extend(static_files(&sysroot.libc, tcc));
    Ok(CLibrary {
        so: sysroot.libc_so.clone(),
        files,
        tcc: tcc.tcc.clone(),
    })
}

/// The C library for an image: musl's sysroot, built if it is not ([`crate::musl::build`]),
/// and checked ([`crate::musl::check`], invariant T5: about a second), so that no command
/// that makes an image (`build` and `run` among them) puts an unchecked `libc.so` or start
/// file into it (the 7.7 fix wave; Task 6's review, m8); and TCC, built from it
/// ([`crate::tcc::build`]) and checked the same way ([`crate::tcc::check`], invariant T8: a
/// few seconds), so that no image holds a compiler whose output was not checked.
fn c_library(root: &Path) -> Result<CLibrary, String> {
    let sysroot = crate::musl::build(&root.join(crate::musl::OUT))?;
    println!("xtask: musl: {}", crate::musl::check(&sysroot)?);
    let tcc = crate::tcc::build(root, &sysroot)?;
    println!("xtask: tcc: {}", crate::tcc::check(root, &tcc)?);
    c_library_from(root, &sysroot, &tcc)
}

/// A file of a build's `/sys` (phase 10 stage 4, Task 6): its path below `/sys` (`bin/fude`),
/// its mode and its bytes. The directories it lies in are implied (`0o755`). A file with two
/// names (`lib/libc.so` and `lib/ld-musl-x86_64.so.1`, `bin/tcc` and `bin/cc`) is two
/// `SysFile`s of the same bytes: the Kura volume `sys` holds them as two files (R92).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysFile {
    pub path: String,
    pub mode: u16,
    pub data: Vec<u8>,
}

impl SysFile {
    /// Only these explicit aliases can share data. The writer also checks the
    /// bytes of both entries, so a build may supply an independent file.
    pub(crate) fn same_as(&self) -> Option<&'static str> {
        match self.path.as_str() {
            LINKER => Some(LIBC_SO),
            CC => Some(TCC),
            _ => None,
        }
    }
}

/// The folders whose files are programs, mode `0o755` in `/sys` (the rest is `0o644`, but for
/// the C library's two names: ruling P8): `bin/`, `services/` (phase 10 stage 4) and the test
/// program of `share/test/` (phase 7.7 Task 9).
const PROGRAM_DIRS: [&str; 3] = ["bin/", "services/", "share/test/"];

/// The mode of the program or file `path` of a build in `/sys` ([`PROGRAM_DIRS`]).
pub(crate) fn program_mode(path: &str) -> u16 {
    if PROGRAM_DIRS.iter().any(|dir| path.starts_with(dir)) {
        0o755
    } else {
        0o644
    }
}

/// The files of a build's `/sys` (phase 7.7's system image; phase 10 stage 4, Task 6, the Kura
/// volume `sys` too). `programs` is `(path, built file)` for each program of the build
/// (`bin/<name>`, Doom's and its WAD included), `made` the files xtask makes for it (Fude's
/// completion files, [`made_sys_files`]). Every build gets the made file `etc/image`, which
/// names the system image's layout, and the made file `etc/system`, the system manifest
/// ([`system_manifest`], KuraFS 6L-3b) that says which architecture, pool format, feature
/// bits and data version the system supports. The storage engine offers and boots it as a
/// trial only where it can run. Every program in `bin/` must be position-independent and
/// laid out as its kind must be ([`crate::pie::check_image`], invariant M9), and a build that
/// is given files must have a program there (every build's has the tools at least; with none
/// the checks would pass over nothing).
///
/// With `library` (phase 7.7 Task 6) `/sys` also holds the C library: `lib/libc.so` and its
/// second name `lib/ld-musl-x86_64.so.1` (both executable, as the kernel is handed the file
/// under that name as a program's run-time linker; ruling P8), the linker's path file
/// ([`LINKER_PATH_FILE`]), the start files in `lib/` and the headers in `include/`; and (phase
/// 7.8 Task 10) the compiler: `bin/tcc`, checked with the programs of `bin/`, `bin/cc` as its
/// second name, and TCC's own files in `lib/tcc/`; and (Task 11) the static set: `lib/libc.a`,
/// `lib/crt1-static.o` and the empty archives.
///
/// Its code (programs and shared libraries, not data files) must fit `kurafsd`'s budget for
/// `sys`'s versions (R88; rulings P5, B5, [`check_version_budget`]): an image whose code does
/// not fails its build.
pub(crate) fn sys_files(
    programs: &[(&str, PathBuf)],
    made: &[(String, Vec<u8>)],
    library: Option<&CLibrary>,
) -> Result<Vec<SysFile>, String> {
    sys_files_for(programs, made, library, crate::guest::Guest::X86)
}

/// The system manifest of a build for `guest` (KuraFS 6L-3b, owner ruling 2026-12-19; format
/// spec "System manifest (6L-3b)"): `etc/system`, mode `0o644`, the bytes
/// `sumi_kurafs::SystemManifest::for_arch` encodes for the guest's architecture with the pool
/// format, feature bits and data version of the engine xtask links, the same engine the build's
/// `kurafsd` runs. A sealed system without it is never offered, armed or booted as a trial.
pub(crate) fn system_manifest(guest: crate::guest::Guest) -> SysFile {
    let arch = match guest {
        crate::guest::Guest::X86 => sumi_kurafs::SystemArch::X86_64,
        crate::guest::Guest::Arm => sumi_kurafs::SystemArch::Aarch64,
    };
    SysFile {
        path: sumi_kurafs::format::system::MANIFEST_PATH.into(),
        mode: 0o644,
        data: sumi_kurafs::SystemManifest::for_arch(arch)
            .encode()
            .into_bytes(),
    }
}

pub(crate) fn sys_files_for(
    programs: &[(&str, PathBuf)],
    made: &[(String, Vec<u8>)],
    library: Option<&CLibrary>,
    guest: crate::guest::Guest,
) -> Result<Vec<SysFile>, String> {
    let mut in_bin = programs.to_vec();
    if let Some(library) = library {
        in_bin.push((TCC, library.tcc.clone()));
    }
    let checked = crate::pie::check_image_for(guest, &in_bin)?;
    let [pie, interpreters, _, first_load] = crate::pie::IMAGE_CHECKS;
    println!(
        "xtask: image checks: {pie}, {interpreters}, {first_load} passed over {} files of bin/ ({} dynamic)",
        checked.files, checked.dynamic
    );
    let mut files = vec![
        SysFile {
            path: "etc/image".into(),
            mode: 0o644,
            data: b"sumi system image 1\n".to_vec(),
        },
        system_manifest(guest),
    ];
    for (path, src) in programs {
        let data = fs::read(src).map_err(|e| {
            if crate::doom::is_wad(path) {
                // The owner's WAD: its host path is never printed (invariant T6).
                format!("cannot read the WAD {} names: {e}", crate::doom::CONF)
            } else {
                format!("cannot read {}: {e}", src.display())
            }
        })?;
        files.push(SysFile {
            path: (*path).into(),
            mode: program_mode(path),
            data,
        });
    }
    for (path, data) in made {
        files.push(SysFile {
            path: path.clone(),
            mode: 0o644,
            data: data.clone(),
        });
    }
    if let Some(library) = library {
        let read =
            |src: &Path| fs::read(src).map_err(|e| format!("cannot read {}: {e}", src.display()));
        let so = read(&library.so)?;
        files.push(SysFile {
            path: LIBC_SO.into(),
            mode: 0o755,
            data: so.clone(),
        });
        files.push(SysFile {
            path: LINKER.replace("x86_64", guest.name()),
            mode: 0o755,
            data: so,
        });
        files.push(SysFile {
            path: LINKER_PATH_FILE.0.replace("x86_64", guest.name()),
            mode: 0o644,
            data: LINKER_PATH_FILE.1.to_vec(),
        });
        for (path, src) in &library.files {
            files.push(SysFile {
                path: path.clone(),
                mode: 0o644,
                data: read(src)?,
            });
        }
        let tcc = read(&library.tcc)?;
        files.push(SysFile {
            path: TCC.into(),
            mode: 0o755,
            data: tcc.clone(),
        });
        files.push(SysFile {
            path: CC.into(),
            mode: 0o755,
            data: tcc,
        });
    }
    check_version_budget(&files)?;
    Ok(files)
}

/// Whether the code of `files` fits `kurafsd`'s budget for `sys`'s versions (R88; rulings P5,
/// B5): at most `SYS_VERSION_FRAMES` pages (each file rounded up to whole pages) in at most
/// `SYS_VERSIONS_MAX` files. Code is what a program maps ([`maps_as_code`]): a file with an
/// execute bit, or a shared library. A data file (Doom's WAD, a font, a configuration file) is
/// not counted: a `GET_SLICE` the budget refuses answers `UNSUPPORTED` and the reader falls back
/// to `READ`, so it costs speed, never a start. A file with two names counts twice: on Kura they
/// are two files, two versions (R92).
fn check_version_budget(files: &[SysFile]) -> Result<(), String> {
    use sumi_kurafs_serve::versions::{SYS_VERSION_FRAMES, SYS_VERSIONS_MAX};
    let code: Vec<&SysFile> = files.iter().filter(|f| maps_as_code(f)).collect();
    let pages: u64 = code
        .iter()
        .map(|f| (f.data.len() as u64).div_ceil(PAGE as u64))
        .sum();
    if pages > SYS_VERSION_FRAMES || code.len() > SYS_VERSIONS_MAX {
        return Err(format!(
            "/sys is over its version budget: code of {pages} pages in {} files, where kurafsd \
             keeps at most {SYS_VERSION_FRAMES} pages in {SYS_VERSIONS_MAX} files (R88; data \
             files are not counted)",
            code.len()
        ));
    }
    Ok(())
}

/// Whether a program maps `file` as code (ruling B5): it has an execute bit (any of `0o111`),
/// or it is a shared library, `NAME.so` or `NAME.so.VERSION` (`lib/libc.so` and the linker's
/// `lib/ld-musl-x86_64.so.1`).
fn maps_as_code(file: &SysFile) -> bool {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    file.mode & 0o111 != 0 || name.ends_with(".so") || name.contains(".so.")
}

/// Whether the build `which` (with the kernel's tests or not) writes its `/sys` files into the
/// Kura volume `sys` of the disks it boots with (phase 10 stage 4, Task 6): the images whose
/// `kurafsd` serves `/sys` from it (the shipped one, the login boots' and Doom's). Not the
/// kernel's test build, which starts nothing from `/sys`, nor the services, consoles and Kura
/// boots.
fn holds_sys(which: Ramdisk, ktest: bool) -> bool {
    !ktest && system_config(which).is_some()
}

/// The label of the installation manifest of a `guest` build of `which` (KuraFS 6M-1b):
/// `sumi <architecture> <ramdisk>`, such as `sumi x86_64 normal`. It only informs (invariant
/// K-R1): the pin's digest decides.
pub(crate) fn install_label(guest: crate::guest::Guest, which: Ramdisk) -> String {
    format!(
        "sumi {} {}",
        guest.name(),
        format!("{which:?}").to_lowercase()
    )
}

/// The installation manifest of a `guest` build of `which` whose final `sys` is `sys` (KuraFS
/// 6M-1b; owner ruling Q14): the one its boot module's pin names ([`boot_module`]), and so the
/// one media of the build must carry.
pub(crate) fn install_manifest(
    sys: &[SysFile],
    guest: crate::guest::Guest,
    which: Ramdisk,
) -> Result<sumi_install::Manifest, String> {
    crate::install::manifest_of(sys, guest, &install_label(guest, which))
}

/// Settles a build's `sys`, then packs its boot module (KuraFS 6M-1b; owner ruling Q14). `sys`
/// is what [`sys_files_for`] made; the test files `extra` (the pressure image's client) are
/// added to it first, each at a path `sys` does not hold, the whole within its version budget
/// ([`check_version_budget`]), each of them with an execute bit, if it is in `bin/`, passing
/// the image checks ([`crate::pie::check_image_bytes_for`]; unlike [`sys_files_for`], an added
/// file without an execute bit is not looked at, even in `bin/`), and only a
/// build that holds `sys` on Kura ([`holds_sys`] of `which` and `ktest`, decided here, not by
/// the caller) may be given any. That `sys` is final: for a build that holds it, the ramdisk
/// ([`ramdisk_for`] of `programs` and the configuration files) also carries, as the made file
/// `etc/install.pin` ([`crate::install::pin_file`]), the pin of its manifest
/// ([`install_manifest`]). A build that does not hold `sys` gets no pin. No account file goes
/// in (KuraFS 6M-2, invariant K-R6). Returns the ramdisk and the final `sys`; every refusal
/// names the image, as [`sys_files`]' callers do.
#[expect(clippy::too_many_arguments, reason = "one boot module, said once")]
fn boot_module(
    root: &Path,
    programs: &[(&str, PathBuf)],
    which: Ramdisk,
    ktest: bool,
    local: bool,
    guest: crate::guest::Guest,
    mut sys: Vec<SysFile>,
    extra: Vec<SysFile>,
) -> Result<(Vec<u8>, Vec<SysFile>), String> {
    let image = |e: String| format!("the {which:?} image: {e}");
    let holds = holds_sys(which, ktest);
    if !extra.is_empty() {
        if !holds {
            return Err(image("it has no sys to add files to".into()));
        }
        let code: Vec<(&str, &[u8])> = extra
            .iter()
            .filter(|f| f.mode & 0o111 != 0)
            .map(|f| (f.path.as_str(), f.data.as_slice()))
            .collect();
        crate::pie::check_image_bytes_for(guest, &code).map_err(image)?;
        for file in extra {
            if sys.iter().any(|f| f.path == file.path) {
                return Err(image(format!("its sys holds {} already", file.path)));
            }
            sys.push(file);
        }
        check_version_budget(&sys).map_err(image)?;
    }
    let mut made = Vec::new();
    if holds {
        made.push(crate::install::pin_file(
            &install_manifest(&sys, guest, which).map_err(image)?,
        ));
    }
    let initrd = ramdisk_for(root, programs, which, local, &made, guest)?;
    Ok((initrd, sys))
}

/// The [`Image`] of a build of `which` (with the kernel's tests or not) from its kernel copy,
/// its boot module and the final `sys` [`boot_module`] returned: the image keeps that `sys`,
/// added files included, when it holds `sys` on Kura ([`holds_sys`]). Its seed is `accounts`,
/// the accounts files of the build's source ([`crate::accounts::files_for`]), kept in xtask's
/// memory and never read from or put in the boot module (KuraFS 6M-2, invariant K-R6), and the
/// boot module's `console.conf` ([`console_conf_of`]), with no applications (an interactive
/// graphical build adds its own, [`desktop_applications`]), and for the login ramdisk's images
/// the `/etc` files of `dnsd`'s guest check ([`login_etc_files`]). Both architectures' builds
/// end here (KuraFS 6M-1c).
fn image_of(
    guest: crate::guest::Guest,
    kernel: PathBuf,
    which: Ramdisk,
    ktest: bool,
    initrd: Vec<u8>,
    sys: Vec<SysFile>,
    accounts: crate::accounts::Files,
) -> Result<Image, String> {
    Ok(Image {
        guest,
        kernel,
        seed: crate::kura::Seed {
            accounts,
            console_conf: console_conf_of(&initrd)?,
            applications: Vec::new(),
            etc_files: login_etc_files(which),
        },
        initrd,
        sys: holds_sys(which, ktest).then_some(sys),
    })
}

/// The login test disk's `/etc/net.conf` (phase 11 milestone 3, Task 9, plan decision 1):
/// DHCP as before, with the DNS server set by hand to `dnsfake` on 127.0.0.1:53, since QEMU's
/// `guestfwd` forwards TCP only and a DNS query is UDP.
pub const LOGIN_NET_CONF: &str = "net0 = dhcp dns 127.0.0.1\n";
/// The login test disk's `/etc/hosts`: `dnscheck`'s `echo.test`, the host echo's address, and
/// `web.test`, the host's web server of the network tools' steps (phase 11 milestone 4, Task 12).
pub fn login_hosts() -> String {
    use crate::net::{ECHO_ADDR, HTTP_ADDR};
    format!("{ECHO_ADDR} echo.test\n{HTTP_ADDR} web.test\n")
}

/// The login test disk's `/etc/models.toml`: `llmfake` as the default, a server whose certificate
/// nobody trusts, an address that is refused, and `llmfake` again as `unnamed`, which names no
/// model. `llmfake`'s tests read the same file.
const LOGIN_MODELS: &[u8] = include_bytes!("../../user/testconf/models.toml");

/// The `/etc` files a new disk of a `which` image gets besides the accounts and
/// `console.conf` ([`crate::kura::Seed::etc_files`]): `net.conf` ([`LOGIN_NET_CONF`]), `hosts`
/// ([`login_hosts`]) and `models.toml` ([`LOGIN_MODELS`]) for the images that hold the guest checks
/// of `dnsd` and `llmd` (the login ramdisk's, and the Doom boot's, which is the login ramdisk
/// with Doom added and runs the same second stage); none for any other, the shipped image included,
/// so the owner's run disk (`cargo xtask kura-image`, [`normal_seed`]) keeps slirp's DNS forwarder,
/// 10.0.2.3.
pub fn login_etc_files(which: Ramdisk) -> Vec<(String, Vec<u8>)> {
    match which {
        Ramdisk::Login | Ramdisk::Doom => vec![
            ("net.conf".to_string(), LOGIN_NET_CONF.as_bytes().to_vec()),
            ("hosts".to_string(), login_hosts().into_bytes()),
            ("models.toml".to_string(), LOGIN_MODELS.to_vec()),
        ],
        _ => Vec::new(),
    }
}

/// The canonical manifest bytes of a build whose final payload still
/// matches the pin in its boot module. Both image checks and media creation
/// derive the manifest from the file list rather than trusting a cached one.
pub(super) fn verified_manifest(
    sys: &[SysFile],
    guest: crate::guest::Guest,
    which: Ramdisk,
    pin: &[u8],
) -> Result<Vec<u8>, String> {
    let pin = sumi_install::Pin::decode(pin)
        .map_err(|e| format!("the {which:?} image's installation pin: {e:?}"))?;
    let bytes = install_manifest(sys, guest, which)?.encode();
    sumi_install::verify_manifest(&bytes, &pin).map_err(|e| {
        format!("the {which:?} image's installation pin does not name its sys: {e:?}")
    })?;
    Ok(bytes)
}

/// Whether the boot module of `image` (a build of `which`) carries the pin of exactly the
/// image's `sys` (KuraFS 6M-1c): an image that holds `sys` must carry a pin that verifies the
/// manifest of that `sys` ([`install_manifest`], [`sumi_install::verify_manifest`]), and one that
/// holds none must carry no pin.
fn check_pinned(image: &Image, which: Ramdisk) -> Result<(), String> {
    let found = sumi_initrd::Archive::new(&image.initrd).find(sumi_install::PIN_PATH);
    match (&image.sys, found) {
        (None, None) => Ok(()),
        (Some(sys), Some(bytes)) => verified_manifest(sys, image.guest, which, bytes).map(|_| ()),
        (Some(_), None) => Err(format!(
            "the {which:?} image holds sys and its boot module carries no installation pin"
        )),
        (None, Some(_)) => Err(format!(
            "the {which:?} image holds no sys and its boot module carries an installation pin"
        )),
    }
}

/// Which ramdisk a build packs (plan 7c ruling H21): its programs (`user::In`) and its
/// configuration files ([`config_files`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ramdisk {
    /// The shipped one: `user/conf`.
    Normal,
    /// The services boot's: its test services and `user/testconf/services.conf`.
    Services,
    /// The consoles boot's: its test programs, `user/testconf/consoles.conf` and
    /// `user/testconf/console.conf`.
    Consoles,
    /// The login boot's (plan 7d, ruling K8): its test programs, `user/testconf/login.conf`,
    /// `user/testconf/console.conf`, `user/testconf/policy.conf` and the test users
    /// (`user/testconf/accounts`).
    Login,
    /// Isolated desktop boot and its no-compositor control.
    Desktop,
    DesktopControl,
    Terminal,
    Graphical,
    /// The Doom boot's (plan 7.5 Task 3, ruling 75-L11): the login boot's, with Doom and the
    /// owner's WAD added ([`compile_doom`]). Built only when Doom is configured
    /// ([`crate::doom::configured`]), and a local build only (invariant T6): the login image
    /// itself has no room for them.
    Doom,
    /// The Kura boot's (phase 10 stage 2, Task C1; stage 3, Task 8): `kurafsd`, its test
    /// client `kurafstest`, and `user/testconf/kura.conf`. Its boot's disk is a Kura disk.
    Kura,
}

/// The configuration files the ramdisk holds: `(ramdisk path, source)`. `etc/services.conf` is
/// the first stage (phase 10 stage 4, R93, R94: the early set); a build whose `/sys` is on Kura
/// has its second stage there ([`system_config`]).
const CONFIG_FILES: &[(&str, &str)] = &[
    ("etc/services.conf", "user/conf/services.conf"),
    ("etc/drivers.conf", "user/conf/drivers.conf"),
    ("etc/console.conf", "user/conf/console.conf"),
    // `privd`'s policy (plan 7d Task 5).
    ("etc/policy.conf", "user/conf/policy.conf"),
];

impl Ramdisk {
    /// Keep the service graph and its independent programs together. Both
    /// profiles must recover without running anything from the installed disk.
    pub(crate) fn has_rescue(self) -> bool {
        matches!(self, Self::Normal | Self::Graphical)
    }
}

/// The rescue stage replaces the held storage writer on early recovery
/// and starts after teardown and drain on late fallback.
const RESCUE_CONFIG_FILE: (&str, &str) = ("etc/rescue.conf", "user/conf/rescue.conf");

/// The files of [`CONFIG_FILES`] the services boot's ramdisk replaces.
const SERVICES_CONFIG_FILES: &[(&str, &str)] =
    &[("etc/services.conf", "user/testconf/services.conf")];

/// The files of [`CONFIG_FILES`] the consoles boot's ramdisk replaces (its `drivers.conf` is
/// the shipped one: ruling H27).
const CONSOLES_CONFIG_FILES: &[(&str, &str)] = &[
    ("etc/services.conf", "user/testconf/consoles.conf"),
    ("etc/console.conf", "user/testconf/console.conf"),
];

/// The desktop control image. The live image adds the windowd service.
const DESKTOP_SERVICES: (&str, &str) = ("etc/services.conf", "user/testconf/desktop.conf");
const DESKTOP_CONFIG_FILES: &[(&str, &str)] = &[
    DESKTOP_SERVICES,
    ("etc/console.conf", "user/testconf/console.conf"),
    ("etc/policy.conf", "user/testconf/policy.conf"),
];

/// The graph with authenticated login reserves an additional 3,072 pages
/// for the session. On the smaller x86 VirtIO image the remaining 2,250
/// seat pages cover two normal images or one HD image. The conservative
/// profile retains the same clients, copy credits and restart reserves.
#[derive(Clone, Copy)]
struct DesktopBudget {
    expanded: bool,
    display: u64,
    window: u64,
    clients: u64,
}
impl DesktopBudget {
    fn active(graphical: bool, guest: crate::guest::Guest) -> Self {
        Self::new(
            graphical,
            guest,
            crate::gpu::enabled(),
            crate::desktop_memory::selected(),
        )
    }

    fn new(
        graphical: bool,
        guest: crate::guest::Guest,
        virtio: bool,
        memory: crate::desktop_memory::Memory,
    ) -> Self {
        let compact = memory == crate::desktop_memory::Memory::Low
            && graphical
            && virtio
            && guest == crate::guest::Guest::X86;
        let expanded = graphical && memory == crate::desktop_memory::Memory::EightGiB;
        Self {
            expanded,
            // Graphical login keeps five consoles and the log screen
            // live while dispd freezes a protected dialog backdrop. Allow
            // 2250 pages for its HD copy and 310 for allocator and font
            // overhead, including in the low-memory graphical profile.
            display: (if virtio { 17_920 } else { 16_384 }) + if graphical { 2560 } else { 0 },
            window: if compact {
                13_594
            } else if expanded {
                27_000
            } else {
                15_844
            },
            clients: if expanded {
                36_352
            } else if graphical {
                10_056
            } else {
                // Bound both scripted images by the larger concurrent
                // client set: windowtest and appd of the desktop image.
                7_424 + 3_584
            },
        }
    }

    fn compact(self) -> bool {
        self.window == 13_594
    }

    /// The frames the caps ask of the root job.
    fn floor(self) -> u64 {
        // Five console slots, log screen, devd and the other jobs' margin.
        let fixed = 5 * 5120 + 7168 + 4096 + 16_384;
        fixed + self.display + self.window + self.clients
    }
}

pub(crate) fn desktop_floor(graphical: bool, guest: crate::guest::Guest) -> u64 {
    DesktopBudget::active(graphical, guest)
        .floor()
        .max(crate::desktop_memory::selected().minimum_frames())
}

pub(crate) fn compact_login(guest: crate::guest::Guest) -> bool {
    DesktopBudget::active(true, guest).compact()
}

/// The inventory reader uses the plain profile. Guest-specific changes
/// below affect quotas and flags only, never the program list.
pub(crate) fn desktop_services(base: &str, which: Ramdisk) -> String {
    let budget = DesktopBudget::new(
        which == Ramdisk::Graphical,
        crate::guest::Guest::X86,
        false,
        crate::desktop_memory::Memory::Low,
    );
    desktop_profile(base, which, budget)
}

fn desktop_profile(base: &str, which: Ramdisk, budget: DesktopBudget) -> String {
    let extra = match which {
        Ramdisk::Graphical => include_str!("../../user/testconf/desktop-login.conf"),
        Ramdisk::Terminal => include_str!("../../user/testconf/desktop-terminal.conf"),
        Ramdisk::Desktop => include_str!("../../user/testconf/desktop-window.conf"),
        Ramdisk::DesktopControl => "",
        _ => return base.to_owned(),
    };
    let graphical = which == Ramdisk::Graphical;
    let mut base = base.replace(
        "frames:16384 max_priority:24",
        &format!("frames:{} max_priority:24", budget.display),
    );
    if graphical {
        let args = if budget.compact() {
            "graphical compact-seat"
        } else {
            "graphical"
        };
        base = base.replace(
            "[service dispd]",
            &format!("[service dispd]\nargs = {args}"),
        );
    }
    let extra = if budget.expanded {
        extra
            .replace(
                "[service windowd]",
                "[service windowd]\nargs = --desktop-capacity",
            )
            .replace(
                "kernel_bytes:49M frames:15844",
                &format!("kernel_bytes:109M frames:{}", budget.window),
            )
    } else {
        extra.replace(
            "frames:15844 processes:1",
            &format!("frames:{} processes:1", budget.window),
        )
    };
    // The rescue stage can replace only a suffix of the first stage.
    // Keep the deferred window server ahead of the held storage writer.
    // This also preserves the reverse stop order of every running service.
    if graphical {
        return base.replacen(
            "[service kurafsd]",
            &format!("{extra}\n[service kurafsd]"),
            1,
        );
    }
    format!("{base}\n{extra}")
}

const DESKTOP_SYSTEM: &str = "user/testconf/desktop-system.conf";

/// Use exactly the same generated service text for assembly and the
/// program inventory check. Only the isolated image gets test clients.
pub(crate) fn service_text(src: &str, text: &str, which: Ramdisk) -> String {
    service_profile(src, text, which, crate::desktop_memory::selected())
}

fn service_profile(
    src: &str,
    text: &str,
    which: Ramdisk,
    memory: crate::desktop_memory::Memory,
) -> String {
    match (src, which) {
        ("user/testconf/desktop.conf", _) => desktop_services(text, which),
        (DESKTOP_SYSTEM, Ramdisk::Graphical)
            if memory == crate::desktop_memory::Memory::EightGiB =>
        {
            text.replace(
                "[service logind]",
                "[service logind]\nargs = graphical --desktop-capacity",
            )
            .replace(
                "kernel_bytes:24M frames:65536",
                "kernel_bytes:52M frames:101888",
            )
        }
        (DESKTOP_SYSTEM, Ramdisk::Graphical) => text
            .replace("[service logind]", "[service logind]\nargs = graphical")
            // Increase the aggregate cap by exactly the unreserved
            // desktop allocation. Keep all five slot reserves intact.
            .replace(
                "kernel_bytes:24M frames:65536",
                "kernel_bytes:52M frames:75592",
            ),
        (DESKTOP_SYSTEM, Ramdisk::Desktop) => format!(
            "{text}\n{}",
            include_str!("../../user/testconf/desktop-clients.conf")
        ),
        _ => text.to_owned(),
    }
}

const LOGIN_CONFIG_FILES: &[(&str, &str)] = &[
    ("etc/services.conf", "user/testconf/login.conf"),
    ("etc/console.conf", "user/testconf/console.conf"),
    ("etc/policy.conf", "user/testconf/policy.conf"),
];

/// The files of [`CONFIG_FILES`] the Kura boot's ramdisk replaces (its `drivers.conf` is the
/// shipped one, which starts `virtio-blk` and `rtc`).
const KURA_CONFIG_FILES: &[(&str, &str)] = &[("etc/services.conf", "user/testconf/kura.conf")];

/// The configuration files of `ramdisk`.
pub(crate) fn config_files(ramdisk: Ramdisk, local: bool) -> Vec<(&'static str, &'static str)> {
    let swaps = match ramdisk {
        Ramdisk::Normal => &[][..],
        // Local sessions use the shipped policy and console (no crash key,
        // frame logging or test timezone). Only the service graph differs.
        Ramdisk::Graphical if local => &[DESKTOP_SERVICES],
        Ramdisk::Services => SERVICES_CONFIG_FILES,
        Ramdisk::Consoles => CONSOLES_CONFIG_FILES,
        Ramdisk::Login | Ramdisk::Doom => LOGIN_CONFIG_FILES,
        Ramdisk::Desktop | Ramdisk::Graphical | Ramdisk::Terminal | Ramdisk::DesktopControl => {
            DESKTOP_CONFIG_FILES
        }
        Ramdisk::Kura => KURA_CONFIG_FILES,
    };
    let mut files: Vec<_> = CONFIG_FILES
        .iter()
        .map(|&(path, src)| {
            let swap = swaps.iter().find(|(p, _)| *p == path);
            (path, swap.map_or(src, |&(_, s)| s))
        })
        .collect();
    if ramdisk.has_rescue() {
        files.push(RESCUE_CONFIG_FILE);
    }
    files
}

/// Request recovery by replacing the first-stage name in the *boot module*.
/// A separate optional flag would let a truncated module silently fall back
/// to ordinary startup. Even an old init cannot find an ordinary graph here.
/// Preserve all other files, including the installation pin, byte for byte.
pub(crate) fn recovery_module(initrd: &[u8]) -> Result<Vec<u8>, String> {
    use sumi_initrd::{Archive, EntryKind};
    let relative = |path: &'static str| path.strip_prefix("/boot/").expect("boot path");
    let ordinary = relative(sumi_config::BOOT_CONFIG);
    let explicit = relative(sumi_config::RECOVERY_CONFIG);
    let rescue = relative(sumi_config::RESCUE_CONFIG);
    let mut out = Writer::new();
    let mut first = None;
    let mut stage = None;
    for entry in Archive::new(initrd).entries() {
        let entry = entry.map_err(|e| format!("recovery module: {e:?}"))?;
        let path = entry.path();
        if path == explicit
            || ((path == ordinary || path == rescue) && entry.kind != EntryKind::File)
        {
            return Err(format!("unexpected recovery module entry {path}"));
        }
        let dest = if path == ordinary {
            if first.replace(entry.data).is_some() {
                return Err(format!("duplicate {path}"));
            }
            explicit
        } else {
            if path == rescue && stage.replace(entry.data).is_some() {
                return Err(format!("duplicate {path}"));
            }
            path
        };
        match entry.kind {
            EntryKind::Dir => out.add_dir(dest),
            EntryKind::File => out.add_file(dest, entry.data),
        }
        .map_err(|e| format!("recovery module: {dest}: {e:?}"))?;
    }
    // Validate exactly the selection init will make, before touching the ESP.
    sumi_config::boot::load(None, first, stage, |_| {})?;
    let mut bytes = out.finish();
    bytes.resize(bytes.len().next_multiple_of(PAGE), 0);
    check_no_accounts(&bytes)?;
    Ok(bytes)
}

/// The build information the kernel's panic page shows (spec §8.3): `SUMI_GIT_COMMIT` (the
/// short commit, `git rev-parse --short HEAD`) and `SUMI_BUILD_DATE` (today, `7 Dec 2026`).
/// Either is left out if it cannot be had; the kernel then shows `unknown`.
fn build_info(root: &Path) -> Vec<(&'static str, String)> {
    let output = |cmd: &mut Command| {
        cmd.current_dir(root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let mut env = Vec::new();
    if let Some(commit) = output(Command::new("git").args(["rev-parse", "--short", "HEAD"])) {
        env.push(("SUMI_GIT_COMMIT", commit));
    }
    // The C locale, for English month names.
    if let Some(date) = output(Command::new("date").env("LC_ALL", "C").arg("+%-d %b %Y")) {
        env.push(("SUMI_BUILD_DATE", date));
    }
    env
}

/// A cargo command (`build`, `clippy`) for the kernel crate, with the environment its build
/// needs: the userspace programs it embeds (`include_bytes!(env!(..))`), the build information
/// ([`build_info`]) and the kernel code model. Also returns the ramdisk programs (all of them
/// built here first: those of `ramdisk`'s build, for its ramdisk and for its system image).
fn kernel_cargo(
    root: &Path,
    subcommand: &str,
    ktest: bool,
    ramdisk: Ramdisk,
) -> Result<(Command, crate::user::Elfs, crate::user::Elfs), String> {
    let programs = crate::user::build(root, ktest, ramdisk)?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut cmd = Command::new(&cargo);
    cmd.current_dir(root)
        .envs(programs.embedded)
        .envs(build_info(root))
        .env(
            "RUSTFLAGS",
            "-C code-model=kernel -C relocation-model=static",
        )
        .args([
            subcommand,
            "-p",
            "sumi-kernel",
            "--target",
            "x86_64-unknown-none",
            "--release",
        ])
        .args(["--target-dir", "target/kernel"]);
    if ktest {
        cmd.args(["--features", "ktest"]);
    }
    if crate::desktop_memory::selected() == crate::desktop_memory::Memory::EightGiB {
        cmd.args(["--features", "desktop-capacity"]);
    }
    Ok((cmd, programs.ramdisk, programs.sys))
}

/// Packs the ramdisk (design spec §8.1): a ustar archive of `programs` (`(ramdisk path, ELF)`:
/// the services and their helpers), the configuration files ([`config_files`]), the files
/// xtask made (`made`: the installation pin, [`boot_module`]), and a directory entry for each
/// directory they lie in, padded with zeros to whole pages. Every program in `bin/` must be a
/// static-pie ([`crate::pie::every_image_program_is_pie`], invariant M9): an image never holds
/// a fixed-address file. The result must hold no account file or hash
/// ([`check_no_accounts`]; KuraFS 6M-2, invariant K-R6), or the build fails.
fn ramdisk(
    root: &Path,
    programs: &[(&str, PathBuf)],
    which: Ramdisk,
    local: bool,
    made: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, String> {
    ramdisk_for(root, programs, which, local, made, crate::guest::Guest::X86)
}
fn ramdisk_for(
    root: &Path,
    programs: &[(&str, PathBuf)],
    which: Ramdisk,
    local: bool,
    made: &[(String, Vec<u8>)],
    guest: crate::guest::Guest,
) -> Result<Vec<u8>, String> {
    if guest == crate::guest::Guest::Arm {
        for (_, path) in programs {
            guest.check_static(path)?;
        }
    } else {
        crate::pie::every_image_program_is_pie(programs)?;
    }
    let mut files: Vec<(&str, PathBuf)> = programs.to_vec();
    if which == Ramdisk::Graphical {
        for (program, [to, manifest], source) in [
            (
                "bin/suzuri",
                [
                    "applications/Suzuri.app/bin/suzuri",
                    "applications/Suzuri.app/app.toml",
                ],
                "user-std/suzuri/Suzuri.app/app.toml",
            ),
            ("bin/kokoro", KOKORO, "user-std/kokoro/Kokoro.app/app.toml"),
        ] {
            let (path, _) = files
                .iter_mut()
                .find(|(path, _)| *path == program)
                .ok_or_else(|| format!("the graphical image needs {program}"))?;
            *path = to;
            files.push((manifest, root.join(source)));
        }
    }
    files.extend(config_files(which, local).into_iter().map(|(path, src)| {
        let src = if guest == crate::guest::Guest::Arm && path == "etc/drivers.conf" {
            "user/conf/drivers-arm.conf"
        } else {
            src
        };
        (path, root.join(src))
    }));
    let dirs: BTreeSet<&str> = files
        .iter()
        .map(|(path, _)| *path)
        .chain(made.iter().map(|(path, _)| path.as_str()))
        .flat_map(|path| path.match_indices('/').map(|(i, _)| &path[..i]))
        .collect();
    let mut w = Writer::new();
    for dir in dirs {
        w.add_dir(dir)
            .map_err(|e| format!("ramdisk: directory {dir}: {e:?}"))?;
    }
    for (path, src) in files {
        let mut data = fs::read(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
        if matches!(
            which,
            Ramdisk::Desktop | Ramdisk::Graphical | Ramdisk::Terminal | Ramdisk::DesktopControl
        ) && path == "etc/services.conf"
        {
            let services = desktop_profile(
                std::str::from_utf8(&data).map_err(|e| e.to_string())?,
                which,
                DesktopBudget::active(which == Ramdisk::Graphical, guest),
            );
            data = if which == Ramdisk::Graphical && !local {
                desktop::scripted_services(&services)
            } else {
                services
            }
            .into_bytes();
        }
        if (crate::gpu::enabled() || crate::gpu::checking())
            && !matches!(which, Ramdisk::Services | Ramdisk::Kura)
        {
            crate::gpu::configure(path, &mut data)?;
        }
        if path == "etc/console.conf" {
            data = resolve_console_conf(&data, || image_zone(root))
                .map_err(|e| format!("{}: {e}", src.display()))?
                .into_bytes();
        }
        w.add_file(path, &data)
            .map_err(|e| format!("ramdisk: {path}: {e:?}"))?;
    }
    for (path, data) in made {
        w.add_file(path, data)
            .map_err(|e| format!("ramdisk: {path}: {e:?}"))?;
    }
    // Whole pages: the kernel backs the ramdisk's memory object with the module's own frames
    // (phase 7.8 Task 1). Zeros after the archive's end blocks read as more of its end.
    let mut bytes = w.finish();
    bytes.resize(bytes.len().next_multiple_of(PAGE), 0);
    check_no_accounts(&bytes).map_err(|e| format!("the {which:?} ramdisk: {e}"))?;
    if which == Ramdisk::Graphical {
        check_kokoro(&bytes, false)?;
    }
    Ok(bytes)
}

/// Kokoro in the boot module of the graphical image, where `appd` looks for it
/// (`user-std/appd/src/system.rs`).
const KOKORO: [&str; 2] = [
    "applications/Kokoro.app/bin/kokoro",
    "applications/Kokoro.app/app.toml",
];
/// The most pages that `Kokoro.app` may take there: 6 MiB. `appd` reads no more of its program.
const KOKORO_PAGES: usize = 1536;
/// What only a Kokoro with the feature `guest-check` holds (`user-std/kokoro/src/guest_check.rs`).
const GUEST_CHECK: &[u8] = b"no network service";

/// Refuses a graphical boot module whose Kokoro is too large, or does not have the feature
/// `guest-check` as `check` says: no image but that of `kokoro-check` may have it.
fn check_kokoro(initrd: &[u8], check: bool) -> Result<(), String> {
    let archive = sumi_initrd::Archive::new(initrd);
    let mut pages = 0;
    for path in KOKORO {
        let file = archive
            .find(path)
            .ok_or_else(|| format!("the graphical image needs {path}"))?;
        pages += file.len().div_ceil(PAGE);
    }
    if pages > KOKORO_PAGES {
        return Err(format!(
            "Kokoro.app has {pages} pages, and may have {KOKORO_PAGES} in the boot module"
        ));
    }
    let program = archive.find(KOKORO[0]).unwrap_or_default();
    let has = program.windows(GUEST_CHECK.len()).any(|w| w == GUEST_CHECK);
    match (has, check) {
        (true, false) => {
            Err("a Kokoro with the feature guest-check is for kokoro-check alone".into())
        }
        (false, true) => Err("kokoro-check needs a Kokoro with the feature guest-check".into()),
        _ => Ok(()),
    }
}

/// The graphical boot module `initrd` with `program`, a Kokoro with the feature `guest-check`, in
/// place of its own.
fn with_checked_kokoro(initrd: &[u8], program: &[u8]) -> Result<Vec<u8>, String> {
    let changed = with_file(initrd, KOKORO[0], program)?;
    check_kokoro(&changed, true)?;
    Ok(changed)
}

/// The boot module `initrd` with `data` as its file `path`, which has to be there.
fn with_file(initrd: &[u8], path: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    changed(initrd, path, Some(data))
}

/// The same without the folder of Kokoro.
pub(crate) fn without_kokoro(initrd: &[u8]) -> Result<Vec<u8>, String> {
    changed(initrd, "applications/Kokoro.app", None)
}

/// With `data` in the file `path`, or without `path` and all that is in it.
fn changed(initrd: &[u8], path: &str, data: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut out = Writer::new();
    let mut changed = false;
    for entry in sumi_initrd::Archive::new(initrd).entries() {
        let entry = entry.map_err(|e| format!("{e:?}"))?;
        let at = entry.path();
        let inside = Path::new(at).starts_with(path);
        if inside && data.is_none() {
            changed = true;
            continue;
        }
        if matches!(entry.kind, sumi_initrd::EntryKind::Dir) {
            out.add_dir(at)
        } else if at == path {
            changed = true;
            out.add_file(at, data.unwrap_or_default())
        } else {
            out.add_file(at, entry.data)
        }
        .map_err(|e| format!("{at}: {e:?}"))?;
    }
    if !changed {
        return Err(format!("no {path} in the test ramdisk"));
    }
    let mut bytes = out.finish();
    bytes.resize(bytes.len().next_multiple_of(PAGE), 0);
    Ok(bytes)
}

/// The paths of the public account files a boot module once held: none may be there (KuraFS
/// 6M-2). The hash file it also held, under `private/`, is refused with that folder
/// ([`PRIVATE_DIR`]).
const ACCOUNT_PATHS: [&str; 2] = ["etc/passwd", "etc/group"];
/// The private files' folder of a boot module (`sumi_bootfs::PRIVATE`): it held only the hash
/// file, so nothing may be under it.
const PRIVATE_DIR: &str = "private";
/// The start of every password hash xtask or `accountd` makes (`sumi_accounts::hash`'s PHC
/// string, `$argon2id$v=19$m=…,t=…,p=…$salt$hash`).
const HASH_MARK: &[u8] = b"$argon2";

/// Whether `data` holds a whole Argon2 PHC string: `$argon2id$`, `$argon2i$` or `$argon2d$`;
/// a version `v=<digits>$`, or none (the form before version 19); one or more parameters
/// `name=value`, comma-separated (`m=`, `t=`, `p=`, and `keyid=` or `data=` if any: names of
/// lower-case letters, values of base-64 characters), then `$`, a salt and a hash, each one or
/// more base-64 characters, `$` between them. Only that shape (review rounds 1 and 2): a program
/// that hashes, once one is in a boot module (6M-3), holds the format's pieces but no whole hash.
fn holds_a_hash(data: &[u8]) -> bool {
    fn b64(b: &u8) -> bool {
        b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/'
    }
    // At least one byte `take` takes; the rest after them.
    fn run(s: &[u8], take: fn(&u8) -> bool) -> Option<&[u8]> {
        let n = s.iter().take_while(|b| take(b)).count();
        (n > 0).then(|| &s[n..])
    }
    // One parameter, `name=value`; the rest after it.
    fn param(s: &[u8]) -> Option<&[u8]> {
        let s = run(s, u8::is_ascii_lowercase)?.strip_prefix(b"=")?;
        run(s, b64)
    }
    let shape = |s: &[u8]| -> Option<()> {
        let s = s.strip_prefix(HASH_MARK)?;
        let s = ["id$", "i$", "d$"]
            .iter()
            .find_map(|v| s.strip_prefix(v.as_bytes()))?;
        let s = s
            .strip_prefix(b"v=")
            .and_then(|v| run(v, u8::is_ascii_digit))
            .and_then(|v| v.strip_prefix(b"$"))
            .unwrap_or(s);
        let mut s = param(s)?;
        while let Some(next) = s.strip_prefix(b",") {
            s = param(next)?;
        }
        let s = run(s.strip_prefix(b"$")?, b64)?;
        run(s.strip_prefix(b"$")?, b64).map(|_| ())
    };
    (0..data.len()).any(|at| data[at..].starts_with(HASH_MARK) && shape(&data[at..]).is_some())
}

/// Refuses a boot module `initrd` that holds an account file or a hash (KuraFS 6M-2,
/// invariant K-R6; recovery spec: no permanent ESP or boot module may hold account seeds or
/// hashes): an entry `etc/passwd` or `etc/group`, anything under `private/` (the folder
/// included), any entry whose bytes hold a whole password hash ([`holds_a_hash`]), or an
/// archive that does not read. Fail closed: every boot module xtask packs or writes passes
/// it, so a build that would put accounts in one fails. Its callers: [`ramdisk_for`] (every
/// ramdisk of either architecture, as packed), [`Image::shutdown_test`] (its rewritten
/// ramdisk), and
/// [`write_initrd`], the one writer of an ESP's ramdisk, which [`assemble`] and, in
/// `arm_boot.rs` and `gpu/check.rs`, the AArch64 boot check, launch and kernel-test boots
/// use; [`assemble`] also calls it before it writes anything.
pub(crate) fn check_no_accounts(initrd: &[u8]) -> Result<(), String> {
    for entry in sumi_initrd::Archive::new(initrd).entries() {
        let entry = entry.map_err(|e| format!("the boot module does not read: {e:?}"))?;
        check_shared_file("the boot module", entry.path(), entry.data)?;
    }
    Ok(())
}

/// Apply the same account exclusion to boot files and to the payload
/// copied onto removable installation media. Never print file contents.
pub(super) fn check_shared_file(source: &str, path: &str, data: &[u8]) -> Result<(), String> {
    if ACCOUNT_PATHS.contains(&path)
        || path == PRIVATE_DIR
        || path.starts_with(&format!("{PRIVATE_DIR}/"))
        || path.starts_with("service/accountd/")
    {
        return Err(format!("{source} holds the account file {path}"));
    }
    if holds_a_hash(data) {
        return Err(format!("{source}'s {path} holds a password hash"));
    }
    Ok(())
}

/// Writes the boot module `initrd` into the ESP `esp` as its ramdisk (`boot/sumi.initrd`),
/// owner-only (mode 0600, task 2 review M10; kept since KuraFS 6M-2 as defence in depth), in
/// place of any there: written whole to a new file of its own in the same folder, made 0600
/// from the start, then renamed over the old one, so the ramdisk is the old one or the new one
/// and never a part (review round 2). Refused, with nothing written, removed or renamed, if it
/// holds accounts ([`check_no_accounts`]). Every ESP's ramdisk is written here (review round 1,
/// quality minor 6).
pub(crate) fn write_initrd(esp: &Path, initrd: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    check_no_accounts(initrd)?;
    let file = esp.join(INITRD);
    let temp = esp.join(format!("{INITRD}.new-{}", std::process::id()));
    let io = |e: std::io::Error| format!("{}: {e}", file.display());
    // One left by a write that was cut off is this process's to replace.
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(e)),
    }
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut f| f.write_all(initrd).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&temp, &file));
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(io(e));
    }
    Ok(())
}

/// `console.conf` as it goes into an image (phase 7.6 Task 3, spec §5.3): its `timezone = host`
/// replaced by the rule `zone` gives (`host` is for the build only: the system's parser refuses
/// it). `zone` is called only if the file says `host`, so a test image, whose rule is fixed,
/// never looks at the machine.
fn resolve_console_conf(
    text: &[u8],
    zone: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let text = String::from_utf8(text.to_vec()).map_err(|_| "not UTF-8".to_string())?;
    // A marker no file holds: if resolving changes nothing there is no `host` to resolve.
    if sumi_config::console::resolve_host(&text, "\u{1}") == text {
        return Ok(text);
    }
    Ok(sumi_config::console::resolve_host(&text, &zone()?))
}

/// The rule of the image being built at `root` ([`crate::timezone::image_rule`]), looked up once
/// per run: every image of the run gets the same zone, and the warning is printed once.
fn image_zone(root: &Path) -> Result<String, String> {
    static ZONE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(rule) = ZONE.get() {
        return Ok(rule.clone());
    }
    let rule = crate::timezone::image_rule(root)?;
    Ok(ZONE.get_or_init(|| rule).clone())
}

/// The page size: the boot module, the ramdisk, is a whole number of pages (invariant B2).
const PAGE: usize = 4096;

/// Runs clippy on the kernel (with the `ktest` feature, so the tests are checked too); any
/// finding is an error.
pub fn clippy(root: &Path) -> Result<(), String> {
    let (mut cmd, _, _) = kernel_cargo(root, "clippy", true, Ramdisk::Normal)?;
    let status = cmd
        .args(["--", "-D", "warnings"])
        .status()
        .map_err(|e| format!("failed to run cargo clippy: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo clippy on the kernel failed with {status}"))
    }
}

/// A built kernel and ramdisk, ready to be put on any number of ESPs ([`assemble`]), and the
/// files of its `/sys` for the disks it boots with.
pub struct Image {
    pub guest: crate::guest::Guest,
    /// A copy of the kernel ELF that a later build of another flavour does not overwrite.
    kernel: PathBuf,
    initrd: Vec<u8>,
    /// `/sys`'s files ([`sys_files`]) when the image holds them on Kura ([`holds_sys`]): each
    /// disk it boots with gets them in its volume `sys` ([`crate::kura::sync_sys`]).
    sys: Option<Vec<SysFile>>,
    /// What a new Kura disk booted with it is given (KuraFS 6M-2: its accounts in xtask's
    /// memory only, [`image_of`]).
    seed: crate::kura::Seed,
}

fn delayed_commits(config: &str) -> Result<String, String> {
    let marker = "[service kurafsd]\n";
    if config.matches(marker).count() != 1 {
        return Err("expected one kurafsd".into());
    }
    let result = config.replace(marker, "[service kurafsd]\nargs = commit_interval_s 3600\n");
    sumi_config::parse(&result)
        .and_then(|c| c.check("/"))
        .map_err(|e| format!("{e:?}"))?;
    Ok(result)
}
#[test]
fn only_the_shutdown_boot_delays_kura_commits() {
    let config = include_str!("../../user/testconf/login.conf");
    let result = delayed_commits(config).unwrap();
    assert_eq!(
        result.replace("args = commit_interval_s 3600\n", ""),
        config
    );
}
impl Image {
    /// Select the same direct startup for a real launch and disposable boots.
    pub(crate) fn request_recovery(&mut self) -> Result<(), String> {
        self.initrd = recovery_module(&self.initrd)?;
        Ok(())
    }

    /// Pair the final system file list with this exact boot module, including
    /// the pin preserved across the change to explicit recovery.
    pub(super) fn install_media(
        &self,
        dir: &Path,
        which: Ramdisk,
    ) -> Result<crate::install::Media, String> {
        let files = self.sys().ok_or("installation requires a system image")?;
        crate::install::write_media(dir, self.guest, which, &self.initrd, files)
    }

    /// Give the disk of a test boot these files in `/etc` too, `(name, bytes)`. No other image has
    /// them.
    pub(crate) fn with_etc_files(mut self, files: Vec<(String, Vec<u8>)>) -> Self {
        self.seed.etc_files.extend(files);
        self
    }

    /// Extend only the disposable terminal image. The application is never
    /// part of the checkout's system volume or an interactive login image.
    pub(crate) fn sdk_bundle(
        &mut self,
        name: &str,
        entries: Vec<(String, Vec<u8>)>,
    ) -> Result<(), String> {
        let mut out = Writer::new();
        let mut changed = false;
        for entry in sumi_initrd::Archive::new(&self.initrd).entries() {
            let entry = entry.map_err(|e| format!("{e:?}"))?;
            let path = entry.path();
            if path == "etc/services.conf" {
                let config = std::str::from_utf8(entry.data).map_err(|e| e.to_string())?;
                if config.matches("\nargs = terminal\n").count() != 1 {
                    return Err("expected terminal test service".into());
                }
                let config = config.replace("\nargs = terminal\n", "\nargs = sdk\n");
                changed = true;
                out.add_file(path, config.as_bytes())
            } else if matches!(entry.kind, sumi_initrd::EntryKind::Dir) {
                out.add_dir(path)
            } else {
                out.add_file(path, entry.data)
            }
            .map_err(|e| format!("{path}: {e:?}"))?;
        }
        if !changed {
            return Err("missing SDK test services".into());
        }
        let mut dirs = BTreeSet::new();
        for (file, bytes) in entries {
            let path = format!("applications/{name}.app/{file}");
            for (end, _) in path.match_indices('/') {
                let dir = &path[..end];
                if dirs.insert(dir.to_owned()) {
                    out.add_dir(dir).map_err(|e| format!("{dir}: {e:?}"))?;
                }
            }
            out.add_file(&path, &bytes)
                .map_err(|e| format!("{path}: {e:?}"))?;
        }
        self.initrd = out.finish();
        self.initrd
            .resize(self.initrd.len().next_multiple_of(PAGE), 0);
        Ok(())
    }

    /// Let `sudo` remember as on a real system. The test policy never does, so a boot with
    /// it cannot tell who asks again.
    pub(crate) fn use_shipped_policy(&mut self, root: &Path) -> Result<(), String> {
        let shipped = root.join("user/conf/policy.conf");
        let shipped = std::fs::read(&shipped).map_err(|e| format!("{}: {e}", shipped.display()))?;
        self.initrd = with_file(&self.initrd, "etc/policy.conf", &shipped)?;
        Ok(())
    }

    /// Put `program`, a Kokoro with the feature `guest-check`, in place of the shipped one. Only
    /// `kokoro-check` boots such an image.
    pub(crate) fn use_checked_kokoro(&mut self, program: &[u8]) -> Result<(), String> {
        self.initrd = with_checked_kokoro(&self.initrd, program)?;
        Ok(())
    }

    /// For the checks that open programs in the old launcher, which comes if there is no Kokoro. Each of
    /// them goes to the runner in Task 13b of the assistant's third round, and then this goes.
    pub(crate) fn with_launcher(mut self) -> Result<Self, String> {
        self.leave_kokoro_out()?;
        Ok(self)
    }

    /// A boot image without Kokoro.
    pub(crate) fn leave_kokoro_out(&mut self) -> Result<(), String> {
        self.initrd = without_kokoro(&self.initrd)?;
        Ok(())
    }

    /// `kokoro` never answers. Only `starter-check` boots this one.
    pub(crate) fn use_hanging_kokoro(&mut self, kokoro: &[u8]) -> Result<(), String> {
        self.initrd = with_file(&self.initrd, KOKORO[0], kokoro)?;
        Ok(())
    }

    /// Reuse the compiled login system. Change just the first-stage service arguments.
    pub fn shutdown_test(&self) -> Result<Self, String> {
        let mut out = Writer::new();
        let mut changed = false;
        for e in sumi_initrd::Archive::new(&self.initrd).entries() {
            let e = e.map_err(|e| format!("{e:?}"))?;
            let path = e.path();
            if path == "etc/services.conf" {
                let config =
                    delayed_commits(std::str::from_utf8(e.data).map_err(|e| e.to_string())?)?;
                changed = true;
                out.add_file(path, config.as_bytes())
            } else if matches!(e.kind, sumi_initrd::EntryKind::Dir) {
                out.add_dir(path)
            } else {
                out.add_file(path, e.data)
            }
            .map_err(|e| format!("{e:?}"))?;
        }
        if !changed {
            return Err("no services.conf in login ramdisk".into());
        }
        let initrd = out.finish();
        check_no_accounts(&initrd).map_err(|e| format!("the shutdown test image: {e}"))?;
        Ok(Self {
            guest: self.guest,
            kernel: self.kernel.clone(),
            seed: self.seed.clone(),
            initrd,
            sys: self.sys.clone(),
        })
    }

    /// The files of the volume `sys` of each disk this image boots with (phase 10 stage 4,
    /// Task 6); `None` for an image that does not hold `/sys` on Kura ([`holds_sys`]).
    pub fn sys(&self) -> Option<&[SysFile]> {
        self.sys.as_deref()
    }

    /// What a new Kura disk booted with this image is given (phase 10 stage 3, decision C6;
    /// KuraFS 6M-2): the accounts files of its source, which xtask writes directly into the
    /// new pool and no boot module holds, and its ramdisk's `console.conf`.
    pub fn seed(&self) -> &crate::kura::Seed {
        &self.seed
    }
}

/// The ramdisk `initrd`'s `etc/console.conf`, byte for byte (as resolved for the image), so a
/// new disk's `/etc/console.conf` is the image's. Configuration, not account data: it stays in
/// the boot module (KuraFS 6M-2).
pub fn console_conf_of(initrd: &[u8]) -> Result<Vec<u8>, String> {
    sumi_initrd::Archive::new(initrd)
        .find("etc/console.conf")
        .map(<[u8]>::to_vec)
        .ok_or_else(|| "the ramdisk has no etc/console.conf".to_string())
}

/// The seed of the normal image `cargo xtask build` makes, without building it: for `cargo
/// xtask kura-image`. Its accounts are the owner's, from `conf/accounts.local` under `root` if
/// that is there ([`crate::accounts::files_for`] of [`crate::accounts::Source::Owner`]),
/// written directly into the new pool (KuraFS 6M-2); its `console.conf` is that of the normal
/// ramdisk, which holds no accounts.
pub fn normal_seed(root: &Path) -> Result<crate::kura::Seed, String> {
    let accounts =
        crate::accounts::files_for(root, crate::accounts::source(Ramdisk::Normal, true))?;
    let console_conf = normal_console_conf(root)?;
    Ok(crate::kura::Seed {
        accounts,
        console_conf,
        applications: Vec::new(),
        // No `net.conf` or `hosts`: `netd` takes DHCP's DNS servers. Nor a `models.toml`, which
        // only a run disk has.
        etc_files: Vec::new(),
    })
}

/// The `console.conf` of the normal ramdisk under `root`, resolved: what `cargo xtask
/// kura-image --first-boot` writes into its fresh pool (KuraFS 6M-3), reading no account file.
pub fn normal_console_conf(root: &Path) -> Result<Vec<u8>, String> {
    console_conf_of(&ramdisk(root, &[], Ramdisk::Normal, false, &[])?)
}

/// Builds the kernel (`ktest` or not) and the ramdisk `which` ([`Ramdisk`]: its programs and
/// configuration files), and fetches Limine if it is missing. A test image: the accounts its
/// disks get are root alone or the test users, never the owner's
/// ([`crate::accounts::source`], ruling K10).
pub fn compile(root: &Path, ktest: bool, which: Ramdisk) -> Result<Image, String> {
    compile_with(
        root,
        ktest,
        which,
        crate::accounts::source(which, false),
        false,
        None,
        Vec::new(),
    )
}

/// Standalone login. Only the interactive command may seed local accounts.
/// The multi-boot runner uses `compile` and always gets the test users.
pub fn compile_graphical(root: &Path, headless: bool) -> Result<Image, String> {
    let which = Ramdisk::Graphical;
    compile_with(
        root,
        false,
        which,
        crate::accounts::source(which, !headless),
        !headless,
        local_doom(root, which, !headless)?.as_ref(),
        Vec::new(),
    )
}

/// The Doom boot's image (plan 7.5 Task 3): the normal kernel and [`Ramdisk::Doom`], with
/// Doom built ([`crate::doom::build`]) and `doom`'s WAD. A local build only (invariant T6).
pub fn compile_doom(root: &Path, doom: &crate::doom::Doom) -> Result<(Image, Image), String> {
    let build = |which| {
        compile_with(
            root,
            false,
            which,
            crate::accounts::source(which, false),
            false,
            Some(doom),
            Vec::new(),
        )
    };
    Ok((build(Ramdisk::Doom)?, build(Ramdisk::Graphical)?))
}

/// Add the test client only to a separate disposable graphical image.
/// Neither the ordinary desktop nor the general login image carries it.
pub(super) fn test_image(
    root: &Path,
    guest: crate::guest::Guest,
    which: Ramdisk,
) -> Result<Image, String> {
    test_image_adding(root, guest, which, Vec::new())
}

/// [`test_image`] with the files `extra` added to its `sys` before its boot module is packed
/// ([`boot_module`]), so the boot module's installation pin covers them (KuraFS 6M-1b).
fn test_image_adding(
    root: &Path,
    guest: crate::guest::Guest,
    which: Ramdisk,
    extra: Vec<SysFile>,
) -> Result<Image, String> {
    match guest {
        crate::guest::Guest::X86 => compile_with(
            root,
            false,
            which,
            crate::accounts::source(which, false),
            false,
            None,
            extra,
        ),
        crate::guest::Guest::Arm => {
            let _lock = crate::lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
            ArmImages::new(root)?.compile_adding(root, which, None, extra)
        }
    }
}

/// Build exactly the graphical installation system for an isolated
/// `kura-boot graphical-install` check. This fixture needs the local desktop
/// policy and Edit install source, never the owner's accounts or games.
/// Save the matching ordinary boot module outside the ESP for a subsequent
/// first start. The check itself always requests recovery.
pub(super) fn installation_fixture(
    root: &Path,
    guest: crate::guest::Guest,
    dir: &Path,
) -> Result<Image, String> {
    use crate::guest::Guest;
    let which = Ramdisk::Graphical;
    let mut image = match guest {
        Guest::X86 => compile_with(
            root,
            false,
            which,
            crate::accounts::Source::RootOnly,
            true,
            None,
            Vec::new(),
        )?,
        Guest::Arm => {
            let _lock = crate::lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
            let images = ArmImages::new(root)?;
            let (initrd, sys, _) =
                arm_contents(root, which, true, Some(&images.library), None, Vec::new())?;
            let accounts = crate::accounts::files_for(root, crate::accounts::Source::RootOnly)?;
            image_of(guest, images.kernel, which, false, initrd, sys, accounts)?
        }
    };
    if !image.sys().is_some_and(|files| {
        files
            .iter()
            .any(|f| f.path == "share/applications/Edit.app/bin/Edit" && f.mode == 0o755)
    }) {
        return Err("graphical installation image lacks the Edit executable".into());
    }
    fs::create_dir(dir.join("boot")).map_err(|e| e.to_string())?;
    write_initrd(dir, &image.initrd)?;
    image.request_recovery()?;
    Ok(image)
}

/// The desktop pressure image: the graphical test image with the Kura test client in its `sys`
/// as `bin/kuraqual`. The client is built and added before the image's boot module is packed
/// (KuraFS 6M-1b), so the boot module's installation pin is that of the `sys` this image's
/// disks get, client included.
pub(super) fn pressure_image(root: &Path, guest: crate::guest::Guest) -> Result<Image, String> {
    let test = crate::user::build_for(root, false, Ramdisk::Kura, guest)?;
    let (_, elf) = test
        .ramdisk
        .into_iter()
        .find(|(path, _)| *path == "bin/kurafstest")
        .ok_or("missing Kura guest test client")?;
    // Read now: the graphical image's build below must not change these bytes, which
    // `boot_module` checks as a program of `bin/` before it adds them.
    let client = SysFile {
        path: "bin/kuraqual".into(),
        mode: 0o755,
        data: fs::read(&elf).map_err(|e| format!("Kura test client: {e}"))?,
    };
    with_client(Ramdisk::Graphical, client, |extra| {
        test_image_adding(root, guest, Ramdisk::Graphical, extra)
    })
}

/// The pressure image's glue (KuraFS 6M-1c): `build` makes the image of `which` with `client`
/// handed in as the one file added to its `sys` (`extra`, [`boot_module`]), and the image it
/// answers must hold the client in its `sys` and carry the pin of exactly that `sys`
/// ([`check_pinned`]), else the build fails. So a client added after the pin, or dropped on
/// the way to [`Image::sys`] in a build's own glue (`test_image_adding`, `compile_with`,
/// `ArmImages::compile_adding`, `arm_contents`, which need the kernel and guest toolchains and
/// no host test reaches), fails the pressure image's build rather than giving disks a `sys`
/// that the pin does not name.
fn with_client(
    which: Ramdisk,
    client: SysFile,
    build: impl FnOnce(Vec<SysFile>) -> Result<Image, String>,
) -> Result<Image, String> {
    let image = build(vec![client.clone()])?;
    if !image.sys.as_ref().is_some_and(|sys| sys.contains(&client)) {
        return Err(format!(
            "the {which:?} image's sys does not hold the added {}",
            client.path
        ));
    }
    check_pinned(&image, which)?;
    Ok(image)
}

/// Build an x86 image. `local` selects the interactive desktop policy and
/// Edit independently of `accounts`. A machine using a persistent disk
/// needs the desktop but never the owner's host credentials. Add any
/// optional game and `extra` files to `sys` before pinning ([`boot_module`]).
fn compile_with(
    root: &Path,
    ktest: bool,
    which: Ramdisk,
    accounts: crate::accounts::Source,
    local: bool,
    doom: Option<&crate::doom::Doom>,
    extra: Vec<SysFile>,
) -> Result<Image, String> {
    let (mut cargo, programs, sys_programs) = kernel_cargo(root, "build", ktest, which)?;
    run(&mut cargo)?;
    let doom_files = match doom {
        Some(doom) => crate::doom::image_files(root, doom, crate::guest::Guest::X86)?,
        None => Vec::new(),
    };
    let sys_programs: Vec<(&str, PathBuf)> = sys_programs
        .into_iter()
        .chain(
            doom_files
                .iter()
                .map(|(path, src)| (path.as_str(), src.clone())),
        )
        .collect();

    ensure_limine(root)?;

    // Both flavours build to the same path: keep this one's apart. (On APFS `fs::copy` clones
    // the file, so the copies cost no space or time.)
    let images = root.join("target/sumi/images");
    fs::create_dir_all(&images).map_err(|e| format!("cannot create {}: {e}", images.display()))?;
    // Limine keeps the x86 ELF resident. DWARF alone can consume the
    // headroom for a second HD seat image during a terminal resize.
    // Keep the full build for the debugger and use a distinct boot copy
    // so compiling the other concurrent test images cannot replace it.
    let terminal = !ktest && which == Ramdisk::Terminal;
    let kernel = images.join(if ktest {
        "sumi-kernel.ktest"
    } else if terminal {
        "sumi-kernel.terminal"
    } else {
        "sumi-kernel"
    });
    remove_file(&kernel)?;
    let built = root.join("target/kernel/x86_64-unknown-none/release/sumi-kernel");
    if terminal {
        let objcopy = crate::doctor::LlvmTools::find()?
            .ar
            .with_file_name("llvm-objcopy");
        run(Command::new(objcopy)
            .arg("--strip-debug")
            .arg(&built)
            .arg(&kernel))?;
    } else {
        fs::copy(&built, &kernel).map_err(|e| format!("cannot copy {}: {e}", built.display()))?;
    }
    // Into the image's seed only, never into the boot module (KuraFS 6M-2).
    let account_files = crate::accounts::files_for(root, accounts)?;
    let made_sys = system_data(root, which)?;
    let interactive = which == Ramdisk::Graphical && local;
    // `sys` first, final, then the boot module with its pin (KuraFS 6M-1b).
    let mut sys = sys_files(
        &sys_programs,
        &made_sys,
        holds_c_library(which, ktest)
            .then(|| c_library(root))
            .transpose()?
            .as_ref(),
    )
    .map_err(|e| format!("the {which:?} image: {e}"))?;
    let guest = crate::guest::Guest::X86;
    // Before the boot module, so its pin names Edit's install source in `sys`.
    let applications = desktop_applications(root, guest, interactive, &mut sys)?;
    let (initrd, sys) = boot_module(
        root,
        &programs,
        which,
        ktest,
        interactive,
        guest,
        sys,
        extra,
    )?;
    validate_desktop(which, &initrd, &made_sys, guest, interactive)?;
    let mut image = image_of(guest, kernel, which, ktest, initrd, sys, account_files)?;
    image.seed.applications = applications;
    Ok(image)
}

/// The applications preinstalled on a new disk of a `guest` build, and their install source:
/// for an interactive graphical build (`interactive_graphical`), Sumi Edit's bundle files under
/// `Edit.app/` ([`crate::sdk::editor_files`]), which go into the seed's
/// [`crate::kura::Seed::applications`] and so reach `/applications` only on a new disk, in the
/// initial commit. The same bytes are added to `sys` under `share/applications/`, so
/// `/sys` refreshes keep the install source current without ever overwriting or restoring an
/// installed app. Called on the `sys` before its boot module is packed ([`boot_module`]), so
/// the installation pin covers the install source (KuraFS 6M-1b). Reads no account file and
/// nothing from the boot module (KuraFS 6M-2). Any other build gets none and `sys` is left
/// as it is.
pub(crate) fn desktop_applications(
    root: &Path,
    guest: crate::guest::Guest,
    interactive_graphical: bool,
    sys: &mut Vec<SysFile>,
) -> Result<Vec<SysFile>, String> {
    if !interactive_graphical {
        return Ok(Vec::new());
    }
    let applications = crate::sdk::editor_files(root, guest, false)?;
    sys.extend(applications.iter().cloned().map(|mut file| {
        file.path.insert_str(0, "share/applications/");
        file
    }));
    Ok(applications)
}

/// The files xtask makes for a build's `sys`: [`made_sys_files`], the image's test sources,
/// and its second stage ([`system_config_files`]).
fn system_data(root: &Path, which: Ramdisk) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut made_sys = made_sys_files(root)?;
    made_sys.extend(crate::user::test_sources(root, which)?);
    if which == Ramdisk::Graphical {
        made_sys.push((
            "share/examples/hello.c".into(),
            include_bytes!("../../user/c/window/hello.c").to_vec(),
        ));
    }
    made_sys.extend(system_config_files(root, which)?);
    Ok(made_sys)
}

fn validate_desktop(
    which: Ramdisk,
    initrd: &[u8],
    made_sys: &[(String, Vec<u8>)],
    guest: crate::guest::Guest,
    local: bool,
) -> Result<(), String> {
    if which == Ramdisk::Desktop {
        let (_, second) = made_sys
            .iter()
            .find(|(path, _)| path == "etc/services.conf")
            .ok_or("missing system service configuration")?;
        let second = std::str::from_utf8(second).map_err(|e| e.to_string())?;
        desktop::check_tray_start(initrd, second, guest)?;
    }
    if which == Ramdisk::Graphical {
        let first = sumi_initrd::Archive::new(initrd)
            .find("etc/services.conf")
            .ok_or("missing boot service configuration")?;
        // Validate the final composed graph, including device overrides.
        // An invalid replacement would otherwise disable Shift at runtime.
        let stage = sumi_initrd::Archive::new(initrd).find(RESCUE_CONFIG_FILE.0);
        sumi_config::boot::load(None, Some(first), stage, |_| {})?;
        let (_, second) = made_sys.iter()
            .find(|(path, _)| path == "etc/services.conf")
            .ok_or("missing system service configuration")?;
        desktop::check_profile(
            !local,
            std::str::from_utf8(first).map_err(|e| e.to_string())?,
            std::str::from_utf8(second).map_err(|e| e.to_string())?,
            DesktopBudget::active(true, guest),
            crate::gpu::enabled(),
            crate::gpu::cursor_plane(),
        )?;
    }
    Ok(())
}

pub fn arm_ktest(root: &Path) -> Result<(crate::user::Elfs, Vec<u8>), String> {
    let guest = crate::guest::Guest::Arm;
    let which = Ramdisk::Normal;
    let built = crate::user::build_for(root, true, which, guest)?;
    let initrd = ramdisk_for(root, &built.ramdisk, which, false, &[], guest)?;
    Ok((built.embedded, initrd))
}

pub(crate) struct ArmImages {
    kernel: PathBuf,
    library: CLibrary,
}

impl ArmImages {
    pub fn new(root: &Path) -> Result<Self, String> {
        let kernel =
            crate::arm_boot::kernel(root, &root.join("target/sumi/aarch64/images"), false)?
                .join("boot/sumi-kernel");
        let library = arm_library(root)?;
        Ok(Self { kernel, library })
    }
    pub fn compile(&self, root: &Path, which: Ramdisk) -> Result<Image, String> {
        self.compile_with(root, which, None)
    }
    pub fn compile_with(
        &self,
        root: &Path,
        which: Ramdisk,
        doom: Option<&crate::doom::Doom>,
    ) -> Result<Image, String> {
        self.compile_adding(root, which, doom, Vec::new())
    }
    /// [`ArmImages::compile_with`] with the files `extra` added to `sys` ([`boot_module`]).
    fn compile_adding(
        &self,
        root: &Path,
        which: Ramdisk,
        doom: Option<&crate::doom::Doom>,
        extra: Vec<SysFile>,
    ) -> Result<Image, String> {
        let library = holds_c_library(which, false).then_some(&self.library);
        // Not interactive (`local` false): no applications.
        let (initrd, sys, _) = arm_contents(root, which, false, library, doom, extra)?;
        let accounts = crate::accounts::files_for(root, crate::accounts::source(which, false))?;
        image_of(
            crate::guest::Guest::Arm,
            self.kernel.clone(),
            which,
            false,
            initrd,
            sys,
            accounts,
        )
    }
}

fn arm_library(root: &Path) -> Result<CLibrary, String> {
    let guest = crate::guest::Guest::Arm;
    let sysroot = crate::musl::build_for(guest, &root.join(crate::musl::ARM_OUT))?;
    crate::musl::check_for(guest, &sysroot)?;
    let tcc = crate::tcc::build(root, &sysroot)?;
    crate::tcc::check_for(guest, root, &tcc)?;
    c_library_from(root, &sysroot, &tcc)
}

/// The boot module, final `sys` and preinstalled applications ([`desktop_applications`]) of
/// an ARM build of `which` (`local` selects an interactive boot or installation media).
pub fn arm_files(
    root: &Path,
    which: Ramdisk,
    local: bool,
    mode: crate::kura::RunMode,
) -> Result<(Vec<u8>, Vec<SysFile>, Vec<SysFile>), String> {
    let library = arm_library(root)?;
    // Keep the shipped policy and console even when an optional local
    // game's configuration is broken. Recovery needs neither the game nor its WAD.
    let doom = local_doom(root, which, local && mode == crate::kura::RunMode::Ordinary)?;
    arm_contents(
        root,
        which,
        local,
        Some(&library),
        doom.as_ref(),
        Vec::new(),
    )
}

fn arm_contents(
    root: &Path,
    which: Ramdisk,
    local: bool,
    library: Option<&CLibrary>,
    doom: Option<&crate::doom::Doom>,
    extra: Vec<SysFile>,
) -> Result<(Vec<u8>, Vec<SysFile>, Vec<SysFile>), String> {
    let guest = crate::guest::Guest::Arm;
    let built = crate::user::build_for(root, false, which, guest)?;
    let made_sys = system_data(root, which)?;
    let game = doom
        .map(|game| crate::doom::image_files(root, game, guest))
        .transpose()?
        .unwrap_or_default();
    let mut programs = built.sys;
    programs.extend(
        game.iter()
            .map(|(name, path)| (name.as_str(), path.clone())),
    );
    // `sys` first, final, then the boot module with its pin (KuraFS 6M-1b).
    let mut system = sys_files_for(&programs, &made_sys, library, guest)?;
    // Before the boot module, so its pin names Edit's install source in `sys`.
    let applications =
        desktop_applications(root, guest, which == Ramdisk::Graphical && local, &mut system)?;
    let (initrd, system) = boot_module(
        root,
        &built.ramdisk,
        which,
        false,
        local,
        guest,
        system,
        extra,
    )?;
    validate_desktop(which, &initrd, &made_sys, guest, local)?;
    Ok((initrd, system, applications))
}

/// The files xtask makes for a system image: Fude's completion files for the tools
/// ([`crate::completions::files`], plan 7e Task 5), which every image holds as it holds the
/// tools (`/sys/share/fude/completions/`, phase 7.7 Task 4), kibi's syntax files
/// ([`crate::kibi::syntax_files`], phase 7.6: `/sys/share/kibi/syntax.d/`), Fude's shell
/// functions ([`crate::functions::files`]: `/sys/share/fude/functions/`) and the certificate
/// authorities Mozilla trusts, with their licence, which asks for that (phase 12:
/// `/sys/share/certs/`), `awk`'s licence (`/sys/share/awk/`), and the system's table of file
/// types (`/sys/share/types.toml`).
fn made_sys_files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = crate::completions::files();
    files.extend(crate::kibi::syntax_files(root)?);
    files.extend(crate::functions::files(root)?);
    // Its licence asks for the notice in what comes with the program.
    let notice = root.join(crate::awk::SOURCE).join("LICENSE");
    let bytes = fs::read(&notice).map_err(|e| format!("cannot read {}: {e}", notice.display()))?;
    files.push(("share/awk/LICENSE".into(), bytes));
    for name in ["trusted.pem", "LICENSE"] {
        let file = root.join("third_party/mozilla-certs").join(name);
        let bytes = fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        files.push((format!("share/certs/{name}"), bytes));
    }
    let types = root.join("user-std/appd/data/types.toml");
    let bytes = fs::read(&types).map_err(|e| format!("cannot read {}: {e}", types.display()))?;
    files.push(("share/types.toml".into(), bytes));
    Ok(files)
}

/// The second stage of a build's service configuration (phase 10 stage 4, R93): its source,
/// for the builds whose `/sys` is on Kura ([`holds_sys`]), whose first stage has `kurafsd`
/// publish `/sys`. Doom's ramdisk is the login boot's, and so is its second stage (ruling P7).
pub(crate) fn system_config(which: Ramdisk) -> Option<&'static str> {
    match which {
        Ramdisk::Normal => Some("user/conf/services-system.conf"),
        Ramdisk::Desktop | Ramdisk::Graphical | Ramdisk::Terminal | Ramdisk::DesktopControl =>
            Some(DESKTOP_SYSTEM),
        Ramdisk::Login | Ramdisk::Doom => Some("user/testconf/login-system.conf"),
        Ramdisk::Services | Ramdisk::Consoles | Ramdisk::Kura => None,
    }
}

/// The made `/sys` file of the second stage ([`system_config`]): `etc/services.conf`, which
/// `init` reads as `/sys/etc/services.conf` once `kurafsd` serves `/sys` (ruling P2: every build
/// that publishes `/sys` has one, so `init` never waits for it in vain).
fn system_config_files(root: &Path, which: Ramdisk) -> Result<Vec<(String, Vec<u8>)>, String> {
    let Some(src) = system_config(which) else {
        return Ok(Vec::new());
    };
    let path = root.join(src);
    let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let data = service_text(src, &text, which);
    Ok(vec![("etc/services.conf".to_string(), data.into_bytes())])
}

pub fn ensure_limine(root: &Path) -> Result<(), String> {
    let limine = root.join("target/limine");
    if !limine.exists() {
        run(Command::new("git")
            .args([
                "-c",
                "advice.detachedHead=false",
                "clone",
                "--quiet",
                "--depth",
                "1",
                "--branch",
                LIMINE_TAG,
                LIMINE_URL,
            ])
            .arg(&limine))?;
    }

    Ok(())
}

/// Removes the file at `path` if there is one.
fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// A display mode for Limine to set (`resolution:`, Limine v11 `CONFIG.md`): width and height
/// in pixels, 32 bpp.
pub type Resolution = (u32, u32);

/// The text of `limine.conf`: one entry booting the kernel with its one module, the ramdisk
/// (the kernel finds it by the end of its path, and panics without it: invariant B2), and
/// `cmdline`, in the display mode `resolution` if given (else the one Limine picks, the
/// firmware's).
pub fn limine_conf(cmdline: &str, resolution: Option<Resolution>) -> String {
    // `module_path` as Limine v11's CONFIG.md gives it for the Limine protocol.
    let mut conf = format!(
        "timeout: 0\n/Sumi\n    protocol: limine\n    path: boot():/boot/sumi-kernel\n    module_path: boot():/{INITRD}\n    cmdline: {cmdline}\n"
    );
    if let Some((width, height)) = resolution {
        conf.push_str(&format!("    resolution: {width}x{height}\n"));
    }
    conf
}

/// Puts `image` with the kernel command line `cmdline` on a fresh ESP at `files.esp`, to boot
/// in the display mode `resolution` if given, and gives `files.vars` the firmware's empty
/// variable store if it has none yet.
pub fn assemble(
    root: &Path,
    image: &Image,
    cmdline: &str,
    resolution: Option<Resolution>,
    files: &Files,
) -> Result<(), String> {
    if cmdline.contains(['\n', '\r']) {
        return Err("the kernel command line must not contain a newline".into());
    }
    // Before anything is written: no ESP holds account files or hashes (KuraFS 6M-2).
    check_no_accounts(&image.initrd)?;
    let esp = root.join(&files.esp);
    match fs::remove_dir_all(&esp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove {}: {e}", esp.display())),
    }
    let io = |e: std::io::Error| format!("{}: {e}", esp.display());
    fs::create_dir_all(esp.join("EFI/BOOT")).map_err(io)?;
    fs::create_dir_all(esp.join("boot/limine")).map_err(io)?;
    let arm = image.guest == crate::guest::Guest::Arm;
    let efi = if arm { "BOOTAA64.EFI" } else { "BOOTX64.EFI" };
    fs::copy(
        root.join("target/limine").join(efi),
        esp.join("EFI/BOOT").join(efi),
    )
    .map_err(io)?;
    let display;
    let cmdline = if arm && resolution == Some((1920, 1200)) {
        display = format!("{cmdline} sumi.display=1920x1200");
        &display
    } else {
        cmdline
    };
    fs::copy(&image.kernel, esp.join("boot/sumi-kernel")).map_err(io)?;
    write_initrd(&esp, &image.initrd)?;
    fs::write(
        esp.join("boot/limine/limine.conf"),
        limine_conf(cmdline, resolution),
    )
    .map_err(io)?;

    let vars = root.join(&files.vars);
    if !vars.exists() {
        let template = crate::qemu::firmware(image.guest).join(if arm {
            "edk2-arm-vars.fd"
        } else {
            "edk2-i386-vars.fd"
        });
        fs::copy(&template, &vars)
            .map_err(|e| format!("cannot copy {}: {e}", template.display()))?;
    }
    Ok(())
}

fn local_doom(root: &Path, which: Ramdisk, local: bool) -> Result<Option<crate::doom::Doom>, String> {
    if !crate::user::doom_in(which, local) {
        return Ok(None);
    }
    let doom = crate::doom::configured(root, crate::doom::conf_var()?.as_deref())?;
    if doom.is_none() {
        println!("{}", crate::doom::SKIPPED);
    }
    Ok(doom)
}

/// Build the shared x86 ESP. A run uses the installed accounts or console
/// setup. Never make a persistent launch (including recovery) depend on a
/// host credential file. Only a separate build or screenshot requests a
/// development seed. Explicit recovery also omits optional local games.
pub fn build(
    root: &Path,
    cmdline: &str,
    resolution: Option<Resolution>,
    which: Ramdisk,
    run: Option<crate::kura::RunMode>,
) -> Result<Image, String> {
    let ordinary = run.is_none_or(|mode| mode == crate::kura::RunMode::Ordinary);
    let doom = local_doom(root, which, ordinary)?;
    let mut image = compile_with(
        root,
        false,
        which,
        if run.is_none() {
            crate::accounts::source(which, true)
        } else {
            crate::accounts::Source::RootOnly
        },
        true,
        doom.as_ref(),
        Vec::new(),
    )?;
    if !ordinary {
        image.request_recovery()?;
    }
    assemble(root, &image, cmdline, resolution, &Files::shared())?;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAMDISKS: [Ramdisk; 10] = [
        Ramdisk::Normal,
        Ramdisk::Services,
        Ramdisk::Consoles,
        Ramdisk::Login,
        Ramdisk::Desktop,
        Ramdisk::DesktopControl,
        Ramdisk::Terminal,
        Ramdisk::Graphical,
        Ramdisk::Doom,
        Ramdisk::Kura,
    ];

    #[test]
    fn recovery_replaces_only_the_first_stage_in_each_composed_profile() {
        use crate::desktop_memory::Memory;
        use crate::guest::Guest;
        use sumi_initrd::Archive;
        let rescue = include_bytes!("../../user/conf/rescue.conf").as_slice();
        let console = include_str!("../../user/conf/services.conf");
        let desktop = include_str!("../../user/testconf/desktop.conf");
        for guest in [Guest::X86, Guest::Arm] {
            for memory in [Memory::Low, Memory::EightGiB] {
                let budget = DesktopBudget::new(true, guest, false, memory);
                let graphical = desktop_profile(desktop, Ramdisk::Graphical, budget);
                for config in [console, &graphical, &desktop::scripted_services(&graphical)] {
                    let original = archive_of(&[
                        ("etc/services.conf", config.as_bytes()),
                        ("etc/rescue.conf", rescue),
                        (sumi_install::PIN_PATH, b"pin"),
                    ]);
                    let direct = recovery_module(&original).unwrap();
                    let boot = Archive::new(&direct);
                    assert!(direct.len().is_multiple_of(PAGE));
                    assert!(boot.find("etc/services.conf").is_none());
                    assert_eq!(boot.find("etc/recovery-v1.conf"), Some(config.as_bytes()));
                    assert_eq!(boot.find("etc/rescue.conf"), Some(rescue));
                    assert_eq!(boot.find(sumi_install::PIN_PATH), Some(b"pin".as_slice()));
                    assert!(recovery_module(&direct).is_err());
                }
            }
        }
        let first = ("etc/services.conf", console.as_bytes());
        let stage = ("etc/rescue.conf", rescue);
        for invalid in [
            archive_of(&[first]),
            archive_of(&[stage]),
            archive_of(&[first, stage, first]),
            archive_of(&[first, stage, stage]),
            archive_of(&[first, stage, ("etc/recovery-v1.conf", b"")]),
            archive_of(&[first, stage, ("etc/passwd", b"")]),
        ] {
            assert!(recovery_module(&invalid).is_err());
        }
    }

    #[test]
    fn interactive_desktop_uses_the_shipped_policy_and_console() {
        let local = config_files(Ramdisk::Graphical, true);
        let tests = config_files(Ramdisk::Graphical, false);
        for (file, src) in CONFIG_FILES {
            if *file != "etc/services.conf" {
                assert!(local.contains(&(*file, *src)));
            }
        }
        assert!(tests.contains(&("etc/console.conf", "user/testconf/console.conf")));
        assert!(local.contains(&("etc/services.conf", "user/testconf/desktop.conf")));
    }

    #[test]
    fn desktop_caps_preserve_five_console_slots_and_the_frame_margin() {
        use crate::desktop_memory::Memory;
        for memory in [Memory::Low, Memory::EightGiB] {
            check_desktop_caps(memory);
        }
        // The boots ask for the machine's least frames, which are more than the caps' sum.
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            for graphical in [false, true] {
                assert_eq!(
                    desktop_floor(graphical, guest),
                    Memory::Low.minimum_frames()
                );
            }
        }
    }

    fn check_desktop_caps(memory: crate::desktop_memory::Memory) {
        use crate::desktop_memory::Memory;
        use sumi_config::Amount;
        let base = include_str!("../../user/testconf/desktop.conf");
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            for gpu in [false, true] {
                for which in [Ramdisk::Graphical, Ramdisk::Terminal, Ramdisk::Desktop] {
                    let graphical = which == Ramdisk::Graphical;
                    let budget = DesktopBudget::new(graphical, guest, gpu, memory);
                    let text = desktop_profile(base, which, budget);
                    let second = service_profile(
                        DESKTOP_SYSTEM,
                        include_str!("../../user/testconf/desktop-system.conf"),
                        which,
                        memory,
                    );
                    let text = crate::gpu::display_config(&text, gpu, false).unwrap();
                    if graphical {
                        for (scripted, profile) in [
                            (false, text.clone()),
                            (true, desktop::scripted_services(&text)),
                        ] {
                            let audit = |config: &str, cursor| {
                                desktop::check_profile(scripted, config, &second, budget, gpu, cursor)
                            };
                            audit(&profile, false).unwrap();
                            assert!(audit(&profile, true).is_err());
                            if gpu {
                                let plane = profile.replacen("virtio-gpu", "virtio-gpu cursor-plane", 1);
                                audit(&plane, true).unwrap();
                                assert!(audit(&plane, false).is_err());
                                let extra = plane.replacen("cursor-plane", "cursor-plane other", 1);
                                assert!(audit(&extra, true).is_err());
                            }
                        }
                    }
                    let (mut config, late) = sumi_config::two_stage(&text, &second).unwrap();
                    config.nodes.extend(late.nodes);
                    let node = |name: &str| config.nodes.iter().find(|n| n.name == name).unwrap();
                    let frames = |name: &str| match node(name).limits.frames {
                        Some(Amount::Exact(n)) => n,
                        _ => panic!("expected a fixed cap for {name}"),
                    };
                    let small = graphical
                        && guest == crate::guest::Guest::X86
                        && gpu
                        && memory == Memory::Low;
                    let expanded = graphical && memory == Memory::EightGiB;
                    let cap = if small {
                        13_594
                    } else if expanded {
                        27_000
                    } else {
                        15_844
                    };
                    assert_eq!(frames("windowd"), cap);
                    assert_eq!(
                        node("windowd").limits.kernel_bytes,
                        Some(Amount::Exact(if expanded { 109 << 20 } else { 49 << 20 }))
                    );
                    assert_eq!(
                        node("windowd")
                            .args
                            .iter()
                            .any(|a| a == "--desktop-capacity"),
                        expanded
                    );
                    assert_eq!(
                        node("dispd").args.iter().any(|a| a == "compact-seat"),
                        small
                    );
                    assert_eq!(frames("dispd"), budget.display);
                    // The graphical login must still take its own private
                    // 1920 × 1200 copy while all console slots are live.
                    // This includes the HD copy's 2,250 pages and the
                    // additional allocator and font overhead.
                    let display_cap = match (graphical, gpu) {
                        (true, true) => 20_480,
                        (true, false) => 18_944,
                        (false, true) => 17_920,
                        (false, false) => 16_384,
                    };
                    assert_eq!(frames("dispd"), display_cap);
                    assert!(frames("dispd") >= 6 * 2194 + 1792 + if gpu { 2400 } else { 0 });
                    assert_eq!(
                        node("dispd").limits.reserve_frames,
                        Some(Amount::Exact(4096))
                    );
                    let clients = if graphical {
                        let login = &node("logind").limits;
                        assert_eq!(login.kernel_bytes, Some(Amount::Exact(52 << 20)));
                        assert_eq!(login.reserve_frames, Some(Amount::Exact(12648)));
                        assert_eq!(login.reserve_kernel_bytes, Some(Amount::Exact(7 << 20)));
                        frames("logind") - 65536
                    } else {
                        frames("appd")
                            + if which == Ramdisk::Desktop {
                                frames("windowtest")
                            } else {
                                0
                            }
                    };
                    if which != Ramdisk::Terminal {
                        assert_eq!(clients, budget.clients);
                    } else {
                        assert!(clients <= budget.clients);
                        // Measured with one terminal over half of an HD screen. There must
                        // be room for the whole screen.
                        let (measured, half, whole) = (7_000, 1_086, 2_250);
                        assert!(clients >= measured - half + whole);
                    }
                    let total = clients
                        + frames("devd")
                        + frames("dispd")
                        + frames("windowd")
                        + frames("logscreen")
                        + (1..=5).map(|i| frames(&format!("console{i}"))).sum::<u64>();
                    assert!(total + 16_384 <= budget.floor());
                    if graphical && memory == Memory::Low {
                        let floor = match (guest, gpu) {
                            (_, false) => 98_092,
                            (crate::guest::Guest::X86, true) => 97_378,
                            (crate::guest::Guest::Arm, true) => 99_628,
                        };
                        assert_eq!(budget.floor(), floor);
                    }
                    // The guest boot checks that the root job has at least
                    // these frames, so the caps fit the machine.
                    assert!(budget.floor() <= memory.minimum_frames());
                    // The small desktop may take much less than its machine
                    // has. A cap that grows has to raise its bound here too.
                    if memory == Memory::Low {
                        let bound = match (graphical, guest) {
                            (true, crate::guest::Guest::Arm) => 100_000,
                            (true, crate::guest::Guest::X86) => 99_000,
                            (false, crate::guest::Guest::Arm) => 99_000,
                            (false, crate::guest::Guest::X86) => 99_000,
                        };
                        assert!(budget.floor() <= bound);
                    }
                }
            }
        }
    }

    /// The paths of `files`, in order.
    fn paths(files: &[SysFile]) -> Vec<&str> {
        files.iter().map(|f| f.path.as_str()).collect()
    }

    /// The file at `path` of `files` (a build's `/sys`, [`sys_files`]).
    #[track_caller]
    fn sys_file<'f>(files: &'f [SysFile], path: &str) -> &'f SysFile {
        files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path}: {:?}", paths(files)))
    }

    /// Root alone, hashed with a fixed salt: the accounts of the tests' images.
    fn root_accounts() -> crate::accounts::Files {
        crate::accounts::files(&[], || [5; 16]).unwrap()
    }

    /// A generated account (never the owner's file): `carol`, an admin, with a test password.
    fn carol() -> crate::accounts::Files {
        let accounts = crate::accounts::parse(
            "fixture",
            "carol:1000:1000:Carol:/bin/fude:admin:fixture-pw\n",
        )
        .unwrap();
        crate::accounts::files(&accounts, || [7; 16]).unwrap()
    }

    /// An archive of `entries` (`(path, bytes)`, files only, their folders made), whole pages.
    fn archive_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = Writer::new();
        let mut dirs = BTreeSet::new();
        for (path, _) in entries {
            for (end, _) in path.match_indices('/') {
                if dirs.insert(&path[..end]) {
                    w.add_dir(&path[..end]).unwrap();
                }
            }
        }
        for (path, data) in entries {
            w.add_file(path, data).unwrap();
        }
        let mut bytes = w.finish();
        bytes.resize(bytes.len().next_multiple_of(PAGE), 0);
        bytes
    }

    /// KuraFS 6M-2 (invariant K-R6): no ramdisk of any build, on either architecture, local or
    /// not, holds an account file, a `private/` entry or a password hash. (The graphical
    /// ramdisk needs Suzuri, a real program: its packing runs the same check,
    /// [`check_no_accounts`], at every build.)
    #[test]
    fn no_ramdisk_holds_accounts() {
        use crate::guest::Guest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for guest in [Guest::X86, Guest::Arm] {
            for which in EVERY_RAMDISK.into_iter().filter(|&w| packed_here(w)) {
                for local in [false, true] {
                    let bytes = ramdisk_for(&root, &[], which, local, &[], guest).unwrap();
                    for (path, data) in ramdisk_entries(&bytes) {
                        // The paths as a list of their own, not `ACCOUNT_PATHS` (review round 2).
                        assert!(
                            !["etc/passwd", "etc/group"].contains(&path.as_str())
                                && path != "private"
                                && !path.starts_with("private/"),
                            "{guest:?} {which:?} {local}: {path}"
                        );
                        assert!(
                            !data.windows(7).any(|w| w == b"$argon2"),
                            "{guest:?} {which:?} {local}: {path}"
                        );
                    }
                    assert_eq!(check_no_accounts(&bytes), Ok(()));
                    // The disk's console.conf still comes from it.
                    assert!(console_conf_of(&bytes).is_ok(), "{guest:?} {which:?}");
                }
            }
        }
    }

    /// Every [`Ramdisk`], once each (review round 2: [`packed_here`]'s `match` stops a new
    /// one from compiling until it is placed).
    const EVERY_RAMDISK: [Ramdisk; 10] = [
        Ramdisk::Normal,
        Ramdisk::Services,
        Ramdisk::Consoles,
        Ramdisk::Login,
        Ramdisk::Desktop,
        Ramdisk::DesktopControl,
        Ramdisk::Terminal,
        Ramdisk::Graphical,
        Ramdisk::Doom,
        Ramdisk::Kura,
    ];

    /// Whether [`no_ramdisk_holds_accounts`] packs `which` itself: every ramdisk but the
    /// graphical one, which needs Suzuri, a real program (its packing runs
    /// [`check_no_accounts`] at every build). A new variant fails to compile here; add it to
    /// [`EVERY_RAMDISK`] too, which [`every_ramdisk_is_listed_once`] checks.
    fn packed_here(which: Ramdisk) -> bool {
        match which {
            Ramdisk::Graphical => false,
            Ramdisk::Normal
            | Ramdisk::Services
            | Ramdisk::Consoles
            | Ramdisk::Login
            | Ramdisk::Desktop
            | Ramdisk::DesktopControl
            | Ramdisk::Terminal
            | Ramdisk::Doom
            | Ramdisk::Kura => true,
        }
    }

    /// [`EVERY_RAMDISK`] lists each ramdisk once.
    #[test]
    fn every_ramdisk_is_listed_once() {
        for (i, a) in EVERY_RAMDISK.iter().enumerate() {
            assert!(!EVERY_RAMDISK[..i].contains(a), "{a:?} twice");
        }
    }

    /// The graphical boot module with a made Suzuri, and `program` as Kokoro. A made program passes the
    /// checks of x86_64 alone. What is packed is the same for both.
    fn graphical(program: &[u8]) -> Result<Vec<u8>, String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let dir = tempfile::tempdir().unwrap();
        let (suzuri, kokoro) = (dir.path().join("suzuri"), dir.path().join("kokoro"));
        fs::write(&suzuri, crate::pie::testing::static_pie()).unwrap();
        fs::write(&kokoro, program).unwrap();
        let programs = [("bin/suzuri", suzuri), ("bin/kokoro", kokoro)];
        ramdisk(&root, &programs, Ramdisk::Graphical, false, &[])
    }

    /// A program of `bytes` bytes that ends with `text`.
    fn a_program(bytes: usize, text: &[u8]) -> Vec<u8> {
        let mut elf = crate::pie::testing::static_pie();
        assert!(elf.len() + text.len() <= bytes);
        elf.resize(bytes - text.len(), 0);
        elf.extend(text);
        elf
    }

    /// `appd` starts it from its place in the table of sealed apps, and nowhere else.
    #[test]
    fn the_graphical_image_has_kokoro_where_appd_looks() {
        let table = include_str!("../../user-std/appd/src/system.rs");
        for part in ["Kokoro.app", "org.sumi.kokoro", "bin/kokoro", "6 << 20"] {
            assert!(table.contains(part), "{part}");
        }
        assert_eq!(KOKORO_PAGES * PAGE, 6 << 20);
        let program = a_program(9000, b"");
        let entries = ramdisk_entries(&graphical(&program).unwrap());
        let its: Vec<_> = entries
            .iter()
            .filter(|(path, _)| path.to_lowercase().contains("kokoro"))
            .map(|(path, _)| path.as_str())
            .collect();
        assert_eq!(its.len(), 4, "{its:?}");
        for path in KOKORO {
            assert!(its.contains(&path), "{path}: {its:?}");
        }
        let data = |at: &str| &entries.iter().find(|(path, _)| path == at).unwrap().1;
        assert_eq!(*data(KOKORO[0]), program);
        assert_eq!(
            data(KOKORO[1]),
            include_bytes!("../../user-std/kokoro/Kokoro.app/app.toml")
        );
    }

    /// The images of `starter-check`.
    #[test]
    fn a_check_can_boot_without_kokoro_or_with_another() {
        let shipped = graphical(&a_program(9000, b"")).unwrap();
        let without = ramdisk_entries(&without_kokoro(&shipped).unwrap());
        assert!(without.iter().all(|(path, _)| !path.contains("Kokoro")));
        assert_eq!(without.len(), ramdisk_entries(&shipped).len() - 4);
        assert!(without_kokoro(&without_kokoro(&shipped).unwrap()).is_err());
        let other = with_file(&shipped, KOKORO[0], b"another").unwrap();
        let entries = ramdisk_entries(&other);
        let its = entries.iter().find(|(path, _)| path == KOKORO[0]);
        assert_eq!(its.unwrap().1, b"another");
        assert_eq!(entries.len(), ramdisk_entries(&shipped).len());
    }

    #[test]
    fn kokoro_takes_at_most_6_mib_of_pages() {
        // One page is for its `app.toml`.
        graphical(&a_program(1535 * PAGE, b"")).unwrap();
        let e = graphical(&a_program(1535 * PAGE + 1, b"")).unwrap_err();
        for part in ["Kokoro.app", "1537 pages", "1536"] {
            assert!(e.contains(part), "{part}: {e}");
        }
    }

    #[test]
    fn the_shipped_kokoro_has_no_guest_check() {
        let source = include_str!("../../user-std/kokoro/src/guest_check.rs");
        let text = format!("=> \"{}\"", std::str::from_utf8(GUEST_CHECK).unwrap());
        assert!(source.contains(&text));
        let manifest = include_str!("../../user-std/kokoro/Cargo.toml");
        assert!(manifest.contains("\nguest-check = []\n") && !manifest.contains("default ="));

        let checked = a_program(9000, b"Kokoro: no network service.");
        let e = graphical(&checked).unwrap_err();
        assert!(e.contains("guest-check"), "{e}");
        // The words of `std` are in each program that can use the network.
        let std = b"the network service is not running /svc/net is not in its view";
        let shipped = graphical(&a_program(9000, std)).unwrap();

        // The check puts its own Kokoro into its image, and changes nothing else there.
        let changed = with_checked_kokoro(&shipped, &checked).unwrap();
        assert_eq!(changed.len() % PAGE, 0);
        let (before, after) = (ramdisk_entries(&shipped), ramdisk_entries(&changed));
        assert_eq!(before.len(), after.len());
        for ((path, old), (same, new)) in before.iter().zip(&after) {
            assert_eq!(path, same);
            let wanted = if path == KOKORO[0] { &checked } else { old };
            assert_eq!(new, wanted, "{path}");
        }
        // It may be no larger, and the shipped one is of no use there.
        let large = a_program(1536 * PAGE, b"no network service");
        assert!(with_checked_kokoro(&shipped, &large).is_err());
        assert!(with_checked_kokoro(&shipped, &a_program(9000, std)).is_err());
        assert!(with_checked_kokoro(&archive_of(&[("a", b"b")]), &checked).is_err());
    }

    /// KuraFS 6M-2: [`check_no_accounts`] refuses each kind of account content in a boot
    /// module, and [`ramdisk_for`] refuses to pack one: an account file, anything under
    /// `private/` (the folder alone too), a password hash in any file.
    #[test]
    fn check_no_accounts_refuses_each_kind() {
        let conf: &[u8] = b"[service x]\n";
        assert_eq!(
            check_no_accounts(&archive_of(&[("etc/services.conf", conf)])),
            Ok(())
        );
        assert_eq!(check_no_accounts(&[0u8; 4096]), Ok(()));
        for path in [
            "etc/passwd",
            "etc/group",
            "private/accountd/hashes",
            "private/other",
        ] {
            let bytes = archive_of(&[("etc/services.conf", conf), (path, b"root:\n")]);
            let e = check_no_accounts(&bytes).unwrap_err();
            assert!(e.contains("account file"), "{path}: {e}");
        }
        let mut w = Writer::new();
        w.add_dir("private").unwrap();
        let mut bare = w.finish();
        bare.resize(PAGE, 0);
        let e = check_no_accounts(&bare).unwrap_err();
        assert!(e.contains("account file private"), "{e}");
        // A file under `private/` with no folder entry before it.
        let mut w = Writer::new();
        w.add_file("private/accountd/hashes", b"root:\n").unwrap();
        let mut loose = w.finish();
        loose.resize(PAGE, 0);
        let e = check_no_accounts(&loose).unwrap_err();
        assert!(e.contains("account file private/accountd/hashes"), "{e}");
        let hash = carol().hashes;
        let bytes = archive_of(&[("etc/notes", hash.as_bytes())]);
        let e = check_no_accounts(&bytes).unwrap_err();
        assert!(e.contains("etc/notes holds a password hash"), "{e}");
        // The error names the path, never the hash.
        assert!(!e.contains("argon2id$"), "{e}");
        // The packer refuses a made account file.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for path in ["etc/passwd", "private/accountd/hashes"] {
            let made = vec![(path.to_string(), b"root:0:0::/:/x\n".to_vec())];
            let e = ramdisk(&root, &[], Ramdisk::Normal, false, &made).unwrap_err();
            // The first such entry is named: the file, or a folder it lies in (`private`).
            let first = path.split('/').next().unwrap();
            let named = if first == "private" { first } else { path };
            assert!(e.contains(&format!("account file {named}")), "{path}: {e}");
            assert!(e.starts_with("the Normal ramdisk: "), "{e}");
        }
    }

    /// Review rounds 1 and 2: the hash scan refuses a whole Argon2 PHC string of each variant,
    /// as `sumi_accounts` writes one, with extra parameters (`keyid=`, `data=`), in the form
    /// with no version, with `+` and `/` in its salt and hash, wherever it lies in a file (after
    /// a fragment too), and passes the format's pieces a program that hashes holds
    /// (`$argon2id$v=19$m=`, the format string, a hash cut anywhere).
    #[test]
    fn the_hash_scan_takes_only_whole_hashes() {
        let real = carol().hashes;
        let hash = real.lines().find_map(|l| l.strip_prefix("carol:")).unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m="), "{hash}");
        assert!(holds_a_hash(hash.as_bytes()));
        assert!(holds_a_hash(format!("\0\0x{hash}\0").as_bytes()));
        for variant in ["argon2id", "argon2i", "argon2d"] {
            let one = format!("${variant}$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2g");
            assert!(holds_a_hash(one.as_bytes()), "{one}");
        }
        for whole in [
            "$argon2id$v=19$m=19456,t=2,p=1,keyid=a2V5$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,t=2,p=1,data=ZGF0YQ$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,t=2,p=1,keyid=a2V5,data=ZGF0YQ$c2FsdA$aGFzaA",
            "$argon2i$m=4096,t=3,p=1$c2FsdHNhbHQ$aGFzaGhhc2g",
            "$argon2id$v=19$m=19456,t=2$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,t=2,p=1$a+b/c+d/$e/f+g/h+",
            "$argon2id$v=19$m=19456,t=2,p=1$++//$//++",
        ] {
            assert!(holds_a_hash(whole.as_bytes()), "{whole}");
        }
        for not in [
            "$argon2id$v=19$m=",
            "$argon2id$v=19$m={},t={},p={}${}${}",
            "$argon2id$v=19$m=19456,t=2,p=1$",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$",
            "$argon2x$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA",
            "$argon2id$v=$m=19456,t=2,p=1$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,t=,p=1$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,,p=1$c2FsdA$aGFzaA",
            "$argon2id$v=19$$c2FsdA$aGFzaA",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA",
            "argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA",
        ] {
            assert!(!holds_a_hash(not.as_bytes()), "{not}");
        }
        for cut in 1..hash.len() {
            // A hash cut short is whole only once its last field, the hash, has begun.
            let part = &hash[..cut];
            let whole = part.matches('$').count() == 5 && !part.ends_with('$');
            assert_eq!(holds_a_hash(part.as_bytes()), whole, "{part}");
        }
        let fragment = archive_of(&[("bin/hasher", b"..$argon2id$v=19$m=..")]);
        assert_eq!(check_no_accounts(&fragment), Ok(()));
        // A fragment, then a whole hash, in one file: the hash is found.
        let both = format!("..$argon2id$v=19$m=..{hash}..");
        assert!(holds_a_hash(both.as_bytes()));
        let both = archive_of(&[("bin/hasher", both.as_bytes())]);
        let e = check_no_accounts(&both).unwrap_err();
        assert!(e.contains("bin/hasher holds a password hash"), "{e}");
    }

    /// Review round 1: an archive that does not read is refused, as one that holds accounts.
    #[test]
    fn check_no_accounts_refuses_an_unreadable_archive() {
        let mut bad = archive_of(&[("etc/console.conf", b"c")]);
        bad[0] ^= 0x20;
        let e = check_no_accounts(&bad).unwrap_err();
        assert!(e.contains("does not read"), "{e}");
        let e = check_no_accounts(&[b'x'; 100]).unwrap_err();
        assert!(e.contains("does not read"), "{e}");
    }

    /// Review round 1: the shutdown test image refuses a ramdisk that holds accounts (its own
    /// call of [`check_no_accounts`], on what it rewrites).
    #[test]
    fn shutdown_test_refuses_accounts() {
        let login = include_bytes!("../../user/testconf/login.conf");
        for (path, data) in [
            ("etc/passwd", b"root:0:0::/:/bin/fude\n".to_vec()),
            ("private/accountd/hashes", b"root:\n".to_vec()),
            ("etc/notes", carol().hashes.into_bytes()),
        ] {
            let image = Image {
                guest: crate::guest::Guest::X86,
                kernel: PathBuf::from("kernel"),
                initrd: archive_of(&[("etc/services.conf", login), (path, &data)]),
                sys: None,
                seed: crate::kura::Seed {
                    accounts: root_accounts(),
                    console_conf: b"c".to_vec(),
                    applications: Vec::new(),
                    etc_files: Vec::new(),
                },
            };
            let e = image.shutdown_test().err().expect("refused");
            assert!(e.starts_with("the shutdown test image: "), "{path}: {e}");
        }
    }

    /// Review rounds 1 and 2: [`write_initrd`] writes an ESP's ramdisk owner-only in place of
    /// the one there by renaming a whole new file over it (the old file, still linked
    /// elsewhere, keeps its bytes: it was never rewritten in place), leaves no temporary file
    /// (one a cut-off write left included), and refuses one that holds accounts with nothing
    /// touched: the old file as it was, the same file, and nothing new in its folder.
    #[test]
    fn write_initrd_writes_owner_only_and_refuses_accounts() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let esp = scratch("write-initrd");
        let boot = esp.join("boot");
        fs::create_dir_all(&boot).unwrap();
        let names = || {
            let mut names: Vec<String> = fs::read_dir(&boot)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        fs::write(esp.join(INITRD), b"old").unwrap();
        fs::set_permissions(esp.join(INITRD), fs::Permissions::from_mode(0o644)).unwrap();
        fs::hard_link(esp.join(INITRD), boot.join("kept")).unwrap();
        let stale = esp.join(format!("{INITRD}.new-{}", std::process::id()));
        fs::write(&stale, b"cut off").unwrap();
        let good = archive_of(&[("etc/console.conf", b"c")]);
        write_initrd(&esp, &good).unwrap();
        assert!(fs::read(esp.join(INITRD)).unwrap() == good);
        assert!(fs::read(boot.join("kept")).unwrap() == b"old");
        let meta = fs::metadata(esp.join(INITRD)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(names(), ["kept", "sumi.initrd"]);
        for (path, data) in [
            ("etc/group", b"root:0:\n".to_vec()),
            ("etc/notes", carol().hashes.into_bytes()),
        ] {
            let bad = archive_of(&[("etc/console.conf", b"c"), (path, &data)]);
            assert!(write_initrd(&esp, &bad).is_err(), "{path}");
            let after = fs::metadata(esp.join(INITRD)).unwrap();
            assert!(fs::read(esp.join(INITRD)).unwrap() == good, "{path}");
            assert_eq!(after.ino(), meta.ino(), "{path}: the same file");
            assert_eq!(names(), ["kept", "sumi.initrd"], "{path}");
        }
        let _ = fs::remove_dir_all(&esp);
    }

    /// KuraFS 6M-2: [`assemble`] refuses an image whose boot module holds accounts before it
    /// writes anything: no ESP is made.
    #[test]
    fn assemble_refuses_accounts_before_writing() {
        let dir = scratch("assemble-accounts");
        let files = Files::in_dir(Path::new("boot"));
        for path in ["etc/passwd", "private/accountd/hashes"] {
            let image = Image {
                guest: crate::guest::Guest::X86,
                kernel: dir.join("kernel"),
                initrd: archive_of(&[("etc/console.conf", b"x"), (path, b"root:\n")]),
                sys: None,
                seed: crate::kura::Seed {
                    accounts: root_accounts(),
                    console_conf: b"x".to_vec(),
                    etc_files: Vec::new(),
                    applications: Vec::new(),
                },
            };
            let e = assemble(&dir, &image, "", None, &files).unwrap_err();
            assert!(e.contains("account file"), "{path}: {e}");
            assert!(!dir.join("boot/esp").exists(), "{path}");
        }
    }

    /// The entries of the ramdisk `bytes`: `(path, bytes)` (a directory's are empty).
    fn ramdisk_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        sumi_initrd::Archive::new(bytes)
            .entries()
            .map(|e| {
                let e = e.unwrap();
                (e.path().to_string(), e.data.to_vec())
            })
            .collect()
    }

    /// The pin a boot module carries, if any.
    fn pin_in(initrd: &[u8]) -> Option<sumi_install::Pin> {
        sumi_initrd::Archive::new(initrd)
            .find(sumi_install::PIN_PATH)
            .map(|bytes| sumi_install::Pin::decode(bytes).unwrap())
    }

    /// KuraFS 6M-1b (owner ruling Q14, invariant K-R1): a build that holds `sys` packs its boot
    /// module once `sys` is final, files added to it included (the pressure image's client),
    /// and the boot module carries the pin of that very `sys`: the pin verifies the manifest
    /// of the returned `sys` and no other, the manifest describes each file of it, and a change
    /// to any one file's bytes, mode or path, or to an added file, changes the pin. A build
    /// that does not hold `sys` carries no pin, and may be given no files to add.
    #[test]
    fn the_boot_module_pins_its_own_sys() {
        use crate::guest::Guest;
        use sumi_install::{verify_entry, verify_manifest};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (guest, which) in [(Guest::X86, Ramdisk::Normal), (Guest::Arm, Ramdisk::Login)] {
            let client = client_for(guest);
            let mut made_sys = made_sys_files(&root).unwrap();
            made_sys.extend(system_config_files(&root, which).unwrap());
            let sys = sys_files_for(&[], &made_sys, None, guest).unwrap();
            let pack = |sys: Vec<SysFile>, extra: Vec<SysFile>| {
                boot_module(&root, &[], which, false, false, guest, sys, extra).unwrap()
            };
            let (initrd, last) = pack(sys.clone(), vec![client.clone()]);
            assert_eq!(last.len(), sys.len() + 1, "{guest:?}");
            assert_eq!(last.last(), Some(&client));
            let pin = pin_in(&initrd).expect("a pin");
            let manifest = install_manifest(&last, guest, which).unwrap();
            let verified = verify_manifest(&manifest.encode(), &pin).unwrap();
            assert_eq!(verified.identity().arch, crate::install::arch_of(guest));
            assert_eq!(
                verified.identity().label,
                format!(
                    "sumi {} {}",
                    guest.name(),
                    format!("{which:?}").to_lowercase()
                )
            );
            assert_eq!(verified.entries().len(), last.len());
            for f in &last {
                let e = verified.entry(&f.path).unwrap();
                assert_eq!(e.mode, f.mode, "{}", f.path);
                assert_eq!(verify_entry(e, &f.data), Ok(()), "{}", f.path);
            }
            // Not the `sys` before the client was added: the pin is made after.
            let before = install_manifest(&sys, guest, which).unwrap();
            assert!(verify_manifest(&before.encode(), &pin).is_err());
            // Every change to any file, the added one included, changes the pin.
            let mut pins = std::collections::BTreeSet::from([pin.digest]);
            let mut changed = 0;
            for i in 0..=sys.len() {
                for change in 0..3 {
                    let mut base = sys.clone();
                    let mut extra = vec![client.clone()];
                    let f = if i < sys.len() {
                        &mut base[i]
                    } else {
                        &mut extra[0]
                    };
                    match change {
                        0 => f.data.push(b'!'),
                        1 => f.mode ^= 0o020,
                        _ => f.path.push('~'),
                    }
                    let (initrd, _) = pack(base, extra);
                    assert!(pins.insert(pin_in(&initrd).unwrap().digest), "{i} {change}");
                    changed += 1;
                }
            }
            assert_eq!(pins.len(), changed + 1);
            // A build that does not hold `sys` (here the kernel's test build of the same
            // ramdisk, which `boot_module` itself decides): no pin, and nothing to add to.
            let (initrd, kept) =
                boot_module(&root, &[], which, true, false, guest, sys.clone(), vec![]).unwrap();
            assert_eq!(pin_in(&initrd), None);
            assert_eq!(kept, sys);
            let e = boot_module(
                &root,
                &[],
                which,
                true,
                false,
                guest,
                sys.clone(),
                vec![client.clone()],
            )
            .unwrap_err();
            assert!(e.contains("has no sys to add files to"), "{e}");
            assert!(e.starts_with(&format!("the {which:?} image: ")), "{e}");
            // An added file at a path `sys` holds is refused.
            let mut twice = client.clone();
            twice.path = "etc/image".into();
            let e = boot_module(
                &root,
                &[],
                which,
                false,
                false,
                guest,
                sys.clone(),
                vec![twice],
            )
            .unwrap_err();
            assert!(e.contains("holds etc/image already"), "{e}");
            // Added code counts against `sys`'s version budget.
            let frames = sumi_kurafs_serve::versions::SYS_VERSION_FRAMES as usize;
            let big = SysFile {
                path: "lib/big.so".into(),
                mode: 0o755,
                data: vec![0x5a; frames * 4096 + 1],
            };
            let e = boot_module(
                &root,
                &[],
                which,
                false,
                false,
                guest,
                sys.clone(),
                vec![big],
            )
            .unwrap_err();
            assert!(e.contains("over its version budget"), "{e}");
            assert!(e.starts_with(&format!("the {which:?} image: ")), "{e}");
            // An added program of `bin/` passes the image checks as `sys`'s own do (KuraFS
            // 6M-1c): one that is not position-independent, or built for the other
            // architecture, is refused, naming the image; added data is not looked at.
            let other = match guest {
                Guest::X86 => Guest::Arm,
                Guest::Arm => Guest::X86,
            };
            let mut fixed = client_for(guest);
            fixed.data[16] = 2; // ET_EXEC
            for bad in [fixed, client_for(other)] {
                let e = boot_module(
                    &root,
                    &[],
                    which,
                    false,
                    false,
                    guest,
                    sys.clone(),
                    vec![bad],
                )
                .unwrap_err();
                assert!(e.starts_with(&format!("the {which:?} image: ")), "{e}");
                assert!(e.contains("bin/kuraqual"), "{e}");
            }
            let data = SysFile {
                path: "share/kuraqual.txt".into(),
                mode: 0o644,
                data: b"not a program".to_vec(),
            };
            let (_, with_data) = pack(sys.clone(), vec![data.clone()]);
            assert_eq!(with_data.last(), Some(&data));
            // An install manifest the added files make impossible is refused, naming the image.
            let mut holds = client_for(guest);
            holds.path = "etc/image/inside".into();
            holds.mode = 0o644;
            let e = boot_module(
                &root,
                &[],
                which,
                false,
                false,
                guest,
                sys.clone(),
                vec![holds],
            )
            .unwrap_err();
            assert!(e.starts_with(&format!("the {which:?} image: ")), "{e}");
            assert!(e.contains("installation manifest"), "{e}");
        }
    }

    /// A program for `guest` as the pressure image's Kura client: `bin/kuraqual`, a static-pie.
    fn client_for(guest: crate::guest::Guest) -> SysFile {
        SysFile {
            path: "bin/kuraqual".into(),
            mode: 0o755,
            data: crate::pie::testing::static_pie_for(guest),
        }
    }

    /// KuraFS 6M-1c: the pressure image's glue. A build that hands the client to `boot_module`
    /// as `extra` and keeps the returned `sys` in its image ([`image_of`], as both
    /// architectures' builds do) passes [`with_client`]: the image's `sys` holds the client
    /// and its boot module carries the pin of exactly that `sys`. A build that adds the client
    /// after the boot module is packed (the order before 6M-1b), drops it, keeps the `sys` from
    /// before it was added, or gives the image no `sys` fails, and so would fail the pressure
    /// image's build. [`check_pinned`] also refuses a pin where an image holds no `sys`.
    #[test]
    fn the_pressure_image_s_client_reaches_sys_under_the_pin() {
        use crate::guest::Guest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let kernel = PathBuf::from("kernel");
        for (guest, which) in [(Guest::X86, Ramdisk::Normal), (Guest::Arm, Ramdisk::Login)] {
            let client = client_for(guest);
            let mut made_sys = made_sys_files(&root).unwrap();
            made_sys.extend(system_config_files(&root, which).unwrap());
            let sys = sys_files_for(&[], &made_sys, None, guest).unwrap();
            let pack = |extra: Vec<SysFile>| {
                boot_module(&root, &[], which, false, false, guest, sys.clone(), extra).unwrap()
            };
            // As the builds do: the extra in, the returned `sys` into the image.
            let good = with_client(which, client.clone(), |extra| {
                let (initrd, sys) = pack(extra);
                image_of(
                    guest,
                    kernel.clone(),
                    which,
                    false,
                    initrd,
                    sys,
                    root_accounts(),
                )
            })
            .unwrap();
            assert!(good.sys().unwrap().contains(&client), "{guest:?}");
            assert_eq!(check_pinned(&good, which), Ok(()));
            assert_eq!(good.seed().accounts.passwd, root_accounts().passwd);
            assert_eq!(check_no_accounts(&good.initrd), Ok(()));
            // The client pushed after the pin: refused.
            let e = with_client(which, client.clone(), |extra| {
                let (initrd, sys) = pack(Vec::new());
                let mut image = image_of(
                    guest,
                    kernel.clone(),
                    which,
                    false,
                    initrd,
                    sys,
                    root_accounts(),
                )?;
                image.sys.as_mut().unwrap().extend(extra);
                Ok(image)
            })
            .err()
            .expect("refused");
            assert!(e.contains("does not name its sys"), "{e}");
            // The client dropped, or the `sys` from before it was added kept: refused.
            let e = with_client(which, client.clone(), |_| {
                let (initrd, sys) = pack(Vec::new());
                image_of(
                    guest,
                    kernel.clone(),
                    which,
                    false,
                    initrd,
                    sys,
                    root_accounts(),
                )
            })
            .err()
            .expect("refused");
            assert!(e.contains("does not hold the added bin/kuraqual"), "{e}");
            let e = with_client(which, client.clone(), |extra| {
                let (initrd, _) = pack(extra);
                image_of(
                    guest,
                    kernel.clone(),
                    which,
                    false,
                    initrd,
                    sys.clone(),
                    root_accounts(),
                )
            })
            .err()
            .expect("refused");
            assert!(e.contains("does not hold the added bin/kuraqual"), "{e}");
            // No `sys` in the image (a build of the kernel's tests): refused.
            let e = with_client(which, client.clone(), |extra| {
                let (initrd, sys) = pack(extra);
                image_of(
                    guest,
                    kernel.clone(),
                    which,
                    true,
                    initrd,
                    sys,
                    root_accounts(),
                )
            })
            .err()
            .expect("refused");
            assert!(e.contains("does not hold the added bin/kuraqual"), "{e}");
            let (initrd, added) = pack(vec![client.clone()]);
            let image = image_of(
                guest,
                kernel.clone(),
                which,
                true,
                initrd,
                added,
                root_accounts(),
            )
            .unwrap();
            assert!(image.sys().is_none());
            let e = check_pinned(&image, which).unwrap_err();
            assert!(
                e.contains("holds no sys and its boot module carries"),
                "{e}"
            );
            // And `sys` with no pin.
            let (initrd, unpinned) = boot_module(
                &root,
                &[],
                which,
                true,
                false,
                guest,
                sys.clone(),
                Vec::new(),
            )
            .unwrap();
            let image = image_of(
                guest,
                kernel.clone(),
                which,
                false,
                initrd,
                unpinned,
                root_accounts(),
            )
            .unwrap();
            let e = check_pinned(&image, which).unwrap_err();
            assert!(e.contains("carries no installation pin"), "{e}");
        }
    }

    /// KuraFS 6M-1b: the pin adds one file to the boot module and no program. The shipped
    /// boot module packed with its pin holds exactly what it holds without it, and
    /// `etc/install.pin`. Keep the early drivers, including `virtio-net`,
    /// and the rescue set. The network services still start from the
    /// installed system. See `boot_module_is_the_early_set` in `user`.
    #[test]
    fn the_pin_adds_no_program_to_the_boot_module() {
        use crate::guest::Guest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let dir = scratch("pin-programs");
        let pie = dir.join("program");
        fs::write(&pie, crate::pie::testing::static_pie()).unwrap();
        let paths = crate::user::ramdisk_paths(Guest::X86, Ramdisk::Normal);
        let programs: Vec<(&str, PathBuf)> = paths.iter().map(|&p| (p, pie.clone())).collect();
        let sys = sys_files_for(&[], &made_sys_files(&root).unwrap(), None, Guest::X86).unwrap();
        let pack = |ktest| {
            let (initrd, _) = boot_module(
                &root,
                &programs,
                Ramdisk::Normal,
                ktest,
                false,
                Guest::X86,
                sys.clone(),
                vec![],
            )
            .unwrap();
            ramdisk_entries(&initrd)
        };
        // The shipped build (no kernel tests) carries a pin; its kernel-test build none.
        let (pinned, plain) = (pack(false), pack(true));
        assert!(pinned.iter().any(|(p, _)| p == sumi_install::PIN_PATH));
        assert!(!plain.iter().any(|(p, _)| p == sumi_install::PIN_PATH));
        let mut added: Vec<&(String, Vec<u8>)> =
            pinned.iter().filter(|e| !plain.contains(e)).collect();
        assert_eq!(
            added.len(),
            1,
            "{:?}",
            added.iter().map(|e| &e.0).collect::<Vec<_>>()
        );
        let (path, bytes) = added.pop().unwrap();
        assert_eq!(path, sumi_install::PIN_PATH);
        assert!(sumi_install::Pin::decode(bytes).is_ok());
        assert!(plain.iter().all(|e| pinned.contains(e)));
        let bin = |entries: &[(String, Vec<u8>)]| {
            let mut names: Vec<String> = entries
                .iter()
                .filter_map(|(p, _)| p.strip_prefix("bin/"))
                .map(String::from)
                .collect();
            names.sort_unstable();
            names
        };
        let names = bin(&pinned);
        assert_eq!(names, bin(&plain));
        let early = [
            "init",
            "nsd",
            "supervisor",
            "devd",
            "i8042",
            "rtc",
            "virtio-blk",
            "virtio-net",
            "clockd",
            "dispd",
            "consoled",
            "kurafsd",
        ];
        for name in early.iter().chain(&crate::user::RESCUE_SET) {
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }
        // A VirtIO GPU build adds its driver.
        assert_eq!(
            names.len(),
            early.len() + crate::user::RESCUE_SET.len() + usize::from(crate::gpu::enabled()),
            "{names:?}"
        );
    }

    /// Only interactive graphical images seed Edit, and its /sys install source
    /// holds the same bytes as the seeded copy.
    #[test]
    #[ignore = "builds the real editor with both guest toolchains"]
    fn desktop_editor_bundles() {
        use crate::guest::Guest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for guest in [Guest::Arm, Guest::X86] {
            let mut sys = Vec::new();
            let scripted = desktop_applications(&root, guest, false, &mut sys).unwrap();
            assert!(scripted.is_empty() && sys.is_empty());
            let applications = desktop_applications(&root, guest, true, &mut sys).unwrap();
            let mut all = applications.iter().chain(&sys);
            assert!(all.all(|f| f.path.contains("Edit.app/")));
            for (path, mode) in [
                ("Edit.app/app.toml", 0o644),
                ("Edit.app/bin/Edit", 0o755),
                ("Edit.app/resources/icon.svg", 0o644),
            ] {
                let file = applications.iter().find(|f| f.path == path).unwrap();
                assert_eq!(file.mode, mode);
                assert!(!file.data.is_empty());
                let source = format!("share/applications/{path}");
                assert!(sys.iter().any(|f| f.path == source && f.data == file.data));
            }
        }
    }

    /// Print Shop, Probe and a Kokoro with the feature `guest-check` are for `elements-check` and
    /// `kokoro-check` alone, which put them on disks of their own. Nothing that makes an image builds
    /// one.
    #[test]
    fn the_shop_is_in_no_shipped_image() {
        fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let xtask = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        sources(&xtask.join("src"), &mut files);
        // In two parts, so that this file does not name them itself.
        let (shop, kokoro) = (
            &["src/sdk.rs", "src/sdk/shop.rs"][..],
            &["src/sdk/shop/kokoro.rs"][..],
        );
        let starter = &["src/desktop/login/starter.rs"][..];
        for (name, own) in [
            (["shop_", "files("], shop),
            (["share/test/", "Shop"], shop),
            (["fixtures/", "probe.rs"], kokoro),
            (["\"--features\", \"guest", "-check\""], kokoro),
            (["\"guest", "-hang\""], starter),
        ] {
            let name = name.concat();
            let own: Vec<_> = own.iter().map(|own| xtask.join(own)).collect();
            let mut found = 0;
            for path in &files {
                if fs::read_to_string(path).unwrap().contains(&name) {
                    assert!(own.contains(path), "{} has {name}", path.display());
                    found += 1;
                }
            }
            assert!(found > 0, "{name}");
        }
        for guest in [crate::guest::Guest::Arm, crate::guest::Guest::X86] {
            let mut sys = Vec::new();
            let root = xtask.parent().unwrap();
            let applications = desktop_applications(root, guest, false, &mut sys).unwrap();
            assert!(applications.is_empty() && sys.is_empty());
        }
    }

    /// Phase 10 stage 3, decision C6, and KuraFS 6M-2: a disk's seed is the accounts of the
    /// image's source, held in xtask's memory, and the `console.conf` of its ramdisk as
    /// resolved. Account files planted in a boot module are not read: the seed is what the
    /// build was given.
    #[test]
    fn the_seed_comes_from_the_source_not_the_ramdisk() {
        use crate::guest::Guest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let bytes = ramdisk(&root, &[], Ramdisk::Login, false, &[]).unwrap();
        let conf = fs::read(root.join("user/testconf/console.conf")).unwrap();
        assert_eq!(console_conf_of(&bytes).unwrap(), conf);
        let given = carol();
        let image = image_of(
            Guest::X86,
            PathBuf::from("kernel"),
            Ramdisk::Login,
            false,
            bytes,
            Vec::new(),
            given.clone(),
        )
        .unwrap();
        assert_eq!(image.seed().accounts.passwd, given.passwd);
        assert_eq!(image.seed().accounts.group, given.group);
        assert!(image.seed().accounts.hashes == given.hashes);
        assert_eq!(image.seed().console_conf, conf);
        // Phase 11 milestone 3, Task 9: the login image's disks get `dnsd`'s check files.
        assert_eq!(image.seed().etc_files, login_etc_files(Ramdisk::Login));
        // Planted files are ignored.
        let planted = root_accounts();
        let bytes = archive_of(&[
            ("etc/console.conf", b"c"),
            ("etc/passwd", planted.passwd.as_bytes()),
            ("private/accountd/hashes", planted.hashes.as_bytes()),
        ]);
        let image = image_of(
            Guest::Arm,
            PathBuf::from("kernel"),
            Ramdisk::Kura,
            false,
            bytes,
            Vec::new(),
            given.clone(),
        )
        .unwrap();
        assert_eq!(image.seed().accounts.passwd, given.passwd);
        assert!(image.seed().accounts.hashes == given.hashes);
        assert_eq!(image.seed().console_conf, b"c");
        assert!(image.seed().etc_files.is_empty());
        let e = console_conf_of(&[0u8; 4096]).unwrap_err();
        assert!(e.contains("no etc/console.conf"), "{e}");
    }

    /// Phase 11 milestone 3, Task 9 (plan decision 1), and the assistant's round 1 for
    /// `models.toml` (`llmfake`'s tests read it): only the images that hold `dnsd`'s guest check
    /// (the login ramdisk's and the Doom boot's: those that hold `In::Login` programs) seed
    /// `/etc/net.conf` (DHCP with the DNS server set by hand to `dnsfake`, 127.0.0.1) and
    /// `/etc/hosts` ([`only_the_login_images_list_web_test`]); every other image, the shipped
    /// one included, seeds none, and the run disk's seed has none
    /// ([`normal_seed_reads_the_owner_file_of_its_root`]). The lines are those `dnscheck` and
    /// `dnsfake` expect.
    #[test]
    fn only_the_login_images_seed_dns_check_files() {
        for which in RAMDISKS {
            let files = login_etc_files(which);
            if matches!(which, Ramdisk::Login | Ramdisk::Doom) {
                let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
                assert_eq!(names, ["net.conf", "hosts", "models.toml"], "{which:?}");
                assert_eq!(files[0].1, b"net0 = dhcp dns 127.0.0.1\n", "{which:?}");
            } else {
                assert!(files.is_empty(), "{which:?}");
            }
        }
        let check = include_str!("../../user/testprogs/src/bin/dnscheck.rs");
        assert!(check.contains("\"echo.test\""));
        let fake = include_str!("../../user/testprogs/src/bin/dnsfake.rs");
        assert!(fake.contains("const LOOPBACK: [u8; 4] = [127, 0, 0, 1];"));
        assert!(fake.contains("const DNS_PORT: u16 = 53;"));
    }

    /// The whole `/etc/hosts` of the login images: `echo.test`, the host echo's address, which
    /// `dnscheck` wants; and `web.test`, the web server of the network tools' checks (phase 11
    /// milestone 4, Task 12), the host's, through `guestfwd`. No other image has a `web.test`.
    #[test]
    fn only_the_login_images_list_web_test() {
        let hosts = "10.0.2.100 echo.test\n10.0.2.101 web.test\n";
        for which in RAMDISKS {
            let files = login_etc_files(which);
            let file = files.iter().find(|(name, _)| name == "hosts");
            let text = file.map(|(_, text)| std::str::from_utf8(text).unwrap());
            let login = matches!(which, Ramdisk::Login | Ramdisk::Doom);
            assert_eq!(text, login.then_some(hosts), "{which:?}");
        }
        assert_eq!(crate::net::ECHO_ADDR, "10.0.2.100");
        let check = include_str!("../../user/testprogs/src/bin/dnscheck.rs");
        assert!(check.contains("const ECHO: [u8; 4] = [10, 0, 2, 100];"));
        assert_eq!(crate::net::HTTP_ADDR, "10.0.2.101");
        let fake = include_str!("../../user/testprogs/src/bin/httpfake.rs");
        assert!(fake.contains("const LOOPBACK: [u8; 4] = [127, 0, 0, 1];"));
        assert!(fake.contains(&format!("const PORT: u16 = {};", crate::net::HTTP_PORT)));
    }

    /// KuraFS 6M-2: the shutdown test image, its ramdisk rewritten, keeps its seed, the
    /// accounts its build was given, rather than any read from the boot module.
    #[test]
    fn shutdown_test_keeps_the_seed() {
        let login = include_bytes!("../../user/testconf/login.conf");
        let image = Image {
            guest: crate::guest::Guest::X86,
            kernel: PathBuf::from("kernel"),
            initrd: archive_of(&[("etc/services.conf", login), ("etc/console.conf", b"c")]),
            sys: None,
            seed: crate::kura::Seed {
                accounts: carol(),
                console_conf: b"c".to_vec(),
                applications: Vec::new(),
                etc_files: Vec::new(),
            },
        };
        let copy = image.shutdown_test().unwrap();
        assert_eq!(copy.seed().accounts.passwd, image.seed().accounts.passwd);
        assert!(copy.seed().accounts.hashes == image.seed().accounts.hashes);
        assert_eq!(copy.seed().console_conf, b"c");
        assert_eq!(check_no_accounts(&copy.initrd), Ok(()));
    }

    /// KuraFS 6M-2: `cargo xtask kura-image`'s seed is the owner's file of the root it is given,
    /// read directly ([`normal_seed`]), and root alone without it; its `console.conf` is the
    /// normal ramdisk's, resolved. The root here is a fixture folder, never the checkout's
    /// `conf/`.
    #[test]
    fn normal_seed_reads_the_owner_file_of_its_root() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let fixture = scratch("normal-seed");
        fs::create_dir_all(fixture.join("user/conf")).unwrap();
        for (_, src) in config_files(Ramdisk::Normal, false) {
            fs::copy(checkout.join(src), fixture.join(src)).unwrap();
        }
        let alone = normal_seed(&fixture).unwrap();
        assert_eq!(alone.accounts.hashes, "root:\n");
        // Phase 11 milestone 3, Task 9: no `net.conf` or `hosts`, and no `models.toml`.
        assert!(alone.etc_files.is_empty());
        assert!(!alone.console_conf.is_empty());
        assert!(!String::from_utf8_lossy(&alone.console_conf).contains("timezone = host"));
        fs::create_dir_all(fixture.join("conf")).unwrap();
        fs::write(
            fixture.join(crate::accounts::LOCAL),
            "carol:1000:1000:Carol:/bin/fude:admin:fixture-pw\n",
        )
        .unwrap();
        let owner = normal_seed(&fixture).unwrap();
        let loaded = sumi_accounts::Accounts::load(
            &owner.accounts.passwd,
            &owner.accounts.group,
            &owner.accounts.hashes,
        )
        .unwrap();
        assert!(sumi_accounts::verify(
            loaded.hash_of("carol").unwrap(),
            b"fixture-pw"
        ));
        assert_eq!(owner.console_conf, alone.console_conf);
        let _ = fs::remove_dir_all(&fixture);
    }

    /// KuraFS 6M-3: `cargo xtask kura-image --first-boot` makes a fresh installation from the
    /// normal ramdisk's `console.conf` and reads no account file: under a fixture root whose
    /// `conf/accounts.local` does not parse it still succeeds, while the seeded form, which
    /// reads the file, refuses it. The root is a fixture folder, never the checkout's `conf/`.
    #[test]
    fn kura_image_first_boot_reads_no_account_file() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let fixture = scratch("first-boot");
        fs::create_dir_all(fixture.join("user/conf")).unwrap();
        for (_, src) in config_files(Ramdisk::Normal, false) {
            fs::copy(checkout.join(src), fixture.join(src)).unwrap();
        }
        fs::create_dir_all(fixture.join("conf")).unwrap();
        let local = fixture.join(crate::accounts::LOCAL);
        fs::write(local, "not an account line\n").unwrap();
        let usage = "usage";
        let args = |a: &[&str]| {
            a.iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter()
        };
        let guest = crate::guest::Guest::X86;
        // The seeded form reads the account file, and its refusal names it.
        let e = crate::kura::image_command(&fixture, guest, args(&[]), usage).unwrap_err();
        assert!(e.contains(crate::accounts::LOCAL), "{e}");
        assert_eq!(
            crate::kura::image_command(&fixture, guest, args(&["--first-boot"]), usage),
            Ok(true)
        );
        let disk = fixture.join(crate::kura::KURA_IMAGE);
        let pool = crate::kura::open_pool(&disk, sumi_kurafs::Mode::ReadOnly).unwrap();
        let record = pool.install_record().unwrap();
        assert!(record.fresh && record.provisioned.is_none());
        drop(pool);
        // The disk exists now: a first-boot disk replaces it only with `--fresh`.
        let e = crate::kura::image_command(&fixture, guest, args(&["--first-boot"]), usage)
            .unwrap_err();
        assert!(e.contains("--first-boot --fresh"), "{e}");
        assert_eq!(
            crate::kura::image_command(&fixture, guest, args(&["--first-boot", "--fresh"]), usage),
            Ok(true)
        );
        assert!(crate::kura::image_command(&fixture, guest, args(&["--bogus"]), usage).is_err());
        let _ = fs::remove_dir_all(&fixture);
    }

    /// A scratch folder for the tests of the image's files.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/xtask-tests/image");
        let dir = dir.join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Invariant T6 (final review F-M1): a WAD that cannot be read is named by the file that
    /// names it, never by its host path; any other file by its path. The WAD is in `/sys` since
    /// phase 7.7 Task 4.
    #[test]
    fn an_unreadable_wad_is_never_named_by_its_path() {
        let secret =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/xtask-tests/image/secret-place");
        let _ = fs::remove_dir_all(&secret);
        let wad = secret.join("doom1.wad");
        // With a program, as every build's image has (one with none in `bin/` is refused
        // before its files are read).
        let dir = scratch("unreadable");
        fs::write(dir.join("init"), crate::pie::testing::static_pie()).unwrap();
        let init = ("bin/init", dir.join("init"));
        let e = sys_files(&[init, ("share/doom/doom1.wad", wad)], &[], None).unwrap_err();
        assert!(!e.contains("secret-place"), "{e}");
        assert!(e.contains("conf/doom.local"), "{e}");
        let elf = secret.join("doom");
        let e = sys_files(&[("bin/doom", elf)], &[], None).unwrap_err();
        assert!(e.contains("secret-place/doom"), "{e}");
    }

    /// Phase 7.6 (kibi) Task 3: kibi's 52 syntax files, byte for byte as in
    /// `third_party/kibi/syntax.d`, under `share/kibi/syntax.d/` of `/sys`
    /// (`/sys/share/kibi/syntax.d/`, where kibi looks after the user's own folder).
    #[test]
    fn kibi_syntax_files_in_the_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        let syntax: Vec<&str> = paths(&files)
            .into_iter()
            .filter(|p| p.starts_with("share/kibi/syntax.d/"))
            .collect();
        assert_eq!(syntax.len(), 52, "{syntax:?}");
        for lang in ["c", "rust", "bash", "markdown", "toml"] {
            let path = format!("share/kibi/syntax.d/{lang}.ini");
            let ours = sys_file(&files, &path);
            let theirs =
                fs::read(root.join(format!("third_party/kibi/syntax.d/{lang}.ini"))).unwrap();
            assert_eq!(ours.data, theirs, "{path}");
            assert_eq!(ours.mode, 0o644, "{path}");
        }
    }

    /// Fude's shell functions, byte for byte as in `fude/share/functions`, under
    /// `share/fude/functions/` of `/sys` (`/sys/share/fude/functions/`, where Fude looks): the
    /// wrapper of `ls`, and nothing else.
    #[test]
    fn the_image_holds_fudes_functions() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        let functions: Vec<&str> = paths(&files)
            .into_iter()
            .filter(|p| p.starts_with("share/fude/functions/"))
            .collect();
        assert_eq!(functions, ["share/fude/functions/ls"]);
        let ours = sys_file(&files, "share/fude/functions/ls");
        let theirs = fs::read(root.join("fude/share/functions/ls")).unwrap();
        assert_eq!(ours.data, theirs);
        assert_eq!(ours.mode, 0o644);
    }

    /// The system's table of file types, byte for byte as in `user-std/appd/data`, is
    /// `/sys/share/types.toml`, which anyone may read and nobody may change.
    #[test]
    fn the_type_table_is_in_the_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        let ours = sys_file(&files, "share/types.toml");
        let theirs = fs::read(root.join("user-std/appd/data/types.toml")).unwrap();
        assert_eq!(ours.data, theirs);
        assert_eq!(ours.mode, 0o644);
    }

    /// Phase 12 part B, Task 2: Mozilla's certificate authorities, byte for byte as in
    /// `third_party/mozilla-certs`, are `/sys/share/certs/trusted.pem`, which anyone may read
    /// and nobody may change. Their licence is beside them.
    #[test]
    fn the_certificates_are_in_the_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        for name in ["trusted.pem", "LICENSE"] {
            let ours = sys_file(&files, &format!("share/certs/{name}"));
            let theirs = fs::read(root.join("third_party/mozilla-certs").join(name)).unwrap();
            assert!(ours.data == theirs, "{name}");
            assert_eq!(ours.mode, 0o644, "{name}");
        }
    }

    /// `awk`'s notice, byte for byte as in `third_party/awk`, is in every image.
    #[test]
    fn the_licence_of_awk_is_in_the_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        let ours = sys_file(&files, "share/awk/LICENSE");
        let theirs = fs::read(root.join("third_party/awk/LICENSE")).unwrap();
        assert!(ours.data == theirs && theirs.starts_with(b"/***"));
        let notice = String::from_utf8(theirs).unwrap();
        assert!(notice.contains("Lucent Technologies 1997"));
        assert_eq!(ours.mode, 0o644);
    }

    /// Phase 12 part B, Task 6: no data file of an ordinary image has a certificate or the key of
    /// `sumi-tls`'s tests in it, whose key everybody has. The login image, and the Doom boot's,
    /// have the authority `ca.pem`, in the tests' folder and never among the trusted. Programs
    /// are not read here: `tlsfake` holds the key, and `user.rs` tests which images have it.
    #[test]
    fn the_test_certificates_are_in_no_ordinary_image() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        // The third line of each: base64 that no other file of an image has.
        let marks: Vec<String> = fs::read_dir(root.join("user-std/sumi-tls/tests/certs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "pem" || e == "key"))
            .map(|path| fs::read_to_string(path).unwrap().lines().nth(2).unwrap().into())
            .collect();
        assert!(
            marks.len() > 10 && marks.iter().all(|m| m.len() > 20),
            "{marks:?}"
        );
        for which in [
            Ramdisk::Normal,
            Ramdisk::Graphical,
            Ramdisk::Terminal,
            Ramdisk::Desktop,
            Ramdisk::DesktopControl,
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Kura,
            Ramdisk::Login,
            Ramdisk::Doom,
        ] {
            let holding: Vec<String> = system_data(&root, which)
                .unwrap()
                .into_iter()
                .filter(|(_, bytes)| {
                    let text = String::from_utf8_lossy(bytes);
                    marks.iter().any(|mark| text.contains(mark.as_str()))
                })
                .map(|(path, _)| path)
                .collect();
            let login = matches!(which, Ramdisk::Login | Ramdisk::Doom);
            let want: &[&str] = if login {
                &["share/test/tls/ca.pem"]
            } else {
                &[]
            };
            assert_eq!(holding, want, "{which:?}");
        }
    }

    /// Phase 7.8 Task 1 (invariant B2): the kernel backs the module's memory object with the
    /// module's own frames, so the file xtask writes, the ramdisk, is whole pages, padded with
    /// zeros after its end (a tar reader stops at its zero blocks). (The system image, the
    /// second module, retired in phase 10 stage 4, Task 10.)
    #[test]
    fn the_module_is_whole_pages() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut made = Vec::new();
        for size in [0, 1, 1000, 4096, 5000] {
            made.push((format!("etc/size{size}"), vec![0x5a; size]));
            let bytes = ramdisk(&root, &[], Ramdisk::Normal, false, &made).unwrap();
            assert_eq!(
                bytes.len() % 4096,
                0,
                "the ramdisk with a file of {size} bytes"
            );
            let archive = sumi_initrd::Archive::new(&bytes);
            assert_eq!(
                archive.find(&format!("etc/size{size}")),
                Some(&vec![0x5a; size][..])
            );
            assert!(
                archive.entries().all(|e| e.is_ok()),
                "the padding reads as the end"
            );
        }
    }

    /// Plan 7e Task 5, moved with the tools (phase 7.7 Task 4): Fude's completion files for
    /// the tools, one a tool, under `share/fude/completions/` of `/sys`
    /// (`/sys/share/fude/completions/`), and none in the ramdisk.
    #[test]
    fn the_image_holds_the_completion_files() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = sys_files(&[], &made_sys_files(&root).unwrap(), None).unwrap();
        let file = |path: &str| &sys_file(&files, path).data;
        for tool in crate::completions::tools() {
            let text = file(&format!("share/fude/completions/{tool}"));
            assert!(text.ends_with(b"--help  show this help\n"), "{tool}");
        }
        let ls = file("share/fude/completions/ls");
        assert!(
            ls.starts_with(b"-a --all  "),
            "{}",
            String::from_utf8_lossy(ls)
        );
        let bytes = ramdisk(&root, &[], Ramdisk::Normal, false, &[]).unwrap();
        assert!(
            ramdisk_entries(&bytes)
                .iter()
                .all(|(path, _)| !path.starts_with("share/fude"))
        );
    }

    /// Phase 7.7 Task 4: the files of a build's programs go into its `/sys` at their own paths,
    /// the programs in `bin/` executable; a program in `bin/` that is no static-pie is refused
    /// and named.
    #[test]
    fn the_image_holds_its_programs_and_files() {
        let dir = scratch("files");
        fs::write(dir.join("wad"), b"IWAD").unwrap();
        fs::write(dir.join("init"), crate::pie::testing::static_pie()).unwrap();
        let wad = ("share/doom/doom1.wad", dir.join("wad"));
        let files = sys_files(&[("bin/init", dir.join("init")), wad.clone()], &[], None).unwrap();
        assert_eq!(sys_file(&files, "share/doom/doom1.wad").data, b"IWAD");
        assert_eq!(sys_file(&files, "share/doom/doom1.wad").mode, 0o644);
        assert_eq!(sys_file(&files, "bin/init").mode, 0o755);
        // An image with files and no program in `bin/` is refused: its checks would pass
        // over nothing (the 7.7 fix wave; Task 9's review, m4).
        let e = sys_files(&[wad], &[], None).unwrap_err();
        assert!(e.contains("is in bin/, so nothing was checked"), "{e}");

        fs::write(dir.join("junk"), b"not an elf").unwrap();
        let e = sys_files(&[("bin/junk", dir.join("junk"))], &[], None).unwrap_err();
        assert!(e.contains("bin/junk"), "{e}");
    }

    /// Phase 7.7 Task 6: the C library in `/sys`. `libc.so` under its own name and under
    /// the name programs ask for as their run-time linker (two files of the same bytes, both
    /// executable so that the kernel loads it), the file musl's linker reads its search path
    /// from, the start files and the headers.
    #[test]
    fn the_image_holds_the_c_library() {
        let dir = scratch("library");
        for (name, text) in [
            ("libc.so", "the library"),
            ("Scrt1.o", "start"),
            ("stdio.h", "h"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        // The compiler goes with the library (phase 7.8 Task 10): a program, checked as one.
        fs::write(dir.join("tcc"), crate::pie::testing::static_pie()).unwrap();
        let library = CLibrary {
            so: dir.join("libc.so"),
            files: vec![
                ("lib/Scrt1.o".into(), dir.join("Scrt1.o")),
                ("include/stdio.h".into(), dir.join("stdio.h")),
            ],
            tcc: dir.join("tcc"),
        };
        let files = sys_files(&[], &[], Some(&library)).unwrap();
        let mut sorted = paths(&files);
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            [
                "bin/cc",
                "bin/tcc",
                "etc/image",
                "etc/ld-musl-x86_64.path",
                "etc/system",
                "include/stdio.h",
                "lib/Scrt1.o",
                "lib/ld-musl-x86_64.so.1",
                "lib/libc.so",
            ]
        );
        let data = |path: &str| &sys_file(&files, path).data;
        // One file, two names: the same bytes (two files of `sys`, R92).
        let (so, linker) = (
            sys_file(&files, "lib/libc.so"),
            sys_file(&files, "lib/ld-musl-x86_64.so.1"),
        );
        assert_eq!(so.data, linker.data);
        assert_eq!(data("lib/libc.so"), b"the library");
        assert_eq!((so.mode, linker.mode), (0o755, 0o755));
        // The name a program asks for is the ABI's one path, below `/sys`.
        assert_eq!(format!("/sys/{LINKER}"), crate::pie::INTERP_PATH);
        // musl's linker looks for libraries where this file says: `/sys/lib`.
        assert_eq!(data("etc/ld-musl-x86_64.path"), b"/sys/lib\n/usr/local/lib\n/usr/lib\n");
        assert_eq!(data("lib/Scrt1.o"), b"start");
        assert_eq!(data("include/stdio.h"), b"h");
        for path in ["etc/ld-musl-x86_64.path", "lib/Scrt1.o", "include/stdio.h"] {
            assert_eq!(sys_file(&files, path).mode, 0o644, "{path}");
        }
        // A library file that is missing fails the image.
        fs::remove_file(dir.join("libc.so")).unwrap();
        assert!(
            sys_files(&[], &[], Some(&library))
                .unwrap_err()
                .contains("libc.so")
        );
    }

    /// Phase 7.7 Task 6: the library's other files are the four start files and every
    /// header, musl's and `sumi-posix`'s own, at any depth.
    #[test]
    fn the_c_library_files_are_the_start_files_and_the_headers() {
        let dir = scratch("library-files");
        for path in [
            "musl/include/stdio.h",
            "musl/include/sys/types.h",
            "musl/include/bits/alltypes.h",
            "posix/sumi/interrupt.h",
            "lib/libc.a",
        ] {
            fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            fs::write(dir.join(path), "").unwrap();
        }
        let files = library_files(
            &dir.join("lib"),
            &[dir.join("musl/include"), dir.join("posix")],
        )
        .unwrap();
        let found: Vec<(&str, PathBuf)> =
            files.iter().map(|(p, f)| (p.as_str(), f.clone())).collect();
        assert_eq!(
            found,
            [
                ("lib/Scrt1.o", dir.join("lib/Scrt1.o")),
                ("lib/crt1.o", dir.join("lib/crt1.o")),
                ("lib/crti.o", dir.join("lib/crti.o")),
                ("lib/crtn.o", dir.join("lib/crtn.o")),
                (
                    "include/bits/alltypes.h",
                    dir.join("musl/include/bits/alltypes.h")
                ),
                ("include/stdio.h", dir.join("musl/include/stdio.h")),
                (
                    "include/sumi/interrupt.h",
                    dir.join("posix/sumi/interrupt.h")
                ),
                ("include/sys/types.h", dir.join("musl/include/sys/types.h")),
            ]
        );
        // The real folder of `sumi-posix`'s own headers.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(
            root.join(crate::c::POSIX_INCLUDE)
                .join("sumi/interrupt.h")
                .is_file()
        );
        // Which builds hold the library: those with a session to run C programs in, and
        // never the kernel's test build.
        for (which, ktest, holds) in [
            (Ramdisk::Normal, false, true),
            (Ramdisk::Login, false, true),
            (Ramdisk::Doom, false, true),
            (Ramdisk::Services, false, false),
            (Ramdisk::Consoles, false, false),
            (Ramdisk::Kura, false, false),
            (Ramdisk::Normal, true, false),
            (Ramdisk::Login, true, false),
        ] {
            assert_eq!(holds_c_library(which, ktest), holds, "{which:?} {ktest}");
        }
    }

    /// A built TCC as [`crate::tcc::build`] leaves it, in the scratch folder `dir`: the
    /// program (a static-pie, which the image checks take), `libtcc1.a`, TCC's real headers
    /// (`third_party/tcc/include`), the static start file and the eight empty archives.
    fn fake_tcc(dir: &Path) -> crate::tcc::Built {
        fs::write(dir.join("tcc"), crate::pie::testing::static_pie()).unwrap();
        fs::write(dir.join("libtcc1.a"), b"!<arch>\n").unwrap();
        fs::write(dir.join("crt1-static.o"), b"start").unwrap();
        let empty: Vec<PathBuf> = crate::tcc::EMPTY_ARCHIVES
            .iter()
            .map(|name| dir.join(name))
            .collect();
        for path in &empty {
            fs::write(path, crate::tcc::EMPTY_ARCHIVE).unwrap();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        crate::tcc::Built {
            tcc: dir.join("tcc"),
            libtcc1: dir.join("libtcc1.a"),
            include: root.join(crate::tcc::SOURCE).join("include"),
            host: dir.join("host-tcc"),
            host_root: dir.join("root"),
            static_start: dir.join("crt1-static.o"),
            empty,
        }
    }

    /// A musl sysroot as [`crate::musl::build`] leaves it, in the scratch folder `dir`: the
    /// four start files, `libc.so`, `libc.a` (which the image takes from Task 11 on) and two
    /// headers, one in a folder.
    fn fake_sysroot(dir: &Path) -> crate::musl::Sysroot {
        for path in [
            "lib/libc.so",
            "lib/libc.a",
            "lib/Scrt1.o",
            "lib/crt1.o",
            "lib/crti.o",
            "lib/crtn.o",
            "include/stdio.h",
            "include/sys/types.h",
        ] {
            fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            fs::write(dir.join(path), path).unwrap();
        }
        crate::musl::Sysroot {
            guest: crate::guest::Guest::X86,
            dir: dir.to_path_buf(),
            include: dir.join("include"),
            libc: dir.join("lib/libc.a"),
            libc_so: dir.join("lib/libc.so"),
            crt: dir.join("lib"),
        }
    }

    /// The files of the `/sys` that holds what [`c_library_from`] makes of a fake sysroot and a
    /// fake TCC build.
    fn image_with_compiler(name: &str) -> Vec<SysFile> {
        let dir = scratch(name);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let sysroot = fake_sysroot(&dir.join("musl"));
        fs::create_dir_all(dir.join("tcc")).unwrap();
        let tcc = fake_tcc(&dir.join("tcc"));
        let library = c_library_from(&root, &sysroot, &tcc).unwrap();
        sys_files(&[], &[], Some(&library)).unwrap()
    }

    /// Phase 7.8 Task 10 (spec §5.7; rulings 78-D11, 78-D16, 78-B1): wherever the image holds
    /// the C library, the shipped image and the login image among them, it holds the
    /// compiler: `bin/tcc` and `bin/cc`, the same bytes, both executable; `libtcc1.a` and
    /// TCC's ten headers under `lib/tcc/`. (The static set: Task 11,
    /// `the_image_holds_the_static_set`.)
    #[test]
    fn the_image_holds_the_compiler() {
        for which in [Ramdisk::Normal, Ramdisk::Login, Ramdisk::Doom] {
            assert!(holds_c_library(which, false), "{which:?}");
        }
        let files = image_with_compiler("compiler");
        let (tcc, cc) = (sys_file(&files, "bin/tcc"), sys_file(&files, "bin/cc"));
        assert_eq!(tcc.data, cc.data, "one file, two names");
        assert_eq!((tcc.mode, cc.mode), (0o755, 0o755));
        let data = |path: &str| {
            let file = sys_file(&files, path);
            assert_eq!(file.mode, 0o644, "{path}");
            &file.data
        };
        assert_eq!(data("lib/tcc/libtcc1.a"), b"!<arch>\n");
        let mut tcc_headers: Vec<&str> = paths(&files)
            .into_iter()
            .filter_map(|p| p.strip_prefix("lib/tcc/include/"))
            .collect();
        tcc_headers.sort_unstable();
        assert_eq!(
            tcc_headers,
            [
                "float.h",
                "stdalign.h",
                "stdarg.h",
                "stdatomic.h",
                "stdbool.h",
                "stddef.h",
                "stdnoreturn.h",
                "tccdefs.h",
                "tgmath.h",
                "varargs.h",
            ]
        );
        assert!(data("lib/tcc/include/tccdefs.h").starts_with(b"/*"));
        // `ls /bin` lists both names where the library is, and neither elsewhere.
        for (which, holds) in [
            (Ramdisk::Normal, true),
            (Ramdisk::Login, true),
            (Ramdisk::Services, false),
            (Ramdisk::Consoles, false),
            (Ramdisk::Kura, false),
        ] {
            let names = crate::user::bin_names(which);
            for name in ["cc", "tcc"] {
                assert_eq!(names.contains(&name), holds, "{which:?} {name}");
            }
        }
    }

    /// Phase 7.8 Task 11 (spec §5.7, ruling 78-B1): wherever the image holds the C library, it
    /// holds what `tcc -static` links: `lib/libc.a`, `lib/crt1-static.o` and musl's eight
    /// empty archives in `lib/`, each read-only data (`0o644`), each the file it was built as.
    #[test]
    fn the_image_holds_the_static_set() {
        let files = image_with_compiler("static-set");
        let data = |path: &str| {
            let file = sys_file(&files, path);
            assert_eq!(file.mode, 0o644, "{path}");
            &file.data
        };
        assert_eq!(data("lib/libc.a"), b"lib/libc.a");
        assert_eq!(data("lib/crt1-static.o"), b"start");
        // Every file of `lib/` itself that is an empty archive, by its bytes.
        let mut empty: Vec<&str> = files
            .iter()
            .filter(|f| {
                f.path
                    .strip_prefix("lib/")
                    .is_some_and(|name| !name.contains('/'))
                    && f.data == crate::tcc::EMPTY_ARCHIVE[..]
            })
            .map(|f| f.path.as_str())
            .collect();
        empty.sort_unstable();
        for path in &empty {
            data(path);
        }
        for path in &empty {
            data(path);
        }
        assert_eq!(
            empty,
            [
                "lib/libcrypt.a",
                "lib/libdl.a",
                "lib/libm.a",
                "lib/libpthread.a",
                "lib/libresolv.a",
                "lib/librt.a",
                "lib/libutil.a",
                "lib/libxnet.a",
            ]
        );
    }

    /// Phase 7.8 Task 10: the headers are in every image that holds the C library (7.7's
    /// `HEADERS_IN_IMAGE` is gone): musl's, at any depth, and `sumi-posix`'s own
    /// (`sumi/interrupt.h`), under `include/`.
    #[test]
    fn the_headers_are_always_in() {
        let files = image_with_compiler("headers");
        for path in [
            "include/stdio.h",
            "include/sys/types.h",
            "include/sumi/interrupt.h",
        ] {
            assert_eq!(sys_file(&files, path).mode, 0o644, "{path}");
        }
    }

    #[test]
    fn limine_conf_sets_a_resolution_only_when_asked() {
        let plain = limine_conf("ktest=a", None);
        assert!(plain.contains("    cmdline: ktest=a\n"), "{plain}");
        assert!(!plain.contains("resolution"), "{plain}");
        let wide = limine_conf("ktest=a", Some((1920, 1200)));
        assert_eq!(wide, format!("{plain}    resolution: 1920x1200\n"));
    }

    /// Limine loads one module, the ramdisk, by the path the kernel finds it by
    /// (`/sumi.initrd`; invariant B2): a boot without it panics. The system image, the
    /// second module until phase 10 stage 4 (Task 10, R95), is gone: `/sys` is Kura's.
    #[test]
    fn limine_conf_has_one_module() {
        for resolution in [None, Some((1280, 800))] {
            let conf = limine_conf("ktest=a", resolution);
            let modules: Vec<&str> = conf
                .lines()
                .filter_map(|line| line.trim_start().strip_prefix("module_path: "))
                .collect();
            assert_eq!(modules, ["boot():/boot/sumi.initrd"], "{conf}");
        }
        assert_eq!(INITRD, "boot/sumi.initrd");
    }

    /// Phase 10 stage 4, Task 6 (R88; rulings P5, B5): the code of a build's `/sys` fits
    /// `kurafsd`'s budget for `sys`'s versions, `SYS_VERSION_FRAMES` pages and
    /// `SYS_VERSIONS_MAX` files, or the build fails. Code is a file with an execute bit or a
    /// shared library (`.so`, the linker's `.so.1` too); a data file (a WAD, a font, `etc/image`)
    /// is not counted, however big: a slice the budget refuses is read instead. Checked here on
    /// made-up lists at the bounds and one past each; the real images are checked by every build.
    #[test]
    fn sys_fits_its_version_budget() {
        use sumi_kurafs_serve::versions::{SYS_VERSION_FRAMES, SYS_VERSIONS_MAX};
        let frames = SYS_VERSION_FRAMES as usize;
        let one = |path: &str, len: usize| vec![(path.to_string(), vec![0x5a; len])];
        // Code: a shared library at the page bound, and one byte past it.
        let at = frames * 4096;
        sys_files(&[], &one("lib/big.so", at), None).unwrap();
        let e = sys_files(&[], &one("lib/big.so", at + 1), None)
            .err()
            .expect("code over by a byte");
        assert!(e.contains("over its version budget"), "{e}");
        assert!(
            e.contains(&format!("{} pages", SYS_VERSION_FRAMES + 1)),
            "{e}"
        );
        // The linker's name counts as a library.
        let e = sys_files(&[], &one("lib/ld-musl-x86_64.so.1", at + 1), None)
            .err()
            .expect("the linker over by a byte");
        assert!(e.contains("over its version budget"), "{e}");
        // Data: twice the page bound, not counted.
        let mut made = one("share/doom/big.wad", 2 * at);
        made.extend(one("lib/big.so", at));
        sys_files(&[], &made, None).unwrap();
        // An executable program over the bound is refused (`share/test/` is 0o755; with a
        // program in `bin/`, as every build has).
        let dir = scratch("budget");
        fs::write(dir.join("init"), crate::pie::testing::static_pie()).unwrap();
        fs::write(dir.join("big"), vec![0x5a; at]).unwrap();
        let programs = [
            ("bin/init", dir.join("init")),
            ("share/test/big", dir.join("big")),
        ];
        let e = sys_files(&programs, &[], None)
            .err()
            .expect("an executable over by a byte");
        assert!(e.contains("over its version budget"), "{e}");

        let many = |n: usize, ext: &str| -> Vec<(String, Vec<u8>)> {
            (0..n)
                .map(|i| (format!("lib/many/{i}{ext}"), vec![1]))
                .collect()
        };
        sys_files(&[], &many(SYS_VERSIONS_MAX, ".so"), None).unwrap();
        let e = sys_files(&[], &many(SYS_VERSIONS_MAX + 1, ".so"), None)
            .err()
            .expect("over by a library");
        assert!(
            e.contains(&format!("in {} files", SYS_VERSIONS_MAX + 1)),
            "{e}"
        );
        // As many data files are not counted.
        sys_files(&[], &many(SYS_VERSIONS_MAX + 1, ".txt"), None).unwrap();
    }

    /// Phase 10 stage 4, Task 6: the images whose `kurafsd` serves `/sys` from Kura (the
    /// shipped one, the login boots' and Doom's) write `/sys` into their disks; the services,
    /// consoles and Kura boots, and the kernel's test build, do not (`Image::sys` is `None`).
    #[test]
    fn only_images_with_sys_get_one() {
        for which in [Ramdisk::Normal, Ramdisk::Login, Ramdisk::Doom] {
            assert!(holds_sys(which, false), "{which:?}");
            assert!(!holds_sys(which, true), "{which:?} with the kernel's tests");
        }
        for which in [Ramdisk::Services, Ramdisk::Consoles, Ramdisk::Kura] {
            assert!(!holds_sys(which, false), "{which:?}");
        }
    }

    /// Phase 10 stage 4, Task 8 (R93; rulings P2, P7): each build whose `/sys` is on Kura
    /// carries its second stage as `/sys/etc/services.conf`: the shipped one
    /// `user/conf/services-system.conf`, the login and Doom boots `user/testconf/login-system.conf`;
    /// the others none.
    #[test]
    fn second_stages_go_into_sys() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |src: &str| fs::read(root.join(src)).unwrap();
        let normal = vec![(
            "etc/services.conf".to_string(),
            read("user/conf/services-system.conf"),
        )];
        let login = vec![(
            "etc/services.conf".to_string(),
            read("user/testconf/login-system.conf"),
        )];
        assert_eq!(system_config_files(&root, Ramdisk::Normal).unwrap(), normal);
        assert_eq!(system_config_files(&root, Ramdisk::Login).unwrap(), login);
        assert_eq!(system_config_files(&root, Ramdisk::Doom).unwrap(), login);
        for which in [Ramdisk::Services, Ramdisk::Consoles, Ramdisk::Kura] {
            assert!(
                system_config_files(&root, which).unwrap().is_empty(),
                "{which:?}"
            );
            assert!(!holds_sys(which, false), "{which:?}");
        }
    }

    /// Phase 10 stage 4, Task 6 (R92; ruling P8): `/sys`'s files and their modes. Programs of
    /// `bin/`, `services/` and `share/test/` and the C library's two names are `0o755`, the
    /// rest `0o644`; a file with two names is two files of the same bytes.
    #[test]
    fn sys_files_have_the_images_modes() {
        let dir = scratch("sys-modes");
        fs::write(dir.join("init"), crate::pie::testing::static_pie()).unwrap();
        fs::write(dir.join("svc"), b"service").unwrap();
        fs::write(dir.join("t"), b"test").unwrap();
        fs::write(dir.join("wad"), b"IWAD").unwrap();
        fs::write(dir.join("libc.so"), b"the library").unwrap();
        fs::write(dir.join("stdio.h"), b"h").unwrap();
        fs::write(dir.join("tcc"), crate::pie::testing::static_pie()).unwrap();
        let library = CLibrary {
            so: dir.join("libc.so"),
            files: vec![("include/stdio.h".into(), dir.join("stdio.h"))],
            tcc: dir.join("tcc"),
        };
        let programs = [
            ("bin/init", dir.join("init")),
            ("services/accountd", dir.join("svc")),
            ("share/test/t", dir.join("t")),
            ("share/doom/doom1.wad", dir.join("wad")),
        ];
        let made = [("share/fude/completions/ls".to_string(), b"-a".to_vec())];
        let files = sys_files(&programs, &made, Some(&library)).unwrap();
        let got: Vec<(&str, u16)> = files.iter().map(|f| (f.path.as_str(), f.mode)).collect();
        assert_eq!(
            got,
            [
                ("etc/image", 0o644),
                ("etc/system", 0o644),
                ("bin/init", 0o755),
                ("services/accountd", 0o755),
                ("share/test/t", 0o755),
                ("share/doom/doom1.wad", 0o644),
                ("share/fude/completions/ls", 0o644),
                ("lib/libc.so", 0o755),
                ("lib/ld-musl-x86_64.so.1", 0o755),
                ("etc/ld-musl-x86_64.path", 0o644),
                ("include/stdio.h", 0o644),
                ("bin/tcc", 0o755),
                ("bin/cc", 0o755),
            ]
        );
        let data = |path: &str| &files.iter().find(|f| f.path == path).unwrap().data;
        assert_eq!(data("lib/ld-musl-x86_64.so.1"), b"the library");
        assert_eq!(data("lib/libc.so"), b"the library");
        assert_eq!(data("bin/cc"), data("bin/tcc"));
        assert_eq!(data("services/accountd"), b"service");
    }

    /// Every build's `/sys` (phase 10 stage 4, Task 10: the volume `sys` of the builds that
    /// hold one, [`holds_sys`]), whatever its programs, has the made files `etc/image` and
    /// (KuraFS 6L-3b) `etc/system`, and with nothing else given those two alone.
    #[test]
    fn every_build_with_sys_has_one() {
        assert_eq!(
            sys_files(&[], &[], None).unwrap(),
            [
                SysFile {
                    path: "etc/image".into(),
                    mode: 0o644,
                    data: b"sumi system image 1\n".to_vec(),
                },
                system_manifest(crate::guest::Guest::X86),
            ]
        );
        for which in [Ramdisk::Normal, Ramdisk::Login, Ramdisk::Doom] {
            assert!(holds_sys(which, false), "{which:?}");
        }
    }

    /// KuraFS 6L-3b: each architecture's `/sys` holds its system manifest, `etc/system`, mode
    /// `0o644`, with exactly these bytes (the pool format and feature bits of the engine xtask
    /// links: revision 6, incompat bits 0 and 1, ro_compat bits 1 to 7 and data version 1), once, whatever else
    /// the build holds.
    #[test]
    fn each_architecture_s_sys_holds_its_exact_system_manifest() {
        use crate::guest::Guest;
        let header = "sumi system manifest 2\n";
        let bits = "format 00010006\nincompat 0000000000000003\nro_compat 00000000000000fe\n";
        for (guest, arch) in [(Guest::X86, "x86_64"), (Guest::Arm, "aarch64")] {
            let made = [("share/fude/completions/ls".to_string(), b"-a".to_vec())];
            let files = sys_files_for(&[], &made, None, guest).unwrap();
            let manifests: Vec<&SysFile> =
                files.iter().filter(|f| f.path == "etc/system").collect();
            assert_eq!(manifests.len(), 1, "{guest:?}");
            assert_eq!(manifests[0].mode, 0o644, "{guest:?}");
            let want = format!("{header}arch {arch}\n{bits}data 00000001\n");
            assert_eq!(
                String::from_utf8(manifests[0].data.clone()).unwrap(),
                want,
                "{guest:?}"
            );
            assert_eq!(*manifests[0], system_manifest(guest));
            let decoded = sumi_kurafs::SystemManifest::decode(want.as_bytes()).unwrap();
            assert_eq!(decoded.arch.name(), arch);
            assert_eq!(decoded.data, 1);
        }
    }

    #[test]
    fn build_info_has_a_short_commit_and_a_date() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let info = build_info(&root);
        let get = |k: &str| info.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let commit = get("SUMI_GIT_COMMIT").expect("a git checkout");
        assert!(
            commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "{commit}"
        );
        // `7 Dec 2026`: a day without a leading zero, a month's short name, a year.
        let date = get("SUMI_BUILD_DATE").expect("date runs");
        let parts: Vec<&str> = date.split(' ').collect();
        assert_eq!(parts.len(), 3, "{date}");
        assert!(
            !parts[0].starts_with('0') && parts[0].parse::<u8>().is_ok(),
            "{date}"
        );
        assert_eq!(parts[1].len(), 3, "{date}");
        assert!(
            parts[2].len() == 4 && parts[2].parse::<u16>().is_ok(),
            "{date}"
        );
    }

    /// Phase 7.6 Task 3: the images' `etc/console.conf` has no `host`: the shipped file's is
    /// replaced by the rule given (asked for once, and only for a file that says `host`), and a
    /// test image's fixed rule is left as it is without asking.
    #[test]
    fn the_images_console_conf_is_resolved() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let shipped = fs::read(root.join("user/conf/console.conf")).unwrap();
        let rule = "CET-1CEST,M3.5.0,M10.5.0/3";
        let mut asked = 0;
        let text = resolve_console_conf(&shipped, || {
            asked += 1;
            Ok(rule.to_string())
        })
        .unwrap();
        assert_eq!(asked, 1);
        assert!(!text.contains("= host"), "{text}");
        let (settings, errors) = sumi_config::console::parse(&text);
        assert_eq!(errors, vec![]);
        assert_eq!(settings.timezone, sumi_tz::Rule::parse(rule).unwrap());
        // The test configuration: a fixed rule, the machine never asked.
        let fixed = fs::read(root.join("user/testconf/console.conf")).unwrap();
        let same = resolve_console_conf(&fixed, || panic!("asked the machine")).unwrap();
        assert_eq!(same.as_bytes(), fixed.as_slice());
        // A zone that cannot be had fails the build, naming itself.
        let err = resolve_console_conf(&shipped, || Err("conf/timezone.local: bad".into()));
        assert_eq!(err, Err("conf/timezone.local: bad".to_string()));
    }

    #[test]
    fn each_ramdisk_has_its_config_files() {
        // The console and graphical profiles share the independent rescue stage.
        let mut normal = CONFIG_FILES.to_vec();
        normal.push(("etc/rescue.conf", "user/conf/rescue.conf"));
        assert_eq!(config_files(Ramdisk::Normal, false), normal);
        for which in [
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Login,
            Ramdisk::Doom,
            Ramdisk::Kura,
            Ramdisk::Desktop,
            Ramdisk::Graphical,
            Ramdisk::Terminal,
            Ramdisk::DesktopControl,
        ] {
            for local in [false, true] {
                let files = config_files(which, local);
                let rescue = files
                    .iter()
                    .filter(|(p, _)| *p == "etc/rescue.conf")
                    .count();
                assert_eq!(
                    rescue,
                    usize::from(which == Ramdisk::Graphical),
                    "{which:?}"
                );
                if which == Ramdisk::Graphical {
                    assert!(files.contains(&RESCUE_CONFIG_FILE));
                }
            }
        }
        assert_eq!(
            config_files(Ramdisk::Services, false),
            vec![
                ("etc/services.conf", "user/testconf/services.conf"),
                ("etc/drivers.conf", "user/conf/drivers.conf"),
                ("etc/console.conf", "user/conf/console.conf"),
                ("etc/policy.conf", "user/conf/policy.conf"),
            ]
        );
        // The consoles boot shares `drivers.conf` (ruling H27).
        assert_eq!(
            config_files(Ramdisk::Consoles, false),
            vec![
                ("etc/services.conf", "user/testconf/consoles.conf"),
                ("etc/drivers.conf", "user/conf/drivers.conf"),
                ("etc/console.conf", "user/testconf/console.conf"),
                ("etc/policy.conf", "user/conf/policy.conf"),
            ]
        );
        // The login boot (plan 7d, ruling K8): its own services, the consoles' settings, and a
        // policy that remembers nothing (ruling K24).
        assert_eq!(
            config_files(Ramdisk::Login, false),
            vec![
                ("etc/services.conf", "user/testconf/login.conf"),
                ("etc/drivers.conf", "user/conf/drivers.conf"),
                ("etc/console.conf", "user/testconf/console.conf"),
                ("etc/policy.conf", "user/testconf/policy.conf"),
            ]
        );
        // The Doom boot's are the login boot's (ruling 75-L11).
        assert_eq!(config_files(Ramdisk::Doom, false), config_files(Ramdisk::Login, false));
        // The Kura boot's: its own services, the shipped drivers (phase 10 stage 2, Task C1).
        assert_eq!(
            config_files(Ramdisk::Kura, false),
            vec![
                ("etc/services.conf", "user/testconf/kura.conf"),
                ("etc/drivers.conf", "user/conf/drivers.conf"),
                ("etc/console.conf", "user/conf/console.conf"),
                ("etc/policy.conf", "user/conf/policy.conf"),
            ]
        );
        // Every source is there.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for which in [
            Ramdisk::Normal,
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Login,
            Ramdisk::Doom,
            Ramdisk::Kura,
        ] {
            for (_, src) in config_files(which, false) {
                assert!(root.join(src).is_file(), "{src}");
            }
        }
    }
}
