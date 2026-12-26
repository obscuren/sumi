//! Build and run orchestration for Sumi: `cargo xtask <build|run|test|ktest|screenshot|musl|tcc|doctor>`.

mod accounts;
mod arm_boot;
mod awk;
mod c;
mod completions;
mod desktop;
mod desktop_memory;
mod doctor;
mod docs;
mod doom;
mod functions;
mod gpu;
mod guest;
pub mod icons;
mod image;
mod install;
mod kibi;
mod kura;
mod kura_boot;
mod musl;
mod net;
mod net_tools;
mod pace;
mod pie;
mod qemu;
mod runner;
pub mod sdk;
mod shutdown;
mod std_toolchain;
mod tcc;
mod timezone;
mod user;

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use qemu::{Console, Files};

const USAGE: &str = "usage: cargo xtask docs <check|coverage [subsystem]|missing|stale|affected --base REV|generate|build>\n       cargo xtask [--gpu auto|virtio|bochs|vga] [--arch aarch64|x86_64] [run]\n       cargo xtask test --all-arch [--jobs <n>]\n       cargo xtask gpu-check [--gpu auto|virtio|bochs|vga] [--large]\n       cargo xtask hvf-check\n       cargo xtask services-boot [--arch aarch64|x86_64]\n       cargo xtask kura-boot CASE [--arch x86_64|aarch64]   (one disposable guest check)\n       cargo xtask kura-exchange\n       cargo xtask desktop-report LOG\n       cargo xtask boot-check --arch aarch64 [--cores 1..4] [--cpu max|cortex-a72|host]\n       cargo xtask <applications-check|editor-check|elements-check|kokoro-check|open-check|starter-check|std-check|bare-check|fude-check|kibi-check> [--arch x86_64|aarch64]\n       cargo xtask [--arch x86_64|aarch64] <build|test|shutdown-boot|desktop-power|desktop-pressure> [--cmdline <s>] [--headless] [--timeout <secs>]\n       cargo xtask run [--recovery [--install-media]] [--console] [--large] [--cmdline <s>] [--headless] [--timeout <secs>]\n       cargo xtask desktop [--headless] [--large] [--control] [--faults] [--terminal] [--login] [--timeout <secs>]\n       cargo xtask test [--jobs <n>]   (boots at once: default 3, or $SUMI_TEST_JOBS)\n       cargo xtask test --boots [--jobs <n>]   (only the normal, services, consoles, login, desktop, fude and Kura boots)\n       cargo xtask ktest <name> [--repeat <n>] [--cores <c>]\n       cargo xtask screenshot <out.png> [--after <secs>]\n       cargo xtask fude-check   (brush's crates checked for Sumi)\n       cargo xtask kibi-check   (kibi, the text editor, built for Sumi)\n       cargo xtask fude-eye   (a fude boot that saves screendumps to look at by eye)\n       cargo xtask musl   (the C library: target/musl, checked)\n       cargo xtask tcc   (TCC for Sumi and for the Mac: target/tcc, checked)\n       cargo xtask doctor   (the host prerequisites, and how to get each missing one)\n       cargo xtask fetch-doom [--from <url or path>]   (doomgeneric at its pinned commit, git-ignored)\n       cargo xtask doom-boot   (desktop and console Doom boots, when configured)\n       cargo xtask kura-image [--fresh] [--first-boot] [--run [--console] [--seed-accounts]]   (128 MiB development image, or --run for a 512 MiB staging image with console setup and Edit. --console omits Edit. --seed-accounts imports local development users instead of setup. --first-boot requires a new disk with setup. Only --fresh replaces an existing Kura image.)\n       cargo xtask kura-qualify <list|preflight|run|resume|report>   (explicit KuraFS evidence cases)\n       cargo xtask kura-check [PATH]   (check a Kura disk, default target/sumi/kura.img; exit 1 if not clean)";

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the workspace root")
        .to_path_buf()
}

/// Takes `target/sumi/xtask.lock` exclusively, waiting for any other xtask run to release it.
///
/// Every run rebuilds the kernel into one shared target directory and boots from the shared
/// `target/sumi/esp` or the boot directories under `target/sumi/boots`, so concurrent runs would
/// boot each other's images. Held until the returned file is dropped, i.e. across a whole
/// command (its parallel boots included).
fn lock_esp(root: &Path) -> Result<File, String> {
    lock_dir(root.join("target/sumi"))
}

fn lock_dir(dir: PathBuf) -> Result<File, String> {
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join("xtask.lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!("xtask: waiting for another xtask run ({})", path.display());
            file.lock()
                .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        }
        Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", path.display())),
    }
    Ok(file)
}

pub fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("xtask: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// Option-like kernel arguments are normally opaque. On a run, consuming
/// the host recovery switch here could silently enable an ordinary refresh
/// before the guest sees the command line. Reject it before disk selection.
fn boot_cmdline(command: &str, value: Option<String>) -> Result<String, &'static str> {
    let value = value.ok_or("--cmdline needs a value")?;
    if command == "run"
        && value
            .split_ascii_whitespace()
            .any(|arg| matches!(arg, "--recovery" | "--install-media"))
    {
        return Err("pass recovery options to run, outside the --cmdline value");
    }
    Ok(value)
}

/// The image selects the services. The kernel option only selects early display.
fn run_profile(console: bool, mut cmdline: String) -> (image::Ramdisk, String) {
    if console {
        return (image::Ramdisk::Normal, cmdline);
    }
    if !cmdline.split_ascii_whitespace().any(|s| s.starts_with("sumi.boot=")) {
        if !cmdline.is_empty() {
            cmdline.push(' ');
        }
        cmdline.push_str("sumi.boot=graphical");
    }
    (image::Ramdisk::Graphical, cmdline)
}

/// ARM selects the scanout in the kernel. x86 requests a mode from Limine.
fn run_display(guest: guest::Guest, large: bool, cmdline: &mut String) -> Option<image::Resolution> {
    if !large {
        return None;
    }
    if guest == guest::Guest::X86 {
        return Some(MEASURE_RESOLUTION);
    }
    if !cmdline.is_empty() {
        cmdline.push(' ');
    }
    cmdline.push_str("sumi.display=1920x1200");
    None
}

fn run() -> Result<ExitCode, String> {
    let (selected, gpu, rest) = guest::options(std::env::args().skip(1))?;
    gpu::select(gpu, selected, &rest)?;
    let mut args = rest.into_iter();
    let cmd = args.next().ok_or(USAGE)?;
    if cmd == "kura-qualify" {
        if selected.is_some() || gpu != gpu::Gpu::Auto {
            return Err("select the architecture in the case name and use the default GPU".into());
        }
        runner::qualification::run(&workspace_root(), args.as_slice())?;
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "docs" {
        if selected.is_some() {
            return Err("docs runs on the host without --arch".into());
        }
        print!("{}", docs::run(&workspace_root(), args.as_slice())?);
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "desktop-report" {
        let path = args.next().ok_or("desktop-report requires a guest log")?;
        if selected.is_some() || args.next().is_some() {
            return Err("desktop-report takes one guest log".into());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        print!("{}", sdk::measure::report(&String::from_utf8_lossy(&bytes)));
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "kura-exchange" {
        if selected.is_some() || args.next().is_some() {
            return Err("kura-exchange runs both guests and takes no options".into());
        }
        shutdown::exchange(&workspace_root())?;
        return Ok(ExitCode::SUCCESS);
    }
    let guest = match selected {
        Some(g) => g,
        None => guest::Guest::native()?,
    };
    if matches!(
        cmd.as_str(),
        "desktop" | "applications-check" | "editor-check" | "elements-check" | "kokoro-check" | "open-check" | "starter-check"
    ) {
        desktop_memory::select(guest)?;
    }
    if matches!(
        cmd.as_str(),
        "applications-check" | "editor-check" | "elements-check" | "kokoro-check" | "open-check" | "starter-check" | "bare-check" | "std-check" | "fude-check" | "kibi-check"
    ) {
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let root = workspace_root();
        let _lock = match guest {
            guest::Guest::Arm => lock_dir(root.join("target/sumi/aarch64"))?,
            guest::Guest::X86 => lock_esp(&root)?,
        };
        match cmd.as_str() {
            "applications-check" | "editor-check" => sdk::acceptance::check(&root, guest, cmd == "editor-check")?,
            "elements-check" => sdk::shop::check(&root, guest)?,
            "kokoro-check" => sdk::shop::kokoro::check(&root, guest)?,
            "open-check" => sdk::acceptance::open::check(&root, guest)?,
            "starter-check" => desktop::login::starter::check(&root, guest)?,
            "bare-check" => user::check_bare(&root, guest)?,
            "fude-check" => std_toolchain::fude_check(&root, guest)?,
            "kibi-check" => std_toolchain::kibi_check(&root, guest)?,
            _ => user::check_std(&root, guest)?,
        }
        println!("xtask: {cmd} passed for {}", guest.name());
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(cmd.as_str(), "c-check" | "musl" | "tcc") && guest == guest::Guest::Arm {
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let root = workspace_root();
        let _lock = lock_dir(root.join(musl::ARM_OUT).with_file_name("musl-lock"))?;
        if cmd == "c-check" {
            let built = user::check_c(&root, guest)?;
            println!(
                "xtask: ARM C programs and libraries checked ({} files)",
                built.sys.len()
            );
            return Ok(ExitCode::SUCCESS);
        }
        let sysroot = musl::build_for(guest, &root.join(musl::ARM_OUT))?;
        println!("xtask: musl: {}", musl::check_for(guest, &sysroot)?);
        if cmd == "tcc" {
            let built = tcc::build(&root, &sysroot)?;
            println!("xtask: tcc: {}", tcc::check_for(guest, &root, &built)?);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "gpu-check" {
        let large = match args.next().as_deref() {
            None => false,
            Some("--large") if args.next().is_none() => true,
            _ => return Err("gpu-check takes only --large, --arch and --gpu".into()),
        };
        return gpu::run_check(&workspace_root(), guest, large);
    }
    if cmd == "hvf-check" {
        if guest != guest::Guest::Arm || args.next().is_some() {
            return Err(USAGE.into());
        }
        hvf_check(&workspace_root())?;
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "services-boot" {
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let root = workspace_root();
        let _lock = match guest {
            guest::Guest::Arm => lock_dir(root.join("target/sumi/aarch64/services-boot"))?,
            guest::Guest::X86 => lock_esp(&root)?,
        };
        let image = image::test_image(&root, guest, image::Ramdisk::Services)?;
        let files = boot_files(&root, "services-only", &image)?;
        let place = Place {
            root: &root,
            files,
            console: Console::live(),
        };
        services_boot_check(&place, &image)?;
        println!("xtask: services boot passed");
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "kura-boot" {
        kura_boot::run(&workspace_root(), guest, args.as_slice())?;
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "fude-boot" && guest == guest::Guest::Arm {
        let name = args
            .next()
            .ok_or("expected a Fude boot name, e.g. fude-libs")?;
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let (_, lines) = FUDE_BOOTS
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or("unknown Fude boot")?;
        let root = workspace_root();
        let _lock = lock_dir(root.join("target/sumi/aarch64/fude-lock"))?;
        return arm_boot::launch(
            &root,
            false,
            true,
            String::new(),
            true,
            None,
            None,
            Some(lines),
            kura::RunMode::Ordinary,
        );
    }
    if cmd == "boot-check" && guest == guest::Guest::Arm {
        let root = workspace_root();
        let _lock = lock_dir(root.join("target/sumi/aarch64/boot-check"))?;
        return arm_boot::check(&root, args);
    }
    if guest == guest::Guest::Arm
        && !matches!(
            cmd.as_str(),
            "build"
                | "run"
                | "kura-image"
                | "kura-check"
                | "fude-eye"
                | "doom-boot"
                | "desktop"
                | "shutdown-boot"
                | "desktop-power"
                | "desktop-pressure"
                | "screenshot"
                | "test"
                | "ktest"
                | "doctor"
                | "fetch-doom"
        )
    {
        return Err(format!("{cmd}: unknown command for aarch64"));
    }
    if cmd == "screenshot" {
        return screenshot(args, guest);
    }
    if cmd == "ktest" {
        return ktest(args, guest);
    }
    if cmd == "doctor" {
        if let Some(arg) = args.next() {
            return Err(format!("unknown argument `{arg}`\n{USAGE}"));
        }
        return doctor::run(&workspace_root(), guest);
    }
    if cmd == "kura-image" || cmd == "kura-check" {
        let root = workspace_root();
        let clean = if cmd == "kura-image" {
            kura::image_command(&root, guest, args, USAGE)?
        } else {
            kura::check_command(&root, guest, args, USAGE)?
        };
        return Ok(if clean {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if cmd == "fetch-doom" {
        let from = doom::fetch_args(&mut args)?;
        doom::fetch(&workspace_root(), &from)?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut cmdline = String::new();
    let mut large = false;
    let mut control = false;
    let mut faults = false;
    let mut terminal = false;
    let mut graphical = false;
    let mut console = false;
    let mut recovery = false;
    let mut install_media = false;
    let mut headless = false;
    let mut timeout = None;
    let mut boots_only = false;
    let mut all_arch = false;
    let mut jobs_flag = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cmdline" => cmdline = boot_cmdline(&cmd, args.next())?,
            "--boots" if cmd == "test" => boots_only = true,
            "--all-arch" if cmd == "test" && !all_arch => all_arch = true,
            "--jobs" => jobs_flag = Some(args.next().ok_or("--jobs needs a value")?),
            "--headless" => headless = true,
            "--control" if cmd == "desktop" => control = true,
            "--console" if cmd == "run" => console = true,
            "--recovery" if cmd == "run" && !recovery => recovery = true,
            "--install-media" if cmd == "run" && !install_media => install_media = true,
            "--login" if cmd == "desktop" => graphical = true,
            "--terminal" if cmd == "desktop" => terminal = true,
            "--faults" if cmd == "desktop" => faults = true,
            "--large" if cmd == "desktop" || cmd == "run" => large = true,
            "--timeout" => {
                let v = args.next().ok_or("--timeout needs a value")?;
                timeout = Some(
                    v.parse::<u64>()
                        .map_err(|e| format!("bad --timeout: {e}"))?,
                );
            }
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }

    let mode = kura::RunMode::from_flags(recovery, install_media)?;
    let resolution = run_display(guest, cmd == "run" && large, &mut cmdline);
    if cmd == "run" && !console {
        desktop_memory::select(guest)?;
    }
    let jobs = if cmd == "test" {
        let env = match std::env::var(JOBS_VAR) {
            Ok(v) => Some(v),
            Err(std::env::VarError::NotPresent) => None,
            Err(e) => return Err(format!("{JOBS_VAR}: {e}")),
        };
        parse_jobs(jobs_flag.as_deref(), env.as_deref())?
    } else if jobs_flag.is_some() {
        return Err(format!("--jobs is for `cargo xtask test`\n{USAGE}"));
    } else {
        1
    };

    let root = workspace_root();
    if cmd == "test" {
        if all_arch && (selected.is_some() || boots_only) {
            return Err("--all-arch cannot be combined with --arch or --boots".into());
        }
        let targets = if all_arch {
            &[guest::Guest::X86, guest::Guest::Arm][..]
        } else {
            std::slice::from_ref(&guest)
        };
        let mut success = true;
        for &target in targets {
            println!("xtask: running {} tests", target.name());
            if all_arch && !gate(&format!("doctor --arch {}", target.name()), doctor::run(&root, target)) {
                success = false;
            }
            match test_guest(&root, target, jobs, boots_only) {
                Ok(code) if code == ExitCode::SUCCESS => {}
                Ok(_) => success = false,
                Err(error) => {
                    eprintln!("xtask: {}: {error}", target.name());
                    success = false;
                }
            }
            if all_arch {
                let pressure = || {
                    let _lock = guest_test_lock(&root, target)?;
                    shutdown::desktop_run(&root, true, target)
                };
                success &= gate(&format!("desktop-pressure --arch {}", target.name()), pressure());
            }
        }
        if all_arch {
            let hvf = cfg!(target_os = "macos") && guest::Guest::native()? == guest::Guest::Arm;
            success &= arm_boot::matrix(&root, hvf)?;
            if let Err(e) = shutdown::exchange(&root) {
                eprintln!("xtask: kura-exchange failed: {e}");
                success = false;
            }
            if hvf && let Err(e) = hvf_check(&root) {
                eprintln!("xtask: hvf-check failed: {e}");
                success = false;
            }
        }
        return Ok(if success {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if guest == guest::Guest::Arm {
        if cmd == "doom-boot" {
            return doom_boot_alone(&root, guest);
        }
        let scope = if cmd == "desktop" && graphical && headless {
            "target/sumi/aarch64/login-lock"
        } else if matches!(cmd.as_str(), "run" | "build") || (cmd == "desktop" && graphical) {
            "target/sumi/aarch64/system-lock"
        } else if cmd == "desktop" {
            "target/sumi/aarch64/desktop-lock"
        } else {
            "target/sumi/aarch64"
        };
        let _lock = lock_dir(root.join(scope))?;
        if matches!(cmd.as_str(), "desktop-power" | "desktop-pressure") {
            return shutdown::desktop_run(&root, cmd == "desktop-pressure", guest);
        }
        if cmd == "fude-eye" {
            return fude_eye(&root, guest);
        }
        if cmd == "shutdown-boot" {
            return shutdown::run(&root, guest);
        }
        let login = cmd == "desktop";
        if login && !graphical {
            return desktop::launch(
                guest, &root, headless, large, control, faults, terminal, timeout,
            );
        }
        if login && (control || faults || terminal) {
            return Err("use --login without --terminal, --control or --faults".into());
        }
        return arm_boot::launch(
            &root,
            cmd == "build",
            console,
            cmdline,
            headless,
            timeout,
            login.then_some(large),
            None,
            mode,
        );
    }
    let _lock = lock_esp(&root)?;
    match cmd.as_str() {
        "build" => {
            image::build(&root, &cmdline, None, image::Ramdisk::Normal, None)?;
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            let (which, cmdline) = run_profile(console, cmdline);
            let image = image::build(&root, &cmdline, resolution, which, Some(mode))?;
            let path = kura::run_disk_path(&root);
            let (_disk_lock, disk) = mode.attach(guest, &path, image.sys())?;
            let media = if mode == kura::RunMode::InstallMedia {
                let dir = kura_boot::media_dir(&root, guest)?;
                Some(image.install_media(&dir, which)?)
            } else {
                None
            };
            let cmd = qemu::run_command(&root, disk, media.as_ref())?;
            let success = qemu::run_machine(cmd, headless, timeout)?;
            Ok(if success {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        "desktop" if graphical => {
            if terminal || faults || control {
                return Err("use --login without --terminal, --control or --faults".into());
            }
            desktop::login::launch(&root, headless, large, timeout, &cmdline)
        }
        "desktop" => desktop::launch(
            guest, &root, headless, large, control, faults, terminal, timeout,
        ),
        "fude-eye" => fude_eye(&root, guest),
        "doom-boot" => doom_boot_alone(&root, guest),
        "musl" => {
            let sysroot = musl::build(&root.join(musl::OUT))?;
            println!("xtask: musl: {}", musl::check(&sysroot)?);
            println!("xtask: musl sysroot in {}", root.join(musl::OUT).display());
            Ok(ExitCode::SUCCESS)
        }
        "tcc" => {
            let sysroot = musl::build(&root.join(musl::OUT))?;
            println!("xtask: musl: {}", musl::check(&sysroot)?);
            let built = tcc::build(&root, &sysroot)?;
            println!("xtask: tcc: {}", tcc::check(&root, &built)?);
            Ok(ExitCode::SUCCESS)
        }
        "desktop-power" | "desktop-pressure" => {
            shutdown::desktop_run(&root, cmd == "desktop-pressure", guest)
        }
        "shutdown-boot" => shutdown::run(&root, guest),
        _ => Err(format!("unknown command `{cmd}`\n{USAGE}")),
    }
}

/// `cargo xtask screenshot <out.png> [--after <secs>]`: boots headless and saves a screendump.
fn screenshot(
    mut args: impl Iterator<Item = String>,
    guest: guest::Guest,
) -> Result<ExitCode, String> {
    let out = PathBuf::from(args.next().ok_or(USAGE)?);
    let mut after = 20;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--after" => {
                after = args
                    .next()
                    .ok_or("--after needs a value")?
                    .parse::<u64>()
                    .map_err(|e| format!("bad --after: {e}"))?;
            }
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }
    let root = workspace_root();
    if guest == guest::Guest::Arm {
        let _lock = lock_dir(root.join("target/sumi/aarch64"))?;
        let image = image::test_image(&root, guest, image::Ramdisk::Normal)?;
        let files = boot_files(&root, "screenshot", &image)?;
        image::assemble(&root, &image, "", None, &files)?;
        qemu::screenshot(&root, &files, &out, after)?;
        println!("xtask: wrote {}", out.display());
        return Ok(ExitCode::SUCCESS);
    }
    let _lock = lock_esp(&root)?;
    let image = image::build(&root, "", None, image::Ramdisk::Normal, None)?;
    let disk = root.join(qemu::DISK_IMAGE);
    kura::make_image(
        &disk,
        kura::KURA_DISK_BYTES,
        true,
        kura::now_ns(),
        image.seed(),
    )?;
    // The shipped image's `/sys`, as every disk it boots with holds it (R92).
    if let Some(sys) = image.sys() {
        kura::sync_sys(&disk, sys, kura::now_ns())?;
    }
    qemu::screenshot(&root, &Files::shared(), &out, after)?;
    println!("xtask: wrote {}", out.display());
    Ok(ExitCode::SUCCESS)
}

/// Seconds each test boot may take (QEMU under TCG is slow).
const TEST_TIMEOUT: u64 = 120;

/// The environment variable that sets how many test boots run at once (`--jobs` wins).
const JOBS_VAR: &str = "SUMI_TEST_JOBS";

/// How many test boots run at once unless `--jobs` or [`JOBS_VAR`] says otherwise.
const DEFAULT_JOBS: usize = 3;

/// How many test boots run at once: the `--jobs` value if given, else [`JOBS_VAR`]'s (unset or
/// empty: [`DEFAULT_JOBS`]); at least 1.
fn parse_jobs(flag: Option<&str>, env: Option<&str>) -> Result<usize, String> {
    let (value, from) = match (flag, env) {
        (Some(v), _) => (v, "--jobs"),
        (None, Some(v)) if !v.trim().is_empty() => (v, JOBS_VAR),
        _ => return Ok(DEFAULT_JOBS),
    };
    match value.trim().parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!(
            "bad {from} value `{value}`: a number of boots, at least 1"
        )),
    }
}

/// Where each test boot keeps its own files ([`Files::in_dir`]), in a directory named after
/// the boot, relative to the workspace root.
const BOOTS_DIR: &str = "target/sumi/boots";
fn boot_parent(guest: guest::Guest) -> &'static str {
    match guest {
        guest::Guest::Arm => "target/arm-boots",
        guest::Guest::X86 => BOOTS_DIR,
    }
}

/// A boot name for the boot of the test `test`: `prefix` and the test's path without the
/// crate (`::` as `.`; anything but letters, digits, `_`, `-` and `.` as `_`), so that it can
/// name a directory QEMU takes ([`Files`]).
fn boot_name(prefix: &str, test: &str) -> String {
    let path = test.strip_prefix("sumi_kernel::").unwrap_or(test);
    let path: String = path
        .replace("::", ".")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{prefix}.{path}")
}

/// The files of the boot `name` in its own directory under [`BOOTS_DIR`] (made if missing), with a
/// fresh virtio disk: a new Kura disk ([`kura::make_image`]: a GPT whose Kura partition holds a
/// pool with the system volumes, seeded with `image`'s accounts and `console.conf`, decision C6,
/// written directly: no boot module holds accounts, KuraFS 6M-2), [`kura::KURA_DISK_BYTES`] long,
/// its volume `sys` holding `image`'s `/sys` when the image has one ([`kura::sync_sys`]; phase 10
/// stage 4, R92).
fn boot_files(root: &Path, name: &str, image: &image::Image) -> Result<Files, String> {
    let files = boot_paths(root, name, image.guest)?;
    let disk = root.join(&files.disk);
    kura::make_image(
        &disk,
        kura::KURA_DISK_BYTES,
        true,
        kura::now_ns(),
        image.seed(),
    )?;
    if let Some(sys) = image.sys() {
        kura::sync_sys(&disk, sys, kura::now_ns())?;
    }
    Ok(files)
}

/// Choose guest paths without initializing a disk. The installation
/// check needs a genuinely blank image, with no incidental seed writes.
fn boot_paths(root: &Path, name: &str, guest: guest::Guest) -> Result<Files, String> {
    let dir = Path::new(boot_parent(guest)).join(name);
    fs::create_dir_all(root.join(&dir))
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut files = Files::in_dir(&dir);
    files.guest = guest;
    if guest == guest::Guest::Arm {
        files.cpu = arm_boot::launch_cpu(true)?;
    }
    Ok(files)
}

/// A line a test boot's report prints.
enum Message {
    /// To stdout.
    Out(String),
    /// To stderr.
    Err(String),
}

/// What a test boot reports once it is done, printed in order with the others ([`run_boots`]).
struct Outcome {
    name: String,
    took: Duration,
    /// The boot's serial output, if kept rather than echoed as it came.
    transcript: String,
    messages: Vec<Message>,
    ok: bool,
    /// `checker`'s line saying where it was placed ([`PLACED`]), if the boot logged one.
    placed: Option<String>,
}

impl Outcome {
    /// A line for stdout.
    fn pass(&mut self, line: String) {
        self.messages.push(Message::Out(line));
    }

    /// A line for stderr that does not decide the outcome by itself.
    fn note(&mut self, line: String) {
        self.messages.push(Message::Err(line));
    }

    /// A line for stderr, and the boot failed.
    fn fail(&mut self, line: String) {
        self.note(line);
        self.ok = false;
    }

    /// Records the result of the boot's check ([`boot`]): an error (the files, QEMU not
    /// starting, a step timed out) fails the boot as `xtask: <name> boot failed: <error>`, the
    /// words every other failed boot reports.
    fn record(&mut self, result: Result<(), String>) {
        if let Err(e) = result {
            self.fail(format!("xtask: {} boot failed: {e}", self.name));
        }
    }

    /// Prints the transcript, the messages and the time the boot took.
    fn print(&self) {
        print!("{}", self.transcript);
        for m in &self.messages {
            match m {
                Message::Out(line) => println!("{line}"),
                Message::Err(line) => eprintln!("{line}"),
            }
        }
        println!("xtask: {} took {:.1}s", self.name, self.took.as_secs_f64());
    }
}

/// A test boot for [`run_boots`].
type BootTask<'a> = runner::Task<'a, Outcome>;

/// Where a test boot runs: the workspace root, its own files ([`boot_files`]) and where its
/// serial output goes.
struct Place<'a> {
    root: &'a Path,
    files: Files,
    console: Console,
}

/// The check of a test boot ([`boot`]).
trait Check<'a>:
    FnOnce(&runner::Spawner<'_, 'a, Outcome>, &Place, &mut Outcome) -> Result<(), String> + Send + 'a
{
}

impl<'a, F> Check<'a> for F where
    F: FnOnce(&runner::Spawner<'_, 'a, Outcome>, &Place, &mut Outcome) -> Result<(), String>
        + Send
        + 'a
{
}

/// A test boot named `name` of `image` (its disk is seeded with that image's accounts:
/// [`boot_files`]): `check` boots it in its [`Place`] and records its result in the outcome.
/// An error from `check` (the files, QEMU not starting) fails the boot with that error. The
/// serial output is echoed as it comes if `live`, else kept for the report.
fn boot<'a>(
    root: &'a Path,
    live: bool,
    name: String,
    image: &'a image::Image,
    check: impl Check<'a>,
) -> BootTask<'a> {
    Box::new(move |spawner| {
        let started = Instant::now();
        let console = if live {
            Console::live()
        } else {
            Console::kept()
        };
        let mut outcome = Outcome {
            name,
            took: Duration::ZERO,
            transcript: String::new(),
            messages: Vec::new(),
            ok: true,
            placed: None,
        };
        let result = boot_files(root, &outcome.name, image).and_then(|files| {
            let place = Place {
                root,
                files,
                console: console.clone(),
            };
            check(spawner, &place, &mut outcome)
        });
        outcome.record(result);
        outcome.placed = console.find(PLACED_TAG, PLACED);
        outcome.transcript = console.take();
        outcome.took = started.elapsed();
        outcome
    })
}

/// Runs `tasks` (and the boots they add) at most `jobs` at a time and prints each one's report
/// in order as soon as it and those before it are done; whether all passed.
fn run_boots(jobs: usize, tasks: Vec<BootTask<'_>>) -> bool {
    let mut ok = true;
    // The places `checker` logged, by boot, for `addresses_differ_across_boots`: `None` for a
    // boot that failed (it says why itself).
    let mut placed: Vec<(String, bool, Option<String>)> = Vec::new();
    runner::run(jobs, tasks, |result| match result {
        Ok(outcome) => {
            outcome.print();
            ok &= outcome.ok;
            if PLACED_BOOTS.contains(&outcome.name.as_str()) {
                placed.push((outcome.name.clone(), outcome.ok, outcome.placed.clone()));
            }
        }
        Err(e) => {
            eprintln!("xtask: a test boot {e}");
            ok = false;
        }
    });
    match placed_check(&placed) {
        Some(Ok(())) => println!("xtask: addresses_differ_across_boots passed"),
        Some(Err(e)) => {
            eprintln!("xtask: addresses_differ_across_boots failed: {e}");
            ok = false;
        }
        None => {}
    }
    ok
}

/// `addresses_differ_across_boots` over the outcomes of [`PLACED_BOOTS`], each `(boot, passed,
/// checker's line)`: `None`, not checked, unless every one of them ran and passed (a run of
/// some boots only, or one a failed boot fails already); then an error if a boot logged no
/// place (`<boot> logged no place`: the check must not pass for want of lines, Task 3 fix round
/// 1, review I-2), else [`addresses_differ`]'s answer.
fn placed_check(placed: &[(String, bool, Option<String>)]) -> Option<Result<(), String>> {
    let all_ran = PLACED_BOOTS
        .iter()
        .all(|boot| placed.iter().any(|(name, _, _)| name == boot));
    if !all_ran || !placed.iter().all(|(_, passed, _)| *passed) {
        return None;
    }
    let mut lines = Vec::new();
    for (boot, _, line) in placed {
        let Some(line) = line else {
            return Some(Err(format!("{boot} logged no place")));
        };
        lines.push((boot.as_str(), line.as_str()));
    }
    Some(addresses_differ(&lines))
}

/// The boots of the login image whose `checker` logs where it was placed (phase 7.5b Task 3,
/// invariant M9): `addresses_differ_across_boots` compares them once they have all passed.
const PLACED_BOOTS: [&str; 4] = ["login", "fude", "fude-pipes", "fude-start"];

/// The tag and the text of `checker`'s line saying where it was placed:
/// `loaded at 0x<image> stack 0x<page> heap 0x<page>`.
const PLACED_TAG: &str = "checker";
const PLACED: &str = "loaded at 0x";

/// `addresses_differ_across_boots`: `lines` are `(boot, checker's line)`; an error if a line
/// does not say three addresses, or if two boots logged the same image, stack or heap address
/// (each is random in its zone, so equal ones mean a zone's start is not: invariant M9). A
/// program placed at the same address in two boots by chance (one in 2^28 for each pair) fails
/// it too.
fn addresses_differ(lines: &[(&str, &str)]) -> Result<(), String> {
    const KINDS: [&str; 3] = ["image", "stack", "heap"];
    let mut seen: Vec<(&str, [u64; 3])> = Vec::new();
    for &(boot, line) in lines {
        let words: Vec<&str> = line
            .get(
                line.find("loaded at ")
                    .ok_or_else(|| format!("{boot}: no place in {line:?}"))?..,
            )
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let hex = |w: Option<&&str>| {
            w.and_then(|w| w.strip_prefix("0x"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
        };
        let addresses = match words.as_slice() {
            ["loaded", "at", image, "stack", stack, "heap", heap, ..] => {
                [hex(Some(image)), hex(Some(stack)), hex(Some(heap))]
            }
            _ => [None; 3],
        };
        let [Some(image), Some(stack), Some(heap)] = addresses else {
            return Err(format!("{boot}: no three addresses in {line:?}"));
        };
        let here = [image, stack, heap];
        for (other, there) in &seen {
            for (i, kind) in KINDS.iter().enumerate() {
                if here[i] == there[i] {
                    return Err(format!(
                        "the {other} and {boot} boots placed checker's {kind} at the same address, {:#x}",
                        here[i]
                    ));
                }
            }
        }
        seen.push((boot, here));
    }
    Ok(())
}

/// Boots `image` with `cmdline` on `cores` cores in `place` (in the display mode
/// [`resolution`] gives for `cmdline`), for up to `timeout` seconds, passing each serial line
/// to `on_line`; returns whether it exited successfully and its output, and notes in `outcome`
/// how it failed.
fn boot_ktest(
    place: &Place,
    image: &image::Image,
    cmdline: &str,
    cores: u32,
    timeout: u64,
    outcome: &mut Outcome,
    on_line: &mut dyn FnMut(&str),
) -> Result<qemu::Status, String> {
    image::assemble(
        place.root,
        image,
        cmdline,
        resolution(cmdline),
        &place.files,
    )?;
    let status = qemu::run_test(
        place.root,
        &place.files,
        timeout,
        cores,
        &place.console,
        on_line,
    )?;
    if !status.success {
        match status.code {
            Some(c) => outcome.note(format!(
                "xtask: boot (cmdline `{cmdline}`, -smp {cores}) exited with code {c}"
            )),
            None => outcome.note(format!(
                "xtask: boot (cmdline `{cmdline}`, -smp {cores}) timed out after {timeout}s"
            )),
        }
    }
    Ok(status)
}

/// Keep the same service checks while selecting the actual device names and ABI.
fn guest_steps<'a>(guest: guest::Guest, steps: &[qemu::Step<'a>]) -> Vec<qemu::Step<'a>> {
    use qemu::Step;
    let mut result = Vec::with_capacity(steps.len() + 1);
    for mut step in steps.iter().copied() {
        if guest == guest::Guest::Arm {
            if step == I8042_BOUND {
                result.push(Step::Seen {
                    tag: "devd",
                    text: "keyboard → /dev/kbd0",
                });
                result.push(Step::Seen {
                    tag: "devd",
                    text: "mouse → /dev/mouse0",
                });
                continue;
            }
            if let Step::Expect { text, .. }
            | Step::SeenAfter { text, .. }
            | Step::Await { text, .. }
            | Step::Seen { text, .. }
            | Step::Type(text) = &mut step
            {
                *text = match *text {
                    "restarting through acpi reset register" => {
                        "restarting through PSCI SYSTEM_RESET"
                    }
                    // AArch64 sets TPIDR_EL0 directly. Its first traced
                    // startup operation is set_tid_address, not arch_prctl.
                    "trace.out: sumi-posix: call 158" => "trace.out: sumi-posix: call 218",
                    MEASURE_FB_LINE => ARM_MEASURE_FB_LINE,
                    "seeded from RD" => "seeded from ",
                    OTHER_LINKER_REFUSED => {
                        // checker bounds the logged diagnostic. Verify the
                        // complete prefix it can return for the longer ISA name.
                        "its run-time linker is /sys/lib/ld-other.so.1; Sumi has only /sys/lib/ld-musl-aarch6"
                    }
                    "after 5 devctl restart i8042\n" => "after 5 devctl restart keyboard\n",
                    "dc.out: restarted i8042" => "dc.out: restarted keyboard",
                    "devctl  restarted i8042" => "devctl  restarted keyboard",
                    "devctl restart i8042 > /tmp/dc.out\n" => {
                        "devctl restart keyboard > /tmp/dc.out\n"
                    }
                    "devctl restart i8042\n" => "devctl restart keyboard\n",
                    "devices.restart i8042 for guest: refused (policy)" => {
                        "devices.restart keyboard for guest: refused (policy)"
                    }
                    "devices.restart i8042 for shelltest: granted (password)" => {
                        "devices.restart keyboard for shelltest: granted (password)"
                    }
                    "devices.restart i8042 for test: granted (password)" => {
                        "devices.restart keyboard for test: granted (password)"
                    }
                    "i8042 crashed (" => "keyboard crashed (",
                    "i8042 → /dev/kbd0" => "keyboard → /dev/kbd0",
                    other => other,
                };
            }
        }
        result.push(step);
    }
    result
}

/// The line the device manager logs once the PS/2 driver runs and its nodes are bound.
const I8042_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "devd",
    text: "i8042 → /dev/kbd0 /dev/mouse0",
};

/// The line the device manager logs once the clock driver runs and `/dev/rtc0` is bound.
const RTC_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "devd",
    text: "rtc → /dev/rtc0",
};

/// The line `clockd` logs once it has set the kernel's clock (phase 12 part A). The century is
/// part of it: every line that says why there is no date holds `the date is ` as well.
const DATE_SET: qemu::Step = qemu::Step::Seen {
    tag: "clockd",
    text: "the date is 20",
};

/// The lines the device manager and the disk driver log once the virtio disk is up and bound.
/// Since KuraFS 6K-1 the driver's line no longer names the disk (`blk0: …`): its log tag, the
/// driver's node name, does; the text still matches the lines of runs before.
const BLK_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "devd",
    text: "virtio-blk → /dev/blk0",
};
const BLK_UP: qemu::Step = qemu::Step::Seen {
    tag: "virtio-blk",
    text: "262144 sectors of 512 bytes",
};

/// The rescue stage's `kurafsd` keeps the export disk as `ns_optional` (KuraFS 6K-1): with no
/// export disk attached, its start goes on after the keep wait, logging
/// [`EXPORT_DISK_NOT_BOUND`]. The rescue boots without one ([`NORMAL_NOPOOL_BOOT`],
/// [`NORMAL_NOACCOUNTS_BOOT`]) accept the line and get these seconds more.
const EXPORT_KEEP_WAIT_S: u64 = 5;

/// `init`'s line when the rescue `kurafsd` started without the export disk.
const EXPORT_DISK_NOT_BOUND: (&str, &str) = (
    "init",
    "kurafsd: /dev/blk1 not bound after 5 s, started without it",
);

/// The rescue `kurafsd`'s start finding no export disk (KuraFS 6K-1b: `export::probe_line` in
/// user-std/kurafsd): every rescue boot without one waits for it, and gets
/// [`EXPORT_KEEP_WAIT_S`] more for that ([`rescue_timeout`]).
const KURAFSD_NO_EXPORT: qemu::Step = qemu::Step::Seen {
    tag: "kurafsd",
    text: "rescue: no export disk",
};

/// The rescue `kurafsd`'s start finding the export disk xtask attaches
/// ([`qemu::EXPORT_DISK_BYTES`] in sectors; 6K-1b).
const KURAFSD_EXPORT_DISK: &str = "rescue: export disk /dev/blk1, 131072 sectors";

/// The rescue `kurafsd`'s lines for an export disk it could not use (6K-1b): opened but
/// refused, or not opened for another reason than its absence.
const KURAFSD_EXPORT_UNUSABLE: (&str, &str) = ("kurafsd", "rescue: export disk /dev/blk1 not");

/// Seconds a boot running `steps` may take: [`NORMAL_BOOT_TIMEOUT`], and
/// [`EXPORT_KEEP_WAIT_S`] more when it waits for a rescue without an export disk
/// ([`KURAFSD_NO_EXPORT`]), whose start waits that long for `/dev/blk1` first.
fn rescue_timeout(steps: &[qemu::Step]) -> Duration {
    let wait = if steps.contains(&KURAFSD_NO_EXPORT) {
        EXPORT_KEEP_WAIT_S
    } else {
        0
    };
    Duration::from_secs(NORMAL_BOOT_TIMEOUT + wait)
}

/// The lines the device manager and the network card's driver log once the card is up and
/// bound (phase 11): QEMU's default address for the one card, its link up.
const NET_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "devd",
    text: "virtio-net → /dev/net0",
};
const NET_UP: qemu::Step = qemu::Step::Seen {
    tag: "virtio-net",
    text: "net0: mac 52:54:00:12:34:56, link up",
};

/// `netraw`'s lines (phase 11 networking plan, milestone 1, Task 5): QEMU's router answers
/// its ARP request on the first connection, after the driver reset the card for a new one,
/// and after `devd` restarted the driver.
const NETRAW_ARP: qemu::Step = qemu::Step::Seen {
    tag: "netraw",
    text: "arp 10.0.2.2 is at",
};
const NETRAW_REOPEN: qemu::Step = qemu::Step::Seen {
    tag: "netraw",
    text: "arp after reopen: 10.0.2.2 is at",
};
const NETRAW_RESTART: qemu::Step = qemu::Step::Seen {
    tag: "netraw",
    text: "arp after restart: 10.0.2.2 is at",
};

/// `netd`'s lease from QEMU's DHCP server (phase 11 milestone 2): the start of its line
/// `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (<n> s)`.
const NETD_LEASE: qemu::Step = qemu::Step::Seen {
    tag: "netd",
    text: "netd: net0 lease 10.0.2.15/24",
};

/// `netcheck`'s lines (phase 11 milestone 2, Task 10; user/testprogs/src/bin/netcheck.rs), in
/// the order it logs them. The listen step's host half is [`net::host_echo`], which
/// [`login_boot_check`] runs beside the boot and checks after it.
const NETCHECK: qemu::Step = qemu::Step::InOrder(&[
    ("netcheck", "netcheck: ping 10.0.2.2 ok"),
    ("netcheck", "netcheck: loopback tcp ok"),
    ("netcheck", "netcheck: echo through 10.0.2.100:7 ok"),
    ("netcheck", "netcheck: bind 0.0.0.0:7071 refused"),
    ("netcheck", "netcheck: listen 0.0.0.0:7070 with grant ok"),
    ("netcheck", "netcheck: echoed 30 bytes for the host"),
    // Phase 11 milestone 3, Task 9 (ruling R1): logged at boot, then the transfer goes on
    // until the login boot restarts the driver ([`NETCHECK_RESTART`]), which logs `done`.
    ("netcheck", "netcheck: transfer started"),
]);

/// The driver restart under `netcheck`'s transfer (phase 11 milestone 3, Task 9; ruling R1,
/// plan decision 2): in the login boot, after `test logged in on 2 (session 1)` and once
/// `stdnet` is done ([`STDNET_OVER`]), with console 2 in front and `test`'s shell at its
/// prompt, `test` asks `devctl restart virtio-net`; `privd`'s policy
/// (`user/testconf/policy.conf`: `devices.restart group=admin password=yes`) puts `dispd`'s
/// admin box on 2, the steps type the password there (never logged: the boot's `Forbid` on it
/// stands), `privd` grants one restart, and `devctl` restarts the driver. Then `netcheck`,
/// which kept a transfer going through the host echo since `netcheck: transfer started`
/// ([`NETCHECK`]), sees `net0`'s `driver_restarts` grow and every byte back. The guards are
/// `LOGIN_ADMIN_BOOT`'s: the box only on the requester's screen in front (`prompt on 2`), and
/// the password typed only after it. Console 2 is in front already (the login typed there), and
/// `dispd` logs no `front 2` line for a switch to the screen in front, so no switch is sent.
/// The restart waits for `netcheck: transfer started` (an `Await`: the `InOrder` line in
/// [`NETCHECK`] holds nothing up), so it always lands under the transfer; `netcheck`'s two
/// lines after it are `InOrder`, as they may come before or after `checker`'s line.
const NETCHECK_RESTART: [qemu::Step; 7] = [
    qemu::Step::Await {
        tag: "netcheck",
        text: "netcheck: transfer started",
    },
    qemu::Step::Type("devctl restart virtio-net\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::Expect {
        tag: "privd",
        text: "devices.restart virtio-net for test: granted (password)",
    },
    // `checker` reads the session's out file on its own time: an `Await`.
    qemu::Step::Await {
        tag: "checker",
        text: "devctl  restarted virtio-net",
    },
    qemu::Step::InOrder(&[
        ("netcheck", "netcheck: driver restart mid-transfer ok"),
        ("netcheck", "netcheck: done"),
    ]),
];

/// `dnsd` serving `/svc/dns` (phase 11 milestone 3, Task 4) and `dnsfake`, its guest check's
/// fake server, bound on 127.0.0.1:53 (Task 9): in the login boot.
const DNSD_SERVING: qemu::Step = qemu::Step::Seen {
    tag: "dnsd",
    text: "dnsd: serving /svc/dns",
};
const DNSFAKE_READY: qemu::Step = qemu::Step::Seen {
    tag: "dnsfake",
    text: "dnsfake: ready",
};

/// `dnscheck`'s lines (phase 11 milestone 3, Task 9; user/testprogs/src/bin/dnscheck.rs), in
/// the order it logs them: `localhost`, `/etc/hosts`, then through `dnsfake` an address, a name
/// error, and the right reply after a wrong-id one was dropped (NET9).
const DNSCHECK: qemu::Step = qemu::Step::InOrder(&[
    ("dnscheck", "dnscheck: localhost 127.0.0.1 ok"),
    ("dnscheck", "dnscheck: echo.test 10.0.2.100 ok"),
    ("dnscheck", "dnscheck: fake.test 10.0.2.77 ok"),
    ("dnscheck", "dnscheck: nx.test not found ok"),
    ("dnscheck", "dnscheck: spoofed.test 10.0.2.78 ok"),
    ("dnscheck", "dnscheck: done"),
]);

/// Lines that fail the login boot (not the other boots of its image, where `dnscheck` and
/// `dnsfake` run unchecked, by design): a failed `dnscheck` step, `dnscheck` finding no DNS
/// server (it then ends well, and the boot would wait out its timeout), `dnsfake` failing,
/// either ending any way but as planned, or `dnsd` crashing.
const DNSCHECK_FAIL_ON: &[(&str, &str)] = &[
    ("dnscheck", "dnscheck: FAIL "),
    ("dnscheck", "dnscheck: no DNS server"),
    ("dnsfake", "dnsfake: FAIL "),
    ("init", "dnscheck crashed"),
    ("init", "dnsfake crashed"),
    ("init", "dnsd crashed"),
];

/// `stdnet`'s lines (phase 11 milestone 5, Task 4; user-std/stdnet/src/main.rs), in the order it
/// logs them: a case of `std::net` each.
const STDNET: qemu::Step = qemu::Step::InOrder(&[
    ("stdnet", "stdnet: tcp_loopback ok"),
    ("stdnet", "stdnet: try_clone_both_ways ok"),
    ("stdnet", "stdnet: write_vectored ok"),
    ("stdnet", "stdnet: shutdown_ends_a_read ok"),
    ("stdnet", "stdnet: read_timeout ok"),
    ("stdnet", "stdnet: peek ok"),
    ("stdnet", "stdnet: nonblocking_accept ok"),
    ("stdnet", "stdnet: options ok"),
    ("stdnet", "stdnet: refused ok"),
    ("stdnet", "stdnet: bind_refused ok"),
    ("stdnet", "stdnet: granted_bind ok"),
    ("stdnet", "stdnet: udp ok"),
    ("stdnet", "stdnet: udp_two_threads ok"),
    ("stdnet", "stdnet: lookup ok"),
    ("stdnet", "stdnet: ipv6_unsupported ok"),
    ("stdnet", "stdnet: page ok"),
    ("stdnet", "stdnet: done"),
]);

/// Both runs of `stdnet` over, before anything is typed that takes the network from under the
/// first ([`NETCHECK_RESTART`], and `net down` in [`net_tools::login_steps`]). They run side by
/// side, so the second's one line is not among [`STDNET`]'s.
const STDNET_OVER: [qemu::Step; 2] = [
    qemu::Step::Await {
        tag: "stdnet",
        text: "stdnet: done",
    },
    qemu::Step::Await {
        tag: "stdnet-nonet",
        text: "stdnet: no_network ok",
    },
];

/// Lines that fail the login boot (not the other boots of its image, where `stdnet` runs
/// unchecked): a case of either run failing, or either ending any way but as planned.
const STDNET_FAIL_ON: &[(&str, &str)] = &[
    ("stdnet", "stdnet: FAIL "),
    ("stdnet-nonet", "stdnet: FAIL "),
    ("init", "stdnet crashed"),
    ("init", "stdnet-nonet crashed"),
];

/// What the host sends through `hostfwd` in `netcheck`'s listen step, and gets back: 30
/// bytes, the count [`NETCHECK`]'s line names (`netcheck_steps_match_the_program`).
const NETCHECK_HOST_PAYLOAD: &[u8] = b"netcheck: hello from the host\n";

/// Lines that fail the login boot (not the other boots of its image, which run `netcheck`
/// without the forwards, so it fails there by design): a failed `netcheck` step, `netcheck`
/// finding no card (it then ends well, and the boot would wait out its timeout), or `netcheck`
/// ending any way but exit 0.
const NETCHECK_FAIL_ON: &[(&str, &str)] = &[
    ("netcheck", "netcheck: FAIL "),
    ("netcheck", "netcheck: no network card"),
    ("init", "netcheck crashed"),
    // "cannot start netcheck" is covered by LOGIN_BOOT_FAIL_ON's ("", "cannot start ").
];

/// Lines that fail the login boot and `fude-net` (phase 11 milestone 4, Task 12; `tlsfake`,
/// phase 12 part B; `llmfake`, assistant design §4.1): the other sides of the network tools
/// failing or ending any way but as planned. Not the other boots of the image, which do not use
/// them.
const NET_PEERS_FAIL_ON: &[(&str, &str)] = &[
    ("httpfake", "httpfake: FAIL "),
    ("ncpeer", "ncpeer: FAIL "),
    ("tlsfake", "tlsfake: FAIL "),
    ("llmfake", "llmfake: FAIL "),
    ("init", "httpfake crashed"),
    ("init", "ncpeer crashed"),
    ("init", "tlsfake crashed"),
    ("init", "llmfake crashed"),
];

/// The normal boot check's script (non-test kernel and ramdisk): the framebuffer in the mode
/// the firmware picks ([`FIRMWARE_FB`]: only the copy-cost and consoles boots ask for another),
/// the random source seeded from the CPU's instructions, the ramdisk, the namespace service
/// (`nsd`) that `init` starts, and (in any order) the device manager's PS/2, clock and virtio
/// disk drivers, `dispd` claiming the screen and opening the keyboard, the shipped services
/// and console 1's handover to login. The shipped image carries no demo programs.
/// [`SERVICES_BOOT`] checks the `cores` and `devdemo` lines.
const NORMAL_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "fb",
        text: FIRMWARE_FB,
    },
    // QEMU's `-cpu max` has RDSEED and RDRAND: the clock-only seed would be a warning.
    qemu::Step::Expect {
        tag: "random",
        text: "seeded from RD",
    },
    // The shipped image has the fewest frames of the boots without a desktop or Doom.
    ROOT_FRAMES_ENOUGH,
    qemu::Step::Expect {
        tag: "initrd",
        text: " files, ",
    },
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    I8042_BOUND,
    RTC_BOUND,
    BLK_BOUND,
    BLK_UP,
    // Every image carries the network card's driver (phase 11).
    NET_BOUND,
    NET_UP,
    // The display manager claims the screen in the firmware's mode (ruling H1) and is the
    // keyboard's reader (invariant D7).
    qemu::Step::Seen {
        tag: "dispd",
        text: FIRMWARE_CLAIM,
    },
    qemu::Step::Seen {
        tag: "dispd",
        text: "keyboard open",
    },
    // The consoles attach (plan 7c Task 5), and wait for a login service.
    qemu::Step::Seen {
        tag: "console1",
        text: "attached 1",
    },
    // The log screen (plan 7c Task 6): screen 12, the one reader of the system log.
    qemu::Step::Seen {
        tag: "logscreen",
        text: "attached 12",
    },
    // The accounts service (plan 7d Task 2): root alone, as `cargo xtask test` never reads the
    // owner's accounts (ruling K10), from its storage on the boot's Kura disk, which xtask
    // seeded with the image's record (phase 10 stage 3, decision C6).
    qemu::Step::Seen {
        tag: "accountd",
        text: "1 users, 2 groups (from storage)",
    },
    // The homes on Kura (phase 10 stage 3, Task 10): the pool on the boot's Kura disk, and a
    // home for root, the one account, made in it.
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "pool on blk0 at commit",
    },
    // `/sys` and `/bin` from the sealed volume `sys` (phase 10 stage 4, Task 7; the system
    // image's file service before), with `/usr` and `/applications`.
    KURAFSD_SERVING,
    // The second stage from `/sys` (Task 9, R94): `accountd`, `netd`, `ramfsd`, `logind`,
    // `privd` and the consoles' supervisor, `init`'s children there.
    qemu::Step::Seen {
        tag: "init",
        text: NORMAL_SECOND_STAGE,
    },
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "homes made: 1",
    },
    // Files in RAM (plan 7d Task 3): `/tmp` alone since phase 10 stage 3.
    qemu::Step::Seen {
        tag: "ramfsd",
        text: "/tmp: 64 MiB and at most 43662 files per user",
    },
    LOGIN_HANDOVER,
];

/// `kurafsd`'s line once its tree is up (phase 10 stage 4, Task 7): `/sys` and `/bin` from the
/// sealed volume `sys`, with `/usr` and `/applications`, after `pool on blk0 at commit`.
const KURAFSD_SERVING: qemu::Step = qemu::Step::Seen {
    tag: "kurafsd",
    text: "serving /sys /bin /usr /applications",
};

/// `init`'s line for the shipped second stage (phase 10 stage 4, Task 9, R94): its eight
/// children of `init`, `accountd`, `netd` and `dnsd` (phase 11), `llmd`, `ramfsd`, `logind`,
/// `privd` and `consoles`, from `/sys`.
const NORMAL_SECOND_STAGE: &str = "second stage: 8 services from /sys/etc/services.conf";

/// `init`'s line for the login boot's second stage (Task 9): the shipped eight, `checker`,
/// `verifytest`, (phase 11 milestone 2) `netcheck`, and (milestone 3) `dnsfake` and
/// `dnscheck`, (milestone 4) `httpfake` and `ncpeer`, (milestone 5) `stdnet` twice, and (phase
/// 12) `tlsfake`, and `llmfake`, which `llmd` asks.
const LOGIN_SECOND_STAGE: &str = "second stage: 19 services from /sys/etc/services.conf";

/// The display mode OVMF sets when Limine is not asked for one, as the kernel's `fb` line
/// gives it: every boot but the copy-cost and consoles boots runs in it (pre-flight ruling F17
/// as amended; plan 7c ruling H1).
const FIRMWARE_FB: &str = "1280x800";

/// `dispd`'s line for claiming the screen in [`FIRMWARE_FB`] (a host test checks they agree).
const FIRMWARE_CLAIM: &str = "claimed the screen 1280x800";

/// Console 1 hands its session to `logind`. A script that types a login name
/// must also wait for [`LOGIND_LOGIN_READY`] after the setup decision.
const LOGIN_HANDOVER: qemu::Step = qemu::Step::Seen {
    tag: "console1",
    text: "session handed to /admin/login",
};

/// The no-pool boot's script (phase 10 stage 3, Task 10; stage 4, Task 11: rulings R96, R97,
/// Review Focus 5; KuraFS 6J-5: the automatic fallback, owner ruling Q5; 6G-R: the recovery
/// console): the normal image on a disk of zeros ([`zero_disk`]: no GPT, so no Kura pool).
/// There is no pool in RAM: the normal `kurafsd` says so and stays up, reporting
/// `NoPool(Blank)` to `init`'s `STARTUP_STATE`, so (within 10 s of its line) `init` decides
/// rescue, stops the normal start (`kurafsd` alone: no second stage started), confirms the
/// block driver drained it and starts `kurafsd rescue` in place, which finds no pool either;
/// `init` then logs the cause and access the console is to show and hands them to `rescued`,
/// which logs them, and the recovery console attaches console 1, once (6J-6, 6J-7: `rescued`
/// and its console, by design; these two may come in either order with `init`'s report line).
/// Require the log screen to attach as well. A harmless monitor command
/// holds the boot open for [`NORMAL_NOPOOL_QUIET_MS`] to catch a crash,
/// a repeated console attachment or an unexpected normal startup
/// ([`normal_nopool_fail_on`]). With no second stage, `accountd` never starts.
const NORMAL_NOPOOL_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    BLK_BOUND,
    BLK_UP,
    qemu::Step::Await {
        tag: "kurafsd",
        text: "no Kura pool on blk0 (",
    },
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue (Blank)",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue in place",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "rescue: nothing to browse",
    },
    KURAFSD_NO_EXPORT,
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue for Blank, access NoPool",
    },
    RESCUED_TOLD,
    RECOVERY_CONSOLE_ATTACHED,
    // One recovery console: console 1 attaching again (a restart) fails the boot.
    qemu::Step::Forbid {
        tag: "console1",
        text: "attached 1",
    },
    qemu::Step::Await {
        tag: "logscreen",
        text: "attached 12",
    },
    qemu::Step::Pause(NORMAL_NOPOOL_QUIET_MS),
    qemu::Step::Monitor("info status"),
];

/// `rescued` told the cause and access by `init`'s hand-off (6J-6): the no-pool boot waits
/// for its line, at any time before the quiet window (it follows `init`'s report line, but the
/// two run side by side); `rescued` not told ([`RESCUED_NOT_TOLD`]) fails it.
const RESCUED_TOLD: qemu::Step = qemu::Step::Await {
    tag: "rescued",
    text: "rescue for Blank, access NoPool",
};

/// `rescued`'s line when `init`'s hand-off told it nothing (6J-6: `not told why (<why>)`):
/// the recovery console then shows that the disk's state is not known.
const RESCUED_NOT_TOLD: (&str, &str) = ("rescued", "not told why");

/// Console 1 can attach before the rescue storage service reports. Both
/// profiles require this attachment exactly once, before the quiet window.
const RECOVERY_CONSOLE_ATTACHED: qemu::Step = qemu::Step::Await {
    tag: "console1",
    text: "attached 1",
};

/// Keep watching after attachment to catch a crash, restart or stray greeter.
const NORMAL_NOPOOL_QUIET_MS: u64 = 5000;

/// Lines that fail the no-pool boots at once (besides [`NORMAL_BOOT_FAIL_ON`]): a second stage
/// (none starts without a pool), the Shift lines (`init` asks before storage and does not ask
/// again), the desktop asked for or its password box, a pool found on the disk of zeros,
/// `kurafsd` stopping on its own, or a missing handoff to `rescued`.
const NORMAL_NOPOOL_FAIL_ON: &[(&str, &str)] = &[
    ("init", "second stage:"),
    ("init", "boot: restart holding Shift"),
    ("init", "boot: Shift held"),
    ("init", "desktop start requested"),
    ("dispd", "protected form Entry"),
    ("kurafsd", "pool on blk0 at commit"),
    ("kurafsd", "stopping"),
    RESCUED_NOT_TOLD,
];

/// The normal no-pool boot's failing lines: [`SERVICES_FAIL_ON`], [`NORMAL_BOOT_FAIL_ON`] but
/// its no-pool and rescue lines, which this boot waits for, and [`NORMAL_NOPOOL_FAIL_ON`].
fn normal_nopool_fail_on() -> Vec<(&'static str, &'static str)> {
    let mut fail = fail_on(NORMAL_BOOT_FAIL_ON);
    fail.retain(|&line| line != KURAFSD_NO_POOL && line != INIT_RESCUE);
    fail.extend(NORMAL_NOPOOL_FAIL_ON);
    fail
}

/// The kernel command line of the graphical boots.
const GRAPHICAL_CMDLINE: &str = "sumi.boot=graphical";

/// Both images must reach the same recovery console. The scripted desktop
/// additionally reports when the splash yields and when console 1 is visibly
/// in front. Those events can race the storage report. Require both before
/// the quiet window, regardless of which service logs first.
fn no_pool_script(cmdline: &str) -> Vec<qemu::Step<'static>> {
    let mut steps = NORMAL_NOPOOL_BOOT.to_vec();
    if cmdline == GRAPHICAL_CMDLINE {
        let quiet = steps.len() - 2;
        steps.splice(
            quiet..quiet,
            [
                qemu::Step::Await {
                    tag: "dispd",
                    text: "no system, leaving boot log visible",
                },
                qemu::Step::Await {
                    tag: "dispd",
                    text: "front 1 matches its buffer",
                },
            ],
        );
    }
    steps
}

/// Lines that fail a services boot (normal or test) at once, besides a `PANIC` line: `init`
/// never ends (carry 3), `nsd` ending or not starting stops the system (spec §11.7), a config
/// error starts nothing, and a job that holds anything after its process exited (or whose
/// usage cannot be read) may leak.
const SERVICES_FAIL_ON: &[(&str, &str)] = &[
    ("kmain", "init: exited with"),
    ("kmain", "init: ended with"),
    ("init", "namespace service nsd ended"),
    ("init", "services.conf:"),
    ("init", "cannot start nsd"),
    ("", "still holds"),
    ("", "job usage unreadable"),
];

/// Lines that fail the normal boot check at once (besides [`SERVICES_FAIL_ON`]): no shipped
/// service crashes, fails to start or is given up on, and the pool is there
/// ([`KURAFSD_NO_POOL`], stage 4 Task 11). All recovery checks inherit
/// this list. Even a failed mount before a retry must respect K-R2.
const NORMAL_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("kurafsd", "rescue admission: source write or flush refused"),
    ("kurafsd", "rescue close: source write or flush refused"),
    ("", " crashed ("),
    ("", "cannot start "),
    ("", "gave up on "),
    KURAFSD_NO_POOL,
    INIT_RESCUE,
    // The rescue stage does not load (6J-5): the boot would have no rescue.
    ("init", "rescue.conf:"),
];

/// `init` going to rescue (KuraFS 6J-5, invariant K-R3): it fails every boot on a pool, and
/// the no-pool boot waits for it.
const INIT_RESCUE: (&str, &str) = ("init", "boot: rescue (");

/// `kurafsd`'s line for a disk with no Kura pool (R96; `no pool on blk0` before stage 4,
/// Task 11): it fails every boot on a pool, and is what the no-pool boot waits for.
const KURAFSD_NO_POOL: (&str, &str) = ("kurafsd", "no Kura pool on blk0");

/// `SERVICES_FAIL_ON` and `extra`.
fn fail_on(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut failures: Vec<_> = SERVICES_FAIL_ON.iter().chain(extra).copied().collect();
    if gpu::enabled() {
        failures.extend([
            ("dispd", "requested display unavailable"),
            ("gpu", "scanout failed"),
            ("gpu", "virtio GPU error"),
        ]);
    }
    failures
}

/// Seconds the normal boot check may take.
const NORMAL_BOOT_TIMEOUT: u64 = 120;

/// Boots the normal (non-test) kernel and ramdisk (`image`) in `place` and checks
/// [`NORMAL_BOOT`].
fn normal_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    image::assemble(place.root, image, "", None, &place.files)?;
    qemu::run_until(
        qemu::headless_command(place.root, &place.files, qemu::CORES),
        &guest_steps(image.guest, NORMAL_BOOT),
        &fail_on(NORMAL_BOOT_FAIL_ON),
        false,
        Duration::from_secs(NORMAL_BOOT_TIMEOUT),
        None,
        &place.console,
    )
}

/// Boot the same disposable disk after changing just the compiler alias.
/// A trailing byte changes the version while preserving the ELF segments.
/// Compare all image bytes and modes read-only before and after the edit.
fn alias_reboot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    let path = place.root.join(&place.files.disk);
    let mut files = image.sys().ok_or("missing /sys")?.to_vec();
    kura::check_sys_files(&path, &files)?;
    let cc = files
        .iter_mut()
        .find(|f| f.path == "bin/cc")
        .ok_or("missing cc")?;
    cc.data.push(0);
    let update = kura::sync_sys(&path, &files, kura::now_ns())?;
    if update.written != 1 || update.removed != 0 {
        return Err(format!("compiler alias refresh: {update:?}"));
    }
    image::assemble(place.root, image, "", None, &place.files)?;
    qemu::run_until(
        qemu::headless_command(place.root, &place.files, qemu::CORES),
        &[
            KURAFSD_SERVING,
            qemu::Step::Seen {
                tag: "init",
                text: NORMAL_SECOND_STAGE,
            },
            LOGIN_HANDOVER,
        ],
        &fail_on(NORMAL_BOOT_FAIL_ON),
        false,
        Duration::from_secs(NORMAL_BOOT_TIMEOUT),
        None,
        &place.console,
    )?;
    kura::check_sys_files(&path, &files)
}

/// Makes the boot's disk at `path` [`kura::KURA_DISK_BYTES`] of zeros (sparse): no GPT, no
/// pool, for [`NORMAL_NOPOOL_BOOT`].
fn zero_disk(path: &Path) -> Result<(), String> {
    let file =
        fs::File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.set_len(kura::KURA_DISK_BYTES)
        .map_err(|e| format!("cannot size {}: {e}", path.display()))
}

/// Boot a disk of zeros and check the full fallback with a live monitor.
fn no_pool_boot_check(place: &Place, image: &image::Image, cmdline: &str) -> Result<(), String> {
    zero_disk(&place.root.join(&place.files.disk))?;
    image::assemble(place.root, image, cmdline, None, &place.files)?;
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let steps = no_pool_script(cmdline);
    let fail = normal_nopool_fail_on();
    qemu::run_until(
        cmd,
        &steps,
        &fail,
        false,
        rescue_timeout(&steps),
        Some(&monitor),
        &place.console,
    )
}

/// The rescue export boot's script (KuraFS 6K-1): the no-pool boot ([`NORMAL_NOPOOL_BOOT`]'s
/// disk of zeros) with an export disk attached ([`qemu::fresh_export_image`]: 64 MiB of zeros,
/// written again for each run; never a disk of the owner's). `devd` binds both disks; the
/// export disk's driver says its clients end on a medium change, the system disk's does not;
/// `init` goes to rescue and the rescue `kurafsd` starts at once, with `/dev/blk1` in its view
/// (no keep wait), and its start's probe (6K-1b) finds the export disk's size, opening it once
/// without `WRITE` and closing it. Then xtask grows the export disk through the monitor
/// (`block_resize`, the one medium change QEMU shows a virtio disk), and its driver logs the
/// change and the generation moving on, ending no client: the probe's connection is closed
/// and, with no pool, nothing else opens it. The keep wait running out, the probe finding no
/// export disk or not using it, the system disk's driver seeing a change, or the export size
/// never settling fails it, as does every line [`normal_nopool_fail_on`] fails on.
const RESCUE_EXPORT_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    BLK_BOUND,
    BLK_UP,
    qemu::Step::Seen {
        tag: "devd",
        text: "virtio-blk1 → /dev/blk1",
    },
    qemu::Step::Seen {
        tag: "virtio-blk1",
        text: "131072 sectors of 512 bytes; clients end on a medium change",
    },
    qemu::Step::Await {
        tag: "kurafsd",
        text: "no Kura pool on blk0 (",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue in place",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "rescue: nothing to browse",
    },
    qemu::Step::Await {
        tag: "kurafsd",
        text: KURAFSD_EXPORT_DISK,
    },
    RESCUED_TOLD,
    RECOVERY_CONSOLE_ATTACHED,
    qemu::Step::Monitor("block_resize disk1 96M"),
    qemu::Step::Expect {
        tag: "virtio-blk1",
        text: "medium changed: 196608 sectors; 0 clients ended",
    },
];

/// The rescue export boot's failing lines: [`normal_nopool_fail_on`]'s, the keep wait running
/// out on the export disk, the probe finding none or not using it, the system disk's driver
/// acting on a change (it never watches), a size that never settled, and the system disk's
/// line saying its clients end on a change.
fn rescue_export_fail_on() -> Vec<(&'static str, &'static str)> {
    let mut fail = normal_nopool_fail_on();
    fail.extend([
        EXPORT_DISK_NOT_BOUND,
        ("kurafsd", "rescue: no export disk"),
        KURAFSD_EXPORT_UNUSABLE,
        ("virtio-blk", "medium changed"),
        ("virtio-blk", "clients end on a medium change"),
        ("virtio-blk1", "its size never settled"),
        ("virtio-blk1", "unknown arguments"),
    ]);
    fail
}

/// Boots the normal image in `place` on a disk of zeros with a fresh export disk and a
/// monitor socket, and checks [`RESCUE_EXPORT_BOOT`].
fn rescue_export_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    zero_disk(&place.root.join(&place.files.disk))?;
    image::assemble(place.root, image, "", None, &place.files)?;
    let dir = place.root.join(
        place
            .files
            .esp
            .parent()
            .expect("a boot's ESP is in its directory"),
    );
    let export = qemu::fresh_export_image(&dir)?;
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    qemu::attach_export_disk(&mut cmd, &export);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, RESCUE_EXPORT_BOOT),
        &rescue_export_fail_on(),
        false,
        rescue_timeout(RESCUE_EXPORT_BOOT),
        Some(&monitor),
        &place.console,
    )
}

/// The shipped image on a pool whose account record is gone (KuraFS 6M-2; recovery spec,
/// "First boot": a missing database on an existing system is never a first boot). xtask makes
/// the boot's disk as for any boot, with the image's record, then removes the record's four
/// files from `service/accountd` ([`kura::remove_account_record`]). The pool opens and the
/// second stage starts; `accountd` finds no record, makes none (no boot module holds accounts:
/// invariant K-R6), logs so and exits 6 until `init` gives up on it; `init` then goes to
/// rescue for missing accounts (K-R3), stops the normal start and starts the rescue stage in
/// place. See the Stage 7F results in the qualification addendum.
const NORMAL_NOACCOUNTS_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    BLK_BOUND,
    BLK_UP,
    qemu::Step::Await {
        tag: "kurafsd",
        text: "pool on blk0 at commit",
    },
    qemu::Step::Await {
        tag: "accountd",
        text: ACCOUNTD_NO_RECORD,
    },
    qemu::Step::Await {
        tag: "init",
        text: "boot: rescue (AccountsMissing)",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: stopping the normal start",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue in place (",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue for AccountsMissing, access ",
    },
    KURAFSD_NO_EXPORT,
];

/// The rescue export boot on a pool (KuraFS 6K-1b), which an export needs: the no-accounts
/// boot's disk (a pool whose account record is gone, so `init` goes to rescue for missing
/// accounts and the rescue `kurafsd` mounts the pool read-only) with a fresh export disk
/// ([`qemu::fresh_export_image`], never a disk of the owner's). `devd` binds both disks, the
/// rescue `kurafsd` starts with `/dev/blk1` at once (no keep wait), mounts the pool and its
/// probe finds the export disk's size. This checks discovery only. It
/// requests no copy. The no-accounts failures still apply. A keep timeout,
/// a missing or unusable export disk or a medium change also fails the boot.
const RESCUE_EXPORT_POOL_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    BLK_BOUND,
    BLK_UP,
    qemu::Step::Seen {
        tag: "devd",
        text: "virtio-blk1 → /dev/blk1",
    },
    qemu::Step::Seen {
        tag: "virtio-blk1",
        text: "131072 sectors of 512 bytes; clients end on a medium change",
    },
    qemu::Step::Await {
        tag: "kurafsd",
        text: "pool on blk0 at commit",
    },
    qemu::Step::Await {
        tag: "init",
        text: "boot: rescue (AccountsMissing)",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue in place (",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "rescue: pool on blk0 at commit",
    },
    qemu::Step::Seen {
        tag: "kurafsd",
        text: KURAFSD_EXPORT_DISK,
    },
    qemu::Step::Expect {
        tag: "init",
        text: "boot: rescue for AccountsMissing, access ",
    },
];

/// The rescue export boot on a pool's failing lines: [`normal_noaccounts_fail_on`]'s, the
/// keep wait running out, the probe finding no export disk or not using it, and a medium
/// change on either disk.
fn rescue_export_pool_fail_on() -> Vec<(&'static str, &'static str)> {
    let mut fail = normal_noaccounts_fail_on();
    fail.extend([
        EXPORT_DISK_NOT_BOUND,
        ("kurafsd", "rescue: no export disk"),
        KURAFSD_EXPORT_UNUSABLE,
        ("virtio-blk", "medium changed"),
        ("virtio-blk1", "medium changed"),
        ("virtio-blk1", "unknown arguments"),
    ]);
    fail
}

/// Boots the normal image in `place` on its disk with the account record removed and a fresh
/// export disk, and checks [`RESCUE_EXPORT_POOL_BOOT`].
fn rescue_export_pool_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    kura::remove_account_record(place.root, &place.root.join(&place.files.disk))?;
    image::assemble(place.root, image, "", None, &place.files)?;
    let dir = place.root.join(
        place
            .files
            .esp
            .parent()
            .expect("a boot's ESP is in its directory"),
    );
    let export = qemu::fresh_export_image(&dir)?;
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    qemu::attach_export_disk(&mut cmd, &export);
    qemu::run_until_tolerating(
        cmd,
        &guest_steps(image.guest, RESCUE_EXPORT_POOL_BOOT),
        &rescue_export_pool_fail_on(),
        NOACCOUNTS_TOLERATED,
        rescue_timeout(RESCUE_EXPORT_POOL_BOOT),
        &place.console,
    )
}

/// `accountd`'s line for a storage with no record (KuraFS 6M-2; `store::start_failure` in
/// user-std/accountd).
const ACCOUNTD_NO_RECORD: &str = "no account record in /var/private/accountd: not a first boot";

/// The one ending the no-accounts boot passes ([`qemu::run_until_tolerating`]): `accountd`,
/// `init`'s child, exiting 6 (no record: `store::NO_RECORD_EXIT` in user-std/accountd) at each
/// start until `init` gives up on it. `accountd` ending any other way, and any other service's
/// crash or give-up, still fail the boot.
const NOACCOUNTS_TOLERATED: &[qemu::Tolerated] = &[qemu::Tolerated {
    parent: "init",
    name: "accountd",
    cause: "exited with 6",
}];

/// The no-accounts boot's failing lines: [`SERVICES_FAIL_ON`], [`NORMAL_BOOT_FAIL_ON`] but the
/// rescue line this boot waits for (its crash and give-up lines kept, `accountd`'s passed by
/// [`NOACCOUNTS_TOLERATED`]), and any start of `accountd` from a record or from `/boot`, and
/// the switch not happening in place.
fn normal_noaccounts_fail_on() -> Vec<(&'static str, &'static str)> {
    let mut fail = fail_on(NORMAL_BOOT_FAIL_ON);
    fail.retain(|&line| line != INIT_RESCUE);
    fail.extend([
        ("accountd", "(from storage)"),
        ("accountd", "from /boot"),
        ("init", "boot: restart holding Shift"),
        ("init", "boot: rescue (Blank)"),
    ]);
    fail
}

/// Boots the normal kernel and ramdisk (`image`) in `place` on its disk with the account
/// record removed, and checks [`NORMAL_NOACCOUNTS_BOOT`].
fn no_accounts_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    kura::remove_account_record(place.root, &place.root.join(&place.files.disk))?;
    image::assemble(place.root, image, "", None, &place.files)?;
    qemu::run_until_tolerating(
        qemu::headless_command(place.root, &place.files, qemu::CORES),
        &guest_steps(image.guest, NORMAL_NOACCOUNTS_BOOT),
        &normal_noaccounts_fail_on(),
        NOACCOUNTS_TOLERATED,
        rescue_timeout(NORMAL_NOACCOUNTS_BOOT),
        &place.console,
    )
}

/// The `normal-firstboot` boots' test-only password for the first administrator they make or
/// find (KuraFS 6M-3b-2): typed through the monitor as a secret, and never in any log line.
const FIRSTBOOT_PASSWORD: &str = "sumi-firstboot-test";
/// [`FIRSTBOOT_PASSWORD`] with its Return, as the monitor types it.
const FIRSTBOOT_PASSWORD_LINE: &str = "sumi-firstboot-test\n";

/// `logind`'s line when console 1's setup dialogue asks its first question (KuraFS 6M-3b-2:
/// logged in every image, unlike `dispd`'s mark and frame lines, which only test images with
/// `test_log_frames` print).
const LOGIND_SETUP_ASKED: &str = "first administrator asked for on console 1";

/// Setup may be waiting for `SETUP_STATE` after handover. A name entered
/// during that pause would trigger a retry and be flushed (K-R7).
const LOGIND_LOGIN_READY: &str = "login ready on console 1";

/// Switch only after the dialogue can accept a name. The display routes the
/// switch before later keys (`State::switch`). The normal monitor gap keeps
/// the Ctrl+Alt+F1 releases separate from the first letter.
const SWITCH_TO_ONE: qemu::Step = qemu::Step::Monitor("sendkey ctrl-alt-f1");

/// Either service's log can arrive first. Require both before typing.
const LOGIN_CONSOLE_ONE: [qemu::Step; 3] = [
    qemu::Step::Await {
        tag: "console1",
        text: "session handed to /admin/login",
    },
    qemu::Step::Await {
        tag: "logind",
        text: LOGIND_LOGIN_READY,
    },
    SWITCH_TO_ONE,
];

/// The shipped image on a first-boot disk (KuraFS 6M-3b-2; recovery spec, "First boot";
/// invariant K-R7), first boot: `accountd` waits in its setup mode, `logind`'s setup dialogue
/// on console 1 is answered through the monitor (the name `carol`, a full name, the password
/// twice, `yes`), `accountd` makes and saves the administrator and `kurafsd` marks
/// provisioning complete, and only then does `carol` log in on console 1. No login is seen
/// before the created line.
const NORMAL_FIRSTBOOT_BOOT: &[qemu::Step] = &[
    qemu::Step::Forbid {
        tag: "logind",
        text: "logged in on",
    },
    KURAFSD_SERVING,
    qemu::Step::Seen {
        tag: "accountd",
        text: ACCOUNTD_SETUP_MODE,
    },
    qemu::Step::Await {
        tag: "logind",
        text: LOGIND_SETUP_ASKED,
    },
    SWITCH_TO_ONE,
    qemu::Step::Type("carol\n"),
    qemu::Step::Type("Carol Example\n"),
    qemu::Step::Secret(qemu::Protected(FIRSTBOOT_PASSWORD_LINE)),
    qemu::Step::Secret(qemu::Protected(FIRSTBOOT_PASSWORD_LINE)),
    qemu::Step::Type("yes\n"),
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "installation provisioned at commit",
    },
    qemu::Step::Expect {
        tag: "accountd",
        text: "first administrator carol created",
    },
    // One administrator only: a second created line fails the boot (note §6).
    qemu::Step::Forbid {
        tag: "accountd",
        text: "first administrator",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "first administrator created on console 1",
    },
    qemu::Step::Forbid {
        tag: "logind",
        text: "first administrator created",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: LOGIND_LOGIN_READY,
    },
    qemu::Step::Allow {
        tag: "logind",
        text: "logged in on",
    },
    qemu::Step::Type("carol\n"),
    qemu::Step::Secret(qemu::Protected(FIRSTBOOT_PASSWORD_LINE)),
    qemu::Step::Expect {
        tag: "logind",
        text: "carol logged in on 1 (session 1)",
    },
];

/// The second boot of the same disk: the record is served from storage, nothing is set up
/// again, and `carol` logs in.
const NORMAL_FIRSTBOOT_AGAIN: &[qemu::Step] = &[
    KURAFSD_SERVING,
    qemu::Step::Seen {
        tag: "accountd",
        text: "2 users, 3 groups (from storage)",
    },
    LOGIN_CONSOLE_ONE[0],
    LOGIN_CONSOLE_ONE[1],
    LOGIN_CONSOLE_ONE[2],
    qemu::Step::Type("carol\n"),
    qemu::Step::Secret(qemu::Protected(FIRSTBOOT_PASSWORD_LINE)),
    qemu::Step::Expect {
        tag: "logind",
        text: "carol logged in on 1 (session 1)",
    },
];

/// A first-boot disk that already holds `carol`'s saved record and no provisioning mark (the
/// state a cut between the save and the mark leaves; [`kura::first_boot_disk`]'s `cut`):
/// `accountd` completes the mark from the saved record, never creates, and `carol` logs in
/// with no setup dialogue.
const NORMAL_FIRSTBOOT_CUT_BOOT: &[qemu::Step] = &[
    KURAFSD_SERVING,
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "installation provisioned at commit",
    },
    qemu::Step::Seen {
        tag: "accountd",
        text: "provisioning completed from the saved record",
    },
    qemu::Step::Seen {
        tag: "accountd",
        text: "2 users, 3 groups (from storage)",
    },
    LOGIN_CONSOLE_ONE[0],
    LOGIN_CONSOLE_ONE[1],
    LOGIN_CONSOLE_ONE[2],
    qemu::Step::Type("carol\n"),
    qemu::Step::Secret(qemu::Protected(FIRSTBOOT_PASSWORD_LINE)),
    qemu::Step::Expect {
        tag: "logind",
        text: "carol logged in on 1 (session 1)",
    },
];

/// `accountd`'s line for its setup mode (KuraFS 6M-3b-1; `program::begin` in user-std/accountd).
const ACCOUNTD_SETUP_MODE: &str =
    "fresh installation: the first administrator is to be created at a console";

/// The first-boot boots' failing lines: [`SERVICES_FAIL_ON`] and [`NORMAL_BOOT_FAIL_ON`] (a
/// crash, a give-up, rescue), no record found missing, the password in any line, and a
/// creation that fails; `again` (the second boot, or the cut's) adds any setup at all.
fn firstboot_fail_on(again: bool) -> Vec<(&'static str, &'static str)> {
    let mut fail = fail_on(NORMAL_BOOT_FAIL_ON);
    fail.extend([
        ("", FIRSTBOOT_PASSWORD),
        ("accountd", "no account record"),
        ("accountd", "cannot mark provisioning complete"),
        ("logind", "cannot create the first administrator"),
    ]);
    if again {
        fail.extend([
            ("accountd", ACCOUNTD_SETUP_MODE),
            ("accountd", "first administrator"),
            ("logind", "first administrator"),
        ]);
    } else {
        fail.push(("accountd", "provisioning completed from the saved record"));
    }
    fail
}

/// Seconds a first-boot boot may take: the normal boot's, and Argon2 and the typing.
const FIRSTBOOT_TIMEOUT: u64 = NORMAL_BOOT_TIMEOUT + 120;

/// Boots `image` in `place` with a monitor socket and checks `script`, failing on `fail`.
fn monitored_normal_boot(
    place: &Place,
    image: &image::Image,
    script: &[qemu::Step],
    fail: &[(&str, &str)],
) -> Result<(), String> {
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, script),
        fail,
        false,
        Duration::from_secs(FIRSTBOOT_TIMEOUT),
        Some(&monitor),
        &place.console,
    )
}

/// Makes the boot's disk a first-boot disk ([`kura::first_boot_disk`], with `cut`'s record
/// if any) holding `image`'s `/sys`, and assembles `image`.
fn first_boot_place(
    place: &Place,
    image: &image::Image,
    cut: Option<&accounts::Files>,
) -> Result<(), String> {
    let disk = place.root.join(&place.files.disk);
    kura::first_boot_disk(place.root, &disk, &image.seed().console_conf, cut)?;
    if let Some(sys) = image.sys() {
        kura::sync_sys(&disk, sys, kura::now_ns())?;
    }
    image::assemble(place.root, image, "", None, &place.files)
}

/// The `normal-firstboot` boot: [`NORMAL_FIRSTBOOT_BOOT`], then the same disk again,
/// [`NORMAL_FIRSTBOOT_AGAIN`].
fn first_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    first_boot_place(place, image, None)?;
    monitored_normal_boot(
        place,
        image,
        NORMAL_FIRSTBOOT_BOOT,
        &firstboot_fail_on(false),
    )?;
    monitored_normal_boot(
        place,
        image,
        NORMAL_FIRSTBOOT_AGAIN,
        &firstboot_fail_on(true),
    )
}

/// The `normal-firstboot-cut` boot: [`NORMAL_FIRSTBOOT_CUT_BOOT`] on a first-boot disk holding
/// `carol`'s saved record ([`accounts::first_admin_files`], [`FIRSTBOOT_PASSWORD`]).
fn first_boot_cut_check(place: &Place, image: &image::Image) -> Result<(), String> {
    let record = accounts::first_admin_files_salted("carol", FIRSTBOOT_PASSWORD)?;
    first_boot_place(place, image, Some(&record))?;
    monitored_normal_boot(
        place,
        image,
        NORMAL_FIRSTBOOT_CUT_BOOT,
        &firstboot_fail_on(true),
    )
}

/// The services boot's script (spec §15.3): `selftest`'s checks pass, and `init` gives up on
/// `crashy` (its restart cap) and on `flaky` (the supervisor whose child escalated), in any order.
/// The escalation is checked end to end (spec §12.4, final review I2): `flaky` gives up on
/// `alwayscrash`, stops its other child `echo2` (the `Stop` path) and exits with `EXIT_ESCALATE`
/// (3), which is the code `init` sees; `flaky` ending any other way fails at once
/// ([`SERVICES_BOOT_FAIL_ON`]). Once `selftest` reads the input devices, xtask types and moves the
/// mouse through the QEMU monitor (200 ms apart, `qemu::MONITOR_GAP`), and its `input` check
/// expects exactly that; once it has restarted `i8042` and reads `/dev/kbd0` again, xtask types
/// `c`.
///
/// The attack "one app takes its supervisor down" (hardening spec §4.5): `hog` fills all of
/// `hogs`' frames and kernel bytes but the reserve of the leaf job `supervisor` runs in, so
/// `hogcrash`'s restarts cannot be started (`job:` or `spawn: NoMemory`), and `supervisor` still
/// restarts it, gives up on it, stops `hog` and escalates (exit 3). The boot fails at once if
/// `hogs` runs out of memory itself (exit 101) or is killed, or if a start of `hogcrash` fails
/// at a step `supervisor` pays for itself, which `start_steps` runs before the child's job is
/// made: without its leaf's frames reserve, or without its kernel-bytes reserve, that is where
/// it fails (`program:`), and it still escalates.
///
/// The polite stop (shutdown spec §6.4, Task 5): `stoptest` stops its children 2 s after it
/// started them (its test argument `stop_after_ms`), last started first: `stopper-b` answers
/// its `STOP` and exits with 0, `deaf` ignores it and is killed at its 1 s, `stopper-a`
/// answers; then `stoptest` exits with 0 and `init` does not restart it. `stopgone`'s
/// `gone-early` ended on its own before the stop: the stop names only `still-up`, and a line of
/// the stop naming `gone-early` fails the boot ([`SERVICES_BOOT_FAIL_ON`]).
const SERVICES_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    // `crashy` has `keep_reserve` (spec §21 item 8): its held job is made at its first start,
    // once, whatever its restarts.
    qemu::Step::Expect {
        tag: "init",
        text: "crashy: reserve held across restarts",
    },
    qemu::Step::Forbid {
        tag: "init",
        text: "crashy: reserve held across restarts",
    },
    qemu::Step::Seen {
        tag: "init",
        text: "gave up on flaky",
    },
    qemu::Step::Seen {
        tag: "flaky",
        text: "alwayscrash crashed (exited with 1); gave up, escalating",
    },
    qemu::Step::Seen {
        tag: "flaky",
        text: "stopped echo2",
    },
    qemu::Step::Seen {
        tag: "init",
        text: "flaky crashed (exited with 3)",
    },
    qemu::Step::Seen {
        tag: "init",
        text: "gave up on crashy",
    },
    qemu::Step::Seen {
        tag: "hog",
        text: "full at",
    },
    // `hog` fills `hogs` within a few milliseconds, and `hogcrash`'s restarts come 500 ms
    // after its first exit and a further 1000 ms after that (1.5 s in all): they cannot even
    // be started, which a failed start counts as a crash.
    qemu::Step::Seen {
        tag: "hogs",
        text: "hogcrash crashed (not started); gave up, escalating",
    },
    qemu::Step::Seen {
        tag: "hogs",
        text: "stopped hog",
    },
    qemu::Step::Seen {
        tag: "init",
        text: "hogs crashed (exited with 3)",
    },
    qemu::Step::InOrder(&[
        ("stopper-b", "stopper b: stop 1"),
        ("stoptest", "stopped stopper-b (exited with 0) in"),
        ("stoptest", "deaf did not stop within 1 s; killed"),
        ("stopper-a", "stopper a: stop 1"),
        ("stoptest", "stopped stopper-a (exited with 0) in"),
        ("init", "stoptest ended (exited with 0); not restarted"),
    ]),
    qemu::Step::InOrder(&[
        (
            "stopgone",
            "gone-early ended (exited with 0); not restarted",
        ),
        ("still-up", "stopper up: stop 1"),
        ("stopgone", "stopped still-up (exited with 0) in"),
        ("init", "stopgone ended (exited with 0); not restarted"),
    ]),
    I8042_BOUND,
    RTC_BOUND,
    BLK_BOUND,
    BLK_UP,
    NET_BOUND,
    NET_UP,
    NETRAW_ARP,
    NETRAW_REOPEN,
    NETRAW_RESTART,
    // The phase 6 demo (in the shipped image's boot check until that image carried no demo
    // programs): the disk read through `/dev/blk0`, sector 1 of the boot's Kura disk being its
    // GPT header, and a call to `/svc/echo`.
    qemu::Step::Seen {
        tag: "devdemo",
        text: "blk0: 262144 sectors, sector 1 \"EFI PART\"",
    },
    qemu::Step::Seen {
        tag: "devdemo",
        text: "echo replied",
    },
    // The phase 5 demo: four threads count under the futex mutex, and the total is exact. (A
    // `Seen`, where the normal boot had an `Expect`: it may come before or after the lines
    // around it here.)
    qemu::Step::Seen {
        tag: "cores",
        text: "counter 400000 exact",
    },
    // Plan 7b: a `std` program started by a supervisor, with and without `args`, and (by
    // `selftest`'s `std_without_startup`) with no start-up bytes at all.
    qemu::Step::Seen {
        tag: "hellostd",
        text: r#"hello from std: args ["hello-std", "one", "two"], cwd /"#,
    },
    // The only boot check that `std`'s random keys work (a `HashMap` seeds from `random_get`).
    qemu::Step::Seen {
        tag: "hellostd",
        text: "a HashMap of 3 entries",
    },
    // `std::process::exit` logs the unfinished last line (it skips `main`'s return).
    qemu::Step::Seen {
        tag: "hellostd",
        text: "goodbye from std",
    },
    qemu::Step::Seen {
        tag: "hellostd2",
        text: r#"hello from std: args ["hello-std"], cwd /"#,
    },
    qemu::Step::Seen {
        tag: "hellostd0",
        text: "hello from std: args [], cwd /",
    },
    // Plan 7b Review Focus 2: garbled start-up bytes are refused with one warning, and the
    // process runs with the empty start-up (`selftest`'s `startup_garbled`).
    qemu::Step::Seen {
        tag: "startup_bad",
        text: "startup message refused: BAD_MESSAGE",
    },
    qemu::Step::Seen {
        tag: "hellostdbad",
        text: "startup message refused: BAD_MESSAGE",
    },
    qemu::Step::Seen {
        tag: "hellostdbad",
        text: "hello from std: args [], cwd /",
    },
    // Plan 7b Tasks 5 and 6: `std`'s threads, thread-locals, locks and time, files, processes
    // and stdio streams (`user-std/std-rules`). Its `interrupt_opt_in` child logs the line
    // below on the `Interrupt` it asked for.
    qemu::Step::Seen {
        tag: "std-child",
        text: "interrupted",
    },
    qemu::Step::Seen {
        tag: "stdrules",
        text: "all passed",
    },
    // Phase 7.8 Task 4: `/boot`'s copies are frozen code (EXECUTE, no WRITE).
    qemu::Step::Seen {
        tag: "selftest",
        text: "boot_copies_are_frozen passed",
    },
    // Stage 3: a connection to the disk opened without `WRITE` cannot write.
    qemu::Step::Seen {
        tag: "selftest",
        text: "disk_write_needs_write_flag passed",
    },
    // Review Focus 3: the disk driver restarted in mid-I/O serves again.
    qemu::Step::Seen {
        tag: "selftest",
        text: "blk_driver_restart_mid_io passed",
    },
    qemu::Step::Expect {
        tag: "selftest",
        text: "ready for input",
    },
    qemu::Step::Monitor("sendkey a"),
    qemu::Step::Monitor("sendkey shift-b"),
    qemu::Step::Monitor("mouse_move 10 -5"),
    qemu::Step::Monitor("mouse_button 1"),
    qemu::Step::Monitor("mouse_button 0"),
    // After `driver_restart` restarts i8042: its new interrupts deliver.
    qemu::Step::Expect {
        tag: "selftest",
        text: "ready for input after restart",
    },
    qemu::Step::Monitor("sendkey c"),
    qemu::Step::Expect {
        tag: "selftest",
        text: "all checks passed",
    },
];

/// Lines that fail the services boot at once (besides [`SERVICES_FAIL_ON`]): `selftest`
/// failing, `flaky` ending other than by escalating (`supervisor`'s exit codes: 1 a bootstrap
/// handle missing, 2 no name, 4 no config, 5 no port or timer, 6 the port failed; 101 a panic
/// or out of memory; or killed), and `hogs` running out of memory or killed, or out of memory
/// for its own steps of a start.
const SERVICES_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("selftest", "FAILED"),
    ("init", "flaky crashed (exited with 1)"),
    ("init", "flaky crashed (exited with 2)"),
    ("init", "flaky crashed (exited with 4)"),
    ("init", "flaky crashed (exited with 5)"),
    ("init", "flaky crashed (exited with 6)"),
    ("init", "flaky crashed (exited with 101)"),
    ("init", "flaky crashed (killed"),
    ("init", "hogs crashed (exited with 101)"),
    ("init", "hogs crashed (killed"),
    // A `std` program that ends other than with 0 (`supervisor`'s line for it).
    ("tests", "hellostd crashed"),
    ("tests", "hellostd2 crashed"),
    ("tests", "stdrules crashed"),
    // The demos: `devdemo` ends with 0 whatever its steps logged (1: a bootstrap handle
    // missing), `cores` with 0 when its total is exact.
    ("tests", "devdemo crashed"),
    ("tests", "cores crashed"),
    // The network card driver's check (phase 11): any step that fails ends it with 1.
    ("netraw", "FAILED"),
    ("tests", "netraw crashed"),
    // A `std-child` of `stdrules` that panicked (`stdout_reader_gone`: a write to a stdout
    // whose reader is gone must end it quietly with 141, not panic).
    ("std-child", "panicked"),
    // The steps of a start that `supervisor` pays for itself (its handle table, its quotas): with
    // `hog` filling `hogs`, only its leaf's reserve lets them succeed, so a start may fail only
    // where `hogs`' job or the child's pays (`job`, `leaf`, `spawn`).
    ("hogs", "cannot start hogcrash: debug_log"),
    ("hogs", "cannot start hogcrash: derive"),
    ("hogs", "cannot start hogcrash: program"),
    // The polite stop: no line of `stopgone`'s stop names `gone-early`, which ended before it
    // (the two lines `Children::stop_all` logs for a child, and the child's own); `deaf`
    // never answers, and the stopping supervisors exit with 0 only.
    ("stopgone", "stopped gone-early"),
    ("stopgone", "gone-early did not stop"),
    ("gone-early", "stopper gone: stop"),
    ("deaf", "stopper deaf: stop"),
    ("init", "stoptest crashed"),
    ("init", "stopgone crashed"),
];

/// Seconds the services boot may take.
const SERVICES_BOOT_TIMEOUT: u64 = 300;

/// The Kura boot's first boot (phase 10 stage 3, Task 8; stage 2's Task C2 before it): on the
/// new disk `kurafsd` opens the pool and makes root's home, and opens `kurafstest`'s own storage
/// for `init` (Task 11); `kurafstest` writes and syncs its files in its home, then a file in
/// its storage, and finds nothing else of `/var` in its view; then it makes a change it never
/// syncs; QEMU is killed on that line ([`qemu::run_until`] kills it once the script is done):
/// the cut.
const KURA_BOOT_1: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "pool on blk0 at commit",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "homes made: 1",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "storage for kurafstest opened",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "wrote and synced",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "storage written",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "storage alone",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "private clone batch committed",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "uncommitted change made",
    },
];

/// Lines that fail the Kura boot's first boot at once (besides [`SERVICES_FAIL_ON`]): a failed
/// step or start of `kurafstest` (its storage steps are `init`'s); no pool on the disk, a
/// failed commit or any end of `kurafsd`; and its test exit, which is never armed on a disk's
/// first boot (ruling R62).
const KURA_BOOT_1_FAIL_ON: &[(&str, &str)] = &[
    ("kurafstest", "FAILED"),
    ("init", "cannot start kurafstest"),
    KURAFSD_NO_POOL,
    ("kurafsd", " failed: "),
    ("kurafsd", "stopping after commit"),
    ("init", "kurafsd crashed"),
    ("init", "kurafsd ended"),
];

/// The Kura boot's second boot, on the first boot's disk as the cut left it: `kurafsd` opens
/// the pool again with root's home there, and `kurafstest`'s storage (Task 11); `kurafstest`
/// reads everything back and finds the uncommitted change gone, and reads its storage file
/// back, through its view and through its start handle `storage` (before the test stop below,
/// which ends that handle's connection: never racing the restart); it appends to `note` on a file it holds open and syncs, after
/// which `kurafsd` stops (its test argument, ruling R62) and is started again, once; the held
/// file answers an error, and a new open finds the append. `init` held `kurafsd`'s reserve once
/// (plan item 8): its restart takes no new one. Then the open allowance (plan item 7):
/// `kurafstest` holds 256 opens of `note`, the 257th is refused, and once it has closed them
/// all one more open works (`257th refused` comes only then).
const KURA_BOOT_2: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "init",
        text: "kurafsd: reserve held across restarts",
    },
    qemu::Step::Forbid {
        tag: "init",
        text: "kurafsd: reserve held across restarts",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "pool on blk0 at commit",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "storage for kurafstest opened",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "read back passed",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "storage read back",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "storage handle agrees",
    },
    qemu::Step::Expect {
        tag: "kurafsd",
        text: "stopping after commit",
    },
    qemu::Step::Forbid {
        tag: "kurafsd",
        text: "stopping after commit",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "watch reopened after restart",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "old save directory closed",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "restart_seen",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "opens held 256",
    },
    qemu::Step::Expect {
        tag: "kurafstest",
        text: "257th refused",
    },
];

/// Lines that fail the Kura boot's second boot at once (besides [`SERVICES_FAIL_ON`]): a failed
/// step or start of `kurafstest`; a pool served from RAM, a failed commit or a crash of
/// `kurafsd`; files written again, or a home made again, which means the first boot's commit
/// was lost.
const KURA_BOOT_2_FAIL_ON: &[(&str, &str)] = &[
    ("kurafstest", "FAILED"),
    ("init", "cannot start kurafstest"),
    ("kurafstest", "wrote and synced"),
    KURAFSD_NO_POOL,
    ("kurafsd", " failed: "),
    ("init", "kurafsd crashed"),
    ("kurafsd", "homes made"),
];

/// What `kurafstest` writes (plan Task 8): the home it writes in (root's: the volume
/// `home/root`).
const KURAFSTEST_VOLUME: &str = "home/root";
/// The length of its file `data` (stage 2's).
const KURAFSTEST_DATA_LEN: u64 = 200_000;
/// Its file `note` after the first boot's sync, and what the second boot appends.
const KURAFSTEST_NOTE_1: &str = "written on Sumi, boot 1\n";
const KURAFSTEST_NOTE_2: &str = "read back on Sumi, boot 2\n";

/// Byte `i` of `kurafstest`'s file `data` (stage 2's pattern).
fn kurafstest_pattern(i: u64) -> u8 {
    (i.wrapping_mul(31) ^ (i >> 12)) as u8
}

/// The Kura boot (phase 10 stage 3, Task 8; stage 2's Task C2 before it): two boots of the
/// normal kernel with the Kura ramdisk (`image`: `user/testconf/kura.conf`, `kurafsd` and
/// `kurafstest`) on one Kura disk. The first gets a new disk ([`boot_files`], in `place`'s
/// directory) and runs [`KURA_BOOT_1`] to the cut; the second boots from the same disk,
/// untouched in between ([`image::assemble`] writes only the ESP and the firmware's variables),
/// and runs [`KURA_BOOT_2`]. Each `run_until` returns with its QEMU killed and reaped, so once
/// both are done the disk is checked on the Mac ([`kura_disk_differences`]). A copy exercises
/// snapshot retention. A separate boot tests a damaged purge record ([`kura_fence_check`]). `Err` if a boot
/// failed; else what differed on the disk, a line each (none: the boot passed).
fn kura_boot_check(place: &Place, image: &image::Image, name: &str) -> Result<Vec<String>, String> {
    // The one fresh image: neither boot below writes the disk file but QEMU.
    let files = boot_files(place.root, name, image)?;
    let boots = [
        ("boot 1 (write, cut)", KURA_BOOT_1, KURA_BOOT_1_FAIL_ON),
        ("boot 2 (read back)", KURA_BOOT_2, KURA_BOOT_2_FAIL_ON),
    ];
    for (i, (which, script, extra)) in boots.into_iter().enumerate() {
        image::assemble(place.root, image, "", None, &files)?;
        let cmd = qemu::headless_command(place.root, &files, qemu::CORES);
        qemu::run_until(
            cmd,
            script,
            &fail_on(extra),
            false,
            Duration::from_secs(SERVICES_BOOT_TIMEOUT),
            None,
            &place.console,
        )
        .map_err(|e| format!("{which}: {e}"))?;
        if i == 0 {
            kura_snapshot_check(place, image, name, &files)?;
        }
    }
    let differences = kura_disk_differences(&place.root.join(&files.disk));
    if differences.is_empty() {
        kura_fence_check(place, image, name, false)?;
        kura_fence_check(place, image, name, true)?;
    }
    Ok(differences)
}

/// Exercise ordinary guest writes to a saved home. Fork the first boot's
/// powered-off image. The primary recovery test still boots untouched bytes.
fn kura_snapshot_check(
    place: &Place,
    image: &image::Image,
    name: &str,
    source: &Files,
) -> Result<(), String> {
    use sumi_kurafs::{Mode, ROOT_OBJ, SnapshotKind, SnapshotRequest};
    let dir = Path::new(boot_parent(source.guest)).join(format!("{name}-saved"));
    fs::create_dir_all(place.root.join(&dir)).map_err(|e| e.to_string())?;
    let mut files = Files::in_dir(&dir);
    files.guest = source.guest;
    files.cpu = source.cpu;
    let path = place.root.join(&files.disk);
    fs::copy(place.root.join(&source.disk), &path).map_err(|e| e.to_string())?;
    let mut pool = kura::open_pool(&path, Mode::ReadWrite)?;
    // Only the fork used to create a saved view drains work here. The
    // main second boot still receives exactly the crash image.
    if !pool.has_background_work() {
        return Err("interrupted clone left no private work".into());
    }
    for _ in 0..64 {
        if !pool.has_background_work() {
            break;
        }
        pool.commit(kura::now_ns()).map_err(|e| format!("reclaim clone: {e:?}"))?;
    }
    if pool.has_background_work() {
        return Err("interrupted clone did not drain".into());
    }
    let vol = pool
        .volume(KURAFSTEST_VOLUME)
        .map_err(|e| format!("{e:?}"))?
        .ok_or("snapshot boot missing home")?;
    let service = pool
        .volume("service/kurafstest")
        .map_err(|e| format!("{e:?}"))?
        .ok_or("missing kurafstest storage")?;
    let cap = pool.limits(service).map_err(|e| format!("{e:?}"))?.limit;
    if cap != 8 << 20 {
        return Err(format!("kurafstest storage limit {cap}, expected 8 MiB"));
    }
    let now = kura::now_ns();
    let request = SnapshotRequest {
        principal: 0,
        set: kura::snapshot_guid().map_err(|e| format!("set identity: {e:?}"))?,
        members: &[vol],
        kind: SnapshotKind::Manual,
        label: b"before-append",
        utc_ns: Some(now),
        bucket: 0,
    };
    let saved = pool
        .create_snapshot_set(request, now, kura::snapshot_guid)
        .map_err(|e| format!("snapshot: {e:?}"))?;
    let [point] = saved.members.as_slice() else {
        return Err("wrong snapshot count".into());
    };
    drop(pool);
    image::assemble(place.root, image, "", None, &files)?;
    let cmd = qemu::headless_command(place.root, &files, qemu::CORES);
    qemu::run_until(
        cmd,
        KURA_BOOT_2,
        &fail_on(KURA_BOOT_2_FAIL_ON),
        false,
        Duration::from_secs(SERVICES_BOOT_TIMEOUT),
        None,
        &place.console,
    )
    .map_err(|e| format!("snapshot boot: {e}"))?;
    let differences = kura_disk_differences(&path);
    if !differences.is_empty() {
        return Err(format!("snapshot boot live files: {differences:?}"));
    }
    let mut pool = kura::open_pool(&path, Mode::ReadOnly)?;
    let reader = pool
        .open_snapshot(*point)
        .map_err(|e| format!("open snapshot: {e:?}"))?;
    let obj = pool
        .snapshot_lookup(&reader, ROOT_OBJ, b"note")
        .map_err(|e| format!("saved directory: {e:?}"))?
        .ok_or("missing saved note")?;
    let mut bytes = vec![0; KURAFSTEST_NOTE_1.len() + 1];
    let len = pool
        .snapshot_read(&reader, obj, 0, &mut bytes)
        .map_err(|e| format!("saved note: {e:?}"))?;
    if bytes.get(..len) != Some(KURAFSTEST_NOTE_1.as_bytes()) {
        return Err("the guest append changed the saved note".into());
    }
    Ok(())
}

/// Host and guest must refuse the same torn maintenance record before any
/// repair. Use a separate disposable disk so the two-boot result stays intact.
fn kura_fence_check(
    place: &Place,
    image: &image::Image,
    name: &str,
    rear: bool,
) -> Result<(), String> {
    use sumi_kurafs::{BLOCK, Disk, format::history::fence_blocks, gpt};
    let suffix = if rear { "fenced-rear" } else { "fenced" };
    let files = boot_files(place.root, &format!("{name}-{suffix}"), image)?;
    image::assemble(place.root, image, "", None, &files)?;
    let path = place.root.join(&files.disk);
    let mut disk = kura::FileDisk::open(&path, true)?;
    let (start, len) = gpt::find(&mut disk, &gpt::KURA_POOL_TYPE)
        .map_err(|e| format!("test GPT: {e:?}"))?
        .ok_or("missing Kura partition")?;
    let [first, last] = fence_blocks(len / BLOCK as u64);
    let at = if rear { last } else { first };
    let offset = start + at * BLOCK as u64;
    let mut broken = [0; BLOCK];
    if rear {
        disk.read(offset, &mut broken)
            .map_err(|e| format!("read test fence: {e:?}"))?;
        broken[32] ^= 1;
    }
    disk.write(offset, &broken)
        .and_then(|()| disk.flush())
        .map_err(|e| format!("damage test fence: {e:?}"))?;
    drop(disk);
    let before = fs::read(&path).map_err(|e| e.to_string())?;
    let reason = format!("Damaged(Damage {{ addr: {at},");
    match kura::check_image(&path) {
        Err(e) if e.contains(&reason) => {}
        other => return Err(format!("host did not refuse the damaged fence: {other:?}")),
    }
    let cmd = qemu::headless_command(place.root, &files, qemu::CORES);
    qemu::run_until(
        cmd,
        &[qemu::Step::Seen {
            tag: "kurafsd",
            text: &format!("blk0: pool: {reason}"),
        }],
        &fail_on(&[
            KURAFSD_NO_POOL,
            ("kurafsd", "pool on blk0 at commit"),
            ("kurafsd", "serving /sys"),
        ]),
        false,
        Duration::from_secs(SERVICES_BOOT_TIMEOUT),
        None,
        &place.console,
    )
    .map_err(|e| format!("fenced Kura boot: {e}"))?;
    let mut disk = kura::FileDisk::open(&path, false)?;
    let mut buf = vec![0; 1 << 20];
    if disk.size() != before.len() as u64 {
        return Err("fenced disk size changed".into());
    }
    for (i, want) in before.chunks(buf.len()).enumerate() {
        let off = (i * buf.len()) as u64;
        let got = &mut buf[..want.len()];
        disk.read(off, got)
            .map_err(|e| format!("read fenced disk: {e:?}"))?;
        if got != want {
            return Err(format!("fenced disk changed in region starting at {off}"));
        }
    }
    Ok(())
}

/// What `kurafstest`'s two boots should leave on the Kura disk at `path`, checked read-only on
/// the Mac: the pool checks clean ([`kura::check_image`]); volume [`KURAFSTEST_VOLUME`] holds
/// `data`, exactly [`KURAFSTEST_DATA_LEN`] bytes of [`kurafstest_pattern`], and `note`,
/// exactly [`KURAFSTEST_NOTE_1`] then [`KURAFSTEST_NOTE_2`]; and no `uncommitted`. Each
/// difference is a line.
fn kura_disk_differences(path: &Path) -> Vec<String> {
    use sumi_kurafs::{Mode, ROOT_OBJ};
    let mut differences = Vec::new();
    match kura::check_image(path) {
        Ok(report) if report.is_clean() => {}
        Ok(report) => differences.push(format!("the check is not clean: {report:?}")),
        Err(e) => differences.push(format!("the check failed: {e}")),
    }
    let mut pool = match kura::open_pool(path, Mode::ReadOnly) {
        Ok(pool) => pool,
        Err(e) => {
            differences.push(e.to_string());
            return differences;
        }
    };
    let vol = match pool.volume(KURAFSTEST_VOLUME) {
        Ok(Some(vol)) => vol,
        Ok(None) => {
            differences.push(format!("no volume {KURAFSTEST_VOLUME}"));
            return differences;
        }
        Err(e) => {
            differences.push(format!("volume {KURAFSTEST_VOLUME}: {e:?}"));
            return differences;
        }
    };
    // A file's whole contents (one byte past `len` asked for, to see a longer file).
    let mut contents = |name: &str, len: usize| -> Result<Vec<u8>, String> {
        let obj = match pool.lookup(vol, ROOT_OBJ, name.as_bytes()) {
            Ok(Some(obj)) => obj,
            Ok(None) => return Err(format!("no file {name}")),
            Err(e) => return Err(format!("lookup of {name}: {e:?}")),
        };
        let mut buf = vec![0u8; len + 1];
        let n = pool
            .read(vol, obj, 0, &mut buf)
            .map_err(|e| format!("read of {name}: {e:?}"))?;
        buf.truncate(n);
        Ok(buf)
    };
    let want: Vec<u8> = (0..KURAFSTEST_DATA_LEN).map(kurafstest_pattern).collect();
    match contents("data", want.len()) {
        Ok(data) if data.len() != want.len() => differences.push(format!(
            "data is {} bytes, not {KURAFSTEST_DATA_LEN}",
            data.len()
        )),
        Ok(data) => {
            if let Some(at) = data.iter().zip(&want).position(|(a, b)| a != b) {
                differences.push(format!("data differs at {at}"));
            }
        }
        Err(e) => differences.push(e),
    }
    let note = format!("{KURAFSTEST_NOTE_1}{KURAFSTEST_NOTE_2}");
    match contents("note", note.len()) {
        Ok(got) if got == note.as_bytes() => {}
        Ok(got) => differences.push(format!(
            "note is {:?}, not {note:?}",
            String::from_utf8_lossy(&got)
        )),
        Err(e) => differences.push(e),
    }
    match pool.lookup(vol, ROOT_OBJ, b"interrupted") {
        Ok(None) => {}
        other => differences.push(format!("private clone exposed after restart: {other:?}")),
    }
    match pool.lookup(vol, ROOT_OBJ, b"uncommitted") {
        Ok(None) => {}
        Ok(Some(_)) => differences.push("the uncommitted change survived the cut".into()),
        Err(e) => differences.push(format!("lookup of uncommitted: {e:?}")),
    }
    differences
}

/// The services boot's QEMU monitor socket (for `Step::Monitor`), in its boot directory.
const MONITOR_SOCKET: &str = "mon.sock";

/// Boots the normal kernel with the test ramdisk (`image`: `user/testconf/services.conf` and
/// the test services) in `place` with a fresh disk, and checks [`SERVICES_BOOT`].
fn services_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    image::assemble(place.root, image, "", None, &place.files)?;
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, SERVICES_BOOT),
        &fail_on(SERVICES_BOOT_FAIL_ON),
        false,
        Duration::from_secs(SERVICES_BOOT_TIMEOUT),
        Some(&monitor),
        &place.console,
    )
}

/// The consoles boot's script (plan 7c Tasks 4 and 5): `dispd` claims the screen at 1920×1200
/// and opens the keyboard; the five consoles attach, `markcheck` finds that a screen connection
/// cannot set a mark and that the marks connection is not in its view, and `termtest` marks
/// console 2's screen with the ticket console 2 handed over, and not with a wrong one
/// (invariant D8). Once console 2 is attached, Ctrl+Alt+F2 shows it, and the framebuffer then
/// holds its buffer (ruling H6).
/// On console 2 `rawcrash` is in front in raw mode: Ctrl+C reaches it as a byte, not as an
/// event (D9), it crashes, and console 2 restores the terminal (D10). Then `termtest`'s own
/// job reads the line typed (cooked mode), and Ctrl+C is an event on the session. Switching to
/// console 1 and back shows each console's buffer.
/// Ctrl+Alt+F11 (`test_crash_key`) makes `dispd` fault with its framebuffer mapping live
/// (ruling H7): the kernel takes the screen back, `init` restarts `dispd`, which claims the
/// screen again, and console 1, attached again, is shown (spec §21; invariant B12).
/// Then console 3 borrows the whole screen (plan 7c Task 7): after Ctrl+C there, `termtest`
/// runs `borrowtest present`, whose 320×200 picture is ×6 on the 1920×1200 screen; switching
/// away loses it and back regains it; Ctrl+Alt+Backspace takes it back (the session gets an
/// interrupt) and console 3's own buffer is shown. `borrowtest crash` crashes mid-frame: its
/// channels close and the console is shown again (spec §21; invariant D11). `borrowtest stuck`
/// never presents: the user can still switch away and back and take the screen back (Review
/// Focus 4).
const CONSOLES_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "fb",
        text: MEASURE_FB_LINE,
    },
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen 1920x1200",
    },
    // Keys typed before `dispd` reads the keyboard would be lost.
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open",
    },
    // Console 2 is attached and has handed over its session long before the first switch to it
    // (both are `Seen` steps: the F12 steps below wait for the log screen's warning, two
    // seconds after boot, and these lines come sooner), so the switch itself (`Front`, then
    // its whole-screen damage) is what is checked: a screen attached while in front is
    // checked too, and would hide a switch that does not work.
    qemu::Step::Seen {
        tag: "console2",
        text: "attached 2",
    },
    qemu::Step::Seen {
        tag: "logscreen",
        text: "attached 12",
    },
    qemu::Step::Seen {
        tag: "console1",
        text: "attached 1",
    },
    qemu::Step::Seen {
        tag: "console3",
        text: "attached 3",
    },
    qemu::Step::Seen {
        tag: "console4",
        text: "attached 4",
    },
    qemu::Step::Seen {
        tag: "console5",
        text: "attached 5",
    },
    qemu::Step::Seen {
        tag: "markcheck",
        text: "mark refused",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "marked screen 2",
    },
    qemu::Step::Seen {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "wrong ticket refused",
    },
    // `rawcrash` runs only once console 2 has handed over its session, after it attached.
    qemu::Step::Seen {
        tag: "rawcrash",
        text: "ready",
    },
    // `/svc/log`, read by `termtest` (it logs these once the log screen has read the boot).
    qemu::Step::Seen {
        tag: "termtest",
        text: "log has devd",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "panic report readable",
    },
    // The log screen (plan 7c Task 6). `warner` logs a warning two seconds in: the screen counts
    // it (`unseen N`), switching to F12 shows it and the count returns to 0 (`log seen`: ruling
    // H9; `Expect` texts are substrings, and every warning of the boot counts, so only the
    // change after the warner's record is waited for).
    qemu::Step::Expect {
        tag: "warner",
        text: "something to see",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "unseen ",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f12"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 12 matches its buffer",
    },
    // `Seen`: the count goes to 0 when `Front` arrives, before the screen has drawn and
    // `dispd` has checked its copy, so the line comes first or after, never lost.
    qemu::Step::Seen {
        tag: "dispd",
        text: "log seen",
    },
    // Review Focus 5, `log_flood`: `warnerflood` logs 10 000 lines in bursts, far more
    // than the kernel's ring holds. Once it starts, F1 and F12 again: the screen must have
    // kept up (its buffer is drawn and shown) within 10 seconds.
    qemu::Step::Expect {
        tag: "warnerflood",
        text: "flood 1",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f1"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f12"),
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 12 matches its buffer",
    },
    // The flood outlasts the switches (about 9 s in ten bursts, so a slow host's switches
    // still land inside it): a screen that reads a record per wake, draws per record or
    // starves its input does not get here in time.
    qemu::Step::Expect {
        tag: "warnerflood",
        text: "flood done",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    // Raw mode: Ctrl+C is a byte for `rawcrash` (an event now fails `termtest`).
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "rawcrash",
        text: "read 0x03",
    },
    qemu::Step::Expect {
        tag: "termtest",
        text: "job 1 ended",
    },
    qemu::Step::Seen {
        tag: "console2",
        text: "terminal restored (job 1 ended)",
    },
    // Plan 7e Task 3: `rawcrash`'s `tty` was a second connection to job 1 (`ConnectJob`).
    qemu::Step::Seen {
        tag: "termtest",
        text: "second connection to job 1",
    },
    // The cooked job is in front before the keys, so that they are its line.
    qemu::Step::Expect {
        tag: "termtest",
        text: "job 2 reads a line",
    },
    qemu::Step::Monitor("sendkey h"),
    qemu::Step::Monitor("sendkey i"),
    qemu::Step::Monitor("sendkey ret"),
    qemu::Step::Expect {
        tag: "termtest",
        text: "line \"hi\"",
    },
    // Twice the most history a console keeps, as wide as the screen, then lines with a mark on
    // every cell and some with an underline colour, a hyperlink and a pushed title on every
    // character: console 2 takes it all (its cursor report follows the flood) and stays within
    // its memory (no crash; the switches below find it attached and drawing).
    qemu::Step::Expect {
        tag: "termtest",
        text: "flood of 20000 lines and 4000 marked lines shown",
    },
    // Cooked mode with keys as events: Ctrl+C is an event on the session.
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "termtest",
        text: "event interrupt on 2",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f1"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f11"),
    qemu::Step::Expect {
        tag: "fb",
        text: "display manager ended",
    },
    qemu::Step::Expect {
        tag: "init",
        text: "dispd crashed",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    // Borrowing the whole screen (plan 7c Task 7). Console 3, attached again, is shown (by the
    // switch, or by its attach while in front); then Ctrl+C there is `termtest`'s go.
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "termtest",
        text: "borrowing on 3",
    },
    // `present`: 320×200 is ×6 at 1920×1200, edge to edge, the row hidden.
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3: 320x200 x 6,6",
    },
    qemu::Step::Expect {
        tag: "borrowtest",
        text: "presenting",
    },
    // Away and back: `LOST`, then `REGAINED` (`Seen`: the borrower logs them when it reads
    // them, before or after `dispd`'s lines).
    qemu::Step::Monitor("sendkey ctrl-alt-f1"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    qemu::Step::Seen {
        tag: "borrowtest",
        text: "lost",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Seen {
        tag: "borrowtest",
        text: "regained",
    },
    // Taken back: `dispd` shows console 3's own buffer, untouched by the borrow; the session
    // gets an interrupt, on which `termtest` kills the job (usually before the borrower has
    // read its channel's close, so its own `borrow ended` is not waited for).
    qemu::Step::Monitor("sendkey ctrl-alt-backspace"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3 ended (taken back)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "event interrupt on 3",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "job 1 on 3 ended",
    },
    // `crash`: killed mid-frame, its channels close, and the console comes back (D11).
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3: 320x200 x 6,6",
    },
    // The cause is not matched: the kernel drops the killed job's handles in one go, so
    // `consoled` may see the job end and end the borrow ("ended by the console") before
    // `dispd` sees the borrow channels close ("channels closed"). Either way the borrow ends;
    // the next step, the console's own buffer in front again, is what proves D11.
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3 ended (",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Seen {
        tag: "borrowtest",
        text: "crashing mid-frame",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "job 2 on 3 ended",
    },
    // `stuck` (Review Focus 4): it never presents and reads nothing, yet the switch keys work
    // and Ctrl+Alt+Backspace takes the screen back; the interrupt then kills its job.
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3: 320x200 x 6,6",
    },
    qemu::Step::Expect {
        tag: "borrowtest",
        text: "stuck",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f1"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Monitor("sendkey ctrl-alt-backspace"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 3 ended (taken back)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Seen {
        tag: "termtest",
        text: "job 3 on 3 ended",
    },
];

/// Lines that fail the consoles boot at once (besides [`SERVICES_FAIL_ON`]): a copy that does
/// not show its screen, a check `markcheck`, `termtest`, `rawcrash` or `borrowtest` failed (an
/// event while raw mode is in force among them), a borrowed buffer `dispd` could not read,
/// `dispd` ending other than by the crash key (a panic, or an exit), `termtest` crashing, and
/// anything not started, given up on or crashed below `consoles`.
const CONSOLES_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("dispd", "does not match"),
    ("dispd", "panicked"),
    ("init", "dispd crashed (exited"),
    ("init", "devd crashed"),
    ("init", "consoles crashed"),
    ("init", "termtest crashed"),
    ("markcheck", "FAILED"),
    ("termtest", "FAILED"),
    ("rawcrash", "FAILED"),
    ("borrowtest", "FAILED"),
    ("dispd", "cannot read its buffer"),
    ("init", "logscreen crashed"),
    ("consoles", " crashed ("),
    ("", "cannot start "),
    ("", "gave up on "),
];

/// Seconds the consoles boot may take.
const CONSOLES_BOOT_TIMEOUT: u64 = 240;

/// The display mode each services boot asks Limine for (the resolution hook, ruling H1): the
/// consoles and login boots run at the size the consoles are designed for,
/// [`MEASURE_RESOLUTION`] (ruling K8); the others keep the firmware's ([`FIRMWARE_FB`]).
fn services_resolution(ramdisk: image::Ramdisk) -> Option<image::Resolution> {
    matches!(ramdisk, image::Ramdisk::Consoles | image::Ramdisk::Login)
        .then_some(MEASURE_RESOLUTION)
}

/// Boots the normal kernel with the consoles ramdisk (`image`: `user/testconf/consoles.conf`,
/// `user/testconf/console.conf` and the test programs) at 1920×1200 in `place`, with a QEMU
/// monitor, and checks [`CONSOLES_BOOT`].
fn consoles_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    let resolution = services_resolution(image::Ramdisk::Consoles);
    image::assemble(place.root, image, "", resolution, &place.files)?;
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, CONSOLES_BOOT),
        &fail_on(CONSOLES_BOOT_FAIL_ON),
        false,
        Duration::from_secs(CONSOLES_BOOT_TIMEOUT),
        Some(&monitor),
        &place.console,
    )
}

/// The frames the root job has at least in the login boot and in the shipped configuration's
/// (the `root job: 56 MiB kernel heap, N frames` line): `ROOT_FRAMES` in
/// crates/sumi-config/src/tests.rs, which `reserves_fit` and `consoles_fit_the_memory` check
/// the configurations against. The two are the same number
/// (`the_root_frames_floor_is_the_configs_number` compares them); `ROOT_FRAMES`' comment says
/// how it is chosen and what to do when a boot shows fewer.
///
/// The desktops' boots have a floor of their own (`image::desktop_floor`), and so has the Doom
/// boot ([`DOOM_ROOT_FRAMES_FLOOR`]).
const ROOT_FRAMES_FLOOR: u64 = 236_000;

/// The step of a boot that checks [`ROOT_FRAMES_FLOOR`]. The kernel logs the line before the
/// ramdisk's.
const ROOT_FRAMES_ENOUGH: qemu::Step = qemu::Step::ExpectAtLeast {
    tag: "job",
    text: "kernel heap,",
    min: ROOT_FRAMES_FLOOR,
    warn: None,
};

/// The frames the root job has at least in the Doom boot (the login image with Doom and the
/// owner's WAD added; `doom_boot_script`'s first step after the password check, on the same
/// `root job: 56 MiB kernel heap, N frames` line as [`ROOT_FRAMES_FLOOR`]'s). It is below that
/// floor on purpose: the Doom files cost the root about 1 150 frames.
///
/// An estimate until the owner runs `cargo xtask doom-boot` from a checkout with Doom: the login
/// boot's 238 187 frames on x86 (measured), less 1 152 for the Doom files, is 237 035. The floor
/// leaves 2 035 of them for the images to grow. When the boot shows fewer than the floor, do as
/// `ROOT_FRAMES`' comment says; this number moves alone.
const DOOM_ROOT_FRAMES_FLOOR: u64 = 235_000;

/// What `checker` logs once it has read the boot module's installation pin with the strict
/// reader (KuraFS 6M-1b; user-std/checker): the architecture's name follows.
const INSTALL_PIN_PARSES: &str = "install pin parses: arch ";

/// The login boot's script (plan 7d; ruling K8). `accountd` loads the test fixture's accounts
/// (`user/testconf/accounts`: root, `test`, `guest` and Fude's `shelltest`, which the fude
/// boots log in, [`FUDE_BOOTS`]), `kurafsd` makes their homes (`ramfsd` serves `/tmp`), and
/// `verifytest` checks `test`'s password right (uid 1000) and wrong (`AccessDenied`) on the
/// verify connection and finds the hash file nowhere under `/boot` (invariant A1). The
/// fixture's password appears in no line of the boot (A1, ruling T4-I1).
///
/// Then the login service (plan 7d Task 4): each console hands its session to `logind`, whose
/// dialogue marks its screen `login` (invariant D8) before the prompt. On console 2 a wrong
/// password prints `login incorrect` no sooner than 2 s after Return, and the password typed
/// as the name is logged as `unknown user` (ruling T4-I1); the right one starts
/// `test`'s session (`test logged in on 2 (session 1)`), whose screen is marked `none` and
/// shows the user. In it, `sessiontest` (the fixture's shell; what it answers reaches the log
/// through `checker`) shows the start-up environment, finds no log handle (invariant A4) and
/// no right to start an app (A5), and runs `stdfs` (plan 7d Task 3); a fake prompt from the
/// session gets no mark (Review Focus 3: `screen 2 mark login` fails the boot from the user's
/// line until the shell crashes). Ctrl+Alt+F11 crashes `dispd` (`test_crash_key`): the consoles
/// attach again with new tickets and hand them to `logind`, which sets the mark and the user
/// again (ruling K20). On console 3 `guest` logs in, fills its quarter of `ramfsd` (`filler`,
/// Review Focus 5 `ramfs_user_limit`) and is refused `CHANGE_OWN` with a wrong old password
/// (ruling K13); `stdfs after` then writes as `test`. Nothing in a session wrote to the system
/// log (`no session records`). Last, `test`'s shell crashes holding console 2 in raw mode, then
/// (after a second login) borrowing its screen: each time its session ends and the login
/// prompt comes back, marked, and reads the next login's lines in canonical mode (Review
/// Focus 2, ruling T4-I4).
///
/// The privilege service's cases and the password prompt's idle timeout are
/// [`LOGIN_ADMIN_BOOT`]'s (phase 7.6 Task 8, spec §5.8: the login boot split).
///
/// Each password check of a login logs `accountd  verify took N ms`: N over 2000 fails the
/// boot, over 800 is a warning (ruling T2-I2).
const LOGIN_BOOT: &[qemu::Step] = &[
    // Invariant A1 (ruling T4-I1): the fixture's password is in no line of the boot, whatever
    // is typed where.
    qemu::Step::Forbid {
        tag: "",
        text: "sumi-test-password",
    },
    // Phase 7.7 pre-flight amendment A4: the root job has at least the frames the reserves
    // are checked against, so a stale number there fails the suite.
    ROOT_FRAMES_ENOUGH,
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    // Phase 7.8 Task 1 (pre-flight A7): `init` logs the root job's usage, the measure of the
    // room under the root's cap now that the login room line tops out at 4 MiB.
    qemu::Step::Seen {
        tag: "init",
        text: "root job uses ",
    },
    // Final review I1, re-review N2: a slot a console, each holding a session's start
    // (`logind`'s `make_slots`); failing to make them fails the boot (`LOGIN_BOOT_FAIL_ON`).
    qemu::Step::Seen {
        tag: "logind",
        text: "5 session slots reserved",
    },
    // Phase 12 part A: `clockd` has set the kernel's clock, which every program reads.
    DATE_SET,
    qemu::Step::Seen {
        tag: "accountd",
        text: "4 users, 5 groups (from storage)",
    },
    // `/sys` and `/bin`, which the sessions' views keep, from the sealed volume `sys` (phase
    // 10 stage 4, Task 7; the system image's file service before, phase 7.7 Task 3).
    KURAFSD_SERVING,
    // The second stage from `/sys` (Task 9): the services, the consoles, `checker` and
    // `verifytest`.
    qemu::Step::Seen {
        tag: "init",
        text: LOGIN_SECOND_STAGE,
    },
    // KuraFS 6M-1b (invariant K-R1): the boot module carries its installation pin, and
    // `checker` reads it with the strict reader (a missing or malformed pin logs `FAILED`).
    qemu::Step::Seen {
        tag: "checker",
        text: INSTALL_PIN_PARSES,
    },
    // Plan 7d Task 3: homes for root, `test`, `guest` and `shelltest` (plan 7e, ruling L24),
    // on Kura since phase 10 stage 3 (Task 10); `ramfsd` keeps `/tmp`.
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "homes made: 4",
    },
    qemu::Step::Seen {
        tag: "ramfsd",
        text: "/tmp: 61 MiB and at most 41615 files per user",
    },
    // Plan 7d Task 2: the verify connection, and the hash file hidden.
    qemu::Step::Seen {
        tag: "verifytest",
        text: "verify ok uid 1000",
    },
    qemu::Step::Seen {
        tag: "verifytest",
        text: "verify denied",
    },
    qemu::Step::Seen {
        tag: "verifytest",
        text: "hashes hidden",
    },
    // Phase 11 milestone 2, Task 10: `netd`'s lease and `netcheck` (only this boot of the
    // login image has the forwards it uses: `login_boot_check`).
    NETD_LEASE,
    NETCHECK,
    // Phase 11 milestone 3, Task 9: `dnsd`, its fake server and its check.
    DNSD_SERVING,
    DNSFAKE_READY,
    DNSCHECK,
    // Phase 11 milestone 5, Task 4: `std::net`.
    STDNET,
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen 1920x1200",
    },
    // Keys typed before `dispd` reads the keyboard would be lost.
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open",
    },
    // Ruling K21: each console attached, under its service name.
    qemu::Step::Seen {
        tag: "console1",
        text: "attached 1",
    },
    qemu::Step::Seen {
        tag: "console2",
        text: "attached 2",
    },
    qemu::Step::Seen {
        tag: "console3",
        text: "attached 3",
    },
    qemu::Step::Seen {
        tag: "console4",
        text: "attached 4",
    },
    qemu::Step::Seen {
        tag: "console5",
        text: "attached 5",
    },
    // The dialogue on console 2 holds its input (D8: the mark before the prompt); it may come
    // before the keyboard opens, and must come before the typing (ruling K21).
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 3 mark login",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    // A wrong password: `login incorrect` no sooner than 2 s after its Return (decided; spec
    // §21 "wrong password delay").
    qemu::Step::Type("test\n"),
    qemu::Step::Type("wrong\n"),
    qemu::Step::NotWithin(2),
    qemu::Step::Expect {
        tag: "logind",
        text: "login incorrect for test on 2",
    },
    // Ruling T4-I1: a password typed as the name is never logged; a name with no account is
    // `unknown user`.
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Type("x\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "login incorrect for unknown user on 2",
    },
    qemu::Step::Type("test\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    // Ruling T4-I2: the session's app, from its probe's stamp (`SESSION_OF`), is known before
    // the shell starts.
    qemu::Step::Expect {
        tag: "logind",
        text: "session 1 is app ",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "test logged in on 2 (session 1)",
    },
    // The mark goes before the shell starts, the user after.
    qemu::Step::Seen {
        tag: "dispd",
        text: "screen 2 mark none",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 user test",
    },
    // Review Focus 3: nothing in the session marks the screen (until its shell crashes).
    qemu::Step::Forbid {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    // Phase 11 milestone 5, Task 4: `stdnet` is done before the network goes.
    STDNET_OVER[0],
    STDNET_OVER[1],
    // Phase 11 milestone 3, Task 9 (ruling R1): the driver restart under `netcheck`'s
    // transfer, typed in `test`'s new session ([`NETCHECK_RESTART`]).
    NETCHECK_RESTART[0],
    NETCHECK_RESTART[1],
    NETCHECK_RESTART[2],
    NETCHECK_RESTART[3],
    NETCHECK_RESTART[4],
    NETCHECK_RESTART[5],
    NETCHECK_RESTART[6],
    qemu::Step::Type("env\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "HOME=/home/test",
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "PATH=/bin",
    },
    // Phase 7.7 Task 4: the test user's shell is the image's `/bin/sessiontest`.
    qemu::Step::Seen {
        tag: "checker",
        text: "SHELL=/bin/sessiontest",
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "TERM=xterm-256color",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "cwd /home/test",
    },
    // Invariant A4: no log handle in a session.
    qemu::Step::Type("log\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "no log handle",
    },
    // Invariant A5: a session is one app; its shell cannot start another.
    qemu::Step::Type("app\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "no app right",
    },
    // Plan 7d Task 3: `std` writes files as `test` under /home/test and /tmp, and is refused
    // `guest`'s home and /boot (invariant F1). Phase 7.7 Task 3: the system image in a
    // session's view: `/sys` and `/bin` read, never written (invariant N11); a `Stat`'s ids
    // name the file (P8); a file's object is read-only (N11, M12): since phase 10 stage 4
    // (Task 7) the frozen version `kurafsd` holds of a file of the sealed volume `sys`.
    qemu::Step::Type("stdfs\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  sys_tree passed",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  sys_read_only passed",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  sys_ids passed",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  sys_slice passed",
    },
    // Phase 10 stage 4, Task 7 (P8; Review Focus 2): `/bin/ls` and `/sys/bin/ls` are one file
    // of the volume `sys`, one version.
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  bin_and_sys_bin_agree passed",
    },
    // Phase 7.8 Task 5 (invariants F1, F2, J13; Review Focus 3 and 5): `ramfsd` hands out no
    // file as an object (`GetSlice` and `GetVmo` stay `UNSUPPORTED`), but a frozen snapshot
    // of one whose execute bit the session has (`GetSnapshot`): exactly the frozen rights,
    // never written, the file then zeros to the page's end, charged to the asker's quota
    // while it lives; without the bit `ACCESS_DENIED` and `Command` is `PermissionDenied`; a
    // file of five bytes and an empty one are refused at the start with nothing kept.
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  tmp_snapshot_rules passed",
    },
    // Phase 7.7 Task 5: `Command` starts a program of the system image from its file
    // itself (its code shared, not copied), by path and through `PATH`.
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  sys_start passed",
    },
    // Phase 7.8 Task 5 (Review Focus 4): a copy in `/tmp` with its bit runs from a snapshot,
    // and five starts give back all they took (the measured cost is printed before).
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  tmp_start passed",
    },
    // Phase 10 stage 4 Task 5 (R88; Review Focus 1): a program in a home runs from one
    // frozen version that `kurafsd` pays for, shared by every start (no quota of the asker's
    // is charged); a held version keeps the old bytes once the file is written again, and
    // the next start gets the new ones.
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  snapshot_shared passed",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  snapshot_new_version passed",
    },
    // Task 5: `/usr` (with its four directories) and `/applications` are `kurafsd`'s
    // volumes; `/usr/bin` is root's, `0o755`, so a plain user makes nothing in it (F1).
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  usr_is_there passed",
    },
    // Phase 7.8 Task 10 (spec §6's measurements): one compile with `tcc`, in a job of its
    // own; what it took is printed before (`tcc_cost: N ms, …`), not asserted.
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  tcc_cost passed",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  all passed",
    },
    // Review Focus 3 `fake_prompt_has_no_mark`: a fake prompt in front, away and back.
    qemu::Step::Type("fake\n"),
    qemu::Step::Monitor("sendkey ctrl-alt-f1"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 1 matches its buffer",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("x\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fake ended",
    },
    // Ruling K20: `dispd` crashes (Ctrl+Alt+F11) and comes back; each console attaches again
    // and hands its new ticket to `logind`, which marks console 2's screen and shows its user
    // again (and never marks it `login`: the window above is still open).
    qemu::Step::Monitor("sendkey ctrl-alt-f11"),
    qemu::Step::Expect {
        tag: "init",
        text: "dispd crashed",
    },
    // Console 3's dialogue gets its mark back from the new `dispd` (task 4 review M10).
    qemu::Step::SeenAfter {
        tag: "dispd",
        text: "screen 3 mark login",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen",
    },
    // It opens the keyboard before it serves the screens again.
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 user test",
    },
    qemu::Step::Seen {
        tag: "console2",
        text: "new ticket handed to /admin/login",
    },
    // Console 3's dialogue has its mark again before anyone types there.
    qemu::Step::Await {
        tag: "console3",
        text: "new ticket handed to /admin/login",
    },
    // `guest` on console 3 (Review Focus 5 `ramfs_user_limit`, ruling K13).
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Type("guest\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "session 2 is app ",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "guest logged in on 3 (session 2)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 3 user guest",
    },
    // Invariant F2: `guest` fills its quarter (61 MiB of `ramfsd`'s 244 here, ruling T6-NC1)
    // and is refused there, by the quota and not the machine: `ramfsd`'s heap can still grow
    // then (at least 1 MiB; under 2 MiB a warning: lower its cap in login.conf again).
    qemu::Step::Type("filler\n"),
    qemu::Step::ExpectAtLeast {
        tag: "ramfsd",
        text: "uid 1001 is out of room; the heap can grow",
        min: 1024,
        warn: Some(2048),
    },
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "filler  stopped at",
        max: 61,
        warn: None,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "filler ended (exit code: 0)",
    },
    // Ruling K13: `CHANGE_OWN` with a wrong old password, through the rate limit.
    qemu::Step::Type("changeown\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "change_own denied",
    },
    // `test` still writes, and cannot remove `guest`'s file from /tmp (the sticky bit).
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("stdfs after\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "stdfs  wrote after filler",
    },
    // Spec §21 "F12 sees a system log line and not a session's": nothing of the sessions in
    // the log, which has `logind`'s line (`checker` checks both).
    qemu::Step::Type("logcheck\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "no session records",
    },
    // Review Focus 2 `shell_crash_returns_login` (ruling T4-I4): the shell crashes while it
    // holds the console in raw mode; the session ends, the console hangs up and the login
    // prompt comes back, marked, and reads a typed line in canonical mode: a second login.
    qemu::Step::Allow {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Type("crash raw\n"),
    // `checker` looks every 200 ms: the answer may come after the session's end.
    qemu::Step::Seen {
        tag: "checker",
        text: "raw set",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "session 1 ended",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Type("test\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "test logged in on 2 (session 3)",
    },
    // The same while it borrows the screen: the borrow ends with it.
    qemu::Step::Type("crash borrow\n"),
    // `checker` looks every 200 ms: the answer may come after the session's end.
    qemu::Step::Seen {
        tag: "checker",
        text: "borrowing",
    },
    qemu::Step::Seen {
        tag: "dispd",
        text: "borrow on 2 ended",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "session 3 ended",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Type("test\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "test logged in on 2 (session 4)",
    },
];

/// The `login-admin` boot (phase 7.6 Task 8, spec §5.8: the login boot split, as the follow-ups
/// proposed): the login image, `test` (an admin) logged in on console 2 and `guest` on 3, each
/// at its `sessiontest` prompt, and the login boot's privilege cases, moved as they were.
///
/// The privilege service (plan 7d Task 5): from `test`'s session on 2, `devctl restart i8042`
/// waits 5 s while console 3 is brought in front, and the admin box goes on 2 (Review Focus 4),
/// marked `admin`; typed into on 2, it grants one restart of i8042 (ruling K23); a second
/// `RESTART` on a grant is refused (A6), now on `rtc` (`sessiontest grant2 rtc`: nothing waits
/// for the keyboard's restart); `guest` is refused by the policy with no box; a box `fakebox`
/// paints in a borrowed screen vanishes on Ctrl+Alt+Backspace, while `dispd`'s, asked for by
/// `sudo` under it, stays (A7) until Esc cancels it; `sudo` granted runs its program as root;
/// and a `sudo` killed while its box is up withdraws its request (ruling T5-I1).
///
/// Last, phase 7.6 Task 7 (i1): the password prompt on console 5 gives up after 5 s of
/// nothing (`password_idle = 5` in `user/testconf/login.conf`).
///
/// Each password check of a login logs `accountd  verify took N ms`: N over 2000 fails the
/// boot, over 800 is a warning (ruling T2-I2).
const LOGIN_ADMIN_BOOT: &[qemu::Step] = &[
    // Invariant A1 (ruling T4-I1): the fixture's password is in no line of the boot.
    qemu::Step::Forbid {
        tag: "",
        text: "sumi-test-password",
    },
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    qemu::Step::Seen {
        tag: "logind",
        text: "5 session slots reserved",
    },
    qemu::Step::Seen {
        tag: "accountd",
        text: "4 users, 5 groups (from storage)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen 1920x1200",
    },
    // Keys typed before `dispd` reads the keyboard would be lost.
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open",
    },
    qemu::Step::Seen {
        tag: "console2",
        text: "attached 2",
    },
    qemu::Step::Seen {
        tag: "console3",
        text: "attached 3",
    },
    qemu::Step::Seen {
        tag: "console5",
        text: "attached 5",
    },
    // Each dialogue holds its input before its console is typed on (D8, ruling K21).
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 3 mark login",
    },
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 5 mark login",
    },
    // `test`, an admin, on console 2: the requester below.
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("test\n"),
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "test logged in on 2 (session 1)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 user test",
    },
    // `guest`, in no group the policy names, on console 3: refused below.
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Type("guest\n"),
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "guest logged in on 3 (session 2)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 3 user guest",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    // Plan 7d Task 5 (Review Focus 4 `prompt_on_requesters_screen`): `test` asks to restart
    // i8042 from its session on 2 while console 3 is in front: the admin box goes on 2, marks
    // it `admin`, and waits there (ruling K24: `after`).
    qemu::Step::Type("after 5 devctl restart i8042\n"),
    qemu::Step::Forbid { tag: "dispd", text: "prompt on " },
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    // A background request may set its mark. It must not arm a hidden box.
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 mark admin",
    },
    qemu::Step::Allow { tag: "dispd", text: "prompt on " },
    // The box takes the keys of screen 2 (never logged: the `Forbid` above); the grant is
    // `devd`'s, for one restart (ruling K23: the driver is `i8042`).
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::Expect {
        tag: "privd",
        text: "devices.restart i8042 for test: granted (password)",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "i8042 crashed (",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "i8042 → /dev/kbd0",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open again",
    },
    // `checker` reads the session's out file on its own time, so its line may come before
    // `devd`'s and `dispd`'s: an `Await` (the line is the boot's only one).
    qemu::Step::Await {
        tag: "checker",
        text: "devctl  restarted i8042",
    },
    // Spec §21 "`privd` grant used once" (invariant A6): a second `RESTART` on the same grant
    // is refused. On `rtc` (phase 7.6 Task 8, spec §5.8): no key waits for the keyboard to
    // come back.
    qemu::Step::Type("grant2 rtc\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::Expect {
        tag: "privd",
        text: "devices.restart rtc for test: granted (password)",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "rtc crashed (",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "rtc → /dev/rtc0",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "second restart refused",
    },
    // `guest` is in no group the policy names: refused, with no box.
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Type("devctl restart i8042\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "devices.restart i8042 for guest: refused (policy)",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    // Spec §21 "a fake box drawn by a borrower vanishes on Ctrl+Alt+Backspace while
    // `dispd`'s stays" (invariant A7): first the fake one alone, which goes with its borrow.
    qemu::Step::Type("run fakebox\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 2: ",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "fakebox shown",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-backspace"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 2 ended (taken back)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "fakebox exit 0",
    },
    // Then `sudo` under a fake box: `dispd`'s box comes over the borrow, and stays when the
    // screen is taken back; Esc cancels.
    // (`fakebox shown` is not awaited: the first run's line would meet it. `fakebox` answers
    // it before it starts `sudo`, so the prompt comes after it.)
    qemu::Step::Type("run fakebox sudo devctl list\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 2: ",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-backspace"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "borrow on 2 ended (taken back)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "box still shown on 2",
    },
    qemu::Step::Monitor("sendkey esc"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root devctl for test: cancelled",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "fakebox exit 2",
    },
    // `sudo` granted: the program runs as root in the caller's job (ruling K17).
    qemu::Step::Type("run sudo devctl list\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Secret(qemu::Protected("sumi-test-password\n")),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root devctl for test: granted (password)",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "sudo exit 0",
    },
    // Ruling T5-I1: a `sudo` killed while its box is up withdraws its request. The box comes
    // down within seconds (not at its 120 s), and nothing is done.
    qemu::Step::Type("killafter 4 sudo devctl list\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "dispd",
        text: "box on 2 withdrawn",
    },
    qemu::Step::Await {
        tag: "privd",
        text: "run-as-root devctl for test: withdrawn (the requester left)",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "sudo killed",
    },
    // Phase 7.6 Task 7 (i1): console 5's dialogue, a name typed, then nothing: the password
    // prompt (`password_idle = 5` in `user/testconf/login.conf`; 60 s shipped) gives up after
    // 5 s, not before 3 (the screen is cleared and the login prompt comes again; the dialogue's
    // host tests pin the clearing). The prompt is back at the name: a name and a password typed
    // after it are refused as an unknown user, where a dialogue still at `password: ` would have
    // read `x` as `guest`'s password. No session is needed, so no Fude is.
    qemu::Step::Monitor("sendkey ctrl-alt-f5"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 5 matches its buffer",
    },
    qemu::Step::Type("guest\n"),
    qemu::Step::NotWithin(3),
    qemu::Step::Expect {
        tag: "logind",
        text: "password idle on 5",
    },
    // The line comes before the prompt is back: a letter typed in between is dropped.
    qemu::Step::Expect {
        tag: "console5",
        text: "job 1 echo on",
    },
    qemu::Step::Type("x\n"),
    qemu::Step::Type("y\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "login incorrect for unknown user on 5",
    },
];

/// The most milliseconds one password check may take in the login boot (ruling T2-I2): a
/// regression guard, about 3.8 times the measured time, so that a loaded host (the owner's
/// QEMU, the nightly) does not fail the boot.
const LOGIN_CHECK_MS_MAX: u64 = 2000;

/// Past this, a password check's time is printed as a warning (ruling T2-I2; the plan's 800 ms,
/// which leaves room under the spec's second for the rest of a login).
const LOGIN_CHECK_MS_WARN: u64 = 800;

/// Lines that fail the login boot at once (besides [`SERVICES_FAIL_ON`]): a check that failed
/// (what the sessions answer comes through `checker`: `FAILED`, and `log incomplete` if its read
/// of the log missed `logind`'s line), a picture not shown, `dispd` ending other than by the
/// crash key, and any service crashed, not started or given up on.
const LOGIN_BOOT_FAIL_ON: &[(&str, &str)] = &[
    // No date in the kernel (phase 12 part A): QEMU's machine always has a clock.
    ("clockd", "the date is not known"),
    ("clockd", "cannot set the clock"),
    ("init", "clockd crashed"),
    ("verifytest", "FAILED"),
    ("checker", "FAILED"),
    ("checker", "log incomplete"),
    ("kurafsd", "no homes"),
    KURAFSD_NO_POOL,
    ("init", "kurafsd crashed"),
    ("dispd", "does not match"),
    ("dispd", "panicked"),
    ("dispd", "cannot read its buffer"),
    ("init", "dispd crashed (exited"),
    ("init", "devd crashed"),
    ("init", "logscreen crashed"),
    ("init", "accountd crashed"),
    ("init", "ramfsd crashed"),
    ("init", "kurafsd ended"),
    ("init", "logind crashed"),
    ("init", "logind ended"),
    ("init", "privd crashed"),
    ("init", "privd ended"),
    ("privd", "failed ("),
    ("privd", "refusing everything"),
    // A policy name `accountd` never answered for (final review I2).
    ("privd", "match nobody"),
    ("init", "consoles crashed"),
    ("init", "checker crashed"),
    ("init", "checker ended"),
    ("init", "verifytest crashed"),
    ("consoles", " crashed ("),
    ("logind", "no probe"),
    ("logind", "the probe"),
    // The console slots not made (re-review N2): not `session slot`, which the good line
    // `5 session slots reserved` holds too.
    ("logind", "no session slots"),
    ("logind", "a session slot:"),
    ("", "cannot start "),
    ("", "gave up on "),
];

/// Seconds the login boot may take (ruling K8).
const LOGIN_BOOT_TIMEOUT: u64 = 300;

/// The login boot's script: [`LOGIN_BOOT`] with the network tools' steps (phase 11 milestone 4,
/// Task 12: [`net_tools::login_steps`]) in `test`'s first session, right after the driver
/// restart under `netcheck`'s transfer ([`NETCHECK_RESTART`]), which must not wait.
fn login_boot_script() -> Vec<qemu::Step<'static>> {
    let first = LOGIN_BOOT
        .iter()
        .position(|step| *step == qemu::Step::Type("env\n"))
        .expect("the first session's first command");
    let (before, after) = LOGIN_BOOT.split_at(first);
    [before, &net_tools::login_steps(), after].concat()
}

/// Every line that fails the login boot.
fn login_boot_fail_on() -> Vec<(&'static str, &'static str)> {
    fail_on(
        &[
            LOGIN_BOOT_FAIL_ON,
            NETCHECK_FAIL_ON,
            DNSCHECK_FAIL_ON,
            NET_PEERS_FAIL_ON,
            STDNET_FAIL_ON,
        ]
        .concat(),
    )
}

/// Boots the normal kernel with the login ramdisk (`image`: `user/testconf/login.conf`, the
/// test fixture's accounts and `user/testconf/console.conf`) at 1920×1200 in `place`, with a
/// QEMU monitor, and checks [`LOGIN_BOOT`].
///
/// The boot also gets `netcheck`'s forwards (phase 11 milestone 2, Task 10:
/// [`net::Forwards`]): a host echo server started before QEMU, reached by `guestfwd`, and a
/// free port for `hostfwd`, through which [`net::host_echo`] runs beside the boot, trying
/// until `netcheck` listens; the boot passes only if that echo came back too. `netcheck`'s
/// failures fail this boot alone ([`NETCHECK_FAIL_ON`]). A second `guestfwd` reaches a host web
/// server for the network tools' steps ([`login_boot_script`]).
fn login_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let script = login_boot_script();
    let fail = login_boot_fail_on();
    let echo = net::HostServer::echo()?;
    let http = net::HostServer::http()?;
    // QEMU binds the `hostfwd` port when it starts; another program may take the port in
    // between ([`net::free_port`]). Only a QEMU that exited before the guest said anything
    // ([`qemu_never_started`]) is tried again, with another port (three tries in all), and
    // each such failure is printed; any failure the guest took part in is reported at once.
    let mut tries = 0;
    loop {
        tries += 1;
        let forwards = net::Forwards {
            host_port: net::free_port()?,
            echo_port: echo.port(),
            http_port: http.port(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let host = {
            let stop = stop.clone();
            let end = Instant::now() + Duration::from_secs(LOGIN_BOOT_TIMEOUT);
            std::thread::spawn(move || {
                net::host_echo(forwards.host_port, NETCHECK_HOST_PAYLOAD, end, &stop)
            })
        };
        let booted = monitored_login_boot_with(
            place,
            image,
            &script,
            &fail,
            LOGIN_BOOT_TIMEOUT,
            net::NetProfile::Forwarded(forwards),
        );
        if booted.is_ok() {
            // `netcheck` logs its echo line only after the host got the bytes back, but the
            // boot may end before the host thread has read them: a bounded grace.
            let grace = Instant::now() + Duration::from_secs(15);
            while !host.is_finished() && Instant::now() < grace {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        stop.store(true, Ordering::Release);
        let echoed = host
            .join()
            .unwrap_or_else(|_| Err("the host's thread panicked".into()));
        if let Err(why) = &booted
            && tries < 3
            && qemu_never_started(why)
        {
            eprintln!(
                "xtask: login boot: QEMU did not start (try {tries} of 3; the forwarded port \
                 may have been taken), trying another port: {}",
                why.lines().next().unwrap_or("")
            );
            continue;
        }
        booted?;
        return echoed.map_err(|e| format!("netcheck: no echo through hostfwd: {e}"));
    }
}

/// Whether a boot's failure `why` ([`qemu::run_until`]'s text) is QEMU exiting before the
/// guest printed a line: QEMU could not start (for [`login_boot_check`], most likely its
/// `hostfwd` port was taken). A failure with any guest line, a matched fail line or a
/// timeout is the guest's, and is never retried.
fn qemu_never_started(why: &str) -> bool {
    why.starts_with("QEMU exited") && why.contains("; the last 0 lines:")
}

/// Boots the login image (`image`) in `place` as [`login_boot_check`] does, and checks
/// [`LOGIN_ADMIN_BOOT`] (phase 7.6 Task 8), failing on the login boot's lines.
fn login_admin_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    monitored_login_boot(
        place,
        image,
        LOGIN_ADMIN_BOOT,
        &fail_on(LOGIN_BOOT_FAIL_ON),
        LOGIN_BOOT_TIMEOUT,
    )
}

/// Boots the login image (`image`) at the consoles' size in `place`, with a QEMU monitor, and
/// checks `script`, failing on `fail` or after `timeout` seconds.
fn monitored_login_boot(
    place: &Place,
    image: &image::Image,
    script: &[qemu::Step],
    fail: &[(&str, &str)],
    timeout: u64,
) -> Result<(), String> {
    monitored_login_boot_with(place, image, script, fail, timeout, net::NetProfile::Check)
}

/// [`monitored_login_boot`] with the network `net`.
fn monitored_login_boot_with(
    place: &Place,
    image: &image::Image,
    script: &[qemu::Step],
    fail: &[(&str, &str)],
    timeout: u64,
    net: net::NetProfile,
) -> Result<(), String> {
    let resolution = services_resolution(image::Ramdisk::Login);
    image::assemble(place.root, image, "", resolution, &place.files)?;
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command_with(place.root, &place.files, qemu::CORES, net);
    if dir.ends_with("login-accounts") {
        // Exercise real automatic cuts in one UTC bucket. Crossing an hour
        // between explicit trim and removal would legitimately protect a new cut.
        cmd.args(["-rtc", "base=2026-12-15T12:05:00"]);
    }
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, script),
        fail,
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )
}

/// The fude boots (plan 7e; rulings L24, L25; split in two in Task 3c, which run side by side,
/// so neither passes L25's 100 s): the login image again, beside the login boot. Each waits for
/// the services and console 2's dialogue as [`LOGIN_BOOT`] does (the fixture's password
/// forbidden in every line) and logs `shelltest` in on console 2, whose shell is Fude
/// ([`FUDE_LOGIN`]); types its own command lines into Fude ([`FUDE_SHELL`] or [`FUDE_PIPES`]),
/// each only after the last one's `checker` line (ruling L13): what they write to `/tmp/*.out`
/// reaches the log as `checker  <file>: <line>`; and ends the session with `exit`
/// ([`FUDE_LOGOUT`]). Nothing ends the session before.
///
/// Phase 7.5b Task 3 adds `fude-start` ([`FUDE_START`]): stacks at start, and a kill at a touch
/// over the budget; Task 6 `fude-term` ([`FUDE_TERM`]): programs see the terminal, with two
/// crashes. Those two boots' scripts allow a kill ([`fude_fail_on`]).
///
/// Phase 7.5b Task 7 adds `fude-editor` ([`FUDE_EDITOR`]): Fude's own line editor, and Fude
/// inside Fude.
///
/// Phase 7.7 Task 6 adds `fude-libs` ([`FUDE_LIBS`]): programs linked against `libc.so`.
///
/// Phase 7.8 Task 5 adds `fude-code` ([`FUDE_CODE`]): programs a session copied into `/tmp`
/// and its home run from snapshots, with their execute bit and not without, and (Task 6)
/// libraries load from them the same way (ruling 78-B8: the new boots of 7.8 extend this
/// table, so the fude boots' common checks run over them).
///
/// Phase 7.8 Task 10 adds `fude-tcc` ([`FUDE_TCC`]): C compiled and run on Sumi, with one
/// crash; and `fude-tcc-libs` ([`FUDE_TCC_LIBS`]): libraries compiled on Sumi and loaded
/// (ruling 78-B7: two boots from the start).
///
/// Phase 7.8 Task 11 adds `fude-tcc-static` ([`FUDE_TCC_STATIC`]): `tcc -static` on Sumi,
/// with one crash.
///
/// Phase 7.6 adds `fude-kibi` ([`FUDE_KIBI`]): kibi, the default text editor; Task 3 adds
/// `fude-tools` ([`FUDE_TOOLS`]): the time zone in `date`, `ls -l` and a C program; Task 5a
/// adds `fude-jobs` ([`FUDE_JOBS`]): Ctrl+D ends one program's input, and type-ahead survives
/// a command's end.
///
/// Phase 7.6 Task 8 splits the boots over 80 s (each runs beside the others, so a split costs a
/// boot's start, about 4 s, and no wall time to speak of): `fude-keys` is `fude`'s second half
/// ([`FUDE_KEYS`]), `fude-views` `fude-pipes`'s ([`FUDE_VIEWS`]), `fude-stacks` `fude-start`'s
/// first steps ([`FUDE_STACKS`]), `fude-nested` `fude-editor`'s second half ([`FUDE_NESTED`]),
/// `fude-sudo` `fude-libs`'s ([`FUDE_SUDO`]), `fude-ps` `fude-tools`'s ([`FUDE_PS`]) and
/// `fude-wait` `fude-jobs`'s ([`FUDE_WAIT`]), appended so that the others keep their places.
///
/// Phase 11 milestone 4 Task 12 adds `fude-net` ([`net_tools::FUDE`]): the network tools with
/// files, pipes, jobs and keys. `fude-ls` ([`FUDE_LS`]) is the wrapper of `ls` Fude ships.
const FUDE_BOOTS: [(&str, &[qemu::Step]); 23] = [
    ("fude", FUDE_SHELL),
    ("fude-pipes", FUDE_PIPES),
    ("fude-start", FUDE_START),
    ("fude-term", FUDE_TERM),
    ("fude-editor", FUDE_EDITOR),
    ("fude-libs", FUDE_LIBS),
    ("fude-code", FUDE_CODE),
    ("fude-tcc", FUDE_TCC),
    ("fude-tcc-libs", FUDE_TCC_LIBS),
    ("fude-tcc-static", FUDE_TCC_STATIC),
    ("fude-kibi", FUDE_KIBI),
    ("fude-tools", FUDE_TOOLS),
    ("fude-jobs", FUDE_JOBS),
    ("fude-keys", FUDE_KEYS),
    ("fude-views", FUDE_VIEWS),
    ("fude-stacks", FUDE_STACKS),
    ("fude-nested", FUDE_NESTED),
    ("fude-sudo", FUDE_SUDO),
    ("fude-ps", FUDE_PS),
    ("fude-wait", FUDE_WAIT),
    ("fude-usr", FUDE_USR),
    ("fude-net", net_tools::FUDE),
    ("fude-ls", FUDE_LS),
];

/// `fude-ls`: the function `ls` that Fude ships (`fude/share/functions/ls`) is there, dresses
/// up the program on the console only, and stands for it under `only` and `always`.
const FUDE_LS: &[qemu::Step] = &[
    // Read from `/sys` at the start of an interactive shell.
    qemu::Step::Type("cd /tmp; type -t ls > a.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "a.out: function",
    },
    // On the console it asks for colours and marks: seen through a function in `command`'s
    // place, since nothing reads the screen here (`fude-eye` shows it).
    qemu::Step::Type("command() { echo \"$@\" > b.out; }; ls /sys; unset -f command\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "b.out: ls --color=auto -F /sys",
    },
    // In a pipe it does not.
    qemu::Step::Type("ls -d /sys | grep -c '^/sys$' > c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c.out: 1",
    },
    // Asked for, a folder, a program and a service have their marks and colours.
    qemu::Step::Type(
        "command ls -dF /sys /bin/ls /svc/accounts > d.txt; grep -c -E '^(/sys/|/bin/ls[*]|/svc/accounts=)$' d.txt > d.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "d.out: 3",
    },
    qemu::Step::Type(
        "command ls -d --color=always /sys /bin/ls > e.txt; grep -c -E '01;34m/sys|01;32m/bin/ls' e.txt > e.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "e.out: 2",
    },
    // `only` and `always` narrow the program behind it: `/home` is not in its view.
    qemu::Step::Type("only -- ls /home 2> f.out; echo $? > g.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "f.out: ls: /home: not found",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "g.out: 1",
    },
    qemu::Step::Type("always ls = /tmp; ls /home 2> h.out; echo $? > i.out; always -r ls\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "h.out: ls: /home: not found",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "i.out: 1",
    },
    // `&` runs a function in a Fude of its own.
    qemu::Step::Type("ls -d /sys > j.txt & wait $!; echo $? $(cat j.txt) > j.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j.out: 0 /sys",
    },
    // A program started by a function of the wrapper's shape takes Ctrl+C and Ctrl+Z.
    qemu::Step::Type(
        "w() { if [ -t 1 ]; then command sessiontest \"$@\"; fi; }; w rawmode; echo $? > k.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "raw mode set",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "k.out: 130",
    },
    qemu::Step::Type("w rawmode\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "raw mode set",
    },
    qemu::Step::Monitor("sendkey ctrl-z"),
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    // The program is a job although `command` started it (brush patch 23).
    qemu::Step::Type("jobs > l.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "l.out: [1]+  Stopped",
    },
    qemu::Step::Type("fg; echo $? > m.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "resumed (modes kept)",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "m.out: 130",
    },
    // So too when the function is a stage of a pipeline: one job, with both programs in it.
    qemu::Step::Type("v() { command sessiontest \"$@\"; }; v rawmode | cat\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "raw mode set",
    },
    qemu::Step::Monitor("sendkey ctrl-z"),
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    qemu::Step::Type("jobs > o.txt; grep -c Stopped o.txt > o.out; cat o.txt > p.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "o.out: 1",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "p.out: [1]+  Stopped\\x09v rawmode |",
    },
    qemu::Step::Type("fg; echo $? > q.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "resumed (modes kept)",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "q.out: 130",
    },
    // The user's `unset -f` leaves the program.
    qemu::Step::Type("unset -f ls; type -t ls > n.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "n.out: file",
    },
];

/// The boots of the login image whose shell is Fude but which are not [`FUDE_BOOTS`] (phase
/// 7.6 Task 2c, pre-flight A2: the account tools, first as `login-admin`; Task 8 split them in
/// two, each under 80 s).
const LOGIN_FUDE_BOOTS: [(&str, &[qemu::Step]); 2] = [
    ("login-accounts", LOGIN_ACCOUNTS),
    ("login-sudo", LOGIN_SUDO),
];

/// Every fude boot's start: the services, console 2's dialogue and `shelltest`'s login.
const FUDE_LOGIN: &[qemu::Step] = &[
    qemu::Step::Forbid {
        tag: "",
        text: "sumi-test-password",
    },
    qemu::Step::Expect {
        tag: "nsd",
        text: "namespace up",
    },
    qemu::Step::Seen {
        tag: "logind",
        text: "5 session slots reserved",
    },
    qemu::Step::Seen {
        tag: "accountd",
        text: "4 users, 5 groups (from storage)",
    },
    // `/sys` and `/bin` from Kura (phase 10 stage 4, Task 7).
    KURAFSD_SERVING,
    // The second stage from `/sys` (Task 9).
    qemu::Step::Seen {
        tag: "init",
        text: LOGIN_SECOND_STAGE,
    },
    qemu::Step::Seen {
        tag: "kurafsd",
        text: "homes made: 4",
    },
    qemu::Step::Seen {
        tag: "ramfsd",
        text: "/tmp: 61 MiB and at most 41615 files per user",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "claimed the screen 1920x1200",
    },
    // Keys typed before `dispd` reads the keyboard would be lost.
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open",
    },
    qemu::Step::Seen {
        tag: "console2",
        text: "attached 2",
    },
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 2 mark login",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("shelltest\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "session 1 is app ",
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "shelltest logged in on 2 (session 1)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 2 user shelltest",
    },
    // Fude stays up until `exit`.
    qemu::Step::Forbid {
        tag: "logind",
        text: "session 1 ended",
    },
];

/// The `fude` boot's command lines: the interpreter (builtins, redirections, recursion and
/// nested substitutions at the session's memory edge, background tasks), Ctrl+D ending a
/// program's input, and `read -s`. The terminal's other keys and the programs after them are
/// [`FUDE_KEYS`]'s (phase 7.6 Task 8: a boot of their own, so that each runs under 80 s).
const FUDE_SHELL: &[qemu::Step] = &[
    // Plan 7e Task 2: a builtin's redirect, typed before the editor may be reading (ruling L13:
    // `consoled` hands a typed line on when the editor turns raw).
    qemu::Step::Type("echo hello-from-fude > /tmp/fude.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fude.out: hello-from-fude",
    },
    qemu::Step::Type("cd /tmp; pwd > /tmp/pwd.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "pwd.out: /tmp",
    },
    // Ruling L8: the interpreter's stack and the task threads' hold what brush allows:
    // recursion past `FUNCTION_DEPTH_MAX` (400 since phase 7.5b Task 3, measured: Fude's
    // `sumi/mod.rs`) is an error, not an overflow or a touch past the budget (`killed by #` and
    // `: killed: ` fail the boot), a function recursing 400 deep in a command substitution
    // runs, and so do command substitutions nested `SUBSTITUTION_DEPTH_MAX` (24) deep. Nested
    // 28 deep (brush's parser takes 32) the thread past the cap is refused and fails its
    // command (whose level's substitution is then empty), not the shell, which answers the next
    // line (ruling T2-I1; until phase 7.5b the session's memory stopped it, with 12 levels
    // running and 24 refused).
    qemu::Step::Type("f() { f; }; f; echo depth $? > /tmp/depth.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "depth.out: depth 1",
    },
    qemu::Step::Type(
        "g() { if [ $1 -gt 0 ]; then g $(($1-1)); else echo bottom; fi; }; echo $(g 399) > /tmp/sub.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "sub.out: bottom",
    },
    qemu::Step::Type(
        "s=ok; i=0; while [ $i -lt 24 ]; do s=\"\\$(echo $s)\"; i=$((i+1)); done; eval \"echo nested $s\" > /tmp/nest.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "nest.out: nested ok",
    },
    qemu::Step::Type(
        "s=ok; i=0; while [ $i -lt 28 ]; do s=\"\\$(echo $s)\"; i=$((i+1)); done; eval \"echo nested $s\" 2> /tmp/deep.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "deep.out: error: i/o error: cannot start: substitutions nested too deep",
    },
    // Ruling T3c-C2 (review M1): the deep line's ended threads are joined at the next prompt,
    // so a program started right after it has the session's memory. When that was ruled
    // (plan 7e) a thread's stack was paid whole at its start, and unjoined the stacks left the
    // prompt about 1 080 frames, too few for a second Fude, with no thread start coming first
    // to free them. Since phase 7.5b Task 3 an ended thread holds only the pages it touched
    // (fill-on-touch), so far less is at stake; the join at the prompt, and this step, stay.
    qemu::Step::Type("fude -c 'echo nested' > /tmp/second.out 2>&1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "second.out: nested",
    },
    qemu::Step::Type("echo after > /tmp/after.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "after.out: after",
    },
    // Task 2 fix round 1 (ruling T2-I2): a background job runs while Fude waits at the prompt
    // and no key comes (the editor's read does not hold up the tasks).
    qemu::Step::Type("{ echo bg > /tmp/bg.out; } &\n"),
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "checker",
        text: "bg.out: bg",
    },
    // Ruling T2-I3: a program reads a stdin of its own job, in front while it runs, so Ctrl+D
    // ends its input only; Fude's prompt answers after it. `sessiontest` reads lines and
    // answers `log` with `no log handle`. The command line's console job is in front from
    // before its first command (plan 7e Task 3), so `ready.out` comes after it is.
    qemu::Step::Type("echo ready > /tmp/ready.out; sessiontest; echo after $? > /tmp/eof.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ready.out: ready",
    },
    qemu::Step::Type("log\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "no log handle",
    },
    qemu::Step::Monitor("sendkey ctrl-d"),
    qemu::Step::Expect {
        tag: "checker",
        text: "eof.out: after 0",
    },
    qemu::Step::Type("echo still > /tmp/still.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "still.out: still",
    },
    // Final review I1 (ruling F-I1, brush patch 11): `read -s` turns the command line's console
    // job's echo off (consoled's test line) before the secret is typed and back on after; the
    // secret reaches `read` (its length) and no line of the boot.
    qemu::Step::Forbid {
        tag: "",
        text: "hush-hush",
    },
    qemu::Step::Type("read -s -p 'pw: ' pw; printf '%s' \"$pw\" | wc -c > /tmp/rs.out\n"),
    qemu::Step::Expect {
        tag: "console2",
        text: " echo off",
    },
    qemu::Step::Type("hush-hush-secret\n"),
    qemu::Step::Expect {
        tag: "console2",
        text: " echo on",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "rs.out: 16",
    },
];

/// The `fude-keys` boot's command lines (phase 7.6 Task 8: the second half of the `fude` boot,
/// moved as they were, so that each runs under 80 s): the terminal's keys (Ctrl+C to a program
/// that handles it and to one that does not, Ctrl+Z, `jobs`, `fg`), then programs Fude starts:
/// `id`, `whoami`, `ls -ld`, `uptime` in two narrow views, `env`, `sleep`, the C
/// program `chello` (its file, its arguments, its calls traced) and `devctl restart` through
/// the admin box. Every file is named by its whole path, so the boot needs no `cd`.
const FUDE_KEYS: &[qemu::Step] = &[
    // Plan 7e Task 3 (ruling L24(d)). Ctrl+C reaches the program that handles it, which ends
    // as it likes (0), and is not killed.
    qemu::Step::Type("sessiontest interruptible; echo $? > /tmp/intst.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "waiting",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "int.out: interrupted",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "intst.out: 0",
    },
    // Ctrl+C kills a pipeline none of whose programs handles it: 130 (128 + Unix's `SIGINT`).
    qemu::Step::Type("sessiontest spinner; echo $? > /tmp/spin.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "spinning",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "spin.out: 130",
    },
    // Ctrl+Z suspends the pipeline (its modes saved, Fude's job in front: ruling L12); `jobs`
    // lists it; `fg` puts its console job in front with its modes again and resumes it (it
    // finds its modes kept); Ctrl+C then kills it (raw mode with keys as events), and `fg`'s
    // status is the job's. (As in bash, a stopped command ends its list's command there: the
    // rest of the line runs on at once, with 148.)
    qemu::Step::Type("sessiontest rawmode\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "raw mode set",
    },
    qemu::Step::Monitor("sendkey ctrl-z"),
    // Fude's own job back in front before `jobs` is typed (Task 3 M4): typed earlier, it would
    // be the stopped job's.
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    qemu::Step::Type("jobs > /tmp/jobs.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "jobs.out: [1]+  Stopped",
    },
    qemu::Step::Type("fg; echo $? > /tmp/fg.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "resumed (modes kept)",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fg.out: 130",
    },
    // Plan 7e Task 6: the system tools. `id` and `whoami` ask `/svc/accounts` who the session
    // is (ruling L24 (c): `shelltest`, in `admin`, gid 10).
    qemu::Step::Type("id > /tmp/id.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "id.out: uid=1002(shelltest) gid=1002(shelltest) groups=1002(shelltest),10(admin)",
    },
    qemu::Step::Type("whoami > /tmp/who.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "who.out: shelltest",
    },
    // `ls -l` names the owner and group through `/svc/accounts` (Task 5 M2): a home is
    // `0o700`, its user's.
    qemu::Step::Type("ls -ld /home/shelltest > /tmp/ll.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ll.out: drwx------ shelltest shelltest ",
    },
    // Ruling L21, turned round in phase 12 part A: the date is the kernel's, so a program reads
    // it whatever its view holds. `checker` shows each line of `uptime`; the day of the run is
    // not known here, so `grep` counts the lines with a real year. 1970 is what a program
    // without a date says.
    qemu::Step::Forbid {
        tag: "checker",
        text: "Thu 1 Jan 1970",
    },
    qemu::Step::Type(
        "only /tmp -- uptime > /tmp/up.out; grep -c ' 20[2-9][0-9] ' /tmp/up.out > /tmp/upy.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "upy.out: 1",
    },
    qemu::Step::Type(
        "only net -- uptime > /tmp/upn.out; grep -c ' 20[2-9][0-9] ' /tmp/upn.out > /tmp/upny.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "upny.out: 1",
    },
    qemu::Step::Allow {
        tag: "checker",
        text: "Thu 1 Jan 1970",
    },
    // `env` runs its command (with its own flags: ruling T5-C7) in its job, with the change.
    qemu::Step::Type("env FUDE_T6=set env | grep FUDE_T6 > /tmp/env.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "env.out: FUDE_T6=set",
    },
    // Fude keeps `SUMI_TTY_JOB` (its own console job's number) from its programs (Task 2 M5).
    qemu::Step::Type("env | grep -c SUMI_TTY_JOB > /tmp/tj.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "tj.out: 0",
    },
    qemu::Step::Type("sleep 0.5 && echo slept > /tmp/sl.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "sl.out: slept",
    },
    // Plan 7.5 Task 2: the first C program, musl over `sumi-posix`. It prints its arguments
    // and a thread-local variable (7 + argc: musl found `PT_TLS` through `AT_PHDR`), reads
    // `/boot/etc/console.conf` through stdio, mallocs and frees 4 MiB (`mmap`, `munmap`),
    // writes `/tmp/c.out` and exits 3.
    qemu::Step::Type("chello x; echo $? > /tmp/chello.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c.out: chello wrote this; console.conf read; sum 180",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "chello.out: 3",
    },
    qemu::Step::Type("chello x > /tmp/chello2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "chello2.out: chello  argc 2 argv[1] x tls 9",
    },
    // `SUMI_POSIX_TRACE=1`: each call number on stderr once (the list is in Task 2's report);
    // `arch_prctl` (158) is musl's first. An unknown call's line fails the boot (fail-on).
    qemu::Step::Type("SUMI_POSIX_TRACE=1 chello x 2> /tmp/trace.out > /tmp/chello3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "trace.out: sumi-posix: call 158",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "trace.out: sumi-posix: call 231",
    },
    // Ruling L20: 7d's restart case typed into Fude by `shelltest` (in `admin`: the policy asks
    // for the password in `dispd`'s box, which takes the keys of screen 2). `checker` reads the
    // file on its own time, so its line may come before `devd`'s and `dispd`'s: an `Await`.
    qemu::Step::Type("devctl restart i8042 > /tmp/dc.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "devices.restart i8042 for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "i8042 crashed (",
    },
    qemu::Step::Expect {
        tag: "devd",
        text: "i8042 → /dev/kbd0",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "keyboard open again",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "dc.out: restarted i8042",
    },
];

/// The `fude-pipes` boot's command lines: pipelines, redirections through pumps, Fude started
/// from the session, `&` jobs, a builtin `read` and the tools in pipelines. The steps that read
/// `/tmp/in` follow the one that writes it. The `only` and `bootlog` steps are [`FUDE_VIEWS`]'s
/// (phase 7.6 Task 8: a boot of their own, so that each runs under 80 s).
const FUDE_PIPES: &[qemu::Step] = &[
    // Ruling L14: a pipeline's reader that ends early ends its writer (its writes fail: it
    // ends with 141, Task 3 M5), and the pipeline's status is the reader's.
    qemu::Step::Type(
        "sessiontest flood | sessiontest take 10 > /tmp/head.out; echo \"$? ${PIPESTATUS[0]}\" > /tmp/st.out\n",
    ),
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "checker",
        text: "st.out: 0 141",
    },
    // Ruling L10: redirections to files go through pumps, one a file, so two programs reading
    // one redirected input share its offset (the second reads on where the first stopped),
    // and their output reaches its file in order.
    qemu::Step::Type(
        "printf '1\\n2\\n' > /tmp/in; { sessiontest take 2; sessiontest take 2; } < /tmp/in > /tmp/redir.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "redir.out: 1",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "redir.out: 2",
    },
    // Plan 7e Task 3b (ruling T3-C1): a session starts Fude (its 3.2 MiB image is read from
    // its memory object as it loads, never copied into the session's kernel heap). A second
    // Fude runs a command, then L10's script, whose builtin `read`s take the redirected input
    // through one pump. A command that cannot start says so in its file (`2>&1`), which fails
    // the boot at once ([`FUDE_BOOT_FAIL_ON`]).
    qemu::Step::Type("fude -c 'echo nested' > /tmp/nested.out 2>&1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "nested.out: nested",
    },
    qemu::Step::Type(
        "echo 'read a; read b; echo \"$a $b\"' > /tmp/s.sh; fude /tmp/s.sh < /tmp/in > /tmp/script.out 2>&1\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "script.out: 1 2",
    },
    // Ruling T3-I2: a program given the loop's input leaves the file where it stopped
    // reading (`mkdir` reads none of it), so the builtin `read` gets every line.
    qemu::Step::Type(
        "while read l; do mkdir -p /tmp/d; echo \"$l\"; done < /tmp/in > /tmp/loop.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "loop.out: 2",
    },
    // Ruling T3-I1 (brush patch 10): an `&` pipeline of programs has its process IDs, so
    // `kill %1` reaches its job and `wait %1` ends with 143 (128 + `SIGTERM`'s 15).
    qemu::Step::Type("sessiontest spinner & kill %1; wait %1; echo $? > /tmp/bgkill.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "bgkill.out: 143",
    },
    // A builtin `read` reads the command line's console job: Ctrl+D ends its input (status
    // 1), not Fude's, which answers the next line.
    qemu::Step::Type("echo set > /tmp/set.out; read x; echo \"r$?\" > /tmp/rd.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "set.out: set",
    },
    qemu::Step::Monitor("sendkey ctrl-d"),
    qemu::Step::Expect {
        tag: "checker",
        text: "rd.out: r1",
    },
    qemu::Step::Type("echo alive > /tmp/alive.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "alive.out: alive",
    },
    // Plan 7e Task 5 (Review Focus 1, ruling L14): the tools in a pipeline whose first stage
    // would write far more than is read. `head` goes after 10 bytes of Fude's 3.2 MiB image,
    // `cat`'s next write fails and it ends quietly with 141 (Task 5 M3), and the pipeline ends
    // at once with the last stage's status (appended once every stage has ended).
    qemu::Step::Type(
        "cat /bin/fude | head -c 10 | wc -c > /tmp/hc.out; echo \"st $? ${PIPESTATUS[0]}\" >> /tmp/hc.out\n",
    ),
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "checker",
        text: "hc.out: 10",
    },
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "checker",
        text: "hc.out: st 0 141",
    },
    // Spec §21's full pipeline, where programs live (plan 7d: `/boot/bin`; phase 7.7: the
    // system image's `/bin`): the count is the login image's programs whose names have an `e`
    // ([`PIPELINE_COUNT`], filled in by [`fude_boot_script`]; ruling L16).
    qemu::Step::Type("ls /bin | grep e | wc -l > /tmp/count.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: PIPELINE_COUNT,
    },
];

/// The `fude-views` boot's command lines (phase 7.6 Task 8: the second half of `fude-pipes`,
/// moved as they were, so that each runs under 80 s): `only` gives a program a view of its
/// own (plan 7e Task 4), a view inside a view, a builtin refused, a file as a view, and
/// `mkdir -p` of a folder that is there; then a wrong login on console 3 and `bootlog`, whose
/// warnings hold that one `login incorrect` and no `ok` line. Every file is named by its whole
/// path, so the boot needs no `cd`.
const FUDE_VIEWS: &[qemu::Step] = &[
    // Plan 7e Task 4: `only` gives the program a view of its own from `nsd`, keeping the
    // folders named (paths inside `ramfsd`'s `/tmp`: sub-mounts) and what a program always
    // gets: `/tmp/b` is not in `/tmp/a`'s view, and is in its own. The redirects are Fude's.
    qemu::Step::Type(
        "mkdir -p /tmp/a /tmp/b; echo x > /tmp/b/x; only /tmp/a -- cat /tmp/b/x 2> /tmp/only.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "only.out: cat: /tmp/b/x: not found",
    },
    qemu::Step::Type("only /tmp/b -- cat /tmp/b/x > /tmp/only2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "only2.out: x",
    },
    // Final review I3: an `only` inside another narrows its view, never widens it (`/tmp` within
    // `/tmp/a` is `/tmp/a`).
    qemu::Step::Type("only /tmp/a -- only /tmp -- cat /tmp/b/x > /tmp/onest.out 2>&1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "onest.out: cat: /tmp/b/x: not found",
    },
    // Final review I2: a builtin is not narrowed but refused (status 2).
    qemu::Step::Type("only /tmp -- echo hi > /tmp/obi.out 2>&1; echo \"st $?\" >> /tmp/obi.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "obi.out: only: echo is a shell builtin; only narrows programs",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "obi.out: st 2",
    },
    // Final review item 6: `only` keeps a file; its sibling is not in the view.
    qemu::Step::Type(
        "echo y > /tmp/f.txt; echo z > /tmp/g.txt; only /tmp/f.txt -- cat /tmp/f.txt /tmp/g.txt > /tmp/ofile.out 2>&1\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "ofile.out: y",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "ofile.out: cat: /tmp/g.txt: not found",
    },
    // Final review item 4: `mkdir -p` of a name `nsd` holds (`/tmp`, a mount) and below it.
    qemu::Step::Type("mkdir -p /tmp /home/shelltest/x; echo $? > /tmp/mk.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "mk.out: 0",
    },
    // Plan 7e Task 6: `bootlog` prints the log screen's rows from `/svc/log`. First plan 7d's
    // wrong password, on console 3 (as `guest`, so `shelltest`'s checks are not held back by
    // its rate limit): `bootlog --level warn` has its one `login incorrect` line, and no `ok`
    // row (ruling L18: `ok`'s level is above `warn`'s, and rows end in `\n`, so `$` matches).
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 3 mark login",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Type("guest\n"),
    qemu::Step::Type("wrong\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "login incorrect for guest on 3",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("bootlog --level warn | grep -c 'login incorrect' > /tmp/bl.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "bl.out: 1",
    },
    qemu::Step::Type("bootlog --level warn | grep -c ' ok$' > /tmp/bl2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "bl2.out: 0",
    },
    // Without `--level`, the `ok` rows are there (Task 6 M-3).
    qemu::Step::Type("bootlog | grep -c ' ok$' > /tmp/bl3.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "bl3.out:",
        min: 1,
        warn: None,
    },
    // Ruling L19: no panic in the last boot (none: this is QEMU's first).
    qemu::Step::Type("bootlog --panic > /tmp/panic.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "panic.out: no panic report",
    },
];

/// The kernel's line for `ttytest` killed by the fault it makes on purpose (the fude-term
/// boot's two crashes).
const TTYTEST_KILLED: &str = "ttytest: killed by #PF";

/// The kernel's line for a program killed at a touch its job had no room for (invariant M8):
/// `<name>: killed: page at 0x… over its job's memory budget` (`stack page` for the main stack).
const KILLED_AT_TOUCH: &str = ": killed: ";

/// The `fude-start` boot's command lines (phase 7.5b Task 3; spec §3, §6 "done when"): a
/// program recurses through 6 MiB of its main stack (8 MiB, fill-on-touch: invariant M10) and
/// through a 6 MiB thread stack (fill-on-touch, from `std`'s region), and so does a C program
/// (`cstack 6`: static-pie over musl, on the kernel's stack, Task 4); a program that touches a
/// page of its stack is charged for what it touched, not for 8 MiB (M8: under 1024 KiB in all,
/// where the stack alone paid in full would be 8192); a file asking for a 300 MiB stack does
/// not start, with the kernel's line and `std::process::Command`'s error both saying so; a
/// thread asking for 512 MiB is refused by `std`; a program hands the stack it recursed
/// through back, on its main thread and on a thread, and is charged that much less (Task 9,
/// `stacktest giveback`: invariant M8); Fude's two long-lived threads do the same after a
/// deep run, so the session is charged what it was before, within 64 frames (Task 9: P3; the
/// session's use is read from `$FUDE_SESSION_KIB`); the background runtime's thread hands
/// nothing back while a task waits deep on it though another ends, and hands the stack back
/// when that task has ended (Task 9 fix round 1, review I-1: P3); a runaway shell function on
/// the interpreter, in the background and in six pipeline stages at once fails its command,
/// never Fude (review I-1, invariant P3), and so does one whose call lies inside compound
/// commands, which reaches its stack's end before the depth cap and is refused for its stack
/// (final review I-2: P3); and a thread with the largest stack `std` gives, 256 MiB
/// (an object past `STACK_MAX`, pre-flight A11), recursing through it passes its pipeline's
/// budget (half the session's frames) and is killed at the touch, with the kernel's line
/// (`page at`: a thread stack is not the main stack), Fude reporting the status of a program a
/// fault killed (137). When that step runs the earlier steps' stacks are back with the system
/// (the two long-lived threads handed theirs back, the stages' threads were joined), so the
/// session has more than half its frames free and the program meets its pipeline's cap first
/// (the line before it checks what the session is charged: at most 23 000 KiB of its
/// 48 740; Task 3 re-review N-1). That step is last (pre-flight A22: about 24 MiB of frames
/// for a moment; every service's allocation failure is a fail-on line of every fude boot),
/// and only around it and the step before it are the kill lines allowed.
///
/// The step before it (phase 7.7 Task 2; invariant M6): a `std` program that writes to a
/// constant table of function pointers after start (`stacktest relro`) is killed by the page
/// fault, with the kernel's line, and Fude reports 137: `std`'s start made the program's
/// RELRO run read-only before `main`.
///
/// Phase 7.6 Task 8: the programs' own stacks (the steps from `stacktest deep 6` to `stacktest
/// giveback 4`) are [`FUDE_STACKS`]'s, a boot of their own, so that each runs under 80 s; the
/// shell's steps stay here as they were.
const FUDE_START: &[qemu::Step] = &[
    // The kill lines are not in this boot's fail-on list ([`fude_fail_on`]): forbidden here
    // instead, but around the kill. These first `Forbid` steps stand before the login
    // ([`fude_boot_script`]).
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Forbid {
        tag: "user",
        text: KILLED_AT_TOUCH,
    },
    // Phase 7.5b Task 9: the shell's two long-lived threads hand a deep run's stack back.
    // First a deep run on a thread that ends (a pipeline stage's, joined at the next prompt,
    // its stack freed with it): what the run takes of the shell's heap (about 3 MiB at the
    // depth cap, the boxed futures of 400 nested calls) stays the heap's, to be used again,
    // and is so part of the note. The background runtime's thread is started too (`: &`).
    qemu::Step::Type("f() { f; }; f 2> /tmp/r0.out | cat; : & wait\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "r0.out: error: maximum function call depth exceeded",
    },
    // The note: what the session is charged (`$FUDE_SESSION_KIB`) before anything went deep
    // on either long-lived thread; at least the 2 MiB a session's start takes, so a variable
    // that reads as nothing fails here.
    qemu::Step::Type("a=$FUDE_SESSION_KIB; echo \"note $a KiB\" > /tmp/note.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "note.out: note",
        min: 2048,
        warn: None,
    },
    // Phase 7.5b Task 3 fix round 1 (review I-1, invariant P3): a runaway recursion in every
    // shape the shell runs one fails its command, never the shell. First on the interpreter's
    // thread and the background runtime's, neither of which is ever joined: each chain stops
    // at the depth cap, 5.4 MiB down its thread's stack.
    qemu::Step::Type("f 2> /tmp/r1.out; f 2> /tmp/r2.out & wait\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "r1.out: error: maximum function call depth exceeded",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "r2.out: error: maximum function call depth exceeded",
    },
    // Task 9: both runs are over, and each thread handed its stack back (the background
    // runtime's as its task ended, the last one live there; the interpreter's at this
    // prompt): the session is charged what it was at the note, within 64 frames (256 KiB:
    // what each keeps below its stack pointer, and a little heap). Before, the two stacks'
    // 13 MiB stayed charged for the session's life. A `$FUDE_SESSION_KIB` that reads as
    // nothing here leaves the line without its number, which fails the step (review m-3).
    qemu::Step::Type(
        "b=$FUDE_SESSION_KIB; echo \"kept ${b:+$(( b > a ? b - a : 0 ))} KiB: $a to $b\" > /tmp/back.out\n",
    ),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "back.out: kept",
        max: 256,
        warn: None,
    },
    // Task 9 fix round 1 (review I-1, invariant P3): the background runtime's thread hands
    // nothing back while a task is live on it. `h` nests 300 deep in a background task and
    // waits there for a program (a second Fude, which says when it runs and then waits for
    // `/tmp/go`): the task holds no stack while it waits, but its next turn goes down its
    // whole depth again, entering no function, so with no room check.
    qemu::Step::Type(
        "h() { ((++n<300)) && h || fude -c 'echo d>/tmp/h.out; until [ -e /tmp/go ]; do sleep 1; done'; }; h &\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "h.out: d",
    },
    // A second background task runs and ends while `h` waits (it says when it runs; the line
    // after it takes seconds to type, the task's end none): the session is charged no less
    // for it. Before the fix that task's end handed `h`'s stack back from under it, 300
    // levels (measured with the old rule put back: `gave 4128 KiB: 15388 to 11260`, and the step
    // failed), which `h`'s next turn would then have charged again whatever the session had left.
    // Under 1 MiB: the waiting Fude's `sleep` may be between two runs at either reading. With no
    // number at `c` the line has none.
    qemu::Step::Type("c=$FUDE_SESSION_KIB; echo up > /tmp/up.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "up.out: up",
    },
    qemu::Step::Type(
        "d=$FUDE_SESSION_KIB; echo \"gave ${c:+$(( c > d ? c - d : 0 ))} KiB: $c to $d\" > /tmp/gave.out\n",
    ),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "gave.out: gave",
        max: 1024,
        warn: None,
    },
    // `h` ends, the last task live on its thread: now the stack goes back, and the session
    // is charged what it was before `h` (`b`), within 1 MiB (the heap `h`'s shape of call
    // grew; a stack kept would be 4 MiB). So the rule delays the hand-back, and loses none.
    qemu::Step::Type(
        ": > /tmp/go; wait; e=$FUDE_SESSION_KIB; echo \"left ${e:+$(( e > b ? e - b : 0 ))} KiB: $b to $e\" > /tmp/left.out\n",
    ),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "left.out: left",
        max: 1024,
        warn: None,
    },
    // The final fix wave (review I-2, invariant P3): a function whose call to itself sits inside
    // compound commands (`for`, `while`, `if`, `case`), with locals and an argument, as a real
    // recursive function's does. The depth cap counts calls, and was measured with `f` alone (13.7
    // KiB of stack a level: 400 levels take 5.4 MiB of the thread's 16); a level of this body takes
    // 43.5 KiB, so the chain reaches the stack's end near level 376 (reckoned from 100 levels
    // measured), short of the cap: before the fix the touch of the guard page killed the shell
    // there (`fude: killed by #PF`, and no answer). Now a call entered with under 1 MiB of its
    // thread's stack left is refused (`tasks::STACK_HEADROOM`): the command fails, and the shell is
    // alive to write the next lines' answers.
    qemu::Step::Type(
        "g() { local a=$1 b=x; for x in 1; do while :; do if :; then case $b in x) g $a;; esac; fi; break; done; done; }; g 1 2> /tmp/heavy.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "heavy.out: error: function call refused: no room left on the stack",
    },
    // Then in six pipeline stages at once, each on a task thread of its own: each chain
    // would stop at the depth cap, but their stacks together would pass the session's budget
    // (before the fix the touch with no room killed Fude), so a call the session has no room
    // for is refused, and at least one stage is. Six, where Task 3 ran four after the two
    // runs above: since Task 9 those two stacks are back with the system, and four stages
    // at the cap fit the session (measured: none was refused).
    qemu::Step::Type("{ f | f | f | f | f | f; } 2> /tmp/r6.out; echo $? > /tmp/runaway.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "r6.out: error: function call refused: no room in the session's memory",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "runaway.out: 1",
    },
    // The shell answers, and the stacks of the steps above are back with the system: what
    // the session is charged now is its start and the shell's heap, which grew with six
    // chains at once and does not shrink (measured: 18 940 KiB; 17 476 before the `h` step
    // was put before them). Under 23 000 KiB (5 750 of the session's 12 185 frames) the
    // program of the next step has its pipeline's whole budget, 6 092 frames, to run
    // through before the session's is reached.
    qemu::Step::Type("echo \"alive at $FUDE_SESSION_KIB KiB\" > /tmp/alive.out\n"),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "alive.out: alive at",
        max: 23_000,
        warn: Some(20_000),
    },
    qemu::Step::Allow {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Allow {
        tag: "user",
        text: KILLED_AT_TOUCH,
    },
    // Phase 7.7 Task 2 (invariant M6): the write into the RELRO run is a page fault. Were
    // the run still writable the program would exit with 1 and no kill line would come.
    qemu::Step::Type("stacktest relro; echo $? > /tmp/rr.out\n"),
    qemu::Step::Seen {
        tag: "user",
        text: "stacktest: killed by #PF page fault at 0x",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "rr.out: 137",
    },
    qemu::Step::Type("stacktest thread 256 deep; echo $? > /tmp/kill.out\n"),
    qemu::Step::Seen {
        tag: "user",
        text: "stacktest: killed: page at 0x",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "kill.out: 137",
    },
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Forbid {
        tag: "user",
        text: KILLED_AT_TOUCH,
    },
];

/// The `fude-stacks` boot's command lines (phase 7.6 Task 8: the first steps of `fude-start`,
/// moved as they were, so that each runs under 80 s; [`FUDE_START`]'s comment tells what each
/// shows): a program's main stack and a thread's, 6 MiB down each; a C program's; what a
/// program is charged for the stack it touched; a stack too large to start; a thread's refused;
/// and a stack handed back. No kill is allowed here: the kill lines stay in the fail-on list.
const FUDE_STACKS: &[qemu::Step] = &[
    qemu::Step::Type("stacktest deep 6 > /tmp/deep.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "deep.out: deep 6 ok",
    },
    qemu::Step::Type("stacktest thread 6 deep > /tmp/thr.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "thr.out: thread 6 ok",
    },
    qemu::Step::Type("stacktest usage > /tmp/use.out\n"),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "use.out: usage",
        max: 1024,
        warn: None,
    },
    // Phase 7.5b Task 4: a C program (musl over `sumi-posix`, static-pie) recurses through
    // 6 MiB of its main stack, the kernel's, in 64 KiB frames whose stack-clash probes touch
    // every page in order.
    qemu::Step::Type("cstack 6 > /tmp/cstack.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "cstack.out: cstack 6 ok",
    },
    qemu::Step::Type("bigstack 2> /tmp/big.out\n"),
    qemu::Step::Seen {
        tag: "user",
        text: "bigstack: asks for a 300 MiB stack; the most is 256 MiB",
    },
    // The only `checker` line that can hold it: `big.out: ` and Fude's words for a command
    // that cannot start, with `Command`'s error.
    qemu::Step::Expect {
        tag: "checker",
        text: "bigstack: asks for a 300 MiB stack; the most is 256 MiB",
    },
    qemu::Step::Type("stacktest thread 512 2> /tmp/t512.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t512.out: stacktest: a thread's stack may be at most 256 MiB",
    },
    // Phase 7.5b Task 9: a program hands the stack it touched back (`vm_give_back`), on its
    // main thread and on one of `std`'s, and its job is charged that much less.
    qemu::Step::Type("stacktest giveback 4 > /tmp/give.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "give.out: giveback 4 ok",
    },
];

/// The `fude-term` boot's command lines (phase 7.5b Task 6; spec §5.1, §5.4; invariant P7;
/// review of Task 5, behaviours 1–6): programs see the terminal.
///
/// - A background stage (`&`) sees no terminal and gets no connection (review of Task 6,
///   I-1).
/// - What `std` sees (`ttytest streams`): every stream a terminal on a plain line; a
///   redirected stdout not, also two programs down (`env`: Review Focus 5, the marks pass only
///   for inherited streams); a grandchild through `env` has a working connection to the line's
///   job (`ConnectAgain`, behaviour 1: its `GetSize` answers, at least 20 columns); a script
///   shell (`fude -c`) passes its terminal on.
/// - The modes a crash leaves (Review Focus 3, behaviour 4): a program killed with echo off,
///   then one killed in raw mode, each followed on its line by a program that reads the job's
///   modes: cooked with echo on, and consoled's `echo on` line from the restore. Only around
///   these two lines are the kill lines allowed.
/// - A program that puts its modes back itself (behaviour 5): its own `echo off` and `echo
///   on`, and no restore line after it, until the next line's answer.
/// - Past the console's connections (behaviour 3): a program holding all a job gives still
///   starts a child, unmarked and without a terminal (`streams 000 0x0`).
/// - An orphan (behaviour 6): a program a pipeline started and left running (with a
///   connection to the line's job) is gone once its line ended: its counter stands still.
/// - A C program (musl over `sumi-posix`): `isatty` of a redirected stdout, termios onto the
///   console's modes (an unmapped bit kept), `TIOCGWINSZ`, and Ctrl+C through
///   `sumi_interrupt_fd` (it reads the key, it is not killed).
/// - brush patch 12: a script (`fude /tmp/r.sh`) reads one key with `read -n 1` and a secret
///   with `read -s` (consoled's `echo off`), through `std`'s terminal.
const FUDE_TERM: &[qemu::Step] = &[
    // The kill lines are not in this boot's fail-on list ([`fude_fail_on`]): forbidden here
    // instead, but around the two crashes. This first `Forbid` step stands before the login
    // ([`fude_boot_script`]).
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    // Phase 7.7 Task 4 (pre-flight A18: here, not in the slower `fude` boot): a session's
    // `PATH` is `/bin`, and Fude is no longer in the ramdisk.
    qemu::Step::Type("echo $PATH > /tmp/path.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "path.out: /bin",
    },
    qemu::Step::Type("ls /boot/bin/fude; echo $? > /tmp/nb.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "nb.out: ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type("ttytest streams /tmp/s1.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "s1.out: streams 111 ",
        min: 20,
        warn: None,
    },
    qemu::Step::Type("ttytest streams /tmp/s2.out > /tmp/x\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s2.out: streams 101 ",
    },
    qemu::Step::Type("env ttytest streams /tmp/s3.out > /tmp/y\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s3.out: streams 101 ",
    },
    qemu::Step::Type("env ttytest streams /tmp/s4.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "s4.out: streams 111 ",
        min: 20,
        warn: None,
    },
    qemu::Step::Type("fude -c 'ttytest streams /tmp/s5.out'\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s5.out: streams 111 ",
    },
    // Review of Task 6, I-1 (P7, D13): a background stage writes to the shell's own (marked)
    // streams but has no console of its own: no stream is a terminal, and it has no
    // connection (else one to the shell's own job, in front at every prompt).
    qemu::Step::Type("ttytest streams /tmp/bg.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "bg.out: streams 000 0x0",
    },
    qemu::Step::Allow {
        tag: "",
        text: KILLED,
    },
    // Each crash is tied to its own kill line, in order (final review M-5; review of Task 6,
    // m-3): echo goes off, the kernel kills the program at its fault, and only then does the
    // console put echo back, as the dead program's connection closes. So the restore is
    // shown to come from a kill, not from a clean exit.
    qemu::Step::Type("ttytest noecho-crash /tmp/n.out; ttytest modes /tmp/m.out\n"),
    qemu::Step::Expect {
        tag: "console2",
        text: " echo off",
    },
    qemu::Step::Expect {
        tag: "user",
        text: TTYTEST_KILLED,
    },
    qemu::Step::Expect {
        tag: "console2",
        text: " echo on",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m.out: modes canonical=1 echo=1",
    },
    qemu::Step::Type("ttytest raw-crash /tmp/rc.out; ttytest modes /tmp/m2.out\n"),
    // `checker` reads the two files in one pass, in no set order.
    qemu::Step::Seen {
        tag: "checker",
        text: "rc.out: raw",
    },
    // The second crash's own line: an `Expect` reads on from the last one's line, which came
    // after the first kill.
    qemu::Step::Expect {
        tag: "user",
        text: TTYTEST_KILLED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m2.out: modes canonical=1 echo=1",
    },
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("ttytest noecho-restore /tmp/nr.out\n"),
    qemu::Step::Expect {
        tag: "console2",
        text: " echo off",
    },
    qemu::Step::Expect {
        tag: "console2",
        text: " echo on",
    },
    // A guard only: the console logs an echo line when echo changes, so a restore to the
    // modes the program had already put back would log nothing, and this cannot fail today.
    // What shows the restore after a kill is the two ordered kill lines above.
    qemu::Step::Forbid {
        tag: "console2",
        text: " echo on",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "nr.out: restored",
    },
    qemu::Step::Type("ttytest busy /tmp/b.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "b.out: busy refused after ",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "b.out: streams 000 0x0",
    },
    qemu::Step::Allow {
        tag: "console2",
        text: " echo on",
    },
    qemu::Step::Type("ttytest orphan /tmp/o.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "o.out: orphan",
    },
    qemu::Step::Type("ttytest stopped /tmp/hold.tick /tmp/st.out\n"),
    // `orphan` answered only once `hold` had counted to 1: a number here shows it ran (review
    // of Task 6, m-2), and its standing still that the line's end killed it.
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "st.out: stopped at ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type("cterm isatty > /tmp/c1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c1.out: isatty 101",
    },
    qemu::Step::Type("cterm termios > /tmp/c2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c2.out: termios ok",
    },
    qemu::Step::Type("cterm winsize > /tmp/c3.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "c3.out: winsize ",
        min: 20,
        warn: None,
    },
    qemu::Step::Type("cterm interrupt > /tmp/c4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c4.out: waiting",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c4.out: interrupted",
    },
    qemu::Step::Type(
        "echo 'echo go > /tmp/go.out; read -n 1 k; echo \"k=$k\" > /tmp/k.out; read -s p; echo \"p=$p\" > /tmp/p.out' > /tmp/r.sh; fude /tmp/r.sh\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "go.out: go",
    },
    qemu::Step::Type("x"),
    // `read -s` turns echo off at once; `checker` may log `k.out` after that (every 200 ms).
    qemu::Step::Seen {
        tag: "checker",
        text: "k.out: k=x",
    },
    qemu::Step::Expect {
        tag: "console2",
        text: " echo off",
    },
    qemu::Step::Type("hush\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p.out: p=hush",
    },
];

/// The `fude-editor` boot's command lines (phase 7.5b Task 7; spec §5.3, §5.5; invariants
/// P3, D9, D13, T7): every fude boot now edits with Fude's own editor, reedline over
/// crossterm's Sumi backend, on a thread of its own; this one checks the editor itself, by its
/// trace (`FUDE_EDITOR_TRACE`, a shell variable typed here: what it suggested, how it coloured
/// a command, what a peek showed, as `checker  editor.out: ...` lines), and a shell inside a
/// shell.
///
/// - **The editor.** A suggestion from history after two keys, accepted with Right and run;
///   an unknown command drawn red; a peek (Alt+Enter) of a pipeline, four lines, after which
///   the editor reads on (the shell's own job is in front again).
/// - **A sub-session's limits** (behaviour 10; `sessiontest subsession`, at the login shell's
///   prompt and again inside the inner shell): a second sub-session on one job is `BUSY`; from
///   a sub-session every job but its own is `NOT_FOUND`.
/// - **Fude inside Fude** (behaviours 7, 8, 9): `fude` typed at the prompt takes the keys (its
///   own job in a sub-session of the line's job); its programs have the terminal, a
///   background one none; Ctrl+C kills its pipeline (130) and not the shell, at its prompt
///   only clears the line; Ctrl+Z, `jobs`, `bg`, `fg` are its own; `exit` gives the keys back
///   and the outer line goes on.
///
/// The rest (a shell killed with a shell inside it, `sudo fude`, the refused sub-sessions, the
/// key input's end, brush's editor and history) is [`FUDE_NESTED`]'s (phase 7.6 Task 8).
const FUDE_EDITOR: &[qemu::Step] = &[
    // The trace is on from the next line read.
    qemu::Step::Type("FUDE_EDITOR_TRACE=/tmp/editor.out; echo traced > /tmp/t.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t.out: traced",
    },
    qemu::Step::Type("echo again >> /tmp/ed.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ed.out: again",
    },
    // Two keys: the newest line of the history that starts with them is suggested; Right accepts
    // it, Return runs it (a second line in the file).
    qemu::Step::Type("ec"),
    qemu::Step::Expect {
        tag: "checker",
        text: "editor.out: hint ho again >> /tmp/ed.out",
    },
    qemu::Step::Monitor("sendkey right"),
    qemu::Step::Type("\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ed.out: again",
    },
    // A command that names nothing is red as soon as it is typed; Ctrl+U clears the line.
    qemu::Step::Type("nosuchcmd"),
    qemu::Step::Expect {
        tag: "checker",
        text: "editor.out: highlight nosuchcmd red",
    },
    qemu::Step::Monitor("sendkey ctrl-u"),
    // A peek: the pipeline runs (in a console job of its own, in front), its four lines are
    // shown, and the line is still there (four, where a command line `head` refuses would
    // show its usage error's three: Sumi's `head` takes `-n 4`, not `-4`); the trace's line comes
    // once the shell's own job is in front again.
    qemu::Step::Type("ls /bin | head -n 4"),
    qemu::Step::Expect {
        tag: "checker",
        text: "editor.out: highlight head blue",
    },
    qemu::Step::Monitor("sendkey alt-ret"),
    qemu::Step::Expect {
        tag: "checker",
        text: "editor.out: peek 4 lines",
    },
    qemu::Step::Monitor("sendkey ctrl-u"),
    qemu::Step::Type("echo after-peek > /tmp/ap.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ap.out: after-peek",
    },
    // Behaviour 10, from a job of the session itself.
    qemu::Step::Type("sessiontest subsession\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "subsession: second BUSY, 99 other jobs NOT_FOUND, own OK",
    },
    // Fude inside Fude (behaviour 7). The keys are the inner shell's from its first SetForeground;
    // typed before that, they wait for it.
    qemu::Step::Type("echo out0 > /tmp/o0.out; fude; echo back $? > /tmp/back.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "o0.out: out0",
    },
    // Its programs have the terminal (a console job of the sub-session, in front) ...
    // (The trace is on in the inner shell from its next line: `ie.out` is named here only.)
    qemu::Step::Type("IN=inner; FUDE_EDITOR_TRACE=/tmp/ie.out; ttytest streams /tmp/is.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "is.out: streams 111 ",
        min: 20,
        warn: None,
    },
    // ... and a background one none (the inner shell has a job of its own: never that one's).
    qemu::Step::Type("ttytest streams /tmp/ibg.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ibg.out: streams 000 0x0",
    },
    // The inner shell read that line with Fude's own editor, not brush's (review m-1): its trace
    // names the command the line began with, as the editor coloured it.
    qemu::Step::Await {
        tag: "checker",
        text: "ie.out: highlight ttytest blue",
    },
    // Behaviour 10 again, from a job of the sub-session: its parent's job and the session's are
    // NOT_FOUND.
    qemu::Step::Type("sessiontest subsession\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "subsession: second BUSY, 99 other jobs NOT_FOUND, own OK",
    },
    // Behaviour 8: Ctrl+C kills the inner shell's pipeline (130), and the inner shell runs on ($IN
    // is its variable).
    qemu::Step::Type("ttytest spin /tmp/sp.out; echo $IN $? > /tmp/inner.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "sp.out: spinning",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "inner.out: inner 130",
    },
    // Ctrl+C at its prompt ends neither shell, and the keys typed right after are its own.
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Type("echo $IN alive > /tmp/alive.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "alive.out: inner alive",
    },
    // Ctrl+Z stops its pipeline and its own job is in front again; `jobs`, `bg` and `fg` are its
    // own; Ctrl+C after `fg` (the line's console job in front, then the stopped one's) kills it.
    // The two `jobs` lines name the inner shell's job (review of Task 7, m-2): had Ctrl+Z
    // reached the outer shell, its `jobs` would say `[1]+  Stopped` of the line that started
    // the inner one. (`\x09` is how the log shows the tab between state and command.)
    qemu::Step::Type("sessiontest spinner\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "spinning",
    },
    qemu::Step::Monitor("sendkey ctrl-z"),
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    qemu::Step::Type("jobs > /tmp/ij.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ij.out: [1]+  Stopped\\x09sessiontest spinner",
    },
    qemu::Step::Type("bg; jobs > /tmp/ij2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ij2.out: [1]+  Running\\x09sessiontest spinner",
    },
    qemu::Step::Type("fg; echo $IN $? > /tmp/ifg.out\n"),
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    qemu::Step::Expect {
        tag: "console2",
        text: " in front",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ifg.out: inner 130",
    },
    // Behaviour 9: `exit` ends the inner shell and its sub-session; the outer line goes on, and
    // the outer shell reads again ($IN was never its own).
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "back.out: back 0",
    },
    qemu::Step::Type("echo outer ${IN:-unset} > /tmp/outer.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "outer.out: outer unset",
    },
];

/// The `fude-nested` boot's command lines (phase 7.6 Task 8: the second half of `fude-editor`,
/// moved as they were, so that each runs under 80 s). Its first line sets the outer shell's
/// trace as `fude-editor`'s first line does (`editor.out`: the last step reads a suggestion
/// from it).
///
/// - **A shell killed with a shell inside it** (behaviours 9 and 12): the console ends its
///   sub-session and the one below it, the innermost shell hears that and kills its program
///   (`ttytest kill-fude` sees the counter stand still before its own line ends), and the
///   outer line goes on.
/// - **`sudo fude`**: the same as root.
/// - **Its editor**: the inner shell and the root one edit with Fude's own editor, each shown
///   by a trace file of its own (`ie.out`, `re.out`).
/// - **The key input's end** (`sessiontest eof-fude`): a shell started on a job whose key
///   input has ended exits with 0, as on Ctrl+D; it does not ask for the cursor for ever.
/// - **Refused** (behaviour 13): a shell refused a sub-session (its job has one), and one
///   refused a job in its sub-session (the console's jobs are taken), each says so and reads
///   its lines without job control.
/// - **brush's editor** (`FUDE_EDITOR=brush fude`), in a shell inside the shell, and Fude's own
///   reads on after it (behaviour 5b).
/// - **brush's own history** is a file of its own beside Fude's, which Fude's editor keeps.
const FUDE_NESTED: &[qemu::Step] = &[
    // The outer shell's trace, as `fude-editor` sets it: the last step reads it.
    qemu::Step::Type("FUDE_EDITOR_TRACE=/tmp/editor.out; echo traced > /tmp/t.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t.out: traced",
    },
    // Behaviours 9 and 12: a shell (started by `ttytest kill-fude`) with a shell inside it, which
    // runs a counter; the first is killed once the counter runs (that process alone). The console
    // ends both sub-sessions, the innermost shell hears its session hang up and kills its
    // pipeline: `ttytest` sees the counter stand still before it answers, while this line still
    // runs (once the line ends, its shell kills the line's job and everything in it, so a counter
    // read later would show nothing: review I-1). Then the outer line goes on.
    qemu::Step::Type(
        "ttytest kill-fude /tmp/kf.out /tmp/hold.tick; echo after-kill $? > /tmp/ak.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "kf.out: started",
    },
    qemu::Step::Type("echo mid > /tmp/mid.out; fude\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "mid.out: mid",
    },
    qemu::Step::Type("ttytest hold /tmp/hold.tick\n"),
    // `checker` reads the two files in one look, in either order.
    qemu::Step::Seen {
        tag: "checker",
        text: "kf.out: killed, stopped at ",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "ak.out: after-kill 0",
    },
    // `sudo fude`: the admin box, then a root shell on the line, with its own job control.
    // (`whoami` first: the line has an answer of its own, ruling L13.)
    qemu::Step::Type("whoami > /tmp/pre.out; sudo fude; echo sudo-back $? > /tmp/sb.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    // `checker` may log the line's answer after the box is up (it looks every 200 ms).
    qemu::Step::Await {
        tag: "checker",
        text: "pre.out: shelltest",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Type("FUDE_EDITOR_TRACE=/tmp/re.out; id > /tmp/rid.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "rid.out: uid=0(root)",
    },
    qemu::Step::Type("ttytest spin /tmp/sp2.out; echo root $? > /tmp/r.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "sp2.out: spinning",
    },
    // The root shell edits with Fude's own editor too (its own trace file).
    qemu::Step::Await {
        tag: "checker",
        text: "re.out: highlight ttytest blue",
    },
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "checker",
        text: "r.out: root 130",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "sb.out: sudo-back 0",
    },
    // Behaviour 13: a shell whose job has a sub-session already is refused one (BUSY): it says so
    // and reads its lines from its stdin, without job control.
    qemu::Step::Type("sessiontest held-fude\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "holding",
    },
    qemu::Step::Type("echo plain > /tmp/nb.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "nb.out: plain",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fude said: fude: no job control here: ",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "fude exit 0",
    },
    // And one that gets its sub-session but no job in it (the console's jobs for sub-sessions are
    // all taken).
    qemu::Step::Type("sessiontest full-fude\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "full after ",
    },
    qemu::Step::Type("echo full > /tmp/fb.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fb.out: full",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "fude said: fude: no job of its own on the terminal: OpenJob answered BUSY",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "fude exit 0",
    },
    // The key input ended (review I-2): a shell whose job's input the console closed (Ctrl+D at
    // the job's empty cooked line, which a person can type before the editor has set its modes)
    // takes that as the end of its input and exits, as on Ctrl+D; before the fix its editor
    // asked for the cursor's position for ever. `sessiontest eof-fude` makes the moment sure:
    // it holds a job in front, waits for its input to end, and only then starts the shell on
    // it as `logind` starts a login shell; a shell still running after 20 s fails the case.
    qemu::Step::Type("sessiontest eof-fude\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "end the input",
    },
    qemu::Step::Monitor("sendkey ctrl-d"),
    qemu::Step::Expect {
        tag: "checker",
        text: "input ended",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "eof-fude: exit 0",
    },
    // Behaviour 5b: brush's own editor in a shell inside the shell (its job's first connection
    // sets the modes there), and Fude's own reads on in the outer shell after it: a suggestion
    // again.
    qemu::Step::Type(
        "echo b0 > /tmp/b0.out; FUDE_EDITOR=brush fude; echo b-back $? > /tmp/bb.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "b0.out: b0",
    },
    qemu::Step::Type("echo vt > /tmp/vt.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "vt.out: vt",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "bb.out: b-back 0",
    },
    qemu::Step::Type("ec"),
    qemu::Step::Expect {
        tag: "checker",
        text: "editor.out: hint ho b0 > /tmp/b0.out",
    },
    qemu::Step::Monitor("sendkey ctrl-u"),
    // Two histories, two files: Fude's own editor keeps Fude's (`history`, with folders), so
    // brush's own is the file next to it, as on the host; in one file each would write over
    // the other's lines.
    qemu::Step::Type("echo ${HISTFILE##*/} > /tmp/h.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "h.out: brush_history",
    },
];

/// Every fude boot's end: `exit` ends Fude and with it the session.
const FUDE_LOGOUT: &[qemu::Step] = &[
    qemu::Step::Allow {
        tag: "logind",
        text: "session 1 ended",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "session 1 ended",
    },
];

/// The `login-persist` boot's first boot's command lines (phase 10 stage 3, Task 14): as
/// `shelltest`, an admin, in Fude on console 2 ([`FUDE_LOGIN`]): `useradd carol` (the box, then
/// the password), a file `~/keep`, the time zone changed in `/etc/console.conf` (`sudo cp`, a
/// box), and `/var/private` seen there and empty from a root program's view (K9). Then
/// [`FUDE_LOGOUT`] and a wait of one commit interval of `kurafsd` ([`LOGIN_PERSIST_WAIT_MS`]);
/// `accountd` syncs its own changes, `~/keep` waits for that commit.
/// [`login_persist_boot_check`] kills QEMU after that, so the second boot starts from the disk
/// a cut leaves.
const LOGIN_PERSIST_1: &[qemu::Step] = &[
    // Kura history through the ordinary command view. Resolve the saved
    // path from the surviving parent after replacing and removing a file.
    // The four freshly seeded homes share a group commit before the
    // scheduler can select each owner's first hourly root.
    qemu::Step::Pause(LOGIN_PERSIST_WAIT_MS),
    qemu::Step::Type("kura --help > /tmp/kh.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kh.out:   usage [VOLUME]" },
    qemu::Step::Type("kura snap --list > /tmp/ka.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: " automatic " },
    qemu::Step::Type("cd ~; echo original > note; kura snap sample > /tmp/ks.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: "ks.out: committed" },
    qemu::Step::Type("echo changed > note; rm note; kura versions note > /tmp/kv.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: "-sample-" },
    qemu::Step::Type("cp .versions/*-sample-*/note restored; cat restored > /tmp/kr.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kr.out: original" },
    // Real console recovery. Leave the historical source deleted for
    // the copy and confirm a replacement over unsynchronised changes.
    qemu::Step::Type("id=$(kura restore note --list | tail -1 | cut -d ' ' -f1)\n"),
    qemu::Step::Pause(650),
    qemu::Step::Type("kura restore note --from $id --copy --to k5-copy > /tmp/mcopy.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: "mcopy.out: copied" },
    qemu::Step::Type("echo changed > note; kura restore note; echo $? > /tmp/mtty.out\n"),
    qemu::Step::Pause(850),
    qemu::Step::Type("d"),
    qemu::Step::Pause(400),
    qemu::Step::Type("r"),
    qemu::Step::Pause(350),
    qemu::Step::Monitor("sendkey down"),
    qemu::Step::Pause(250),
    qemu::Step::Type("\n"),
    qemu::Step::Pause(800),
    qemu::Step::Type("l"),
    qemu::Step::Pause(200),
    qemu::Step::Type("\n"),
    qemu::Step::Pause(400),
    qemu::Step::Monitor("sendkey down"),
    qemu::Step::Pause(250),
    qemu::Step::Type("\n"),
    qemu::Step::Expect { tag: "checker", text: "mtty.out: 0" },
    qemu::Step::Type("cat note > /tmp/mnow.out\n"),
    qemu::Step::Expect { tag: "checker", text: "mnow.out: original" },
    qemu::Step::Type("echo k-purge-only-92''ab > expired; kura snap erased > /tmp/ke.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: "ke.out: committed" },
    qemu::Step::Type("kura purge --list . > /tmp/kpl.out 2>&1\n"),
    qemu::Step::Expect { tag: "checker", text: "kpl.out: \"expired\"" },
    qemu::Step::Type("kura purge -f expired > /tmp/kp.out 2>&1\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "kp.out: committed" },
    qemu::Step::Type("test ! -e expired && test ! -e .versions/*-erased-*/expired && echo purged > /tmp/kpe.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kpe.out: purged" },
    qemu::Step::Type("mkdir old; echo expired > old/temp; kura clean old absent > /tmp/kc.out 2>&1\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    // Both targets have to reach their own terminal outcome. A transient
    // refusal before the password prompt cannot satisfy either check.
    qemu::Step::InOrder(&[
        (
            "privd",
            "kura.clean approved cleanup for shelltest: granted (password)",
        ),
        (
            "privd",
            "kura.clean approved cleanup for shelltest: no eligible target",
        ),
    ]),
    qemu::Step::Expect { tag: "checker", text: "kc.out: kura clean \"absent\" failed" },
    qemu::Step::Type("test ! -e old && echo cleaned > /tmp/kd.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kd.out: cleaned" },
    qemu::Step::Type("kura volume create docs > /tmp/km.out 2>&1\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "km.out: committed" },
    qemu::Step::Type("kura quota shelltest 40MiB --warn 36MiB > /tmp/kq.out 2>&1\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "kq.out: committed" },
    qemu::Step::Type("useradd carol > /tmp/u-p1.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.add carol for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u-p1.out: useradd: added carol (uid 1003); set a password with passwd carol",
    },
    // A file in the home, which `kurafsd` commits within its interval.
    qemu::Step::Type("echo kept > ~/keep; echo done > /tmp/p0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p0.out: done",
    },
    // The time zone: a whole `console.conf` of one line, written as root (`sudo cp`, a box).
    qemu::Step::Type(
        "printf 'timezone = EST5EDT,M3.2.0,M11.1.0\\n' > /tmp/cc; sudo cp /tmp/cc /etc/console.conf; echo $? > /tmp/p2.out\n",
    ),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root cp for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "p2.out: 0",
    },
    // K9: `/var/private` in a root program's view is there and holds no service's storage:
    // `p3.out` is the count of what `ls -a` lists (hidden names too) only when it ran, so only
    // an empty listing meets `p3.out: 0` (n entries give `p3.out: n`; a missing directory or a
    // refused `sudo`, `p3.out: ls-failed`).
    qemu::Step::Type(
        "sudo ls -a /var/private > /tmp/p3.ls && cat /tmp/p3.ls | wc -l > /tmp/p3.out || echo ls-failed > /tmp/p3.out\n",
    ),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root ls for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "p3.out: 0",
    },
];

/// Lines that fail either `login-persist` boot at once: the fude boots' ([`FUDE_BOOT_FAIL_ON`],
/// an end of `kurafsd` among them since phase 10 stage 4, Task 7) and the Kura boot's failed
/// commit.
fn login_persist_fail_on(second: bool) -> Vec<(&'static str, &'static str)> {
    let mut fail = fail_on(FUDE_BOOT_FAIL_ON);
    fail.push(("kurafsd", " failed: "));
    if second {
        // A home made again means the first boot's homes were lost.
        fail.push(("kurafsd", "homes made"));
    }
    fail
}

/// Milliseconds the first boot of `login-persist` waits after the session ends before its
/// QEMU is killed: a little over `kurafsd`'s commit interval (5 s), so that `~/keep` is on the
/// disk.
const LOGIN_PERSIST_WAIT_MS: u64 = 6000;

/// The `login-persist` boot's second boot's command lines, on the first boot's disk: what
/// the first boot made is there. Run after [`FUDE_LOGIN`] with its two lines on the accounts
/// and the homes changed ([`login_persist_boot_script`]).
const LOGIN_PERSIST_2: &[qemu::Step] = &[
    qemu::Step::Type("kura snap --list > /tmp/ktr.out\n"),
    qemu::Step::Expect { tag: "checker", text: "purges 1 last uid" },
    qemu::Step::Type("test ! -e ~/expired && test ! -e ~/.versions/*-erased-*/expired && echo retained > /tmp/kpe2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kpe2.out: retained" },
    qemu::Step::Type("cat ~/k5-copy > /tmp/mcopy2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "mcopy2.out: original" },
    qemu::Step::Type("cat ~/note > /tmp/mnow2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "mnow2.out: original" },
    qemu::Step::Type("cat ~/.versions/*-before-restore-*/note > /tmp/mundo2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "mundo2.out: changed" },
    qemu::Step::Type("cat ~/restored > /tmp/kr2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "kr2.out: original" },
    qemu::Step::Type("kura usage > /tmp/ku.out\n"),
    qemu::Step::Expect { tag: "checker", text: "limit 41943040" },
    qemu::Step::Type("kura volume list > /tmp/kl.out\n"),
    qemu::Step::Expect { tag: "checker", text: "data/docs" },
    // `id` takes no operand, and `ls -ld /home/carol` is refused to anyone but carol: the
    // accounts' public copy in `/etc` (written from `accountd`'s record, read from its storage)
    // holds the user the first boot added, the smallest free uid.
    qemu::Step::Type("cat /etc/passwd > /tmp/p4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p4.out: carol:1003:1003:",
    },
    qemu::Step::Type("cat ~/keep > /tmp/p5.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p5.out: kept",
    },
    qemu::Step::Type("echo $TZ > /tmp/p6.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p6.out: EST5EDT,M3.2.0,M11.1.0",
    },
    qemu::Step::Type("ls /home > /tmp/p7.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p7.out: carol",
    },
];

/// The `login-persist` boot's script for boot `second` (false: the first): [`FUDE_LOGIN`],
/// whose lines on the accounts and homes are the second boot's (five users, six groups, five
/// homes, none made), the boot's command lines and [`FUDE_LOGOUT`]; the first boot's then
/// waits [`LOGIN_PERSIST_WAIT_MS`] and ends on a harmless monitor command, which holds the
/// script open until the wait is over.
fn login_persist_boot_script(second: bool) -> Vec<qemu::Step<'static>> {
    let login = FUDE_LOGIN.iter().map(|step| match (*step, second) {
        (
            qemu::Step::Seen {
                tag: "accountd",
                text: "4 users, 5 groups (from storage)",
            },
            true,
        ) => qemu::Step::Seen {
            tag: "accountd",
            text: "5 users, 6 groups (from storage)",
        },
        (step, _) => step,
    })
    .filter(move |step| {
        // The second boot makes no home: `kurafsd` logs a line only when it makes one.
        !(second && matches!(step, qemu::Step::Seen { tag: "kurafsd", text: "homes made: 4" }))
    });
    let lines = if second {
        LOGIN_PERSIST_2
    } else {
        LOGIN_PERSIST_1
    };
    let mut script: Vec<qemu::Step> = login.chain(lines.iter().copied()).collect();
    script.extend_from_slice(FUDE_LOGOUT);
    if !second {
        script.push(qemu::Step::Pause(LOGIN_PERSIST_WAIT_MS));
        script.push(qemu::Step::Monitor("info status"));
    }
    script
}

/// The `login-persist` boot (phase 10 stage 3, Task 14): two boots of the login image on one
/// Kura disk (`place`'s, made new for the first). The first adds `carol`, writes `~/keep` and
/// changes the time zone ([`LOGIN_PERSIST_1`]) and is killed after `kurafsd`'s commit; the
/// second finds the account (`accountd` reads it from its storage), the home, its file and
/// the time zone in a new session ([`LOGIN_PERSIST_2`]). Then the disk is checked on the Mac
/// ([`kura::check_image`]).
fn login_persist_boot_check(place: &Place, image: &image::Image) -> Result<(), String> {
    for (which, second) in [
        ("boot 1 (change, cut)", false),
        ("boot 2 (read back)", true),
    ] {
        monitored_login_boot(
            place,
            image,
            &login_persist_boot_script(second),
            &login_persist_fail_on(second),
            FUDE_BOOT_TIMEOUT,
        )
        .map_err(|e| format!("{which}: {e}"))?;
        // The shell types a split literal. Only the test file should ever
        // contain this contiguous marker, including inline metadata copies.
        use std::io::Read;
        let mut disk = std::fs::File::open(place.root.join(&place.files.disk))
            .map_err(|e| e.to_string())?;
        let needle = b"k-purge-only-92ab";
        let mut buf = vec![0; 1024 * 1024];
        let mut keep = 0;
        loop {
            let n = disk.read(&mut buf[keep..]).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            let bytes = &buf[..keep + n];
            if bytes.iter().enumerate().any(|(i, b)| *b == needle[0] && bytes[i..].starts_with(needle)) {
                return Err(format!("{which}: purged data still on disk"));
            }
            keep = bytes.len().min(needle.len() - 1);
            let start = bytes.len() - keep;
            buf.copy_within(start..start + keep, 0);
        }
    }
    let disk = place.root.join(&place.files.disk);
    match kura::check_image(&disk) {
        Ok(report) if report.is_clean() => Ok(()),
        Ok(report) => Err(format!("the disk check is not clean: {report:?}")),
        Err(e) => Err(format!("the disk check failed: {e}")),
    }
}

/// The `login-accounts` boot's command lines (phase 7.6 Task 2c, as `login-admin`; named so in
/// Task 8, which gave that name to the privilege cases, [`LOGIN_ADMIN_BOOT`]; spec §5.2,
/// pre-flight A2, A3, A4, A5, A6, A19; ruling 76-A1): the account tools on Sumi, through
/// `privd`'s grants and the admin box. A boot of its own beside the fude boots (a new entry in
/// the table of boots, not in [`FUDE_BOOTS`]): `shelltest`, an admin, in Fude on console 2
/// ([`FUDE_LOGIN`]), then
/// `cd /tmp`, so that every `.out` is where `checker` reads. Each box is `prompt on 2`, then
/// `shelltest`'s password typed, and is checked by `privd`'s outcome line (the box's words are
/// host-tested, `Wanted::words`: nothing logs them). The steps:
///
/// - **`u1` `useradd bob`**, **`u2` `passwd bob`** (two new passwords typed; `bob-secret` is
///   forbidden in every line, as the fixture's password is), **`u3` `usermod -aG admin,test,guest
///   bob`**: a list the box wraps over two rows; `privd` still grants it.
/// - **`u4`**: `bob` logs in on console 5; his `pwd` is `/home/bob`, his `id` holds `admin`.
/// - **`g1`** (Task 1's I10, ruling 76-T1-cv): `usermod -G '' bob` (target `bob -`: Review
///   Focus 3) takes him out of `admin` while his session is open; his `sudo` is then refused
///   by the policy (`privd` reads the accounts' groups now, not the session's) with no box.
/// - **`u5`**: `userdel bob` while he is logged in: the box and the password come first, then
///   `userdel: bob is logged in` (pre-flight A6). He logs out.
/// - **`u6`**: `userdel bob` leaves a home that holds files (Fude's history is there:
///   pre-flight A5, ruling 76-A5). Even `-r` must preserve automatic history. Approve
///   its cleanup separately and verify recursive removal of the live files.
/// - **`u9`**: `dan` never logged in. After automatic history cleanup a plain
///   `userdel dan` works on the skeleton.
/// - **`u10`** (Review Focus 4): `useradd admin` is refused by the tool (a group has the
///   name), status 1, with no box and no `privd` line. **`u11`**: `userdel root` likewise (a
///   system account, pre-flight A6).
///
/// A `userdel` that ends the removed user's open session is not a step: `privd` refuses the
/// removal while a session is open (`u5`), so only a login racing the removal is ended
/// (`END_SESSIONS_OF_UID`), which no script can time. The steps after `u11` (`n9`, `p5`, `p6`)
/// are [`LOGIN_SUDO`]'s (phase 7.6 Task 8).
const LOGIN_ACCOUNTS: &[qemu::Step] = &[
    qemu::Step::Forbid {
        tag: "",
        text: "bob-secret",
    },
    // The first steps are `FUDE_LOGIN`'s, then `cd /tmp` (pre-flight A19): `shelltest`, an admin, in Fude
    // on console 2. Every `.out` is in `/tmp`, which `checker` reads.
    qemu::Step::Type("cd /tmp; pwd > /tmp/a0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "a0.out: /tmp",
    },
    // e1, e2 (phase 10 stage 3, Task 13): a session's view keeps `/etc` and `/var`, kurafsd's:
    // the accounts' public copy (`test`, uid 1000), and `/var`'s three directories, `private`
    // empty (each service's storage is a volume of its own, added only to that service's view).
    qemu::Step::Type("cat /etc/passwd > /tmp/e1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "e1.out: test:1000:1000:",
    },
    qemu::Step::Type("ls /var > /tmp/e2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "e2.out: log",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "e2.out: private",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "e2.out: state",
    },
    // u1: `useradd bob`: the box (`prompt on 2`, then `shelltest`'s password), `privd`'s outcome
    // line, the tool's own lines. The box's words are host-tested (`Wanted::words`; pre-flight A4).
    qemu::Step::Type("useradd bob > /tmp/u1.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.add bob for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u1.out: useradd: added bob (uid 1003); set a password with passwd bob",
    },
    // u2: `passwd bob`: a box, then the new password twice (echo off, no checker line shows it).
    qemu::Step::Type("passwd bob > /tmp/u2.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.change bob for shelltest: granted (password)",
    },
    qemu::Step::Type("bob-secret\nbob-secret\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "u2.out: password of bob changed",
    },
    // u3: `usermod -aG` with a list the box wraps (two rows: "session 1 wants to set the groups of bob
    // to admin, test, guest" is 62 characters, the box's row 56): `privd` still grants it.
    qemu::Step::Type("usermod -aG admin,test,guest bob > /tmp/u3.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.groups bob admin,test,guest for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u3.out: usermod: groups of bob set to admin, test, guest",
    },
    // u4: `bob` logs in on console 5 (his home was made by `privd`): `pwd` and `id`.
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 5 mark login",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f5"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 5 matches its buffer",
    },
    qemu::Step::Type("bob\n"),
    qemu::Step::Type("bob-secret\n"),
    qemu::Step::ExpectAtMost {
        tag: "accountd",
        text: "verify took",
        max: LOGIN_CHECK_MS_MAX,
        warn: Some(LOGIN_CHECK_MS_WARN),
    },
    qemu::Step::Expect {
        tag: "logind",
        text: "bob logged in on 5 (session 2)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "screen 5 user bob",
    },
    qemu::Step::Type("pwd > /tmp/b1.out; id > /tmp/b2.out; echo ~bob $GROUPS > /tmp/b3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "b1.out: /home/bob",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "b2.out: uid=1003(bob) gid=1003(bob) groups=1003(bob),10(admin),1000(test),1001(guest)",
    },
    // Brush patch 16 (A15): `~bob` and `$GROUPS` come from `/svc/accounts` through Fude's seam;
    // bob is in no file of `/boot/etc`, so without it `~bob` stays as typed and `$GROUPS` is empty.
    qemu::Step::Expect {
        tag: "checker",
        text: "b3.out: /home/bob 1003",
    },
    // g1 (I10, ruling 76-T1-cv): `bob` is taken out of `admin` while his session is open; his next
    // `sudo` is refused by the policy at once, with no box, though his session still holds `admin`.
    // The target is `bob -` (Review Focus 3: no groups).
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("usermod -G '' bob > /tmp/g1.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.groups bob - for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "g1.out: usermod: groups of bob set to none",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f5"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 5 matches its buffer",
    },
    qemu::Step::Forbid {
        tag: "dispd",
        text: "prompt on 5",
    },
    qemu::Step::Type("sudo id 2> /tmp/g2e.out; echo $? > /tmp/g2.out\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for bob: refused (policy)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "g2.out: 2",
    },
    qemu::Step::Allow {
        tag: "dispd",
        text: "prompt on 5",
    },
    // u5: `userdel bob` while he is logged in: the box and the password come first (the session
    // check follows the grant: pre-flight A6), then `bob is logged in`; nothing is removed.
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("userdel bob 2> /tmp/u5e.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.remove bob for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u5e.out: userdel: bob is logged in",
    },
    // bob logs out.
    qemu::Step::Monitor("sendkey ctrl-alt-f5"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 5 matches its buffer",
    },
    qemu::Step::Type("exit\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "session 2 ended",
    },
    // u6: he logged in to Fude, which keeps its history in his home: not the skeleton alone (pre-flight
    // A5, ruling 76-A5), so `userdel bob` leaves everything; `userdel -r bob` removes it all.
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    qemu::Step::Type("userdel bob 2> /tmp/u6e.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.remove bob for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u6e.out: userdel: /home/bob holds files; nothing removed (userdel -r removes them)",
    },
    qemu::Step::Type("userdel -r bob 2> /tmp/kept.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "remove user bob and his files: HAS_HISTORY",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "kept.out: userdel: /home/bob has saved history",
    },
    qemu::Step::Type("kura clean --snapshots home/bob > /tmp/trim-bob.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "kura.clean approved cleanup for shelltest: granted",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "trim-bob.out: committed",
    },
    // Wait a commit interval in guest time for the protected tombstone.
    qemu::Step::Type("sleep 6 && userdel -r bob > /tmp/u6.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.remove bob -r for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u6.out: userdel: removed bob and his files",
    },
    qemu::Step::Forbid {
        tag: "checker",
        text: "u6l.out: bob",
    },
    qemu::Step::Type("ls /home > /tmp/u6l.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "u6l.out: test",
    },
    qemu::Step::Allow {
        tag: "checker",
        text: "u6l.out: bob",
    },
    // u9: `dan` never logged in: his home holds the skeleton alone, so a plain `userdel` works; his
    // groups can be none (`dan -`).
    qemu::Step::Type("useradd dan > /tmp/u9a.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.add dan for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u9a.out: useradd: added dan (uid 1004); set a password with passwd dan",
    },
    qemu::Step::Type("usermod -G '' dan > /tmp/u9b.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.groups dan - for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u9b.out: usermod: groups of dan set to none",
    },
    // Even a never-opened home is protected once provisioned.
    qemu::Step::Type("sleep 6 && kura clean --snapshots home/dan > /tmp/trim-dan.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "kura.clean approved cleanup for shelltest: granted",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "trim-dan.out: committed",
    },
    qemu::Step::Type("sleep 6 && userdel dan > /tmp/u9.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "accounts.remove dan for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "u9.out: userdel: removed dan",
    },
    // u10 (Review Focus 4): a name a group has is refused by the tool, status 1, before any box.
    qemu::Step::Forbid {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Forbid {
        tag: "privd",
        text: "accounts.add admin",
    },
    qemu::Step::Type("useradd admin 2> /tmp/u10e.out; echo $? > /tmp/u10.out\n"),
    // `u10e.out` is written before `u10.out`, which `checker` lists first when it finds both
    // in one look: either order (phase 7.6 Task 8).
    qemu::Step::Await {
        tag: "checker",
        text: "u10.out: 1",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "u10e.out: useradd: a group named admin exists",
    },
    // u11: a system account is refused by the tool before `privd` is asked, status 1.
    qemu::Step::Type("userdel root 2> /tmp/u11e.out; echo $? > /tmp/u11.out\n"),
    // `u11e.out` is written before `u11.out`, which `checker` lists first when it finds both
    // in one look: either order (phase 7.6 Task 8).
    qemu::Step::Await {
        tag: "checker",
        text: "u11.out: 1",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "u11e.out: userdel: root is a system account",
    },
    qemu::Step::Allow {
        tag: "privd",
        text: "accounts.add admin",
    },
    qemu::Step::Allow {
        tag: "dispd",
        text: "prompt on 2",
    },
];

/// The `login-sudo` boot's command lines (phase 7.6 Task 8: the second half of the account
/// tools' boot, moved as they were, so that each runs under 80 s): `shelltest`, an admin, in
/// Fude on console 2 ([`FUDE_LOGIN`]), then `cd /tmp` (pre-flight A19).
///
/// - **`n9`** (Task 1, ruling 76-T1-cv): nine `sudo id` in one session, one after the other,
///   are all granted: the eight a requester may have at a time are released as each ends.
/// - **`l3`** (Task 8, ruling 76-T4c-snap): `sessiontest lists 3` asks for three process lists
///   and reads none: two boxes, two grants, and the third is refused `BUSY` before any box
///   (`privd`: `2 unread process or socket lists of this session`; `prompt on 2` forbidden
///   meanwhile).
///   The program then ends, and its lists with it.
/// - **`p5`** (Task 4c, spec §5.4): `ps -a`, after the box, lists `[init]`, `[dispd]` and
///   `shelltest`'s `/bin/fude` (one `grep -c` of the three rows). Its grant also shows that
///   `l3`'s two lists were given back when their reader ended (`PEER_CLOSED`), or it would be
///   `BUSY`. **`p6`**: `guest` logs in on console 3 and types `ps -a` at its `sessiontest`
///   prompt: `privd` refuses it by the policy, with no box (`prompt on 3` forbidden).
/// - **`v9`** (final fix wave, review I-A, ruling 76-final-A): `stacktest sudo-hold` runs eight
///   `sudo fude -c 'sleep 600 &'`, each through the box, in its own job: each root Fude ends
///   at once, but its background `sleep` holds its view as long as `stacktest` (its job)
///   lives. (Typed at Fude's prompt the eight would not stay: Fude kills each finished
///   pipeline's job, its children with it, invariant P3.) A ninth `sudo id` is then refused
///   `BUSY` before any box (`prompt on 2` forbidden; `v9.out: held 8`, `v9.out: sudo: id:
///   BUSY`, `v9.out: exit 3`): `privd` counts live views, not processes. The old count of
///   processes showed the ninth a box.
const LOGIN_SUDO: &[qemu::Step] = &[
    // Pre-flight A19: `checker` reads `/tmp`, not `shelltest`'s home.
    qemu::Step::Type("cd /tmp; pwd > n0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "n0.out: /tmp",
    },
    // n9 (Task 1, ruling 76-T1-cv): a ninth `sudo` in one session, the earlier ones ended, is granted:
    // the count of root programs is released as each ends.
    qemu::Step::Type(
        "n=0; for i in {1..9}; do sudo id >/tmp/n9&&n=$((n+1)); done; echo $n >/tmp/n9d.out\n",
    ),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root id for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "n9d.out: 9",
    },
    // l3 (Task 8, ruling 76-T4c-snap): three process lists asked for and none read. The first
    // two are granted through the box; the third is refused `BUSY` before any box (two
    // unread lists are an app's most); `sessiontest` says how each went, then ends, which
    // closes its two lists.
    qemu::Step::Type("sessiontest lists 3\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "processes.list  for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "processes.list  for shelltest: granted (password)",
    },
    qemu::Step::Forbid {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Expect {
        tag: "privd",
        text: "processes.list  for shelltest: refused (2 unread process or socket lists of this session)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "lists: granted granted BUSY",
    },
    qemu::Step::Allow {
        tag: "dispd",
        text: "prompt on 2",
    },
    // p5 (Task 4c, spec §5.4): `ps -a`, after the box ("list every process", host-tested:
    // `processes_list_is_an_action`), lists every process with its user: the services by name
    // in brackets (`init` starts them with no command line), and `shelltest`'s login shell,
    // `/bin/fude`. One `grep` counts the three rows: `[init]`, `[dispd]`, and `shelltest`'s
    // `/bin/fude` (`checker` cuts a line at 128 bytes, and the rows are matched whole).
    qemu::Step::Type(
        "ps -a > p5.out; grep -c -E ' \\[(init|dispd)\\]$|^shelltest .* /bin/fude$' p5.out > p5c.out\n",
    ),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "processes.list  for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "p5c.out: 3",
    },
    // p6 (pre-flight A17): `guest`, in no group the policy names, is refused `ps -a` by the
    // policy with no box. It types at its `sessiontest` prompt on console 3, which runs a
    // typed program as it is (no redirections).
    qemu::Step::Await {
        tag: "dispd",
        text: "screen 3 mark login",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f3"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 3 matches its buffer",
    },
    qemu::Step::Type("guest\n"),
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "logind",
        text: "guest logged in on 3",
    },
    qemu::Step::Forbid {
        tag: "dispd",
        text: "prompt on 3",
    },
    qemu::Step::Type("ps -a\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "processes.list  for guest: refused (policy)",
    },
    qemu::Step::Allow {
        tag: "dispd",
        text: "prompt on 3",
    },
    qemu::Step::Monitor("sendkey ctrl-alt-f2"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    },
    // v9 (final fix wave, ruling 76-final-A): eight root Fudes that end at once, each leaving
    // a background `sleep` that holds its view; then a ninth `sudo`, refused before any box.
    qemu::Step::Type("stacktest sudo-hold\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Forbid {
        tag: "dispd",
        text: "prompt on 2",
    },
    // `stacktest` writes the one file after the ninth `sudo`: `checker` logs it in order.
    qemu::Step::Expect {
        tag: "checker",
        text: "v9.out: held 8",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "v9.out: sudo: id: BUSY",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "v9.out: exit 3",
    },
    qemu::Step::Allow {
        tag: "dispd",
        text: "prompt on 2",
    },
];

/// The `fude-kibi` boot's command lines (phase 7.6; `third_party/kibi/SUMI.md`): kibi, the
/// default text editor, on Fude's console. kibi writes its files as `/tmp/*.out`, so `checker`
/// logs what it saved; kibi writes no newline after the last line and `checker` logs only
/// whole lines, so each text ends with Enter before Ctrl+S. Each `kibi` line is followed by [`KIBI_UP`]: keys typed before kibi's
/// job is in front would go to the shell. Ctrl keys go as `sendkey`.
///
/// - **`EDITOR`** is `kibi` in a new session.
/// - **Edit and save**: text typed, Ctrl+S, Ctrl+Q.
/// - **A lone Esc** (Review Focus 1) ends a search at once: the `C` typed after it is
///   written. Were kibi's read to wait for the next key, `ESC C` would be read as one key and
///   no `C` written.
/// - **Ctrl+E** (Review Focus 4): a program that does not exist leaves kibi editing; `cat`'s
///   output is pasted.
/// - **A file in `/sys`** (Review Focus 5): saving is refused, kibi quits at the second
///   Ctrl+Q with 0, and `/sys` holds no such file.
/// - **Not a terminal** (Review Focus 3): `kibi` with its input from a file refuses at once
///   (not 0), and the next line runs.
/// - **C** (Task 4, phase 7.8's TCC): a program typed in kibi, compiled with `tcc` and run.
const FUDE_KIBI: &[qemu::Step] = &[
    qemu::Step::Type("echo editor $EDITOR > /tmp/ed.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ed.out: editor kibi",
    },
    // Edit and save.
    qemu::Step::Type("kibi /tmp/k.out\n"),
    qemu::Step::Pause(KIBI_UP),
    qemu::Step::Type("hello kibi\n"),
    qemu::Step::Monitor("sendkey ctrl-s"),
    qemu::Step::Expect {
        tag: "checker",
        text: "k.out: hello kibi",
    },
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Pause(KIBI_DOWN),
    // A lone Esc.
    qemu::Step::Type("kibi /tmp/e.out\n"),
    qemu::Step::Pause(KIBI_UP),
    qemu::Step::Type("ab"),
    qemu::Step::Monitor("sendkey ctrl-f"),
    qemu::Step::Type("zz"),
    qemu::Step::Monitor("sendkey esc"),
    qemu::Step::Type("C\n"),
    qemu::Step::Monitor("sendkey ctrl-s"),
    qemu::Step::Expect {
        tag: "checker",
        text: "e.out: abC",
    },
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Pause(KIBI_DOWN),
    // Ctrl+E: a program that does not exist, then `cat`'s output pasted after the `x`.
    qemu::Step::Type("kibi /tmp/c.out\n"),
    qemu::Step::Pause(KIBI_UP),
    qemu::Step::Monitor("sendkey ctrl-e"),
    qemu::Step::Type("nosuchprog\n"),
    qemu::Step::Type("x"),
    qemu::Step::Monitor("sendkey ctrl-e"),
    qemu::Step::Type("cat /tmp/ed.out\n"),
    qemu::Step::Type("\n"),
    qemu::Step::Monitor("sendkey ctrl-s"),
    qemu::Step::Expect {
        tag: "checker",
        text: "c.out: xeditor kibi",
    },
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Pause(KIBI_DOWN),
    // A file in `/sys`: the save is refused, the text is unsaved, the second Ctrl+Q quits.
    qemu::Step::Type("kibi /sys/k.txt; echo ro $? > /tmp/ro.out\n"),
    qemu::Step::Pause(KIBI_UP),
    qemu::Step::Type("y"),
    qemu::Step::Monitor("sendkey ctrl-s"),
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Pause(KIBI_DOWN),
    qemu::Step::Expect {
        tag: "checker",
        text: "ro.out: ro 0",
    },
    qemu::Step::Type("ls /sys/k.txt; echo ls $? > /tmp/ro2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "ro2.out: ls 1",
    },
    // Not a terminal: refused at once, and the next line runs.
    qemu::Step::Type("kibi /tmp/n.txt < /tmp/ed.out; echo nt $? > /tmp/nt.out\n"),
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "checker",
        text: "nt.out: nt 1",
    },
    qemu::Step::Type("echo after > /tmp/af.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "af.out: after",
    },
    // C written in kibi, compiled by TCC on Sumi and run (Task 4).
    qemu::Step::Type("kibi /tmp/hi.c; echo kibi $? > /tmp/hk.out\n"),
    qemu::Step::Pause(KIBI_UP),
    qemu::Step::Type(
        "#include <stdio.h>\nint main(void) { puts(\"written in kibi\"); return 0; }\n",
    ),
    qemu::Step::Monitor("sendkey ctrl-s"),
    qemu::Step::Monitor("sendkey ctrl-q"),
    qemu::Step::Pause(KIBI_DOWN),
    qemu::Step::Expect {
        tag: "checker",
        text: "hk.out: kibi 0",
    },
    qemu::Step::Type("tcc -o /tmp/hi /tmp/hi.c; /tmp/hi > /tmp/hi.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "hi.out: written in kibi",
    },
];

/// The `fude-tools` boot's command lines (phase 7.6 Task 3, spec §5.3): the time zone. The
/// session's `TZ` is `console.conf`'s `timezone` (`logind` sets it); the test configuration's is
/// `CET-1CEST,M3.5.0,M10.5.0/3`, so the zone is CET or CEST by the date the boot runs on, not
/// by the machine. Each step writes a file and then a second file holding the answer of a
/// `grep -c` (`1`: the line was right), because the date and the hour differ from run to run
/// and a step matches fixed text. The first line is `cd /tmp` (pre-flight A19: a relative file
/// of `shelltest`'s home is one `checker` cannot read).
///
/// - **z1**: `date` ends in ` CET` or ` CEST`.
/// - **z2**: `date -u` ends in ` UTC`.
/// - **z3**: `TZ=UTC0 date` ends in ` UTC`.
/// - **z4**: `touch t; ls -l t`: the hour of its time is `date`'s, taken before and after
///   (one of the two: the minute may turn between them).
/// - **z5** (Review Focus 2): `TZ=Europe/Amsterdam date` ends in ` UTC`, as musl gives a C
///   program for a `TZ` that is no rule.
/// - **z6**: `tcc` compiles `tz.c` (`/sys/share/test/tcc/tz.c`), whose `localtime` through musl
///   prints `HH ZONE`: the hour is `date`'s (before or after) and the zone is the name `date`
///   prints for that moment, so the tool and the C library agree on summer time.
/// - **z7** (phase 7.6 Task 3 fix round 1, review I1, ruling 76-T3-dst): under
///   `TZ=CET-1CEST`, a summer name with no change rules, `./tz N` and `date -d @N` at a winter
///   (1 Dec 2026) and a summer (1 Aug 2026) instant print the same hour and zone, and the
///   C program's are the hand-computed `13 CET` and `14 CEST`. It needs musl's patch
///   (`third_party/musl/SUMI.md`, change 9): without it musl is on summer time all year but
///   one hour (z7: `14 CEST` in December).
///
/// Each step was seen failing with its fix taken out: `logind` setting no `TZ` (z6: `16 UTC`),
/// `date` always UTC (z1), `date -u` local (z2), the tools ignoring `TZ` (z3), `ls -l` in UTC
/// (z4), and a `TZ` that is no rule read as the system's zone instead of UTC (z5).
///
/// `ps` (p1 to p4) and the tool fixes (t1 to t4) are [`FUDE_PS`]'s (phase 7.6 Task 8).
const FUDE_TOOLS: &[qemu::Step] = &[
    qemu::Step::Type("cd /tmp; date > z1.out; grep -c -E ' (CET|CEST)$' z1.out > z1c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "z1c.out: 1",
    },
    qemu::Step::Type("date -u > z2.out; grep -c ' UTC$' z2.out > z2c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "z2c.out: 1",
    },
    qemu::Step::Type("TZ=UTC0 date > z3.out; grep -c ' UTC$' z3.out > z3c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "z3c.out: 1",
    },
    // The hour of `ls -l`'s time is `date`'s (before and after, for the minute that turns).
    qemu::Step::Type("h1=$(date | cut -d' ' -f5 | cut -d: -f1); touch t; ls -l t > z4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "z4.out: -rw",
    },
    qemu::Step::Type(
        "h2=$(date | cut -d' ' -f5 | cut -d: -f1); grep -c -E \" ($h1|$h2):[0-9][0-9] t$\" z4.out > z4c.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "z4c.out: 1",
    },
    qemu::Step::Type("TZ=Europe/Amsterdam date > z5.out; grep -c ' UTC$' z5.out > z5c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "z5c.out: 1",
    },
    // A C program's `localtime` agrees with `date`.
    qemu::Step::Type(
        "h1=$(date | cut -d' ' -f5 | cut -d: -f1); tcc -o tz /sys/share/test/tcc/tz.c; ./tz > z6.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "z6.out: ",
    },
    qemu::Step::Type(
        "h2=$(date | cut -d' ' -f5 | cut -d: -f1); z=$(date | cut -d' ' -f6); grep -c -E \"^($h1|$h2) $z$\" z6.out > z6c.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "z6c.out: 1",
    },
    // A summer name with no change rules: POSIX's default, in the C library and the tool.
    qemu::Step::Type(
        "TZ=CET-1CEST ./tz 1796126400 > z7w.out; TZ=CET-1CEST ./tz 1785585600 > z7s.out\n",
    ),
    // `checker` logs the two files as they are written, in either order (ruling 76-T5b-z7: a
    // boot of Task 5b's full run saw `z7w` 0.2 s before `z7s`), so `z7s` is met whenever it
    // comes.
    qemu::Step::Seen {
        tag: "checker",
        text: "z7s.out: 14 CEST",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "z7w.out: 13 CET",
    },
    qemu::Step::Type(
        "for w in 1796126400 1785585600; do h=$(TZ=CET-1CEST date -d @$w | cut -d' ' -f5 | cut -d: -f1); z=$(TZ=CET-1CEST date -d @$w | cut -d' ' -f6); echo $h $z; done > z7d.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "z7d.out: 13 CET",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "z7d.out: 14 CEST",
    },
];

/// The `fude-ps` boot's command lines (phase 7.6 Task 8: the second half of `fude-tools`,
/// moved as they were, so that each runs under 80 s). Its first line is `cd /tmp` (pre-flight
/// A19).
///
/// Then `ps` (phase 7.6 Task 4c, spec §5.4):
///
/// - **p1**: `ps` lists the session: the shell (`/bin/fude`) and itself (`/bin/ps`).
/// - **p2**: `sleep 5 &`, then `ps`: the background pipeline is listed too.
/// - **p3** (ruling 76-C8 m3): `only /tmp -- ps`: narrowed, it gets no `session` and lists
///   only its own pipeline (no `/bin/fude` line while it runs).
/// - **p4** (Review Focus 5): `env A=<150 é> ps`: the start is not refused, and `env`'s line,
///   past 256 bytes, ends in `…` (a `grep -c` of the line's end).
///
/// Then the four tool fixes (phase 7.6 Task 6, spec §5.9):
///
/// - **t1**: `head -2` of three lines, `tail -1` of those: `2` (`-NUM` is `-n NUM`).
/// - **t2**: `rm -r` of a folder with an unremovable file goes on, reports it, removes the
///   rest and exits 1.
/// - **t3** (pre-flight A25 (b)): `touch -d @1000000000 o` gives a file of 2001, `touch o` makes
///   it today's (`ls -l` shows minutes, so a given old time is what shows the change; `2001-09-`
///   holds in every zone).
/// - **t4**: `grep 'caf.$'` matches `café`: `.` is a character.
///
/// - **m1**: `mv` and `cp` between the home (Kura) and `/tmp` (`ramfsd`), where `mv` has to copy
///   and look before it removes: the script `user/testprogs/files/mv.sh`, which looks at the
///   contents on both sides after each case. No service is stopped here: that would need a boot
///   of its own.
/// - **k1**: `awk` (`third_party/awk`): the script `user/testprogs/files/awk.sh`, with the sums a
///   person would ask for, input that is odd, and the three ways to start a program, which
///   must say that they cannot.
///
/// t1 to t4 were seen failing with their fix taken out: `-NUM` unknown (t1), `rm -r` stopping at its
/// first failure (t2), `ramfsd` refusing `SET_TIMES` (t3), `grep` built for bytes (t4). The
/// commands are typed short: this boot's time is the typing (about 55 ms a key).
const FUDE_PS: &[qemu::Step] = &[
    // Pre-flight A19: `checker` reads `/tmp`, not `shelltest`'s home.
    qemu::Step::Type("cd /tmp; pwd > p0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p0.out: /tmp",
    },
    // p1 (Task 4c): the session's processes: the shell, `/bin/fude` (`logind` starts it with
    // its path as its command line; pre-flight A17 expected `[fude]`, a shell started with
    // none), and itself, by the path Fude started it by (`std` passes its program as
    // argument 0). A `grep -c` of the two rows in `p1.out` itself (fix round 1, review
    // minor 8: no other file's line can stand in for them).
    qemu::Step::Type("ps > p1.out; grep -c -E '  /bin/(fude|ps)$' p1.out > p1c.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p1c.out: 2",
    },
    // p2: a background pipeline of the session is listed too.
    qemu::Step::Type("sleep 5 & ps > p2.out; kill %1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "/bin/sleep 5",
    },
    // p3 (ruling 76-C8 m3): narrowed by `only`, `ps` gets no `session` and lists its own
    // pipeline's job: itself, and not the shell (whose row would come first, by its pid).
    qemu::Step::Forbid {
        tag: "checker",
        text: "/bin/fude",
    },
    qemu::Step::Type("only /tmp -- ps > p3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "p3.out:   PID",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "/bin/ps",
    },
    qemu::Step::Allow {
        tag: "checker",
        text: "/bin/fude",
    },
    // p4 (Review Focus 5): a command line past 256 bytes, cut inside `é` (two bytes): the
    // start is not refused and `ps` shows `env`'s line ending in `…`. The line is longer than
    // `checker` shows (128 bytes), so `grep` looks at its end. `env ps`: `std` passes the
    // `session` `env` holds on to `ps` (spec §5.4).
    qemu::Step::Type(
        "e=$'\\u00e9'; a=; for i in {1..150}; do a=$a$e; done; t=$'\\u2026'; env A=$a ps > p4.out; grep -c \"/bin/env A=$e.*$t\\$\" p4.out > p4c.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "p4c.out: 1",
    },
    // t1: `-NUM` is `-n NUM`: `head -2` of three lines, then `tail -1` of those: `2`. (The
    // commands are typed short: this boot's time is the typing, at about 55 ms a key.)
    qemu::Step::Type("printf '1\\n2\\n3\\n'>a;head -2 a|tail -1>t1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t1.out: 2",
    },
    // t2: `rm -r` goes on past `r/a/f` (`r/a` takes no removals): `b` is gone, `a` stays, the
    // failure is said, the status 1.
    qemu::Step::Forbid {
        tag: "checker",
        text: "t2l.out: b",
    },
    qemu::Step::Type(
        "mkdir -p r/a r/b;touch r/a/f r/b/g;chmod 500 r/a;rm -r r 2>t2e.out;echo $?>t2.out;ls r>t2l.out\n",
    ),
    // The files are written in the order `t2e.out`, `t2.out`, `t2l.out`, but `checker` may log
    // the first alone, or a batch in name order: `Seen` meets each wherever it comes
    // (review I1, as Task 3's z7).
    qemu::Step::Seen {
        tag: "checker",
        text: "t2.out: 1",
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "t2e.out: rm: r/a/f: permission denied",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t2l.out: a",
    },
    qemu::Step::Allow {
        tag: "checker",
        text: "t2l.out: b",
    },
    // t3 (pre-flight A25 (b)): a given old time shows, then `touch` makes it today's.
    qemu::Step::Type(
        "touch -d @1000000000 o;ls -l o|grep -c 2001-09- >t3a.out;touch o;ls -l o|grep -c 2001-09- >t3b.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "t3a.out: 1",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t3b.out: 0",
    },
    // t4: `.` is one character, not one byte of `é`.
    qemu::Step::Type("e=$'\\u00e9';echo caf$e|grep 'caf.$'>t4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t4.out: café",
    },
    // m1: the script says a line for each case, and FAILED for one that went wrong, which fails
    // the boot at once.
    qemu::Step::Type("fude /sys/share/test/files/mv.sh >m1.out 2>&1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: a file went to /tmp and back, with its mode and time",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: a folder went to /tmp and back",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: a file replaced another one",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: a file with the time 0 went to /tmp and back",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: several went into one folder, and nowhere without one",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: no folder was replaced or joined",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: /tmp itself stayed, with all that is in it",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: mv: a full /tmp cost no file, and with room it went",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "m1.out: cp: files and a folder were copied, and their sources stayed",
    },
    // k1: the script says a line for each case here too, and FAILED for the first that went wrong.
    qemu::Step::Type("fude /sys/share/test/files/awk.sh >k1.out 2>&1\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: added up the orders of each customer",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: read 5000 rows with commas",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: took nothing, a missing file and bytes that are no text",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: counted letters, and a point stayed a point",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: wrote a file and read it back",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k1.out: awk: said that it starts no other programs",
    },
];

/// The `fude-jobs` boot's command lines (phase 7.6 Task 5a, spec §5.5.1, §5.5.2). The first
/// line is `cd /tmp` (pre-flight A19: `checker` reads `/tmp`, not `shelltest`'s home). Each
/// line that starts a program writes a file first, so the next line is typed only once the
/// command line's console job is in front (it is from before its first command, plan 7e
/// Task 3) and goes to the program, not to Fude.
///
/// - **j1**: `cat > j1.out; cat > j1b.out`, with `one`, Ctrl+D, `two`, Ctrl+D typed: Ctrl+D
///   ends the first `cat`'s input alone (ruling 76-D28). `consoled` makes the job a new stdin
///   at Ctrl+D and Fude takes it (`TAKE_INPUT`) before the second `cat` starts, so that one
///   reads `two` (before 7.6 it read end of input at once and `j1b.out` stayed empty).
/// - **j2**: `echo typed > j2.out` typed while `sleep 5` runs: the line is in the sleep's
///   stdin, unread, when its command ends; `consoled` takes it back into the type-ahead and
///   Fude's prompt runs it (before 7.6 it was lost with the job). Typing the line takes
///   about 1.5 s, so it is all typed before the sleep ends.
/// - **j3** (ruling 76-T5a-flush): `echo late > j3.out` typed while `sleep 5` runs, then
///   Ctrl+C: the interrupt drops what was typed ahead, as Unix's tty does, so the line never
///   runs (`j3.out` is forbidden to the end), and the next line typed at the prompt does
///   (`j3b.out: after`). The run's end (`terminal restored`) is the answer the next line
///   waits for.
///
/// Task 5b's (spec §5.5.4, §5.5.5, §5.5.7, §5.5.8; its brief's j3 to j6, numbered on from 5a's):
///
/// - **j4**: `exec 3>j4.out; echo three | ccat3; exec 3>&-`: Fude hands the shell's fd 3 on as
///   `fd:3`, through the file's pump, and `ccat3` (a C program) writes its stdin there
///   (`j4.out: three`; before, nothing past 2 was handed on).
/// - **j5**: pipelines of 20 stages: `echo` and 19 programs carry their line to the end
///   (`j5.out: twenty`); then `{ sleep 5; echo t; }` and the same 19, of which the last,
///   `ttytest streams`, still has the terminal: its stdout and stderr are the console's
///   (`j5t.out: streams 011 …`). The first stage holds its pipe open for 5 s, so every `cat`
///   is still waiting when `ttytest` starts: 20 programs hold a connection to the job at
///   once (`sleep` among them), each its own. With 16 connections a job it was past the 15 a
///   job gave its programs, got no `tty` (Fude printed `no terminal for …`) and answered
///   `streams 000 0x0`. (Without the sleep the `cat`s ended as they went, and 16 sufficed.)
/// - **j6**: `always ls = ~/nope`, then `ls`: refused with one plain line (`j6e.out`, the
///   rule as the shell expanded it) and status 126 (`j6.out`), not brush's `error: failed to
///   execute command …`.
/// - **j7** (pre-flight A10; fix round 1, review m2): a `fude -c` started by `env -i` in a
///   narrowed view prints its uid and euid (`j7.out: 1002 1002`): with no `UID` or `USER` in
///   its environment only the kernel's stamp can answer (`own_uid`); with it returning
///   nothing the line was empty. `env` sees no `UID` (`j7e.out: 0`): `UID` and `EUID` are
///   shell variables, not exported; that half is a regression check (with the old
///   `set_var` put back it still printed 0: brush's `wellknownvars` replaced the imported
///   `UID` with a variable that is not exported).
///
/// From j8 on the steps are [`FUDE_WAIT`]'s (phase 7.6 Task 8).
const FUDE_JOBS: &[qemu::Step] = &[
    qemu::Step::Type("cd /tmp; echo go > j0.out; cat > j1.out; cat > j1b.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j0.out: go",
    },
    qemu::Step::Type("one\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j1.out: one",
    },
    qemu::Step::Monitor("sendkey ctrl-d"),
    qemu::Step::Type("two\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j1b.out: two",
    },
    qemu::Step::Monitor("sendkey ctrl-d"),
    qemu::Step::Type("echo go > j2a.out; sleep 5\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j2a.out: go",
    },
    qemu::Step::Type("echo typed > j2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j2.out: typed",
    },
    qemu::Step::Forbid {
        tag: "checker",
        text: "j3.out",
    },
    qemu::Step::Type("echo go > j3a.out; sleep 5\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j3a.out: go",
    },
    qemu::Step::Type("echo late > j3.out\n"),
    qemu::Step::Monitor("sendkey ctrl-c"),
    qemu::Step::Expect {
        tag: "console2",
        text: "terminal restored (job",
    },
    qemu::Step::Type("echo after > j3b.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j3b.out: after",
    },
    qemu::Step::Type("exec 3>j4.out; echo three | ccat3; exec 3>&-\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j4.out: three",
    },
    qemu::Step::Type(
        "p=cat; for i in {2..18}; do p=\"$p|cat\"; done; eval \"echo twenty|$p|cat >j5.out\"\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "j5.out: twenty",
    },
    // No terminal for the last stage fails at once, not at the boot's end.
    qemu::Step::Forbid {
        tag: "checker",
        text: "j5t.out: streams 000",
    },
    qemu::Step::Type("eval \"{ sleep 5; echo t; }|$p|ttytest streams j5t.out\"\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j5t.out: streams 011 ",
    },
    qemu::Step::Allow {
        tag: "checker",
        text: "j5t.out: streams 000",
    },
    qemu::Step::Type("always ls = ~/nope; ls 2> j6e.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j6e.out: fude: ls: not run: the rule \"always ls = /home/shelltest/nope\" cannot be applied: /home/shelltest/nope does not exist",
    },
    qemu::Step::Type("echo $? > j6.out; always -r ls\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j6.out: 126",
    },
    qemu::Step::Type("only /tmp -- env -i /bin/fude -c 'echo $UID $EUID' > j7.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j7.out: 1002 1002",
    },
    qemu::Step::Type("env | grep -c '^UID=' > j7e.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j7e.out: 0",
    },
];

/// The `fude-wait` boot's command lines (phase 7.6 Task 8: the second half of `fude-jobs`,
/// moved as they were, so that each runs under 80 s; j9's two files are waited for in either
/// order). Its first line is `cd /tmp` (pre-flight A19).
///
/// - **j8** (fix round 1, review I1, ruling 76-T5b-rfd): `exec 3<j8.in; while read -u 3 x; do
///   echo $x; done | sort`: the loop reads fd 3 while `sort`, a stage beside it, runs; `sort`
///   is not given the file, so the loop reads every line (`j8.out: a`, `b`, `c`). Before,
///   `sort`'s pump on fd 3 read the file ahead and the loop read nothing.
///
/// Task 5c (brush patch 17; its brief's `j7`, numbered `j9` here, as 5a and 5b took j1 to j8):
///
/// - **j9**: `fude -c 'exit 3' | cat & last=$!; jobs -p > j9.p; read first < j9.p; wait $last;
///   echo $? > j9b.out; wait; wait $first; echo $? > j9.out`: `wait` for the last stage of an `&`
///   pipeline gives its own status (`j9b.out: 0`), then `wait` for the first its own (`j9.out:
///   3`; `j9b.out` is written first, but `checker` lists `j9.out` first when it finds both in
///   one look, so the steps wait for the two in either order). `jobs -p` gives the job's first
///   process; read through a file, since `$(jobs -p)`
///   runs in a subshell that has no jobs, and `jobs -p %1` is not implemented. The brief's
///   form (`wait $first` alone, `j9.out: 3`) passed with the old code too: brush's
///   `Job::wait` returned the status of the job's first stage (it overwrote the result as it
///   popped the stages from the back), so only waiting for the last stage fails there
///   (`j9b.out: 3`, then `wait $first` is 127).
///
/// Task 5d (spec §5.5.3, invariant P3; its brief's j8 to j10, numbered j10 to j12 here): an
/// `&` list that is not a pipeline of plain commands runs in a Fude of its own (`fude
/// --list`), with a pid from its start. Before, it ran as a task of the shell's, with none.
///
/// - **j10**: `{ sleep 1; echo a>j10a.out; }& p=$!; wait $p; echo $? ${p:+p}>j10b.out`: `$!`
///   is set at once and `wait` for it gives the list's status (`j10b.out: 0 p`; before,
///   `$!` was empty: `j10b.out: 0 `), and the list ran (`j10a.out: a`). The list writes
///   `j10a.out` before the shell writes `j10b.out`, which `checker` lists after it.
/// - **j11**: `f() { sleep 30; }; f& sleep 1; kill %1; wait %1`: a function run with `&` is a
///   process that `kill %1` ends: `wait %1` gives 128 + `TERM`'s number (`j11.out: 143`;
///   before, the task could not be killed and `wait` gave 0 after 30 s), and its `sleep`,
///   in a job below the list's, ended with it (`j11s.out: 0`: `ps` lists no `sleep 30`).
/// - **j12** (pre-flight A16: no `;` after `&`): `x=1; { echo $x $$ $BASHPID>j12.out; }&
///   wait`: the list's Fude has the shell's variables (`x` is 1), its `$$` is the shell's (it
///   is told it: `FUDE_SHELL_PID`) and its `$BASHPID` its own; the shell compares them
///   itself (`j12s.out: 0 1`; as a task, `$BASHPID` was the shell's: `1 1`).
/// - **j13** (fix round 1, review I1, ruling 76-T5d-fds): `exec 3>j13.out; { { echo
///   three>&3; }& wait; } 2>j13e.out`: the list's Fude takes the `fd:3` it is given into its
///   open files at its start, so `>&3` writes the shell's file (`j13.out: three`; before, brush
///   on Sumi held fds 0 to 2 alone and the list said `error: bad file descriptor: 3`). The
///   list's stderr, where its prelude's errors would go too (they reach no log), is
///   `j13e.out`: no `checker` line of it may say `error` or `fude`, and it holds no line but
///   the interactive shell's own job line (`[1]+`, a tab and the pid, which goes to the
///   group's stderr too): `j13s.out: 0`. Seen failing with `given_fds` taken out of
///   `run_sumi` (`j13e.out: error: bad file descriptor: 3`).
/// - **j14** (phase 7.6 Task 7, spec §5.7): `{ for i in {1..140}; do sleep 40 & done; } 2>j14.out`:
///   a start refused for memory prints `not enough memory` (`j14.out: error: failed to execute
///   command 'sleep': not enough memory`; before Task 4b the kernel's `NoMemory` read
///   `NoMemory (os error -3)`). The session's frames run out at about 65 sleeps, before its 128
///   processes; the kernel's refusal is the same `NoMemory` for both. Last: the sleeps outlive
///   the script.
const FUDE_WAIT: &[qemu::Step] = &[
    // Pre-flight A19: `checker` reads `/tmp`, not `shelltest`'s home.
    qemu::Step::Type("cd /tmp; pwd > w0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "w0.out: /tmp",
    },
    qemu::Step::Type(
        "echo b > j8.in; echo c >> j8.in; echo a >> j8.in; exec 3<j8.in; while read -u 3 x; do echo $x; done | sort > j8.out; exec 3<&-\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "j8.out: a",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "j8.out: b",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "j8.out: c",
    },
    qemu::Step::Type(
        "fude -c 'exit 3' | cat & last=$!; jobs -p > j9.p; read first < j9.p; wait $last; echo $? > j9b.out; wait; wait $first; echo $? > j9.out\n",
    ),
    // `j9b.out` is written first and `j9.out` after the two `wait`s, but `checker` lists
    // `j9.out` first when it finds both in one look: either order (phase 7.6 Task 8).
    qemu::Step::Await {
        tag: "checker",
        text: "j9.out: 3",
    },
    qemu::Step::Await {
        tag: "checker",
        text: "j9b.out: 0",
    },
    qemu::Step::Type("{ sleep 1; echo a>j10a.out; }& p=$!; wait $p; echo $? ${p:+p}>j10b.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j10a.out: a",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "j10b.out: 0 p",
    },
    qemu::Step::Type(
        "f() { sleep 30; }; f& sleep 1; kill %1; wait %1; echo $?>j11.out; ps|grep -c '[s]leep 30'>j11s.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "j11.out: 143",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "j11s.out: 0",
    },
    qemu::Step::Type(
        "x=1; { echo $x $$ $BASHPID>j12.out; }& wait; read a b c<j12.out; [ $b = $$ ]&&[ $c != $$ ]; echo $? $a>j12s.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "j12s.out: 0 1",
    },
    qemu::Step::Forbid {
        tag: "checker",
        text: "j13e.out: error",
    },
    qemu::Step::Forbid {
        tag: "checker",
        text: "j13e.out: fude",
    },
    qemu::Step::Type(
        "exec 3>j13.out; { { echo three>&3; }& wait; } 2>j13e.out; exec 3>&-; grep -v -c '^\\[' j13e.out>j13s.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "j13.out: three",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "j13s.out: 0",
    },
    // Phase 7.6 Task 7 (j14): a start refused for memory reads `not enough memory`. 140 `sleep &`
    // in one line: the session's room runs out (its frames, at about 65 sleeps; the process cap
    // of 128 is behind it) and each refused start says so in the group's stderr, `j14.out`.
    // Last: the sleeps outlive the script.
    qemu::Step::Type("{ for i in {1..140}; do sleep 40 & done; } 2>j14.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "j14.out: error: failed to execute command 'sleep': not enough memory",
    },
];

/// How long a typed `kibi` line is given before keys are typed for it ([`FUDE_KIBI`]): Fude
/// starts it and puts its job in front, and kibi sets raw mode (milliseconds).
const KIBI_UP: u64 = 3000;
/// How long kibi is given to end after its last Ctrl+Q, before the shell is typed to.
const KIBI_DOWN: u64 = 1500;

/// The `fude-code` boot's command lines (phase 7.8 Task 5; spec §5.3, §5.4; invariants F1,
/// F2, B15, J13, M5): the first code on Sumi that its authors did not put in the image. No
/// compiler yet: programs of the image are copied into `/tmp` and the home with `cp`, and
/// run from there. Fude starts each through `std`'s `Command`, which asks the file's server
/// (`ramfsd`) for a snapshot (`GetSnapshot`): a frozen copy of the file as it is, made only
/// if the session has the file's execute bit, paid for by the session.
///
/// - **Without the bit** (`x1`): `chmod -x` on a copy of `chello`; Fude's line names the
///   refusal (`x1e.out`) and the command ends with 126 (`x1.out`).
/// - **With it** (`x2`): `chmod +x`, and the copy runs and prints `chello`'s line.
/// - **In the home** (`x3`): a copy in `~` runs too, not only one in `/tmp`.
/// - **Overwritten while it runs** (`x4`, pre-flight amendment A3): a copy of `cwait`
///   started in the background prints its first line (`x4.out: cwait: one`); only then is
///   its file overwritten in place with `chello` (`cp` writes into the same file and gives
///   it `chello`'s mode, 0755: no `chmod` is needed after it) and `/tmp/go` made, which
///   `cwait` waits for; it then prints its own second line (`x4.out: cwait: two`), from the
///   snapshot it was started from. A new start of the file runs the new program (`x4n.out`).
/// - **Overwritten while it runs, in the home** (`x4h`; phase 10 stage 4 Task 5, Review
///   Focus 1): the same with `~/w`, served by `kurafsd` from shared frozen versions (R88):
///   the running copy prints its own second line (`x4h.out: cwait: two`) from the version it
///   was started from, and a new start runs the new version (`x4hn.out`).
/// - **A file with the bit that is no program** (`x5`, Review Focus 3): five bytes of text,
///   `chmod +x`: the snapshot is made, `Command` reads that it is too short to be a program
///   and refuses it (`x5e.out`), 126 (`x5.out`); nothing hangs.
/// - **`sudo` of the copy** (`x6`, spec §8): refused as before, without a box: `privd` runs
///   as root only programs below `/bin`, `/sys` and `/boot`, and answers `BAD_MESSAGE`;
///   `sudo` says so and ends with 3.
///
/// Phase 7.8 Task 6 (ruling 78-D17; invariants P9, P11): libraries too. A copy of the
/// image's second build of `libgreet.so` in `/tmp`, which `cgreet` (linked against the
/// first) loads through `sumi-posix`'s `mmap`: its code from a snapshot of the file, which
/// `ramfsd` makes only with the execute bit, and its data copied out of that snapshot.
///
/// - **Without the bit** (`y1`): `LD_LIBRARY_PATH=/tmp` finds the copy first and cannot map
///   it to run; musl says so and ends the start with 127, looking no further (as 7.7's
///   `g8` step in `fude-libs`, where the copy has no bit either).
/// - **With it** (`y2`): the copy is loaded in place of the image's library, and the
///   program greets as `second`.
/// - **`dlopen` by its path** (`y3`, `y4`; `cgreet dlopen-path`), beside the image's
///   library the program was linked with: with the bit it loads and says `second`; after
///   `chmod -x` it fails, and musl's reason is the execute bit's `Permission denied`
///   ([`DLOPEN_NOT_EXECUTABLE`]; Task 6's review, m8: any other failure would differ).
const FUDE_CODE: &[qemu::Step] = &[
    // `checker` reports the two files in one pass, in its own order: the line on standard
    // error is met whenever it comes after the command is typed.
    qemu::Step::Type("cd /tmp; cp /bin/chello c; chmod -x c; ./c 2> x1e.out; echo $? > x1.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: CODE_NOT_EXECUTABLE,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "x1.out: 126",
    },
    qemu::Step::Type("chmod +x c; ./c one > x2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x2.out: chello  argc 2 argv[1] one tls 9",
    },
    qemu::Step::Type("cp /bin/chello ~/c; chmod +x ~/c; ~/c home > x3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x3.out: chello  argc 2 argv[1] home tls 9",
    },
    qemu::Step::Type("cp /bin/cwait w; chmod +x w; ./w > x4.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4.out: cwait: one",
    },
    qemu::Step::Type("cp /bin/chello w; touch go; wait\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4.out: cwait: two",
    },
    qemu::Step::Type("./w new > x4n.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4n.out: chello  argc 2 argv[1] new tls 9",
    },
    // The same in the home (`x4h`; phase 10 stage 4 Task 5, Review Focus 1): `kurafsd`'s
    // shared frozen versions. `/tmp/go` goes first, so `cwait` waits for the overwrite.
    qemu::Step::Type("rm go; cp /bin/cwait ~/w; chmod +x ~/w; ~/w > x4h.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4h.out: cwait: one",
    },
    qemu::Step::Type("cp /bin/chello ~/w; touch go; wait\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4h.out: cwait: two",
    },
    qemu::Step::Type("~/w new > x4hn.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "x4hn.out: chello  argc 2 argv[1] new tls 9",
    },
    qemu::Step::Type("echo hello > n; chmod +x n; ./n 2> x5e.out; echo $? > x5.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: CODE_TOO_SHORT,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "x5.out: 126",
    },
    qemu::Step::Type("sudo /tmp/c 2> x6e.out; echo $? > x6.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: CODE_NOT_FOR_ROOT,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "x6.out: 3",
    },
    qemu::Step::Type(
        "cp /sys/lib/second/libgreet.so .; chmod -x libgreet.so; LD_LIBRARY_PATH=/tmp cgreet 2> y1e.out; echo $? > y1.out\n",
    ),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: LIBRARY_NOT_EXECUTABLE,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "y1.out: 127",
    },
    qemu::Step::Type("chmod +x libgreet.so; LD_LIBRARY_PATH=/tmp cgreet > y2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "y2.out: cgreet: second 5 uid 1002",
    },
    qemu::Step::Type("cgreet dlopen-path /tmp/libgreet.so > y3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "y3.out: cgreet: dlopen-path second",
    },
    qemu::Step::Type("chmod -x libgreet.so; cgreet dlopen-path /tmp/libgreet.so > y4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: DLOPEN_NOT_EXECUTABLE,
    },
];

/// What `cgreet dlopen-path` says of the copy of `libgreet.so` in `/tmp` once its execute bit
/// is gone ([`FUDE_CODE`], `y4.out`): musl's `dlerror()`, `EACCES` from `sumi-posix`'s `mmap`
/// as for `y1` (not a missing file, nor a missing symbol).
const DLOPEN_NOT_EXECUTABLE: &str = "y4.out: cgreet: dlopen-path failed: Error loading shared library /tmp/libgreet.so: Permission denied";

/// What musl's linker says of a library in `/tmp` without its execute bit ([`FUDE_CODE`],
/// `y1e.out`): `EACCES`, `sumi-posix`'s answer to `mmap` with `PROT_EXEC` on a file whose
/// server refused a snapshot. (A line for each symbol it then misses follows, and the start
/// ends with 127.)
const LIBRARY_NOT_EXECUTABLE: &str =
    "y1e.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)";

/// Fude's line for a file of `/tmp` without its execute bit ([`FUDE_CODE`], `x1e.out`): brush's
/// words for a start that failed, then `std`'s `Command`'s (`<program>: permission denied`:
/// `ramfsd` refused the snapshot).
const CODE_NOT_EXECUTABLE: &str =
    "x1e.out: error: failed to execute command './c': c: permission denied";

/// Fude's line for a file with the bit that is five bytes of text ([`FUDE_CODE`], `x5e.out`):
/// `Command` read the snapshot's first bytes and found no ELF header.
const CODE_TOO_SHORT: &str =
    "x5e.out: error: failed to execute command './n': n: is too short to be a program";

/// What `sudo` says of a program in `/tmp` ([`FUDE_CODE`], `x6e.out`): `privd` refuses a path
/// outside `/bin`, `/sys` and `/boot` before any box, as a request it does not take.
const CODE_NOT_FOR_ROOT: &str = "x6e.out: sudo: /tmp/c: BAD_MESSAGE";

/// The `fude-tcc` boot's command lines (phase 7.8 Task 10; spec §6, ruling 78-B7; invariants
/// B16, T8, M6; Review Focus 1 and 2): C compiled on Sumi, by `tcc` from the image, and run
/// there. Every program TCC writes is a dynamic program on `libc.so` (`DT_NEEDED libc.so`,
/// which musl's linker takes for itself), written into `/tmp` with mode `0o777` and the
/// session's `umask` (022): `0o755`, so it runs with no `chmod`, from a snapshot of its file
/// (Task 5). The test sources are the image's, `/sys/share/test/tcc/`.
///
/// - **The milestone** (`t1`): a program echoed into a file, compiled and run: it ends with 7.
/// - **Its mode** (`t2`): `rwxr-xr-x`, no `chmod`.
/// - **`tcc r.c` and `./a.out`** (`t3`, Review Focus 2): no `-o`, a relative path, in `/tmp`.
/// - **hello** (`t4`): `<stdio.h>`, its arguments and a thread-local variable (musl found
///   `PT_TLS` through the program's headers); what the session is charged before and after
///   the compile is written down (`t13`, a measurement).
/// - **Forty headers** (`t5`) compile, through the name `cc`.
/// - **A compile that fails** (`t6`, Review Focus 1): TCC's own line with the file and the
///   line, status 1, no output file. Status lines of 1 are written `1.` and pinned whole, so
///   126, 127 or 137 cannot meet them (Task 10's review, m3).
/// - **The execute bit** (`t7`, `t8`): `chmod -x` refuses the start (126), `chmod +x` runs it.
/// - **Overwritten while it runs** (`t9`, pre-flight A3): `wait.c` (`cwait`'s source)
///   compiled by TCC prints its first line; only then is its file overwritten in place by the
///   hello program and `/tmp/go` made; it prints its own second line from its snapshot, and
///   a new start runs the new file.
/// - **RELRO** (`t10`): a store into a constant table of function pointers, which TCC put in
///   the RELRO run (it needs a relative relocation), kills the program at a page fault (the
///   kernel's kill line, allowed only around this step; 137) and `relro: stored` is never
///   written. The program writes and flushes `relro: storing` just before the store, and the
///   step waits for it, so the fault is the store's and not one of the start's (with `const`
///   dropped from the table the store went through and the boot failed on `relro: stored`).
/// - **`elfcheck`** (`t11`) passes the program TCC wrote, by the build's own rules.
/// - **`-run`** (`t12`) is refused with TCC's message (patch 1), status 1.
const FUDE_TCC: &[qemu::Step] = &[
    // The kill line is not in this boot's fail-on list ([`fude_fail_on`]): forbidden here
    // instead, but around `t10`'s crash. This first `Forbid` step stands before the login.
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type(
        "echo 'int main(void){return 7;}' > /tmp/r.c; tcc -o /tmp/r /tmp/r.c; /tmp/r; echo $? > /tmp/t1.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "t1.out: 7",
    },
    qemu::Step::Type("ls -l /tmp/r > /tmp/t2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t2.out: -rwxr-xr-x ",
    },
    qemu::Step::Type("cd /tmp; tcc r.c; ./a.out; echo $? > t3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t3.out: 7",
    },
    qemu::Step::Type("echo before $FUDE_SESSION_KIB > t13.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "t13.out: before ",
        min: 1,
        warn: None,
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type("tcc -o h /sys/share/test/tcc/hello.c; ./h one > t4.out; echo $? > t4s.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "t4.out: hello from tcc: argc 2 argv[1] one tls 9",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t4s.out: 0",
    },
    qemu::Step::Type("echo after $FUDE_SESSION_KIB >> t13.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "t13.out: after ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type("cc -c -o f.o /sys/share/test/tcc/forty.c; echo $? > t5.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t5.out: 0",
    },
    qemu::Step::Type(
        "tcc -o b /sys/share/test/tcc/bad.c 2> t6e.out; echo $?. > t6.out; ls b; echo $? > t6l.out\n",
    ),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: TCC_BAD_LINE,
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "t6.out: 1.",
    },
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "t6l.out: ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type("chmod -x h; ./h 2> t7e.out; echo $? > t7.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: TCC_NOT_EXECUTABLE,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t7.out: 126",
    },
    qemu::Step::Type("chmod +x h; ./h two > t8.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t8.out: hello from tcc: argc 2 argv[1] two tls 9",
    },
    qemu::Step::Type("tcc -o w /sys/share/test/tcc/wait.c; ./w > t9.out &\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t9.out: cwait: one",
    },
    qemu::Step::Type("cp h w; touch go; wait\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t9.out: cwait: two",
    },
    qemu::Step::Type("./w three > t9n.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t9n.out: hello from tcc: argc 2 argv[1] three tls 9",
    },
    // A store that went through would print this and end with 0: forbidden from before the
    // line is typed to the boot's end.
    qemu::Step::Forbid {
        tag: "checker",
        text: "t10.out: relro: stored",
    },
    qemu::Step::Allow {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("tcc -o k /sys/share/test/tcc/relro.c; ./k > t10.out; echo $? > t10s.out\n"),
    // Written and flushed just before the store: the fault below is the store's, not one of
    // the start's (Task 10's review, m1). `checker` may log it before or after the kill line.
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "t10.out: relro: storing",
    },
    qemu::Step::Expect {
        tag: "user",
        text: TCC_RELRO_KILLED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t10s.out: 137",
    },
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("elfcheck dynamic /tmp/h > t11.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "t11.out: elfcheck: /tmp/h: ok",
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type("tcc -run /tmp/r.c 2> t12e.out; echo $?. > t12.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: TCC_RUN_REFUSED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "t12.out: 1.",
    },
];

/// TCC's line for `bad.c` ([`FUDE_TCC`], `t6e.out`): the file as it was named, its third
/// line, and what TCC found there.
const TCC_BAD_LINE: &str =
    "t6e.out: /sys/share/test/tcc/bad.c:3: error: expression expected before ';'";

/// Fude's line for a program TCC wrote, once its execute bit is taken away ([`FUDE_TCC`],
/// `t7e.out`): as for a copy (`fude-code`'s `x1e.out`).
const TCC_NOT_EXECUTABLE: &str =
    "t7e.out: error: failed to execute command './h': h: permission denied";

/// The kernel's line for the program `relro.c` makes, killed at its store into the table
/// ([`FUDE_TCC`], `t10`).
const TCC_RELRO_KILLED: &str = "k: killed by #PF page fault at 0x";

/// TCC's line for `-run` ([`FUDE_TCC`], `t12e.out`): patch 1 built it without (`tcc::RUN_REFUSED`).
const TCC_RUN_REFUSED: &str = "t12e.out: tcc: error: -run is not available in a cross compiler";

/// The `fude-tcc-libs` boot's command lines (phase 7.8 Task 10; spec §6, ruling 78-B7;
/// invariants B16, P9–P11, T8): a shared library compiled on Sumi with `tcc -shared` into
/// `/tmp` (mode `0o755` through the `umask`), and loaded from there, from a snapshot of its
/// file, by musl's linker for a program that needs it (`DT_NEEDED`) and by `dlopen`.
///
/// - **The library** (`l1`): `t.c` with `-shared`.
/// - **`-L/tmp -lt`** (`l2`, `l3`): the program runs with `LD_LIBRARY_PATH=/tmp`; without it
///   musl looks only in `/sys/lib` (its path file), does not find the library and ends the
///   start with 127, with its line.
/// - **An rpath** (`l4`): linked `-Wl,-rpath,/tmp`, it runs without the variable.
/// - **`dlopen`** (`l5`): another program loads the library by its path and calls it.
/// - **The execute bit** (`l6`, `l7`): after `chmod -x` musl cannot map the library to run
///   (`EACCES`, `sumi-posix`'s answer to `mmap` with `PROT_EXEC` on a file whose server
///   refused a snapshot): its line and 127 for the rpath program, `dlopen`'s error for the
///   other; after `chmod +x` it loads again.
/// - **`elfcheck`** (`l8`) passes the library, by the build's own rules.
///
/// No step crashes: the boot allows nothing of the fail-on list.
const FUDE_TCC_LIBS: &[qemu::Step] = &[
    qemu::Step::Type("cd /tmp; tcc -shared -o libt.so /sys/share/test/tcc/t.c; echo $? > l1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "l1.out: 0",
    },
    qemu::Step::Type(
        "tcc -o u /sys/share/test/tcc/uset.c -L/tmp -lt; LD_LIBRARY_PATH=/tmp ./u > l2.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "l2.out: uset: t says 42",
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type("./u 2> l3e.out; echo $? > l3.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: TCC_LIBRARY_NOT_FOUND,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "l3.out: 127",
    },
    qemu::Step::Type(
        "tcc -o ur /sys/share/test/tcc/uset.c -L/tmp -lt -Wl,-rpath,/tmp; ./ur > l4.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "l4.out: uset: t says 42",
    },
    qemu::Step::Type("tcc -o d /sys/share/test/tcc/dl.c; ./d /tmp/libt.so > l5.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "l5.out: dl: t says 42",
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type("chmod -x libt.so; ./ur 2> l6e.out; echo $? > l6.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: TCC_LIBRARY_NOT_EXECUTABLE,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "l6.out: 127",
    },
    qemu::Step::Type("./d /tmp/libt.so > l6d.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: TCC_DLOPEN_NOT_EXECUTABLE,
    },
    qemu::Step::Type("chmod +x libt.so; ./ur > l7.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "l7.out: uset: t says 42",
    },
    qemu::Step::Type("elfcheck library /tmp/libt.so > l8.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "l8.out: elfcheck: /tmp/libt.so: ok",
    },
];

/// The `fude-tcc-static` boot's command lines (phase 7.8 Task 11; spec §5.8, §6; rulings
/// 78-B4, 78-D6; invariants M9, T8): programs `tcc -static` links on Sumi, fixed-address files
/// (`ET_EXEC`) holding musl's `libc.a` and Sumi's start file, which `Command` starts as any
/// program.
///
/// - **hello** (`s1`): linked static and run, its output and status. Its thread-local
///   variable lies in TCC's RELRO run, which the program's own start makes read-only before
///   `main`: it must still read 9 after.
/// - **Its size** (`s2`, a measurement): the whole of `sumi-posix`'s start is inside.
/// - **An archive** (`s3`): `tcc -c` twice, `tcc -ar` into `libab.a`, a static program linked
///   against it with `-L/tmp -lab`.
/// - **`-lm`** (`s4`): `m.c` linked static and dynamic, each finding musl's empty `libm.a`.
/// - **Read-only data** (`s5`): `relro.c`'s store into its constant table of a function
///   pointer kills the program at a page fault (the kernel's kill line, allowed only around
///   this step; 137), and `relro: stored` is never written. In a static link the table
///   needs no run-time relocation, so TCC puts it in read-only data, not in the RELRO run:
///   this step shows read-only data, **not** RELRO (ruling 78-B4; the dynamic `t10` of
///   `fude-tcc` shows RELRO). As in `t10`, `relro: storing`, written just before the store,
///   is waited for, so the fault is the store's.
/// - **`elfcheck static`** (`s6`) passes the static hello, by the build's own rules.
/// - **`libc.a`'s `.data.rel.ro`** (`s7`, phase 7.6 Task 10, TCC patch 7): `relro_libc.c`
///   stores into musl's `stdout` (`FILE *const`, in `.data.rel.ro.stdout`, which clang marks
///   writable), and is killed at a page fault, in the same window as `s5`: patch 7 puts the
///   section in the RELRO run, which the program's start makes read-only before `main`.
///   `relro_libc: stored` is forbidden from before the line is typed; `relro_libc: storing`,
///   written just before the store, is waited for, then the kill line and the status (137).
const FUDE_TCC_STATIC: &[qemu::Step] = &[
    // The kill line is not in this boot's fail-on list ([`fude_fail_on`]): forbidden here
    // instead, but around `s5`'s crash. This first `Forbid` step stands before the login.
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type(
        "cd /tmp; tcc -static -o hs /sys/share/test/tcc/hello.c; ./hs one > s1.out; echo $? > s1s.out\n",
    ),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s1.out: hello from tcc: argc 2 argv[1] one tls 9",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s1s.out: 0",
    },
    qemu::Step::Type("wc -c < hs > s2.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "s2.out: ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type(
        "tcc -c -o a.o /sys/share/test/tcc/a.c; tcc -c -o b.o /sys/share/test/tcc/b.c; tcc -ar rcs libab.a a.o b.o; tcc -static -o ab /sys/share/test/tcc/ab.c -L/tmp -lab; ./ab > s3.out\n",
    ),
    qemu::Step::Expect {
        tag: "checker",
        text: "s3.out: ab: 3",
    },
    qemu::Step::Type("tcc -static -o ms /sys/share/test/tcc/m.c -lm; ./ms 16 > s4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s4.out: m: 4",
    },
    qemu::Step::Type("tcc -o md /sys/share/test/tcc/m.c -lm; ./md 16 > s4d.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s4d.out: m: 4",
    },
    // A store that went through would print this and end with 0: forbidden from before the
    // line is typed to the boot's end.
    qemu::Step::Forbid {
        tag: "checker",
        text: "s5.out: relro: stored",
    },
    // So would `s7`'s, the store into musl's `stdout` (patch 7).
    qemu::Step::Forbid {
        tag: "checker",
        text: "s7.out: relro_libc: stored",
    },
    qemu::Step::Allow {
        tag: "",
        text: KILLED,
    },
    // Read-only data, not the RELRO run (ruling 78-B4): in a static link the table needs no
    // run-time relocation, and TCC puts it with the other constants.
    qemu::Step::Type(
        "tcc -static -o ks /sys/share/test/tcc/relro.c; ./ks > s5.out; echo $? > s5s.out\n",
    ),
    // As `t10`: the line written just before the store brackets the fault to it.
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s5.out: relro: storing",
    },
    qemu::Step::Expect {
        tag: "user",
        text: TCC_STATIC_STORE_KILLED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s5s.out: 137",
    },
    // The RELRO run (patch 7): musl's `stdout`, a constant that needed relocating. Its
    // status, as `s5`'s, is the checker's answer the next line waits for.
    qemu::Step::Type(
        "tcc -static -o rl /sys/share/test/tcc/relro_libc.c; ./rl > s7.out; echo $? > s7s.out\n",
    ),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s7.out: relro_libc: storing",
    },
    qemu::Step::Expect {
        tag: "user",
        text: TCC_STATIC_LIBC_STORE_KILLED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s7s.out: 137",
    },
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("elfcheck static /tmp/hs > s6.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s6.out: elfcheck: /tmp/hs: ok",
    },
];

/// The kernel's line for the static program `relro.c` makes, killed at its store into the
/// table, which lies in read-only data ([`FUDE_TCC_STATIC`], `s5`).
const TCC_STATIC_STORE_KILLED: &str = "ks: killed by #PF page fault at 0x";

/// The kernel's line for the static program `relro_libc.c` makes, killed at its store into
/// musl's `stdout`, which lies in the RELRO run (patch 7; [`FUDE_TCC_STATIC`], `s7`).
const TCC_STATIC_LIBC_STORE_KILLED: &str = "rl: killed by #PF page fault at 0x";

/// What musl's linker says of `libt.so` when no folder it looks in holds it ([`FUDE_TCC_LIBS`],
/// `l3e.out`). (A line for the symbol it then misses follows, and the start ends with 127.)
const TCC_LIBRARY_NOT_FOUND: &str =
    "l3e.out: Error loading shared library libt.so: No such file or directory (needed by ./u)";

/// What musl's linker says of `libt.so` without its execute bit, found through the rpath
/// ([`FUDE_TCC_LIBS`], `l6e.out`): `EACCES` from `sumi-posix`'s `mmap`, as for the copy of
/// `libgreet.so` in `fude-code`'s `y1e.out`.
const TCC_LIBRARY_NOT_EXECUTABLE: &str =
    "l6e.out: Error loading shared library libt.so: Permission denied (needed by ./ur)";

/// What `dlopen` says of `libt.so` without its execute bit ([`FUDE_TCC_LIBS`], `l6d.out`).
const TCC_DLOPEN_NOT_EXECUTABLE: &str =
    "l6d.out: dl: cannot load: Error loading shared library /tmp/libt.so: Permission denied";

/// The most bytes the dynamic `chello`'s file may have ([`FUDE_LIBS`]): four pages. It has
/// under 4 KiB, where the same program linked static, with musl and `sumi-posix` inside, has
/// over 120 KiB.
const DYNAMIC_CHELLO_MAX: u64 = 16 << 10;

/// The `fude-libs` boot's command lines (phase 7.7 Task 6; spec §3, invariant B16): programs
/// that run on `libc.so`, musl and `sumi-posix` as one shared file that is also their
/// run-time linker. Fude starts each through `std`'s `Command`, which reads the name of the
/// linker the program's file asks for, fetches the program and `/sys/lib/ld-musl-x86_64.so.1`
/// from the image and hands the kernel both; the kernel enters the linker, whose start
/// (`sumi-posix`'s `_dlstart`) does what a static program's start does and then lets musl
/// link the program and run it.
///
/// - **`chello`**, the first dynamic program: its file is too small to hold a C library
///   (`d0.out`: under four pages), and it runs as it always did (`d1.out`: its arguments, and
///   its thread-local variable, which musl's linker found through the program's own headers).
/// - **`chello-static`**: the same source linked static, as every C program was before
///   (`d2.out`: the same line).
/// - **`libc.so` run as a command**: it is a file the kernel loads (mode 755), and its start
///   finds no program beside it, says so on standard error and exits with 126 (`d3e.out`,
///   `d3.out`; the name ends in `.out` because `checker` reads only such files). On Sumi the
///   kernel loads code, never the library on a program's behalf.
///
/// Phase 7.7 Task 7 (invariants P9–P11, M6): a program with a library of its own. `cgreet`
/// is linked against `libgreet.so`; musl's linker maps the library through `sumi-posix`'s
/// `mmap` (its code and constants straight from the image's pages, its data as a copy) and
/// makes its RELRO run read-only through `mprotect`. From `/tmp`:
///
/// - **`cgreet`** (`g1.out`): the library is found in `/sys/lib`, loaded and called, and the
///   program knows its user.
/// - **`cgreet dlopen`** (`g3.out`, Review Focus 3): the library opened again by its name
///   and by its path is one library, which musl tells by the file's `st_dev` and `st_ino`.
/// - **`LD_LIBRARY_PATH=/sys/lib/second`** (`g4.out`): the other build of the library is
///   found first. **`LD_PRELOAD=/sys/lib/libshout.so`** (`g5.out`): its `greet_name` comes
///   before the library's.
/// - **Code only from the image** (R1, invariant P11). A copy of `libshout.so` in `/tmp`
///   (`g6l.out`: the copy is there, with bytes in it) named in `LD_PRELOAD` is not loaded:
///   musl drops a preload it cannot load without a word and goes on (pre-flight A17), so
///   the program greets as `first` and ends with 0 (`g6.out`). A copy of `libgreet.so` in
///   `/tmp` with `LD_LIBRARY_PATH=/tmp` is found first and cannot be mapped to run: musl
///   says so and ends the start with 127 (`g8e.out`, `g8.out`); it looks no further, so
///   the library in the image is not taken instead.
/// - **`only /tmp -- cgreet`** (`g7.out`): a narrowed view keeps `/sys` and `/bin`.
/// - **`cgreet text`** (`g9.out`): write is asked for on the library's code, the C
///   library's and the program's own, by `mprotect` and by a mapping in their place, and
///   every answer is an error (`EACCES` 13; `EINVAL` 22 for a fixed mapping outside the
///   program's own reservations); the library still runs.
/// - **`cgreet smash`** (`k.out`): four things that must not go through, each in a process
///   of its own, each killed by a page fault (the kernel's kill line four times, exit code
///   137 each). Three writes: into the program's own RELRO run, into the library's, into
///   the library's code; a write that went through would end with 0 and no kill line. And
///   `shadow`: the program maps a private page in the place of the library's code page,
///   writes `mov $42, %eax; ret` where the library's function was (that write lands, and
///   the program says so: `s.out`) and calls it. A page that can be written is never run, so the call
///   faults at its first byte; were it run, the program would end with 42, which fails
///   the boot at that line (fix round 1, review I1:
///   `the_shadow_step_tells_a_kill_from_a_page_that_ran`). The kill line is allowed only
///   around the four. The `cgreet` after them (`g10.out`) runs the library as before: its
///   pages in the image are what they were.
///
/// The `sudo` steps (s1 to s15: the broker's three locks, phase 7.7 Task 8, and the root
/// program's view, phase 7.6 Task 1) are [`FUDE_SUDO`]'s (phase 7.6 Task 8).
const FUDE_LIBS: &[qemu::Step] = &[
    // The kill line is not in this boot's fail-on list ([`fude_fail_on`]): forbidden here
    // instead, but around the four crashes. This first `Forbid` step stands before the
    // login ([`fude_boot_script`]).
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("wc -c < /bin/chello > /tmp/d0.out\n"),
    qemu::Step::ExpectAtMost {
        tag: "checker",
        text: "d0.out:",
        max: DYNAMIC_CHELLO_MAX,
        warn: None,
    },
    qemu::Step::Type("chello one > /tmp/d1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "d1.out: chello  argc 2 argv[1] one tls 9",
    },
    qemu::Step::Type("chello-static one > /tmp/d2.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "d2.out: chello  argc 2 argv[1] one tls 9",
    },
    // `checker` reports the two files in one pass, in its own order: the line on standard
    // error is met whenever it comes after the command is typed.
    qemu::Step::Type("/sys/lib/libc.so 2> /tmp/d3e.out; echo $? > /tmp/d3.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "d3e.out: libc.so: run a program, not the library",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "d3.out: 126",
    },
    qemu::Step::Type("cd /tmp; cgreet > g1.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g1.out: cgreet: first 5 uid 1002",
    },
    qemu::Step::Type("cgreet dlopen > g3.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g3.out: cgreet: dlopen first same 1",
    },
    qemu::Step::Type("LD_LIBRARY_PATH=/sys/lib/second cgreet > g4.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g4.out: cgreet: second 5 uid 1002",
    },
    qemu::Step::Type("LD_PRELOAD=/sys/lib/libshout.so cgreet > g5.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g5.out: cgreet: preloaded 5 uid 1002",
    },
    // The copy is there (a step that would pass without it proves nothing: A17).
    qemu::Step::Type("cp /sys/lib/libshout.so x.so; wc -c < x.so > g6l.out\n"),
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "g6l.out: ",
        min: 1,
        warn: None,
    },
    qemu::Step::Type("LD_PRELOAD=/tmp/x.so cgreet > g6.out 2> g6.err; echo $? >> g6.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g6.out: cgreet: first 5 uid 1002",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "g6.out: 0",
    },
    qemu::Step::Type("only /tmp -- cgreet > g7.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g7.out: cgreet: first 5 uid 1002",
    },
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type(
        "cp /sys/lib/libgreet.so .; LD_LIBRARY_PATH=/tmp cgreet 2> g8e.out; echo $? > g8.out\n",
    ),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: GREET_NOT_LOADED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "g8.out: 127",
    },
    qemu::Step::Type("cgreet text > g9.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: GREET_TEXT,
    },
    qemu::Step::Allow {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type(
        "for w in relro librelro text; do cgreet smash $w; echo $w $? >> k.out; done\n",
    ),
    // One kill line for each, in order: an `Expect` reads on from the last one's line.
    qemu::Step::Expect {
        tag: "user",
        text: GREET_KILLED,
    },
    qemu::Step::Expect {
        tag: "user",
        text: GREET_KILLED,
    },
    qemu::Step::Expect {
        tag: "user",
        text: GREET_KILLED,
    },
    // The shell's line for each end: `checker` reports them together, after the kills.
    qemu::Step::Seen {
        tag: "checker",
        text: "k.out: relro 137",
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "k.out: librelro 137",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "k.out: text 137",
    },
    // The shadow case alone, so that its exit code is the step the script stands at: a
    // private page that could be written *and* run would return 42 from the call, with no
    // kill line, and `shadow 42` (any code under 137) fails the boot at that line. Passing
    // takes the program's word that its bytes are in the page (so the fault is the call's,
    // not the write's), the kill line, which comes after the three above, and exactly 137.
    qemu::Step::Type("cgreet smash shadow > s.out; echo shadow $? >> k.out\n"),
    qemu::Step::SeenAfter {
        tag: "user",
        text: GREET_KILLED,
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "s.out: cgreet: shadow written",
    },
    qemu::Step::Seen {
        tag: "checker",
        text: "k.out: shadow 137",
    },
    qemu::Step::ExpectAtLeast {
        tag: "checker",
        text: "k.out: shadow ",
        min: 137,
        warn: None,
    },
    qemu::Step::Forbid {
        tag: "",
        text: KILLED,
    },
    qemu::Step::Type("cgreet > g10.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "g10.out: cgreet: first 5 uid 1002",
    },
];

/// R98. A private Login disk for this boot. A copied file needs its execute bit
/// before it can supply code. Check each installation before relying on lookup.
/// A bare sudo name resolves under /bin only. An explicit /usr path is refused
/// before any prompt. The marked loader's independent check is in FUDE_SUDO.
const FUDE_USR: &[qemu::Step] = &[
    qemu::Step::Forbid { tag: "privd", text: "failed (" },
    qemu::Step::Forbid { tag: "checker", text: "u1.out: cgreet: first" },
    qemu::Step::Type("cd /tmp; pwd > u0.out\n"),
    qemu::Step::Expect { tag: "checker", text: "u0.out: /tmp" },
    qemu::Step::Type("sudo cp /sys/lib/libshout.so /usr/lib/libloud.so; echo $? > u1copy.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u1copy.out: 0" },
    qemu::Step::Type("sudo chmod +x /usr/lib/libloud.so; echo $? > u1mode.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u1mode.out: 0" },
    qemu::Step::Type("LD_PRELOAD=libloud.so cgreet > u1.out\n"),
    qemu::Step::Expect { tag: "checker", text: "u1.out: cgreet: preloaded 5 uid 1002" },
    qemu::Step::Type("sudo cp /sys/lib/second/libgreet.so /usr/lib/libgreet.so; echo $? > u2copy.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u2copy.out: 0" },
    qemu::Step::Type("sudo chmod +x /usr/lib/libgreet.so; echo $? > u2mode.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u2mode.out: 0" },
    qemu::Step::Type("cgreet > u2.out\n"),
    qemu::Step::Expect { tag: "checker", text: "u2.out: cgreet: first 5 uid 1002" },
    qemu::Step::Type("sudo cp /sys/bin/cgreet /usr/bin/cgreet2; echo $? > u3copy.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u3copy.out: 0" },
    qemu::Step::Type("sudo chmod +x /usr/bin/cgreet2; echo $? > u3mode.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect { tag: "checker", text: "u3mode.out: 0" },
    qemu::Step::Type("cgreet2 > u3.out\n"),
    qemu::Step::Expect { tag: "checker", text: "u3.out: cgreet: first 5 uid 1002" },
    qemu::Step::Type("sudo cgreet2 2> u4e.out; echo $? > u4.out\n"),
    qemu::Step::Expect { tag: "dispd", text: "prompt on 2" },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Allow { tag: "privd", text: "failed (" },
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root cgreet2 for shelltest: failed (cgreet2: no such file or directory)",
    },
    qemu::Step::Forbid { tag: "privd", text: "failed (" },
    qemu::Step::SeenAfter { tag: "checker", text: "u4e.out: sudo: cgreet2: UNAVAILABLE" },
    qemu::Step::Expect { tag: "checker", text: "u4.out: 3" },
    qemu::Step::Type("sudo /usr/bin/cgreet2 2> u4pe.out; echo $? > u4p.out\n"),
    qemu::Step::SeenAfter { tag: "checker", text: "u4pe.out: sudo: /usr/bin/cgreet2: BAD_MESSAGE" },
    qemu::Step::Expect { tag: "checker", text: "u4p.out: 3" },
    qemu::Step::Type("echo $PATH > u5.out\n"),
    qemu::Step::Expect { tag: "checker", text: "u5.out: /bin:/usr/local/bin:/usr/bin" },
];

/// The `fude-sudo` boot's command lines (phase 7.6 Task 8: the `sudo` steps of `fude-libs`,
/// moved as they were, so that each runs under 80 s). Its first line is `cd /tmp` (pre-flight
/// A19: the relative files below land where `checker` reads).
///
/// Phase 7.7 Task 8 (invariant A8): the broker's three locks. A program `privd` starts as
/// root for `sudo` gets no `LD_*` variable, a marked start, and `privd`'s own `/sys` as the
/// handle `sys`, through which a marked C program takes the image. Each `sudo` shows the
/// admin box, and the password is typed there.
///
/// - **`LD_PRELOAD=… sudo cgreet`**, **`LD_LIBRARY_PATH=… sudo cgreet`** (`s1.out`,
///   `s2.out`): the root program greets as `first`. These show the result, not which lock
///   gave it: the strip and the mark each give it alone.
/// - **`stacktest secure`** starts `cgreet` itself, as the session's user, so that one lock
///   shows at a time. With both variables set and its own `/sys` as `sys`: marked, `first`
///   (`s3.out`: the mark alone, nothing was stripped); unmarked, `preloaded` (`s4.out`).
///   With no variable, in a view of its making whose `/sys/lib` is the image's `lib/second`
///   and whose `/alt` is the real `lib`: unmarked, `second` (`s6.out`: the view chooses);
///   marked, `first` (`s7.out`: `sys` alone). `cgreet load /alt/libshout.so
///   /sys/lib/libshout.so` there: unmarked it loads the first and the view has no second
///   (`s8.out`); marked it is refused the first, the image's own file by a name of the
///   view's, and loads the second through `sys` (`s9.out`).
/// - **`stacktest secure-nosys`** (`s5.out`): marked and given no `sys`, the program loads
///   nothing: musl's linker says `Permission denied` for the library and ends the start
///   with 127, its own code for a library it cannot load. One code, and no other passes.
/// - **`stacktest secure-sudo`** (`s10.out`): `sudo cgreet` asked with that made view as its
///   `ns`. The root program greets as `first`: `privd` marked it and gave it its own
///   `/sys`, whatever view the asker handed over.
///
/// With the three locks taken out the same steps answered `preloaded 5 uid 0`, `second 5
/// uid 0`, and `second 5 uid 0` for `s10.out` (Task 8's report);
/// `fude_libs_tells_the_locks_from_the_window` walks the script over such logs.
///
/// Phase 7.6 Task 1 (invariant A8; spec §5.1): the root program's view is the system's and
/// its environment fresh, so nothing the asker chooses besides the arguments and the
/// directory reaches root one step down. From the first of these steps on, a `checker` line
/// holding `fake` (`cfake`'s word, or the planted init file's) or `s12.out: made` fails the
/// boot at once. Each `sudo` shows the box.
///
/// - **s11, `stacktest sudo-view-id`**: `sudo fude -c id` in a view whose `/bin` is a folder
///   holding a copy of `cfake` as `id`: `s11.out: uid=0(root)`, the image's `id`. A shell,
///   not `env`: only a shell started as root gets a `job` to start programs in (invariant
///   A5; a root `env id` answers `this process may not start programs`).
/// - **s12, `stacktest sudo-view-file`**: `sudo cat /tmp/x` in a view whose `/tmp` holds an
///   `x` that says `made`: `s12.out: real`, the system's `/tmp/x`.
/// - **s13, the `PATH` road**: `PATH=/tmp/p:/bin sudo fude -c id`, `cfake` first in that
///   `PATH`: `uid=0(root)` (the root program searches the system first).
/// - **s14, the `HOME` road**: `HOME=/tmp/h sudo fude`, interactive (an init file is read
///   only then), whose `/tmp/h/.config/fude/init` would write `s14f.out: fake`: the root
///   shell's `$HOME` is `/home/root`, and the planted file is never run.
/// - **s15, from a home root cannot enter** (Review Focus 1; a guard, not a fix: it answered
///   the same before Task 1): `cd ~; sudo ls`: `ls: .: permission denied`, status 1, and the
///   step ends.
const FUDE_SUDO: &[qemu::Step] = &[
    // Pre-flight A19: `checker` reads `/tmp`, not `shelltest`'s home.
    qemu::Step::Type("cd /tmp; pwd > s0.out\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s0.out: /tmp",
    },
    // Phase 7.7 Task 8, the broker's three locks. Each `sudo` shows the admin box, which
    // takes the password (the test policy remembers no grant).
    qemu::Step::Type("LD_PRELOAD=/sys/lib/libshout.so sudo cgreet > /tmp/s1.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s1.out: cgreet: first 5 uid 0",
    },
    qemu::Step::Type("LD_LIBRARY_PATH=/sys/lib/second sudo cgreet > /tmp/s2.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s2.out: cgreet: first 5 uid 0",
    },
    // `stacktest` writes its six files one after another; `checker` reports those it finds
    // in one pass in its own order, so only the last is the ordered step.
    qemu::Step::Type("stacktest secure\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s3.out: cgreet: first 5 uid 1002",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s4.out: cgreet: preloaded 5 uid 1002",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s6.out: cgreet: second 5 uid 1002",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s7.out: cgreet: first 5 uid 1002",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s8.out: cgreet: load /alt/libshout.so: preloaded",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: SHOUT_NOT_IN_THE_VIEW,
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s8.out: exit 1",
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: SHOUT_NOT_THROUGH_SYS,
    },
    qemu::Step::SeenAfter {
        tag: "checker",
        text: "s9.out: cgreet: load /sys/lib/libshout.so: preloaded",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s9.out: exit 1",
    },
    qemu::Step::Type("stacktest secure-nosys\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: GREET_NO_IMAGE,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s5.out: exit 127",
    },
    qemu::Step::Type("stacktest secure-sudo\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root cgreet for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s10.out: cgreet: first 5 uid 0",
    },
    // Phase 7.7 Task 9 (invariant B15): a program whose file names another run-time linker.
    // `std`'s `Command` reads the name, compares it with the one path Sumi has and refuses;
    // Fude says why on its standard error (`o1e.out`: `checker` reads only files that end
    // in `.out`) and the command ends with the code of a program that could not be started.
    // `checker` reports the two files in one pass, in its own order.
    qemu::Step::Type("/sys/share/test/cother 2> /tmp/o1e.out; echo $? > /tmp/o1.out\n"),
    qemu::Step::SeenAfter {
        tag: "checker",
        text: OTHER_LINKER_REFUSED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "o1.out: 126",
    },
    // Phase 7.6 Task 1 (invariant A8): the root program's view and environment are the
    // system's. From here on no line `checker` shows may hold `fake` (what `cfake` and the
    // planted init file write), nor `s12.out: made`: either is the asker's choice reaching
    // root, and fails the boot at once.
    qemu::Step::Forbid {
        tag: "checker",
        text: "fake",
    },
    qemu::Step::Forbid {
        tag: "checker",
        text: "s12.out: made",
    },
    // s11: `sudo fude -c id` in a view whose `/bin` holds `cfake` as `id`.
    qemu::Step::Type("stacktest sudo-view-id\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: SUDO_ID,
    },
    // s12: `sudo cat /tmp/x` in a view whose `/tmp/x` holds `made`.
    qemu::Step::Type("stacktest sudo-view-file\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root cat for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s12.out: real",
    },
    // s13: the `PATH` road, `cfake` first in it.
    qemu::Step::Type("PATH=/tmp/p:/bin sudo fude -c id > s13.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s13.out: uid=0(root)",
    },
    // s14: the `HOME` road, a root Fude, interactive (pre-flight A9: only then is an init
    // file read), with `HOME=/tmp/h`, whose init file writes `s14f.out: fake`.
    qemu::Step::Type("HOME=/tmp/h sudo fude; echo $? > s14s.out\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root fude for shelltest: granted (password)",
    },
    qemu::Step::Type("echo $HOME > s14.out; exit\n"),
    qemu::Step::Expect {
        tag: "checker",
        text: "s14.out: /home/root",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: "s14s.out: 0",
    },
    // s15 (Review Focus 1): `sudo` from a home root cannot enter (`0700`; F1 has no root
    // exception). The root program's directory is a path it cannot read: a plain error and
    // a status that is not 0, and the step ends.
    qemu::Step::Type("cd ~; sudo ls > /tmp/s15.out 2>&1; echo $? >> /tmp/s15.out; cd /tmp\n"),
    qemu::Step::Expect {
        tag: "dispd",
        text: "prompt on 2",
    },
    qemu::Step::Type("sumi-test-password\n"),
    qemu::Step::Expect {
        tag: "privd",
        text: "run-as-root ls for shelltest: granted (password)",
    },
    qemu::Step::Expect {
        tag: "checker",
        text: SUDO_HOME_REFUSED,
    },
    qemu::Step::Expect {
        tag: "checker",
        text: SUDO_HOME_STATUS,
    },
];

/// What the image's `id` says for a root program ([`FUDE_LIBS`], `s11.out`): `cfake`, the
/// program a made view or a `PATH` of the asker's would have run in its place, says `fake:
/// id`.
const SUDO_ID: &str = "s11.out: uid=0(root)";

/// What `sudo ls` says from a home root cannot enter ([`FUDE_LIBS`], `s15.out`, Review Focus
/// 1): `ls`'s own error for its directory, which root cannot read (F1 has no root exception).
const SUDO_HOME_REFUSED: &str = "s15.out: ls: .: permission denied";

/// The status of that `sudo ls` ([`FUDE_LIBS`], `s15.out`): `ls`'s 1 (it reported a
/// failure), not 0.
const SUDO_HOME_STATUS: &str = "s15.out: 1";

/// What musl's `dlopen` says of a library whose path the view does not have
/// ([`FUDE_LIBS`], `s8.out`: in the view `stacktest` makes, `/sys/lib` is the image's
/// `lib/second`, which holds no `libshout.so`).
const SHOUT_NOT_IN_THE_VIEW: &str = "s8.out: cgreet: load /sys/lib/libshout.so: Error loading shared library /sys/lib/libshout.so: No such file or directory";

/// What musl's `dlopen` says in a marked program of a library it opened through its view
/// ([`FUDE_LIBS`], `s9.out`): `EACCES`, `sumi-posix`'s answer to `mmap` with `PROT_EXEC` on
/// a descriptor that was not opened through `sys`, though the file is the image's own and
/// an unmarked program loads it by the same path (`s8.out`).
const SHOUT_NOT_THROUGH_SYS: &str = "s9.out: cgreet: load /alt/libshout.so: Error loading shared library /alt/libshout.so: Permission denied";

/// What musl's linker says in a marked program that was given no `sys` handle
/// ([`FUDE_LIBS`], `s5.out`): it cannot read its path file nor open a library (`EACCES`
/// for every path at or below `/sys`), so the library the program needs is not loaded, and
/// the start ends with 127.
const GREET_NO_IMAGE: &str =
    "s5.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)";

/// What `std`'s `Command` says of `cother`, whose file names `/sys/lib/ld-other.so.1`
/// ([`FUDE_LIBS`]): Fude's error line in `o1e.out`, as far as `checker` shows it (it cuts a
/// line at 128 bytes: the end of the message, `.so.1`, is not in the log; the whole text is
/// `std`'s `linker` in `process.rs`, and the part here holds both paths' names).
const OTHER_LINKER_REFUSED: &str =
    "its run-time linker is /sys/lib/ld-other.so.1; Sumi has only /sys/lib/ld-musl-x86_64";

/// What musl's linker says of a library it found and could not map to run (the copy in
/// `/tmp`, [`FUDE_LIBS`]): `EACCES`, `sumi-posix`'s answer to `mmap` with `PROT_EXEC` on a
/// file that is not the image's. (A line for each symbol it then misses follows, and the
/// start ends with 127.)
const GREET_NOT_LOADED: &str =
    "g8e.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)";

/// What `cgreet text` prints ([`FUDE_LIBS`]): every way of asking for write on code is
/// refused (`EACCES` 13, `EINVAL` 22), and the library still runs.
const GREET_TEXT: &str =
    "g9.out: cgreet: text mprotect 13 13 13 13 fixed 22 22 shared 13 13 wx 13 13 still first";

/// The kernel's line for a `cgreet` killed at a write it may not make ([`FUDE_LIBS`]).
const GREET_KILLED: &str = "cgreet: killed by #PF page fault at 0x";

/// The text of [`FUDE_PIPES`]'s step that waits for the pipeline's count, which
/// [`fude_boot_script`] replaces with `count.out: <n>`.
const PIPELINE_COUNT: &str = "count.out: <the login ramdisk's programs with a d>";

/// A fude boot's script: [`FUDE_LOGIN`], its command lines (`lines`) and [`FUDE_LOGOUT`],
/// with the pipeline count's step filled in (`count`: the text it waits for,
/// [`pipeline_count`]). The `Forbid` steps `lines` begins with come first of all, before the
/// login: what a boot takes out of its fail-on list to allow it once ([`fude_fail_on`]) it
/// forbids from the boot's first line, not from its first command line (Task 3 review m-2:
/// a kill while the services start or during the login failed that boot no more).
fn fude_boot_script<'a>(lines: &[qemu::Step<'a>], count: &'a str) -> Vec<qemu::Step<'a>> {
    let forbids = lines
        .iter()
        .take_while(|step| matches!(step, qemu::Step::Forbid { .. }))
        .count();
    let (forbidden, lines) = lines.split_at(forbids);
    forbidden
        .iter()
        .chain(FUDE_LOGIN)
        .chain(lines)
        .chain(FUDE_LOGOUT)
        .map(|step| match *step {
            qemu::Step::Expect {
                tag,
                text: PIPELINE_COUNT,
            } => qemu::Step::Expect { tag, text: count },
            other => other,
        })
        .collect()
}

/// What `ls /bin | grep e | wc -l` writes in the login image, as `checker` logs it:
/// `count.out: <n>`, `n` the programs the login image holds in `bin/` whose names have an `e`
/// (ruling L16: computed here, not written into a config; phase 7.7 Task 4: the image's
/// programs, `/bin`, where the `d` of the ramdisk's services gave eight). At least 10 of
/// them, so the line, matched as a substring, cannot be met by a wrong count with more digits
/// short of 100.
fn pipeline_count() -> String {
    let n = user::bin_names(image::Ramdisk::Login)
        .iter()
        .filter(|name| name.contains('e'))
        .count();
    format!("count.out: {n}")
}

/// Lines that fail a fude boot at once (besides [`SERVICES_FAIL_ON`]; ruling L25): the login
/// boot's, and any program killed by a fault (Fude's stack overflowing its guard page, say).
const FUDE_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("clockd", "the date is not known"),
    ("clockd", "cannot set the clock"),
    ("init", "clockd crashed"),
    ("verifytest", "FAILED"),
    ("checker", "FAILED"),
    ("checker", "log incomplete"),
    ("kurafsd", "no homes"),
    KURAFSD_NO_POOL,
    ("init", "kurafsd crashed"),
    ("dispd", "does not match"),
    ("dispd", "panicked"),
    ("dispd", "cannot read its buffer"),
    ("init", "dispd crashed (exited"),
    ("init", "devd crashed"),
    ("init", "logscreen crashed"),
    ("init", "accountd crashed"),
    ("init", "ramfsd crashed"),
    ("init", "kurafsd ended"),
    ("init", "logind crashed"),
    ("init", "logind ended"),
    ("init", "privd crashed"),
    ("init", "privd ended"),
    ("privd", "failed ("),
    ("privd", "refusing everything"),
    ("privd", "match nobody"),
    ("init", "consoles crashed"),
    ("init", "checker crashed"),
    ("init", "checker ended"),
    ("init", "verifytest crashed"),
    ("consoles", " crashed ("),
    ("logind", "no probe"),
    ("logind", "the probe"),
    ("logind", "no session slots"),
    ("logind", "a session slot:"),
    ("", "cannot start "),
    ("", "gave up on "),
    ("", "killed by #"),
    // A program killed at a touch over its job's budget (phase 7.5b: Fude itself, say, at a
    // page of a stack it recursed into).
    ("user", KILLED_AT_TOUCH),
    // A C program's call `sumi-posix` does not answer (plan 7.5 Task 2), as its stderr shows.
    ("", "sumi-posix: no syscall"),
    // brush's words for Fude itself not starting from a session (Task 3b). Only `fude`: a step
    // may check another command's refusal on purpose (Task 3b M6).
    ("checker", "failed to execute command 'fude'"),
];

/// Seconds a fude boot may take (ruling L25).
const FUDE_BOOT_TIMEOUT: u64 = 300;

/// Boots the login image (`image`) at 1920×1200 in `place`, with a QEMU monitor, and checks
/// the fude boot whose command lines are `lines` ([`FUDE_BOOTS`]; ruling L25: beside the
/// login boot, from the same image).
fn fude_boot_check(
    place: &Place,
    image: &image::Image,
    lines: &[qemu::Step],
) -> Result<(), String> {
    let count = pipeline_count();
    monitored_login_boot(
        place,
        image,
        &fude_boot_script(lines, &count),
        &fude_fail_on(lines),
        FUDE_BOOT_TIMEOUT,
    )
}

/// The lines that fail the fude boot whose command lines are `lines` at once: the services'
/// and [`FUDE_BOOT_FAIL_ON`], but those `lines` allow somewhere (an `Allow` step: the fude-start
/// boot's kill), which it forbids itself outside that window instead (`Forbid` steps).
fn fude_fail_on(lines: &[qemu::Step]) -> Vec<(&'static str, &'static str)> {
    fail_on(FUDE_BOOT_FAIL_ON)
        .into_iter()
        .filter(|&(tag, text)| {
            !lines
                .iter()
                .any(|step| matches!(*step, qemu::Step::Allow { tag: t, text: x } if (t, x) == (tag, text)))
        })
        .collect()
}

/// The Doom boot (plan 7.5 Task 3; rulings 75-L11, 75-L13; consoles spec §18.5 "done when Doom
/// runs, and quitting or crashing it returns the console intact", §21 "boots to the title
/// screen"), run only when Doom is configured ([`doom::configured`]), from its own image
/// ([`image::Ramdisk::Doom`]: the login image with Doom and the owner's WAD): the fude boots'
/// login ([`FUDE_LOGIN`]), then three Doom runs typed into Fude, each only after the last one's
/// result (ruling L13):
///
/// 1. In `/tmp` (Doom makes its save folder `./.savegame/` there at start, and its mark file
///    is named relative to it: relative paths join the start-up working directory, ruling
///    75-L16; doomgeneric never writes its configuration, `SaveDefaultCollection` being
///    compiled out), traced (`SUMI_POSIX_TRACE=1`, ruling 75-L18: the
///    calls Doom makes, as `checker  doomtrace.out: sumi-posix: call N` lines; any call
///    `sumi-posix` does not answer fails the boot), its stdout to `doomlog.out`. It borrows
///    console 2 (`borrow on 2: 320x200 x 6,6`), marks frame 70 (`doom.out: frame 70`: the
///    title screen), and the screen is dumped to `doom-title.ppm` in the boot's directory, which
///    must not be one colour ([`doom::check_title`]). Then the scripted quit: Esc (the menu), Up
///    (onto "Quit Game"), Return, `y`: the borrow ends (`borrow on 2 ended (`: `consoled` may end
///    it before `dispd` sees the channels close, the race 7c met) and console 2 shows its own
///    buffer (`front 2 matches its buffer`, invariant D11); Doom exits 0, and `/tmp/.savegame`
///    is there.
/// 2. Review Focus 4 `doom_taken_back`: Doom again, until its frame 70, then
///    Ctrl+Alt+Backspace: `borrow on 2 ended (taken back)`, console 2 shown again; Fude kills
///    its job (Doom does not take interrupts) or Doom exits on the closed channel.
/// 3. `SUMI_DOOM_CRASH_AFTER=100`: Doom faults half-way through frame 101 (the kernel's
///    `killed by #PF`, forbidden everywhere else); the borrow ends and the console is shown.
///
/// Then `exit` ([`FUDE_LOGOUT`]).
const DOOM_BOOT_TIMEOUT: u64 = 300;

/// The screendump of Doom's title screen, in the Doom boot's directory.
const DOOM_TITLE: &str = "doom-title.ppm";

/// The kernel's line for a process a fault killed: forbidden in the Doom boot but in its crash.
const KILLED: &str = "killed by #";

/// What the Doom boot types and sends that depends on the configured WAD and its directory:
/// the three command lines and the screendump command.
struct DoomLines {
    quit: String,
    back: String,
    crash: String,
    dump: String,
}

impl DoomLines {
    /// For the WAD at `iwad` on Sumi (`/sys/share/doom/doom1.wad`) and the dump `dump`.
    fn new(iwad: &str, dump: &Path) -> DoomLines {
        DoomLines {
            quit: format!(
                "cd /tmp; SUMI_POSIX_TRACE=1 SUMI_DOOM_MARK=doom.out doom -iwad {iwad} > doomlog.out 2> doomtrace.out; echo $? > doom1.out\n"
            ),
            back: format!("SUMI_DOOM_MARK=doomb.out doom -iwad {iwad}; echo $? > doom2.out\n"),
            crash: format!("SUMI_DOOM_CRASH_AFTER=100 doom -iwad {iwad}; echo $? > doom3.out\n"),
            dump: format!("screendump {}", dump.display()),
        }
    }
}

/// The Doom boot's script ([`DOOM_BOOT_TIMEOUT`]'s list).
fn doom_boot_script(lines: &DoomLines) -> Vec<qemu::Step<'_>> {
    use qemu::Step::{Allow, Expect, Forbid, Monitor, Seen, SeenAfter, Type};
    let borrowed = Expect {
        tag: "dispd",
        text: "borrow on 2: 320x200 x 6,6",
    };
    // Quit and crash: the cause is not matched (ruling 75-L13, as the consoles boot's crash).
    let ended = Expect {
        tag: "dispd",
        text: "borrow on 2 ended (",
    };
    let shown = Expect {
        tag: "dispd",
        text: "front 2 matches its buffer",
    };
    let mut script: Vec<qemu::Step> = FUDE_LOGIN.to_vec();
    // The root job's frames, on the job line the login boot checks (V5): the boot has them
    // before `nsd` is up, which is `FUDE_LOGIN`'s second step.
    script.insert(
        1,
        qemu::Step::ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: DOOM_ROOT_FRAMES_FLOOR,
            warn: None,
        },
    );
    script.extend([
        Forbid {
            tag: "",
            text: KILLED,
        },
        // 1. The title screen, and the quit.
        Type(&lines.quit),
        borrowed,
        // The shell's line for Doom's end, anchored on the borrow: Doom's exit wakes `dispd`
        // and Fude at once, so it may come before `ended` or after `shown` (review I1).
        SeenAfter {
            tag: "checker",
            text: "doom1.out: 0",
        },
        Expect {
            tag: "checker",
            text: "doom.out: frame 70",
        },
        Monitor(&lines.dump),
        Monitor("sendkey esc"),
        Monitor("sendkey up"),
        Monitor("sendkey ret"),
        Monitor("sendkey y"),
        ended,
        shown,
        Type("ls -a | grep save > save.out\n"),
        Expect {
            tag: "checker",
            text: "save.out: .savegame",
        },
        // 2. Taken back mid-game (Review Focus 4).
        Type(&lines.back),
        borrowed,
        Expect {
            tag: "checker",
            text: "doomb.out: frame 70",
        },
        Monitor("sendkey ctrl-alt-backspace"),
        Expect {
            tag: "dispd",
            text: "borrow on 2 ended (taken back)",
        },
        // The shell's line for Doom's end: after `taken back`, which `dispd` logs before Fude's
        // job is killed, but before or after `shown` (they race).
        SeenAfter {
            tag: "checker",
            text: "doom2.out: ",
        },
        shown,
        // 3. A crash mid-frame.
        Allow {
            tag: "",
            text: KILLED,
        },
        Type(&lines.crash),
        borrowed,
        // As the quit's: the kill wakes `dispd` and Fude at once (review I1).
        SeenAfter {
            tag: "checker",
            text: "doom3.out: ",
        },
        Seen {
            tag: "user",
            text: "doom: killed by #PF",
        },
        ended,
        shown,
    ]);
    script.extend(FUDE_LOGOUT);
    script
}

/// Lines that fail the Doom boot at once: the fude boots' ([`FUDE_BOOT_FAIL_ON`], with a call
/// `sumi-posix` does not answer among them), but a fault, which the script forbids outside its
/// crash ([`doom_boot_script`]).
fn doom_fail_on() -> Vec<(&'static str, &'static str)> {
    fail_on(FUDE_BOOT_FAIL_ON)
        .into_iter()
        .filter(|&(_, text)| text != KILLED)
        .collect()
}

/// Boots the Doom image (`image`, with `doom`'s WAD) at 1920×1200 in `place` and checks
/// [`doom_boot_script`], then the title screen's dump ([`doom::check_title`]); what the dump
/// holds and where it is.
fn doom_boot_check(
    place: &Place,
    image: &image::Image,
    doom: &doom::Doom,
) -> Result<String, String> {
    let dir = place.root.join(
        place
            .files
            .esp
            .parent()
            .expect("a boot's ESP is in its directory"),
    );
    let dump = dir.join(DOOM_TITLE);
    match fs::remove_file(&dump) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove {}: {e}", dump.display())),
    }
    let lines = DoomLines::new(&doom.iwad_arg(), &dump);
    monitored_login_boot(
        place,
        image,
        &doom_boot_script(&lines),
        &doom_fail_on(),
        DOOM_BOOT_TIMEOUT,
    )?;
    let ppm = fs::read(&dump).map_err(|e| format!("{}: {e}", dump.display()))?;
    let summary = doom::check_title(&ppm).map_err(|e| format!("the title screen: {e}"))?;
    Ok(format!("title screen {summary}, {}", dump.display()))
}

struct DoomImages {
    game: doom::Doom,
    console: image::Image,
    graphical: image::Image,
}

/// Both Doom images use test accounts. With no local game return `None`, said ([`doom::SKIPPED`]).
fn doom_image(root: &Path, arm: Option<&image::ArmImages>) -> Result<Option<DoomImages>, String> {
    match doom::configured(root, doom::conf_var()?.as_deref())? {
        Some(doom) => {
            let (console, graphical) = if let Some(images) = arm {
                let _lock = lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
                (
                    images.compile_with(root, image::Ramdisk::Doom, Some(&doom))?,
                    images.compile_with(root, image::Ramdisk::Graphical, Some(&doom))?,
                )
            } else {
                image::compile_doom(root, &doom)?
            };
            Ok(Some(DoomImages {
                game: doom,
                console,
                graphical: graphical.with_launcher()?,
            }))
        }
        None => {
            println!("{}", doom::SKIPPED);
            Ok(None)
        }
    }
}

/// The Doom boot as a test boot.
fn doom_boot<'a>(
    root: &'a Path,
    live: bool,
    doom: &'a doom::Doom,
    image: &'a image::Image,
) -> BootTask<'a> {
    boot(root, live, "doom".into(), image, move |_, place, o| {
        match doom_boot_check(place, image, doom) {
            Ok(summary) => o.pass(format!("xtask: doom boot passed ({summary})")),
            Err(e) => o.fail(format!("xtask: doom boot failed: {e}")),
        }
        Ok(())
    })
}

fn desktop_doom_boot<'a>(root: &'a Path, live: bool, image: &'a image::Image) -> BootTask<'a> {
    boot(root, live, "desktop-doom".into(), image, move |_, place, o| {
        image::assemble(place.root, image, "sumi.boot=graphical", None, &place.files)?;
        let summary = desktop::doom::check(place)?;
        o.pass(format!("xtask: desktop-doom boot passed ({summary})"));
        Ok(())
    })
}

/// `cargo xtask doom-boot` checks both the desktop and console. Reports `doom skipped` if Doom is
/// not configured.
fn doom_boot_alone(root: &Path, guest: guest::Guest) -> Result<ExitCode, String> {
    let _guard = if guest == guest::Guest::Arm {
        Some(lock_dir(root.join("target/sumi/aarch64/doom"))?)
    } else {
        None
    };
    let arm = if guest == guest::Guest::Arm
        && doom::configured(root, doom::conf_var()?.as_deref())?.is_some()
    {
        let _lock = lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
        Some(image::ArmImages::new(root)?)
    } else {
        None
    };
    let Some(images) = doom_image(root, arm.as_ref())? else {
        return Ok(ExitCode::SUCCESS);
    };
    let started = Instant::now();
    let ok = run_boots(1, vec![
        desktop_doom_boot(root, true, &images.graphical),
        doom_boot(root, true, &images.game, &images.console),
    ]);
    print_took(started, started, 1);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// `cargo xtask fude-eye`: the login image booted once, `shelltest` logged in on console 2, a
/// short session typed into Fude (a pipeline, Ctrl+Z and `fg`, `bootlog`, `sudo devctl list`
/// with the admin box), then Fude's own editor (a dimmed suggestion, an unknown command in red,
/// a peek, the completion menu, history search) and `sudo fude` with Ctrl+C in it, and a PNG
/// screendump of console 2 after each part, in `target/sumi/boots/fude-eye/` (plan 7e Task 7,
/// 7.5b Task 8: a look by eye, no assertions on the screen).
fn fude_eye(root: &Path, guest: guest::Guest) -> Result<ExitCode, String> {
    let image = image::test_image(root, guest, image::Ramdisk::Login)?;
    let dir = root.join(boot_parent(guest)).join("fude-eye");
    let dumps: Vec<String> = [
        "pipeline",
        "jobs",
        "bootlog",
        "sudo-box",
        "sudo-done",
        "suggestion",
        "unknown-red",
        "peek",
        "complete-menu",
        "history-search",
        "sudo-fude-running",
        "sudo-fude-after-ctrl-c",
        "ls-colours",
    ]
    .iter()
    .map(|n| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{n}.png")).display()
        )
    })
    .collect();
    let dump = |n: usize| qemu::Step::Monitor(&dumps[n]);
    let mut script: Vec<qemu::Step> = FUDE_LOGIN.to_vec();
    script.extend([
        qemu::Step::Type("ls /bin | sort | head -n 5; echo ok > /tmp/e1.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e1.out: ok",
        },
        dump(0),
        // The marks and colours of `ls`: folders, programs and services, in columns and rows.
        qemu::Step::Type("ls -d /svc/* /sys /bin/[a-f]*; ls -l /; echo ok > /tmp/e1l.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e1l.out: ok",
        },
        dump(12),
        qemu::Step::Type("sessiontest rawmode\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "raw mode set",
        },
        qemu::Step::Monitor("sendkey ctrl-z"),
        qemu::Step::Type("jobs; echo ok > /tmp/e2.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e2.out: ok",
        },
        qemu::Step::Type("fg\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "resumed (modes kept)",
        },
        qemu::Step::Monitor("sendkey ctrl-c"),
        qemu::Step::Type("echo ok > /tmp/e3.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e3.out: ok",
        },
        dump(1),
        qemu::Step::Type("bootlog; echo ok > /tmp/e4.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e4.out: ok",
        },
        dump(2),
        qemu::Step::Type("sudo devctl list\n"),
        qemu::Step::Expect {
            tag: "dispd",
            text: "prompt on 2",
        },
        dump(3),
        qemu::Step::Type("sumi-test-password\n"),
        qemu::Step::Expect {
            tag: "privd",
            text: "granted (password)",
        },
        qemu::Step::Type("echo ok > /tmp/e5.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e5.out: ok",
        },
        dump(4),
        // Fude's own editor, by its trace: the screen is dumped once the trace says the editor
        // has drawn what the dump is for (the completion menu and history search have no trace
        // line: their dump follows the keys by the monitor's gap).
        qemu::Step::Type("FUDE_EDITOR_TRACE=/tmp/editor.out; echo traced > /tmp/t.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "t.out: traced",
        },
        qemu::Step::Type("echo again >> /tmp/ed.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "ed.out: again",
        },
        qemu::Step::Type("ec"),
        qemu::Step::Expect {
            tag: "checker",
            text: "editor.out: hint ho again >> /tmp/ed.out",
        },
        dump(5),
        qemu::Step::Monitor("sendkey ctrl-u"),
        qemu::Step::Type("nosuchcmd"),
        qemu::Step::Expect {
            tag: "checker",
            text: "editor.out: highlight nosuchcmd red",
        },
        dump(6),
        qemu::Step::Monitor("sendkey ctrl-u"),
        qemu::Step::Type("ls /bin | head -n 3"),
        qemu::Step::Expect {
            tag: "checker",
            text: "editor.out: highlight head blue",
        },
        qemu::Step::Monitor("sendkey alt-ret"),
        qemu::Step::Expect {
            tag: "checker",
            text: "editor.out: peek 3 lines",
        },
        dump(7),
        qemu::Step::Monitor("sendkey ctrl-u"),
        qemu::Step::Type("ls /bin/s"),
        qemu::Step::Monitor("sendkey tab"),
        dump(8),
        qemu::Step::Monitor("sendkey esc"),
        qemu::Step::Monitor("sendkey ctrl-u"),
        qemu::Step::Monitor("sendkey ctrl-r"),
        qemu::Step::Type("echo"),
        dump(9),
        qemu::Step::Monitor("sendkey esc"),
        qemu::Step::Monitor("sendkey ctrl-u"),
        // `sudo fude`: the admin box again, a root shell, a program running in it, Ctrl+C.
        qemu::Step::Type("sudo fude\n"),
        qemu::Step::Expect {
            tag: "dispd",
            text: "prompt on 2",
        },
        qemu::Step::Type("sumi-test-password\n"),
        qemu::Step::Expect {
            tag: "privd",
            text: "run-as-root fude for shelltest: granted (password)",
        },
        qemu::Step::Type("sessiontest rawmode\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "raw mode set",
        },
        dump(10),
        qemu::Step::Monitor("sendkey ctrl-c"),
        qemu::Step::Type("id > /tmp/e6.out\n"),
        qemu::Step::Expect {
            tag: "checker",
            text: "e6.out: uid=0(root)",
        },
        dump(11),
        qemu::Step::Type("exit\n"),
    ]);
    script.extend(FUDE_LOGOUT);
    let image = &image;
    let ok = run_boots(
        1,
        vec![boot(
            root,
            true,
            "fude-eye".into(),
            image,
            move |_, place, o| {
                match monitored_login_boot(
                    place,
                    image,
                    &script,
                    &fail_on(FUDE_BOOT_FAIL_ON),
                    FUDE_BOOT_TIMEOUT,
                ) {
                    Ok(()) => o.pass("xtask: fude-eye done".into()),
                    Err(e) => o.fail(format!("xtask: fude-eye failed: {e}")),
                }
                Ok(())
            },
        )],
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The images of the services boots, and the Doom boot's if Doom is configured.
struct ServiceImages {
    normal: image::Image,
    services: image::Image,
    consoles: image::Image,
    login: image::Image,
    desktop: image::Image,
    terminal: image::Image,
    graphical: image::Image,
    control: image::Image,
    kura: image::Image,
    doom: Option<DoomImages>,
}

impl ServiceImages {
    /// Builds them, one after another.
    fn compile(root: &Path, guest: guest::Guest) -> Result<ServiceImages, String> {
        let arm = if guest == guest::Guest::Arm {
            let _lock = lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
            Some(image::ArmImages::new(root)?)
        } else {
            None
        };
        let compile = |which| match &arm {
            Some(images) => images.compile(root, which),
            None => image::compile(root, false, which),
        };
        Ok(ServiceImages {
            normal: compile(image::Ramdisk::Normal)?,
            services: compile(image::Ramdisk::Services)?,
            consoles: compile(image::Ramdisk::Consoles)?,
            login: compile(image::Ramdisk::Login)?,
            terminal: compile(image::Ramdisk::Terminal)?,
            graphical: compile(image::Ramdisk::Graphical)?.with_launcher()?,
            desktop: compile(image::Ramdisk::Desktop)?,
            control: compile(image::Ramdisk::DesktopControl)?,
            kura: compile(image::Ramdisk::Kura)?,
            doom: doom_image(root, arm.as_ref())?,
        })
    }
}

/// The normal boot check ([`normal_boot_check`]), the no-pool boot
/// ([`no_pool_boot_check`]), the services boot ([`services_boot_check`]),
/// the consoles boot ([`consoles_boot_check`]), the login boot ([`login_boot_check`]), the
/// fude boots ([`fude_boot_check`], from the login boot's image), the Kura boot
/// ([`kura_boot_check`]) and, if Doom is configured, the Doom boot ([`doom_boot_check`]) as
/// test boots.
fn service_boots<'a>(root: &'a Path, live: bool, images: &'a ServiceImages) -> Vec<BootTask<'a>> {
    let ServiceImages {
        normal,
        services,
        consoles,
        login,
        desktop,
        terminal,
        graphical,
        control,
        kura,
        doom,
    } = images;
    let mut boots = vec![
        boot(root, live, "normal".into(), normal, move |_, place, o| {
            match normal_boot_check(place, normal).and_then(|()| alias_reboot_check(place, normal)) {
                Ok(()) => o.pass("xtask: normal boot check passed".into()),
                Err(e) => o.fail(format!("xtask: normal boot check failed: {e}")),
            }
            Ok(())
        }),
        // Phase 10 stage 3, Task 10: the normal image on a disk with no Kura pool.
        boot(
            root,
            live,
            "normal-nopool".into(),
            normal,
            move |_, place, o| {
                match no_pool_boot_check(place, normal, "") {
                    Ok(()) => o.pass("xtask: normal-nopool boot check passed".into()),
                    Err(e) => o.fail(format!("xtask: normal-nopool boot check failed: {e}")),
                }
                Ok(())
            },
        ),
        // Grow the disposable export disk through the monitor after discovery.
        boot(
            root,
            live,
            "rescue-export".into(),
            normal,
            move |_, place, o| {
                match rescue_export_boot_check(place, normal) {
                    Ok(()) => o.pass("xtask: rescue-export boot check passed".into()),
                    Err(e) => o.fail(format!("xtask: rescue-export boot check failed: {e}")),
                }
                Ok(())
            },
        ),
        // Discover the export disk with a populated read-only source.
        boot(
            root,
            live,
            "rescue-export-pool".into(),
            normal,
            move |_, place, o| {
                match rescue_export_pool_boot_check(place, normal) {
                    Ok(()) => o.pass("xtask: rescue-export-pool boot check passed".into()),
                    Err(e) => o.fail(format!("xtask: rescue-export-pool boot check failed: {e}")),
                }
                Ok(())
            },
        ),
        // The normal image must enter recovery if an established pool loses its accounts.
        boot(
            root,
            live,
            "normal-noaccounts".into(),
            normal,
            move |_, place, o| {
                match no_accounts_boot_check(place, normal) {
                    Ok(()) => o.pass("xtask: normal-noaccounts boot check passed".into()),
                    Err(e) => o.fail(format!("xtask: normal-noaccounts boot check failed: {e}")),
                }
                Ok(())
            },
        ),
        // KuraFS 6M-3b-2: the normal image on a first-boot disk, the first administrator made
        // at console 1, then the same disk again.
        boot(
            root,
            live,
            "normal-firstboot".into(),
            normal,
            move |_, place, o| {
                match first_boot_check(place, normal) {
                    Ok(()) => o.pass("xtask: normal-firstboot boot check passed".into()),
                    Err(e) => o.fail(format!("xtask: normal-firstboot boot check failed: {e}")),
                }
                Ok(())
            },
        ),
        // KuraFS 6M-3b-2: a first-boot disk cut between the save and the mark.
        boot(
            root,
            live,
            "normal-firstboot-cut".into(),
            normal,
            move |_, place, o| {
                match first_boot_cut_check(place, normal) {
                    Ok(()) => o.pass("xtask: normal-firstboot-cut boot check passed".into()),
                    Err(e) => o.fail(format!(
                        "xtask: normal-firstboot-cut boot check failed: {e}"
                    )),
                }
                Ok(())
            },
        ),
        boot(
            root,
            live,
            "services".into(),
            services,
            move |_, place, o| {
                match services_boot_check(place, services) {
                    Ok(()) => o.pass("xtask: services boot passed".into()),
                    Err(e) => o.fail(format!("xtask: services boot failed: {e}")),
                }
                Ok(())
            },
        ),
        boot(
            root,
            live,
            "consoles".into(),
            consoles,
            move |_, place, o| {
                match consoles_boot_check(place, consoles) {
                    Ok(()) => o.pass("xtask: consoles boot passed".into()),
                    Err(e) => o.fail(format!("xtask: consoles boot failed: {e}")),
                }
                Ok(())
            },
        ),
        boot(root, live, "desktop-power".into(), graphical, move |_, place, o| {
            shutdown::desktop(place, graphical)?;
            o.pass("xtask: desktop-power boot passed".into());
            Ok(())
        }),
        shutdown::task(root, live, login, false),
        shutdown::task(root, live, login, true),
        boot(root, live, "login".into(), login, move |_, place, o| {
            match login_boot_check(place, login) {
                Ok(()) => o.pass("xtask: login boot passed".into()),
                Err(e) => o.fail(format!("xtask: login boot failed: {e}")),
            }
            Ok(())
        }),
        // Phase 7.6 Task 8: the login boot's privilege cases, in a boot of their own.
        boot(
            root,
            live,
            "login-admin".into(),
            login,
            move |_, place, o| {
                match login_admin_boot_check(place, login) {
                    Ok(()) => o.pass("xtask: login-admin boot passed".into()),
                    Err(e) => o.fail(format!("xtask: login-admin boot failed: {e}")),
                }
                Ok(())
            },
        ),
    ];
    for (name, img, large, absent) in [
        ("desk-off", control, false, true),
        ("desk", desktop, false, false),
        ("desk-hd", desktop, true, false),
    ] {
        boots.push(boot(root, live, name.into(), img, move |_, place, o| {
            let timeout = if absent { 120 } else { desktop::WALKTHROUGH_TIMEOUT };
            desktop::check(place, img, large, absent, timeout)?;
            o.pass(format!("xtask: {name} boot passed"));
            Ok(())
        }));
    }
    boots.push(boot(root, live, "graphical-nopool".into(), graphical, move |_, place, o| {
        no_pool_boot_check(place, graphical, GRAPHICAL_CMDLINE)?;
        o.pass("xtask: graphical-nopool boot check passed".into());
        Ok(())
    }));
    for (name, large) in [("graphical", false), ("graphical-hd", true)] {
        boots.push(boot(root, live, name.into(), graphical, move |_, place, o| {
            let cmdline = "sumi.boot=graphical";
            image::assemble(place.root, graphical, cmdline, large.then_some(MEASURE_RESOLUTION), &place.files)?;
            desktop::login::check(place, desktop::WALKTHROUGH_TIMEOUT, cmdline, large)?;
            o.pass(format!("xtask: {name} boot passed"));
            Ok(())
        }));
    }
    for (name, large) in [("terminal", false), ("terminal-hd", true)] {
        boots.push(boot(root, live, name.into(), terminal, move |_, place, o| {
            desktop::terminal::check(place, terminal, large, desktop::WALKTHROUGH_TIMEOUT)?;
            o.pass(format!("xtask: {name} boot passed"));
            Ok(())
        }));
    }
    boots.push(boot(root, live, "desk-faults".into(), desktop, move |_, place, o| {
        desktop::faults(place, desktop, 120)?;
        o.pass("xtask: desk-faults boot passed".into());
        Ok(())
    }));
    for (name, lines) in FUDE_BOOTS {
        boots.push(boot(root, live, name.into(), login, move |_, place, o| {
            match fude_boot_check(place, login, lines) {
                Ok(()) => o.pass(format!("xtask: {name} boot passed")),
                Err(e) => o.fail(format!("xtask: {name} boot failed: {e}")),
            }
            Ok(())
        }));
    }
    // Phase 7.6 Task 2c: the account tools, in boots of their own beside the fude boots.
    for (name, lines) in LOGIN_FUDE_BOOTS {
        boots.push(boot(root, live, name.into(), login, move |_, place, o| {
            match fude_boot_check(place, login, lines) {
                Ok(()) => o.pass(format!("xtask: {name} boot passed")),
                Err(e) => o.fail(format!("xtask: {name} boot failed: {e}")),
            }
            Ok(())
        }));
    }
    // Phase 10 stage 3, Task 14: an account, a home file and the time zone across a reboot.
    boots.push(boot(
        root,
        live,
        "login-persist".into(),
        login,
        move |_, place, o| {
            match login_persist_boot_check(place, login) {
                Ok(()) => {
                    o.pass("xtask: login-persist boot passed (two boots, the disk checks)".into())
                }
                Err(e) => o.fail(format!("xtask: login-persist boot failed: {e}")),
            }
            Ok(())
        },
    ));
    // Phase 10 stage 2, Tasks C1 and C2: Kura on Sumi, on a Kura disk of its own; two boots
    // with a cut between them, a host check and a separate fenced boot.
    boots.push(boot(root, live, "kura".into(), kura, move |_, place, o| {
        match kura_boot_check(place, kura, "kura") {
            Ok(differences) if differences.is_empty() => {
                o.pass("xtask: kura boot passed (recovery, saved home, offline check, fenced disk refused)".into())
            }
            Ok(differences) => {
                for d in differences {
                    o.fail(format!("xtask: kura boot: the disk after two boots: {d}"));
                }
            }
            Err(e) => o.fail(format!("xtask: kura boot failed: {e}")),
        }
        Ok(())
    }));
    if let Some(images) = doom {
        boots.push(doom_boot(root, live, &images.game, &images.console));
        boots.push(desktop_doom_boot(root, live, &images.graphical));
    }
    boots
}

/// `cargo xtask test --boots`: only the normal, services, consoles, login, desktop, fude and Kura boots
/// (at most `jobs` at once), for running them again and again (no host tests, no ktests).
fn boots(root: &Path, jobs: usize, guest: guest::Guest) -> Result<ExitCode, String> {
    let started = Instant::now();
    let _doom_guard = if guest == guest::Guest::Arm
        && doom::configured(root, doom::conf_var()?.as_deref())?.is_some()
    {
        Some(lock_dir(root.join("target/sumi/aarch64/doom"))?)
    } else {
        None
    };
    let images = ServiceImages::compile(root, guest)?;
    let boots_started = Instant::now();
    let ok = run_boots(jobs, service_boots(root, jobs == 1, &images));
    print_took(started, boots_started, jobs);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Prints how long the whole command took since `started`, and its boots since `boots_started`.
fn print_took(started: Instant, boots_started: Instant, jobs: usize) {
    println!(
        "xtask: test took {:.1}s (boots {:.1}s with {jobs} jobs)",
        started.elapsed().as_secs_f64(),
        boots_started.elapsed().as_secs_f64()
    );
}

/// The test that needs system integrity protection off, run in a boot of its own (ruling R5).
const SIP_OFF_TEST: &str = "sumi_kernel::object::authority::tests::debug_authority_reads_any";

/// The kernel's warning when it boots with system integrity protection off.
const SIP_OFF_WARNING: &str = "system integrity protection is off";

/// The test run alone in a boot on a single core, so the single-core path keeps working.
const SMP1_TEST: &str = "sumi_kernel::arch::x86_64::smp::tests::smp1_smoke";

/// The copy-cost measurement (spec §6.4), run alone in a boot of its own at
/// [`MEASURE_RESOLUTION`] (pre-flight ruling F17 as amended: no other boot changes mode).
const BLIT_COST_TEST: &str = "sumi_kernel::user::tests::blit_cost";

/// The display mode the copy-cost measurement needs: the screen the consoles are designed
/// for (spec §6.4).
const MEASURE_RESOLUTION: image::Resolution = (1920, 1200);

/// The tests that run at [`MEASURE_RESOLUTION`] when a boot runs them alone (`ktest=<name>`);
/// every other boot keeps the mode the firmware picks.
const MEASURE_TESTS: &[&str] = &[BLIT_COST_TEST];

/// The display mode for a ktest boot with `cmdline`: [`MEASURE_RESOLUTION`] if it runs one of
/// [`MEASURE_TESTS`] alone, else the firmware's (`None`).
fn resolution(cmdline: &str) -> Option<image::Resolution> {
    let test = cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("ktest="))?;
    MEASURE_TESTS.contains(&test).then_some(MEASURE_RESOLUTION)
}

/// The kernel's boot line for the framebuffer at [`MEASURE_RESOLUTION`].
const ARM_MEASURE_FB_LINE: &str = "1920x1200, stride 2048, 32 bpp";
const MEASURE_FB_LINE: &str = "1920x1200, stride 1920, 32 bpp";

/// Checks the output of the copy-cost boot: the framebuffer is 1920×1200, [`BLIT_COST_TEST`]
/// ran alone and passed, and `blit_cost` logged its measurement; returns that line's message.
fn check_blit_cost_boot(output: &str) -> Result<String, String> {
    check_blit_for(output, MEASURE_FB_LINE)
}

fn check_blit_for(output: &str, expected: &str) -> Result<String, String> {
    let lines = || output.lines().map(qemu::strip_ansi);
    if !lines().any(|l| {
        qemu::split_line(&l).is_some_and(|(t, m)| t == "fb" && m.contains(expected))
    }) {
        return Err(format!("no `fb  {expected}` line"));
    }
    check_alone(output, BLIT_COST_TEST)?;
    lines()
        .find_map(|l| {
            let (tag, message) = qemu::split_line(&l)?;
            (tag == "blit_cost" && message.starts_with("frame 1920x1170 "))
                .then(|| message.to_owned())
        })
        .ok_or_else(|| "no `blit_cost  frame 1920x1170 …` line".into())
}

/// The test run alone in a boot whose first two AP starts fail on purpose ([`AP_FAIL_FLAG`]):
/// the cores that come up still have dense indices.
const AP_FAIL_TEST: &str = "sumi_kernel::arch::x86_64::smp::tests::core_indices_stay_dense";

/// The kernel command-line word that fails the first two AP starts (ktest builds).
const AP_FAIL_FLAG: &str = "sumi.test_ap_fail";

/// The kernel's warning for the AP it gave up on in that boot.
const AP_FAIL_WARNING: &str = "given up on (test)";

/// The kernel command-line word that makes core 0 panic while the first AP starts (ktest
/// builds): `=hold` while the AP, not yet registered, holds the log lock; `=late` while it
/// waits for the panic before it registers.
const AP_PANIC_FLAG: &str = "sumi.test_ap_panic";

/// The kernel's panic messages in those boots.
const AP_PANIC_HOLD_MESSAGE: &str = "smp: panic while a starting core holds the log lock";
const AP_PANIC_LATE_MESSAGE: &str = "smp: panic while a starting core waits to register";

/// Boots the ktest kernel (`image`) with `cmdline` on [`qemu::CORES`] cores in `place` for a
/// panic that comes before any test runs: such a boot ends in the harness's failure exit
/// (`ktest: panic outside a test`), which is what [`check_ap_panic_boot`] expects.
fn boot_ap_panic(
    place: &Place,
    image: &image::Image,
    cmdline: &str,
) -> Result<qemu::Status, String> {
    image::assemble(place.root, image, cmdline, None, &place.files)?;
    qemu::run_test(
        place.root,
        &place.files,
        TEST_TIMEOUT,
        qemu::CORES,
        &place.console,
        &mut |_| {},
    )
}

/// Checks a `sumi.test_ap_panic` boot. Both kinds panic with their message before any test,
/// and exit with the harness's failure code. `=hold`: the starting core holds the log lock,
/// so the panic must not take it: it counts the core as not stopped and draws nothing.
/// `=late`: the core that registered after the stop must halt itself, and the panic is drawn.
fn check_ap_panic_boot(output: &str, code: Option<i32>, hold: bool) -> Result<(), String> {
    if code != Some(qemu::EXIT_FAILURE) {
        return Err(format!(
            "exit code {code:?}, not {} (a panic outside a test)",
            qemu::EXIT_FAILURE
        ));
    }
    let has = |s: &str| output.lines().any(|l| l.trim_end() == s);
    let message = if hold {
        AP_PANIC_HOLD_MESSAGE
    } else {
        AP_PANIC_LATE_MESSAGE
    };
    if !output.contains("PANIC: ") || !has(message) {
        return Err(format!("no panic with `{message}`"));
    }
    if output.contains("PANIC (nested)") {
        return Err("a nested panic".into());
    }
    if !has("ktest: panic outside a test") {
        return Err("no `ktest: panic outside a test` line".into());
    }
    let not_stopped = "panic: cores 1 did not stop";
    if hold {
        if !has(not_stopped) {
            return Err(format!("no `{not_stopped}` line"));
        }
        if !has("panic: 0 of 0 characters on screen") {
            return Err("the panic took the log lock from a running core".into());
        }
    } else {
        if output.contains("did not stop") {
            return Err("a core did not stop".into());
        }
        let late = "smp: the late core halted itself";
        if !has(late) {
            return Err(format!("no `{late}` line"));
        }
    }
    Ok(())
}

/// The test the panic page's boots run (plan 7a Task 6): the first boot panics on purpose,
/// the second (after the restart) finds the report kept from it.
const PANIC_PAGE_TEST: &str = "sumi_kernel::panic_page::tests::panic_page_report";

/// The kernel command-line word that makes a panic wait for its restart even in a ktest
/// kernel (otherwise the harness exits QEMU from the panic).
const PANIC_TEST_WAIT: &str = "sumi.panic_test_wait=1";

/// The two boots after the panic: the kernel warns about the report kept from the last boot,
/// and the test finds it.
const PANIC_SECOND_BOOT: [qemu::Step; 2] = [
    qemu::Step::Expect {
        tag: "panic",
        text: "last boot ended in a kernel panic",
    },
    qemu::Step::Expect {
        tag: "ktest",
        text: "panic_page_report passed",
    },
];

/// The `sumi.panic=` word `panic_halt` boots with: not understood, so a panic waits for a key
/// (the default), and the warning about it comes after the kept-report warning.
const PANIC_BAD_WORD: &str = "sumi.panic=wait";

/// `panic_halt` (booted with [`PANIC_BAD_WORD`]): the page is drawn and waits; a key (through
/// the QEMU monitor) restarts the machine, and the next boot warns about the kept report on its
/// second line, then about the word, and finds the report.
const PANIC_HALT_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "panic",
        text: "page drawn, waiting for a key",
    },
    qemu::Step::Monitor("sendkey a"),
    qemu::Step::Expect {
        tag: "panic",
        text: "restarting through",
    },
    PANIC_SECOND_BOOT[0],
    qemu::Step::Expect {
        tag: "panic",
        text: "sumi.panic=wait not understood",
    },
    PANIC_SECOND_BOOT[1],
];

/// `panic_reboot` (`sumi.panic=reboot:2`): no key; the machine restarts by itself within 10 s
/// of the page, and the next boot finds the kept report.
const PANIC_REBOOT_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "panic",
        text: "page drawn, restarting in 2 s",
    },
    qemu::Step::Within(10),
    qemu::Step::Expect {
        tag: "panic",
        text: "restarting through",
    },
    PANIC_SECOND_BOOT[0],
    PANIC_SECOND_BOOT[1],
];

/// Seconds a panic page boot may take: two boots of the firmware, Limine and the kernel.
const PANIC_BOOT_TIMEOUT: u64 = 240;

/// Boots the ktest kernel (`image`) with `cmdline` in `place` with a QEMU that restarts on a
/// reset, and checks `script` across the two boots. The `PANIC` line of the first boot is
/// expected (ruling F11).
fn panic_page_boot(
    place: &Place,
    image: &image::Image,
    cmdline: &str,
    script: &[qemu::Step],
) -> Result<(), String> {
    image::assemble(place.root, image, cmdline, None, &place.files)?;
    let dir = place
        .files
        .esp
        .parent()
        .expect("a boot's ESP is in its directory");
    let monitor = place.root.join(dir).join(MONITOR_SOCKET);
    let mut cmd = qemu::command_allowing_reset(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        script,
        &[],
        true,
        Duration::from_secs(PANIC_BOOT_TIMEOUT),
        Some(&monitor),
        &place.console,
    )
}

/// Native acceptance uses distinct test images and disks. No fallback to
/// emulation once the caller requested the Apple hypervisor.
fn hvf_check(root: &Path) -> Result<(), String> {
    use guest::Guest;
    let _lock = lock_dir(root.join("target/sumi/aarch64/hvf-check"))?;
    arm_boot::probe_hvf()?;
    println!("xtask: HVF, four cores, {}", qemu::doctor(Guest::Arm)?);
    let place = |name: &str, image: &image::Image| -> Result<Place<'_>, String> {
        let mut files = boot_files(root, name, image)?;
        files.cpu = "host";
        Ok(Place {
            root,
            files,
            console: Console::live(),
        })
    };
    let (services, graphical) = {
        let _build = lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
        let images = image::ArmImages::new(root)?;
        (
            images.compile(root, image::Ramdisk::Services)?,
            images
                .compile(root, image::Ramdisk::Graphical)?
                .with_launcher()?,
        )
    };
    services_boot_check(&place("hvf-services", &services)?, &services)?;
    println!("xtask: HVF services passed");
    for (name, large) in [("hvf-login", false), ("hvf-login-hd", true)] {
        let login = place(name, &graphical)?;
        let cmdline = "sumi.boot=graphical";
        image::assemble(root, &graphical, cmdline, large.then_some(MEASURE_RESOLUTION), &login.files)?;
        desktop::login::check(&login, 300, cmdline, large)?;
        println!("xtask: {name} and reopen passed");
    }
    shutdown::desktop(&place("hvf-power", &graphical)?, &graphical)?;
    println!("xtask: HVF desktop power passed");
    Ok(())
}

fn gate(command: &str, result: Result<ExitCode, String>) -> bool {
    match result {
        Ok(ExitCode::SUCCESS) => return true,
        Ok(_) => eprintln!("xtask: {command} failed"),
        Err(error) => eprintln!("xtask: {command} failed: {error}"),
    }
    false
}

fn guest_test_lock(root: &Path, guest: guest::Guest) -> Result<File, String> {
    match guest {
        guest::Guest::Arm => lock_dir(root.join("target/sumi/aarch64")),
        guest::Guest::X86 => lock_esp(root),
    }
}

fn test_guest(
    root: &Path,
    guest: guest::Guest,
    jobs: usize,
    boots_only: bool,
) -> Result<ExitCode, String> {
    let _lock = guest_test_lock(root, guest)?;
    if boots_only {
        return boots(root, jobs, guest);
    }
    let started = Instant::now();
    if !host_tests(root)? {
        return Ok(ExitCode::FAILURE);
    }
    match guest {
        guest::Guest::X86 => test_x86(root, jobs, started),
        guest::Guest::Arm => {
            arm_boot::ktest(root, "all", 1, 4)?;
            boots(root, jobs, guest)
        }
    }
}

fn host_tests(root: &Path) -> Result<bool, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    host_tests_with(root, &cargo)
}

/// [`host_tests`] with the program `cargo`, which a test replaces.
fn host_tests_with(root: &Path, cargo: &str) -> Result<bool, String> {
    let host = std::process::Command::new(cargo)
        .current_dir(root)
        .arg("test")
        .status()
        .map_err(|e| format!("failed to run cargo test: {e}"))?;
    if !host.success() {
        eprintln!("xtask: host tests failed, kernel tests skipped");
        return Ok(false);
    }
    if !user_std_host_tests(root, cargo)? {
        eprintln!("xtask: user-std host tests failed, kernel tests skipped");
        return Ok(false);
    }
    let frameworks = frameworks_host_tests_command(cargo)
        .current_dir(root)
        .status()
        .map_err(|e| format!("failed to run cargo test for the frameworks: {e}"))?;
    if !frameworks.success() {
        eprintln!("xtask: frameworks host tests failed, kernel tests skipped");
        return Ok(false);
    }
    let fude = fude_host_tests_command(cargo)
        .current_dir(root)
        .status()
        .map_err(|e| format!("failed to run cargo test for fude: {e}"))?;
    if !fude.success() {
        eprintln!("xtask: fude host tests failed, kernel tests skipped");
        return Ok(false);
    }
    Ok(true)
}

/// Host tests (default members only, never `--workspace`), kernel clippy (warnings are errors),
/// the kernel and ramdisk builds, then the boots, at most `jobs` at once, each from its own
/// files ([`BOOTS_DIR`]), reported in this order: the normal boot check ([`NORMAL_BOOT`]), the
/// services boot ([`SERVICES_BOOT`]), one boot for all normal in-kernel tests, one boot per
/// `should_panic` test (started as soon as the full boot has listed them), the copy-cost boot at
/// [`MEASURE_RESOLUTION`] for [`BLIT_COST_TEST`] (its line is reported), one boot with SIP off
/// for [`SIP_OFF_TEST`], one with failed AP starts for [`AP_FAIL_TEST`], two that panic while an
/// AP starts ([`AP_PANIC_FLAG`]), one single-core boot for [`SMP1_TEST`], and the panic page's
/// two ([`PANIC_HALT_BOOT`], [`PANIC_REBOOT_BOOT`]), which restart the machine. All but the
/// single-core boot run on [`qemu::CORES`] cores.
fn test_x86(root: &Path, jobs: usize, started: Instant) -> Result<ExitCode, String> {
    if let Err(e) = image::clippy(root) {
        eprintln!("xtask: kernel clippy failed, kernel tests skipped: {e}");
        return Ok(ExitCode::FAILURE);
    }
    // The C library: built once per change to its tree, and checked every run (T5).
    let sysroot = match musl::build(&root.join(musl::OUT))
        .and_then(|s| musl::check(&s).map(|summary| (s, summary)))
    {
        Ok((sysroot, summary)) => {
            println!("xtask: musl: {summary}");
            sysroot
        }
        Err(e) => {
            eprintln!("xtask: musl failed, kernel tests skipped: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    // TCC, for Sumi and for the Mac, and the checks of what the Mac's build writes (T8).
    match tcc::build(root, &sysroot).and_then(|built| tcc::check(root, &built)) {
        Ok(summary) => println!("xtask: tcc: {summary}"),
        Err(e) => {
            eprintln!("xtask: tcc failed, kernel tests skipped: {e}");
            return Ok(ExitCode::FAILURE);
        }
    }

    // Every build first, one after another; the boots only put the images on their ESPs.
    let images = ServiceImages::compile(root, guest::Guest::X86)?;
    let kt = image::compile(root, true, image::Ramdisk::Normal)?;
    let kt = &kt;
    let live = jobs == 1;

    let mut tasks = service_boots(root, live, &images);
    tasks.push(boot(root, live, "ktests".into(), kt, move |spawner, place, o| {
        // The kernel lists the `should_panic` tests before it runs any: each one's boot is
        // added as soon as its line comes, to run beside this one.
        let mut add = |line: &str| {
            if let Some(name) = line.trim_end().strip_prefix("ktest: should_panic ") {
                spawner.submit(should_panic_boot(root, live, kt, name.to_owned()));
            }
        };
        let full = boot_ktest(place, kt, "", qemu::CORES, TEST_TIMEOUT, o, &mut add)?;
        o.ok &= full.success;
        let lines: Vec<&str> = full.output.lines().map(str::trim_end).collect();
        let should_panic = lines
            .iter()
            .filter(|l| l.starts_with("ktest: should_panic "))
            .count();
        let expected = lines.iter().find_map(|l| {
            l.strip_prefix("ktest: should_panic_count ")?
                .trim()
                .parse::<usize>()
                .ok()
        });
        if expected != Some(should_panic) {
            o.fail(format!(
                "xtask: should_panic count mismatch (kernel said {expected:?}, parsed {should_panic})"
            ));
        }
        if let Err(e) = check_summary(&full.output) {
            o.fail(format!("xtask: {e}"));
        }
        Ok(())
    }));
    tasks.push(boot(
        root,
        live,
        "blit-cost".into(),
        kt,
        move |_, place, o| {
            let cmdline = format!("ktest={BLIT_COST_TEST}");
            let status = boot_ktest(
                place,
                kt,
                &cmdline,
                qemu::CORES,
                TEST_TIMEOUT,
                o,
                &mut |_| {},
            )?;
            match check_blit_cost_boot(&status.output) {
                Ok(line) => o.pass(format!("xtask: blit_cost {line}")),
                Err(e) => o.fail(format!("xtask: copy-cost boot: {e}")),
            }
            o.ok &= status.success;
            Ok(())
        },
    ));
    tasks.push(boot(
        root,
        live,
        "sip-off".into(),
        kt,
        move |_, place, o| {
            let cmdline = format!("sumi.sip=off ktest={SIP_OFF_TEST}");
            let sip_off = boot_ktest(
                place,
                kt,
                &cmdline,
                qemu::CORES,
                TEST_TIMEOUT,
                o,
                &mut |_| {},
            )?;
            let passed = check_sip_off_boot(&sip_off.output)
                .inspect_err(|e| o.note(format!("xtask: SIP-off boot: {e}")))
                .is_ok();
            o.ok &= sip_off.success && passed;
            Ok(())
        },
    ));
    tasks.push(boot(
        root,
        live,
        "ap-fail".into(),
        kt,
        move |_, place, o| {
            let cmdline = format!("{AP_FAIL_FLAG} ktest={AP_FAIL_TEST}");
            let ap_fail = boot_ktest(
                place,
                kt,
                &cmdline,
                qemu::CORES,
                TEST_TIMEOUT,
                o,
                &mut |_| {},
            )?;
            let passed = check_ap_fail_boot(&ap_fail.output)
                .inspect_err(|e| o.note(format!("xtask: failed-AP boot: {e}")))
                .is_ok();
            o.ok &= ap_fail.success && passed;
            Ok(())
        },
    ));
    for (mode, hold) in [("hold", true), ("late", false)] {
        tasks.push(boot(
            root,
            live,
            format!("ap-panic-{mode}"),
            kt,
            move |_, place, o| {
                let cmdline = format!("{AP_PANIC_FLAG}={mode}");
                let status = boot_ap_panic(place, kt, &cmdline)?;
                if let Err(e) = check_ap_panic_boot(&status.output, status.code, hold) {
                    o.fail(format!("xtask: start-up panic boot ({cmdline}): {e}"));
                }
                Ok(())
            },
        ));
    }
    tasks.push(boot(root, live, "smp1".into(), kt, move |_, place, o| {
        let cmdline = format!("ktest={SMP1_TEST}");
        let smp1 = boot_ktest(place, kt, &cmdline, 1, TEST_TIMEOUT, o, &mut |_| {})?;
        let passed = check_alone(&smp1.output, SMP1_TEST)
            .inspect_err(|e| o.note(format!("xtask: -smp 1 boot: {e}")))
            .is_ok();
        o.ok &= smp1.success && passed;
        Ok(())
    }));

    for (name, cmdline, script) in [
        (
            "panic_halt",
            format!("ktest={PANIC_PAGE_TEST} {PANIC_TEST_WAIT} {PANIC_BAD_WORD}"),
            PANIC_HALT_BOOT,
        ),
        (
            "panic_reboot",
            format!("ktest={PANIC_PAGE_TEST} {PANIC_TEST_WAIT} sumi.panic=reboot:2"),
            PANIC_REBOOT_BOOT,
        ),
    ] {
        tasks.push(boot(root, live, name.into(), kt, move |_, place, o| {
            match panic_page_boot(place, kt, &cmdline, script) {
                Ok(()) => o.pass(format!("xtask: {name} boot passed")),
                Err(e) => o.fail(format!("xtask: {name} boot failed: {e}")),
            }
            Ok(())
        }));
    }

    let boots_started = Instant::now();
    let ok = run_boots(jobs, tasks);
    if ok {
        println!("xtask: all tests passed");
    }
    print_took(started, boots_started, jobs);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Runs the host tests of the `user-std` workspace (its `default-members`), if it names any
/// (plan 7b ruling G4); false if they fail.
fn user_std_host_tests(root: &Path, cargo: &str) -> Result<bool, String> {
    let manifest = root.join("user-std/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
    if !std_toolchain::has_host_tests(&text) {
        println!("xtask: user-std has no host tests yet");
        return Ok(true);
    }
    let status = std::process::Command::new(cargo)
        .current_dir(root)
        .args(["test", "--manifest-path", "user-std/Cargo.toml"])
        // In the ignored `target/`, not a `user-std/target` of its own.
        .args(["--target-dir", "target/user-std-host"])
        .status()
        .map_err(|e| format!("failed to run cargo test for user-std: {e}"))?;
    if !status.success() {
        return Ok(false);
    }
    // `sumi-posix` and `doom-sumi` are no default members (they are built for Sumi on their
    // own: ruling 75-L6), so their host tests are asked for by name; `doom-sumi`'s (its key
    // map) run whether Doom is configured or not.
    let status = std::process::Command::new(cargo)
        .current_dir(root)
        .args(["test", "--manifest-path", "user-std/Cargo.toml"])
        .args(["-p", "sumi-posix", "-p", "doom-sumi"])
        .args(["--target-dir", "target/user-std-host"])
        .status()
        .map_err(|e| format!("failed to run cargo test for sumi-posix and doom-sumi: {e}"))?;
    Ok(status.success())
}

/// The host test steps `test` runs before any build, in order: the root workspace, `user-std`'s
/// ([`user_std_host_tests`]), the frameworks' ([`frameworks_host_tests_command`]) and Fude's
/// ([`fude_host_tests_command`]; plan 7e ruling L23).
#[cfg(test)]
const HOST_TEST_STEPS: [&str; 4] = ["root", "user-std", "frameworks", "fude"];

/// The frameworks' host tests: every member of their own workspace, offline (the root's lock has
/// the same crates, and its tests ran first), in the ignored `target/`.
fn frameworks_host_tests_command(cargo: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(cargo);
    cmd.args(["test", "--offline"])
        .args(["--manifest-path", "frameworks/Cargo.toml"])
        .args(["--target-dir", "target/frameworks-host"]);
    cmd
}

/// Fude's host tests: its own workspace, offline, in the ignored `target/`. `cargo` is the one
/// running xtask, so the root's pinned toolchain (1.98) runs them; brush's suite stays outside
/// (it needs bash 5 and a serial run, ruling L22).
fn fude_host_tests_command(cargo: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(cargo);
    cmd.args(["test", "--offline", "--manifest-path", "fude/Cargo.toml"])
        .args(["--target-dir", "target/fude-host"]);
    cmd
}

/// The boot of the `should_panic` test `name` (ktest kernel `kt`): it must exit successfully
/// with the harness's pass line for it.
fn should_panic_boot<'a>(
    root: &'a Path,
    live: bool,
    kt: &'a image::Image,
    name: String,
) -> BootTask<'a> {
    boot(
        root,
        live,
        boot_name("panic", &name),
        kt,
        move |_, place, o| {
            let cmdline = format!("ktest={name}");
            let status = boot_ktest(
                place,
                kt,
                &cmdline,
                qemu::CORES,
                TEST_TIMEOUT,
                o,
                &mut |_| {},
            )?;
            let passed = panicked_as_expected(&status.output, &name);
            if status.success && !passed {
                o.note(format!(
                    "xtask: `{name}` exited successfully but did not report passing"
                ));
            }
            o.ok &= status.success && passed;
            Ok(())
        },
    )
}

/// Checks the full boot's `ktest: <n> passed` summary line: `n` must be positive and equal the
/// number of `test <name> ... ok` lines. Returns `n`.
fn check_summary(output: &str) -> Result<usize, String> {
    let lines = || output.lines().map(str::trim_end);
    let ok_lines = lines()
        .filter(|l| l.starts_with("test ") && l.ends_with(" ... ok"))
        .count();
    let summary = lines().find_map(|l| {
        l.strip_prefix("ktest: ")?
            .strip_suffix(" passed")?
            .trim()
            .parse::<usize>()
            .ok()
    });
    match summary {
        None => Err("missing `ktest: <n> passed` summary line".into()),
        Some(0) => Err("no kernel test ran (`ktest: 0 passed`)".into()),
        Some(n) if n != ok_lines => Err(format!(
            "`ktest: {n} passed` but {ok_lines} `test <name> ... ok` lines"
        )),
        Some(n) => Ok(n),
    }
}

/// Checks the output of the SIP-off boot: the kernel warned that SIP is off, and
/// [`SIP_OFF_TEST`] ran alone and passed.
fn check_sip_off_boot(output: &str) -> Result<(), String> {
    if !output.contains(SIP_OFF_WARNING) {
        return Err(format!("no `{SIP_OFF_WARNING}` warning"));
    }
    check_alone(output, SIP_OFF_TEST)
}

/// Checks the output of the failed-AP boot: the kernel gave up on an AP, and [`AP_FAIL_TEST`]
/// ran alone and passed.
fn check_ap_fail_boot(output: &str) -> Result<(), String> {
    if !output.contains(AP_FAIL_WARNING) {
        return Err(format!("no `{AP_FAIL_WARNING}` warning"));
    }
    check_alone(output, AP_FAIL_TEST)
}

/// Checks the output of a `ktest=<name>` boot of a normal test: `name` ran alone and passed.
fn check_alone(output: &str, name: &str) -> Result<(), String> {
    let pass = format!("test {name} ... ok");
    if !output.lines().any(|l| l.trim_end() == pass) {
        return Err(format!("no `{pass}` line"));
    }
    match check_summary(output)? {
        1 => Ok(()),
        n => Err(format!("{n} tests ran, not 1")),
    }
}

/// The kernel command-line word that runs the `ktest=<name>` test this many times in one boot.
const REPEAT_WORD: &str = "ktest_repeat";

/// Seconds each run of a repeated test may take ([`TEST_TIMEOUT`] per run).
fn repeat_timeout(runs: u32) -> u64 {
    TEST_TIMEOUT * u64::from(runs.max(1))
}

/// `cargo xtask ktest <name> [--repeat <n>] [--cores <c>]`: builds the ktest kernel and boots it
/// once with `ktest=<name>` (and `ktest_repeat=<n>` unless `n` is 1) on `c` cores (default
/// [`qemu::CORES`]); passes if the boot exits successfully and [`check_repeat`] holds.
fn ktest(mut args: impl Iterator<Item = String>, guest: guest::Guest) -> Result<ExitCode, String> {
    let name = args.next().ok_or(USAGE)?;
    if name.starts_with('-') {
        return Err(format!("`{name}`: the test's name comes first\n{USAGE}"));
    }
    let mut runs = 1;
    let mut cores = qemu::CORES;
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| -> Result<u32, String> {
            let v = args.next().ok_or(format!("{flag} needs a value"))?;
            v.parse::<u32>()
                .map_err(|e| format!("bad {flag} `{v}`: {e}"))
        };
        match arg.as_str() {
            "--repeat" => runs = value("--repeat")?,
            "--cores" => cores = value("--cores")?,
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }
    if cores == 0 {
        return Err("--cores must be at least 1".into());
    }
    let root = workspace_root();
    if guest == guest::Guest::Arm {
        return arm_boot::ktest(&root, &name, runs, cores);
    }
    let _lock = lock_esp(&root)?;
    let image = image::compile(&root, true, image::Ramdisk::Normal)?;
    // The harness checks the count (a bad one fails the boot with its message), so it gets
    // whatever was asked, but 1, which is the plain `ktest=<name>` boot.
    let mut cmdline = format!("ktest={name}");
    if runs != 1 {
        cmdline.push_str(&format!(" {REPEAT_WORD}={runs}"));
    }
    let task = boot(
        &root,
        true,
        boot_name("ktest", &name),
        &image,
        |_, place, o| {
            let timeout = repeat_timeout(runs);
            let status = boot_ktest(place, &image, &cmdline, cores, timeout, o, &mut |_| {})?;
            let passed = check_repeat(&status.output, &name, runs)
                .inspect_err(|e| o.note(format!("xtask: {e}")))
                .is_ok();
            o.ok &= status.success && passed;
            if o.ok && runs == 1 {
                o.pass(format!("xtask: {name} passed"));
            } else if o.ok {
                o.pass(format!("xtask: {name} passed {runs} times"));
            }
            Ok(())
        },
    );
    Ok(if run_boots(1, vec![task]) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Checks the output of a `cargo xtask ktest` boot that ran `name` `runs` times. One run: what
/// [`check_alone`] checks, or for a `should_panic` test its pass line
/// ([`panicked_as_expected`]). More: exactly `runs` `test <name> ... ok` lines and no other
/// test's, the harness's `ktest: <name> passed <runs> times` line, and the summary
/// ([`check_summary`]) for `runs` tests.
fn check_repeat(output: &str, name: &str, runs: u32) -> Result<(), String> {
    if runs == 1 {
        if panicked_as_expected(output, name) {
            return Ok(());
        }
        return check_alone(output, name);
    }
    let runs = runs as usize;
    let pass = format!("test {name} ... ok");
    let lines = || output.lines().map(str::trim_end);
    let ours = lines().filter(|l| *l == pass).count();
    if ours != runs {
        return Err(format!("{ours} `{pass}` lines, not {runs}"));
    }
    let repeated = format!("ktest: {name} passed {runs} times");
    if !lines().any(|l| l == repeated) {
        return Err(format!("no `{repeated}` line"));
    }
    match check_summary(output)? {
        n if n == runs => Ok(()),
        n => Err(format!("{n} tests ran, not {runs}")),
    }
}

/// Whether a `should_panic` boot printed the harness's pass line for `name`. The exit code alone
/// is not enough: it does not say which test ran.
fn panicked_as_expected(output: &str, name: &str) -> bool {
    let pass = format!("test {name} ... ok (panicked as expected)");
    output.lines().any(|l| l.trim_end() == pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KuraFS 6M-1c: the line the login boot waits for is the one `checker` logs once it has
    /// read the boot module's pin (its text, then the architecture's name), so neither side can
    /// change its words alone.
    #[test]
    fn the_install_pin_line_is_the_one_checker_logs() {
        let checker = include_str!("../../user-std/checker/src/main.rs");
        let logged = format!("format_args!(\"{INSTALL_PIN_PARSES}{{}}\", pin.arch.name())");
        assert_eq!(checker.matches(&logged).count(), 1, "{logged}");
        assert!(INSTALL_PIN_PARSES.ends_with("arch "));
    }

    #[test]
    fn arm_scripts_check_both_input_devices_and_restart_the_keyboard() {
        use guest::Guest;
        for script in [NORMAL_BOOT, SERVICES_BOOT, LOGIN_ADMIN_BOOT] {
            assert_eq!(guest_steps(Guest::X86, script), script);
            let arm = guest_steps(Guest::Arm, script);
            assert!(!format!("{arm:?}").contains("i8042"));
        }
        let arm = guest_steps(Guest::Arm, NORMAL_BOOT);
        for text in ["keyboard → /dev/kbd0", "mouse → /dev/mouse0"] {
            assert!(arm.contains(&qemu::Step::Seen { tag: "devd", text }));
        }
        assert!(
            guest_steps(Guest::Arm, LOGIN_ADMIN_BOOT)
                .contains(&qemu::Step::Type("devctl restart keyboard\n"))
        );
        assert_ne!(boot_parent(Guest::Arm), boot_parent(Guest::X86));
    }

    #[test]
    fn a_recovery_request_cannot_be_swallowed_by_the_kernel_command_line() {
        assert!(boot_cmdline("run", None).is_err());
        for value in [
            "--recovery",
            "sumi.boot=graphical --recovery",
            "--install-media",
        ] {
            assert!(boot_cmdline("run", Some(value.into())).is_err());
        }
        for value in ["--arch=x", "label=--recovery", "sumi.boot=graphical"] {
            assert_eq!(boot_cmdline("run", Some(value.into())).unwrap(), value);
        }
        assert_eq!(
            boot_cmdline("test", Some("--recovery".into())).unwrap(),
            "--recovery"
        );
    }

    #[test]
    fn run_large_selects_the_guest_display_without_changing_the_boot_profile() {
        use guest::Guest;
        for guest in [Guest::Arm, Guest::X86] {
            let mut line = "x=y".to_string();
            assert_eq!(run_display(guest, false, &mut line), None);
            assert_eq!(line, "x=y");
            let mode = run_display(guest, true, &mut line);
            if guest == Guest::Arm {
                assert_eq!(mode, None);
                assert_eq!(line, "x=y sumi.display=1920x1200");
            } else {
                assert_eq!(mode, Some((1920, 1200)));
                assert_eq!(line, "x=y");
            }
            assert_eq!(run_profile(false, line).0, image::Ramdisk::Graphical);
        }
    }

    #[test]
    fn run_defaults_to_graphical_and_respects_the_requested_boot_display() {
        use image::Ramdisk::{Graphical, Normal};
        assert_eq!(run_profile(false, String::new()), (Graphical, "sumi.boot=graphical".into()));
        assert_eq!(run_profile(false, "x=y".into()), (Graphical, "x=y sumi.boot=graphical".into()));
        let log = "x=y sumi.boot=log";
        assert_eq!(run_profile(false, log.into()), (Graphical, log.into()));
        assert_eq!(run_profile(true, "x=y".into()), (Normal, "x=y".into()));
    }

    /// Phase 7.6 Task 9: the Doom boot checks a root-frames floor on the job line, before the
    /// namespace is up, as the login boot does (invariant V5).
    #[test]
    fn doom_boot_checks_its_floor() {
        let lines = DoomLines::new(
            "/sys/share/doom/doom1.wad",
            Path::new("/b/doom/doom-title.ppm"),
        );
        let script: Vec<String> = doom_boot_script(&lines)
            .iter()
            .map(|s| format!("{s:?}"))
            .collect();
        let floor = format!(
            "{:?}",
            qemu::Step::ExpectAtLeast {
                tag: "job",
                text: "kernel heap,",
                min: DOOM_ROOT_FRAMES_FLOOR,
                warn: None,
            }
        );
        assert_eq!(script.iter().filter(|s| **s == floor).count(), 1, "{floor}");
        assert!(DOOM_ROOT_FRAMES_FLOOR < ROOT_FRAMES_FLOOR);
    }

    /// Plan 7.5 Task 3 (ruling 75-L13): the Doom boot logs in as the fude boots do, then runs
    /// Doom three times, each a line typed after the last one's result: the title screen dumped
    /// and the scripted quit (Esc, Up, Return, `y`), Ctrl+Alt+Backspace mid-game, and a crash;
    /// each time the borrow ends and console 2 is shown again (D11). A fault is forbidden but
    /// in the crash; the fault-on list leaves it to the script.
    #[test]
    fn doom_boot_quits_takes_back_and_crashes() {
        let lines = DoomLines::new(
            "/sys/share/doom/doom1.wad",
            Path::new("/b/doom/doom-title.ppm"),
        );
        for line in [&lines.quit, &lines.back, &lines.crash] {
            assert!(
                line.contains("doom -iwad /sys/share/doom/doom1.wad"),
                "{line}"
            );
            assert!(
                line.ends_with('\n') && qemu::type_keys(line).is_ok(),
                "{line}"
            );
        }
        assert!(lines.quit.starts_with("cd /tmp; SUMI_POSIX_TRACE=1 "));
        assert!(lines.crash.starts_with("SUMI_DOOM_CRASH_AFTER=100 "));
        assert_eq!(lines.dump, "screendump /b/doom/doom-title.ppm");
        // `qemu::Step` is compared by its `Debug` text.
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|s| format!("{s:?}")).collect()
        };
        let mut script = text(&doom_boot_script(&lines));
        // The floor on the root job's frames is the one step added inside `FUDE_LOGIN`'s
        // (`doom_boot_checks_its_floor`).
        assert!(script.remove(1).contains("kernel heap,"));
        assert!(script.starts_with(&text(FUDE_LOGIN)) && script.ends_with(&text(FUDE_LOGOUT)));
        let at = |want: &qemu::Step| -> Vec<usize> {
            let want = format!("{want:?}");
            script
                .iter()
                .enumerate()
                .filter(|(_, s)| **s == want)
                .map(|(i, _)| i)
                .collect()
        };
        let borrowed = at(&qemu::Step::Expect {
            tag: "dispd",
            text: "borrow on 2: 320x200 x 6,6",
        });
        let shown = at(&qemu::Step::Expect {
            tag: "dispd",
            text: "front 2 matches its buffer",
        });
        let typed = |line: &str| at(&qemu::Step::Type(line))[0];
        assert_eq!(borrowed.len(), 3);
        assert_eq!(
            borrowed,
            [
                typed(&lines.quit) + 1,
                typed(&lines.back) + 1,
                typed(&lines.crash) + 1
            ]
        );
        // `shown` once after login, then once per run, each after that run's start.
        assert_eq!(shown.len(), 4);
        for (b, s) in borrowed.iter().zip(&shown[1..]) {
            assert!(b < s);
        }
        let dump = at(&qemu::Step::Monitor(&lines.dump))[0];
        let quit: Vec<usize> = ["sendkey esc", "sendkey up", "sendkey ret", "sendkey y"]
            .iter()
            .map(|k| at(&qemu::Step::Monitor(k))[0])
            .collect();
        assert_eq!(quit, [dump + 1, dump + 2, dump + 3, dump + 4]);
        let back = at(&qemu::Step::Monitor("sendkey ctrl-alt-backspace"))[0];
        assert_eq!(
            at(&qemu::Step::Expect {
                tag: "dispd",
                text: "borrow on 2 ended (taken back)",
            }),
            [back + 1]
        );
        // Each run's exit status, anchored on what surely comes before it (task 3 review I1):
        // the quit's and the crash's on the run's borrow (Doom's exit wakes `dispd` and Fude at
        // once, so the status may come before `ended`); the take-back's after `ended (taken
        // back)`, which `dispd` logs before Fude's job is killed. Each is met in either order
        // with the steps that follow.
        let seen = |status: &str| {
            at(&qemu::Step::SeenAfter {
                tag: "checker",
                text: status,
            })
        };
        assert_eq!(seen("doom1.out: 0"), [borrowed[0] + 1]);
        assert_eq!(seen("doom2.out: "), [back + 2]);
        assert_eq!(seen("doom3.out: "), [borrowed[2] + 1]);
        let forbid = at(&qemu::Step::Forbid {
            tag: "",
            text: KILLED,
        });
        let allow = at(&qemu::Step::Allow {
            tag: "",
            text: KILLED,
        });
        assert_eq!(forbid.len(), 1);
        assert!(forbid[0] < typed(&lines.quit) && allow[0] < typed(&lines.crash));
        assert!(allow[0] > back);
        let fail = doom_fail_on();
        assert!(!fail.iter().any(|&(_, t)| t == KILLED));
        assert!(fail.contains(&("", "sumi-posix: no syscall")));
        assert_eq!(fail.len(), fail_on(FUDE_BOOT_FAIL_ON).len() - 1);
    }

    const FULL: &str =
        "ktest: should_panic_count 0\ntest a::one ... ok\ntest a::two ... ok\nktest: 2 passed\n";

    #[test]
    fn boots_expect_the_kura_disk() {
        let seen = |steps: &[qemu::Step], text: &str| {
            steps
                .iter()
                .any(|s| matches!(s, qemu::Step::Seen { text: t, .. } if *t == text))
        };
        assert!(seen(
            SERVICES_BOOT,
            "blk0: 262144 sectors, sector 1 \"EFI PART\""
        ));
        assert!(seen(NORMAL_BOOT, "262144 sectors of 512 bytes"));
        assert!(seen(SERVICES_BOOT, "262144 sectors of 512 bytes"));
        // The disk xtask writes for each boot (128 MiB since phase 10 stage 4, Task 6).
        assert_eq!(262_144 * 512, kura::KURA_DISK_BYTES);
    }

    /// The shipped image carries no demo programs: the demos' lines (`devdemo`'s disk read
    /// and echo call, `cores`' exact count) are the services boot's, and no normal boot
    /// expects a line of theirs; a demo that ends with an error fails the services boot.
    /// Phase 11: the boots check the network card's driver, and the services boot `netraw`'s
    /// three ARP rounds, on both architectures.
    #[test]
    fn both_guests_check_the_network_card() {
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let services = guest_steps(guest, SERVICES_BOOT);
            for step in [NET_BOUND, NET_UP, NETRAW_ARP, NETRAW_REOPEN, NETRAW_RESTART] {
                assert!(services.contains(&step), "{guest:?}: {step:?}");
            }
            let normal = guest_steps(guest, NORMAL_BOOT);
            assert!(normal.contains(&NET_BOUND) && normal.contains(&NET_UP));
        }
        // `netraw` runs in the services boot only.
        assert!(!NORMAL_BOOT.iter().any(|step| matches!(
            step,
            qemu::Step::Seen { tag: "netraw", .. }
        )));
        assert!(SERVICES_BOOT_FAIL_ON.contains(&("tests", "netraw crashed")));
        assert!(SERVICES_BOOT_FAIL_ON.contains(&("netraw", "FAILED")));
    }

    #[test]
    fn the_demos_run_in_the_services_boot() {
        let tagged = |steps: &[qemu::Step], tag: &str, text: &str| {
            steps.iter().any(|s| match s {
                qemu::Step::Seen { tag: g, text: t } | qemu::Step::Expect { tag: g, text: t } => {
                    *g == tag && *t == text
                }
                _ => false,
            })
        };
        let lines = [
            ("devdemo", "blk0: 262144 sectors, sector 1 \"EFI PART\""),
            ("devdemo", "echo replied"),
            ("cores", "counter 400000 exact"),
        ];
        for (tag, text) in lines {
            assert!(tagged(SERVICES_BOOT, tag, text), "{tag}: {text}");
        }
        for steps in [
            NORMAL_BOOT,
            NORMAL_NOPOOL_BOOT,
            &no_pool_script(GRAPHICAL_CMDLINE),
        ] {
            assert!(!steps.iter().any(|s| matches!(
                s,
                qemu::Step::Seen { tag, .. } | qemu::Step::Expect { tag, .. }
                    if *tag == "devdemo" || *tag == "cores"
            )));
        }
        for name in ["devdemo crashed", "cores crashed"] {
            assert!(SERVICES_BOOT_FAIL_ON.contains(&("tests", name)), "{name}");
        }
    }

    /// KuraFS 6M-2: the no-accounts boot waits for `accountd`'s no-record line, which is the
    /// one `accountd` logs, and for `init`'s rescue for missing accounts, stopping the normal
    /// start and switching in place; `accountd`'s crashes and `init`'s give-up on it, which
    /// lead there, do not fail it (review round 1, D1: they did), while another service's
    /// crash or give-up, any start of `accountd` from a record or from `/boot`, a rescue for
    /// another cause and every other normal-boot failure do. Replayed over a log as the boot
    /// would print it.
    #[test]
    fn the_no_accounts_boot_goes_to_rescue_for_missing_accounts() {
        let accountd = include_str!("../../user-std/accountd/src/store.rs");
        assert!(accountd.contains("format!(\"no account record in {STORAGE}: not a first boot\")"));
        assert!(accountd.contains("pub const STORAGE: &str = \"/var/private/accountd\";"));
        assert_eq!(
            ACCOUNTD_NO_RECORD,
            "no account record in /var/private/accountd: not a first boot"
        );
        let texts: Vec<(&str, &str)> = NORMAL_NOACCOUNTS_BOOT
            .iter()
            .filter_map(|s| match s {
                qemu::Step::Expect { tag, text } | qemu::Step::Await { tag, text } => {
                    Some((*tag, *text))
                }
                _ => None,
            })
            .collect();
        let order = [
            ("kurafsd", "pool on blk0 at commit"),
            ("accountd", ACCOUNTD_NO_RECORD),
            ("init", "boot: rescue (AccountsMissing)"),
            ("init", "boot: stopping the normal start"),
            ("init", "boot: rescue in place ("),
            ("init", "boot: rescue for AccountsMissing, access "),
        ];
        let at: Vec<usize> = order
            .iter()
            .map(|line| texts.iter().position(|t| t == line).expect("in the script"))
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}");
        let fail = normal_noaccounts_fail_on();
        assert!(NORMAL_BOOT_FAIL_ON.contains(&INIT_RESCUE));
        assert!(!fail.contains(&INIT_RESCUE));
        for line in [
            ("accountd", "(from storage)"),
            ("accountd", "from /boot"),
            ("init", "boot: restart holding Shift"),
            ("init", "boot: rescue (Blank)"),
            KURAFSD_NO_POOL,
            ("", " crashed ("),
            ("", "gave up on "),
            ("", "cannot start "),
            ("init", "services.conf:"),
        ] {
            assert!(fail.contains(&line), "{line:?}");
        }
        assert_eq!(
            NOACCOUNTS_TOLERATED,
            [qemu::Tolerated {
                parent: "init",
                name: "accountd",
                cause: "exited with 6",
            }]
        );
        assert!(
            include_str!("../../user-std/accountd/src/store.rs")
                .contains("pub const NO_RECORD_EXIT: u8 = 6;")
        );
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, NORMAL_NOACCOUNTS_BOOT);
            let replay = |lines: &[&str]| {
                qemu::replay_tolerating(&steps, &fail, NOACCOUNTS_TOLERATED, lines)
            };
            let good = noaccounts_log(&[]);
            let good: Vec<&str> = good.iter().map(String::as_str).collect();
            assert_eq!(replay(&good), Ok(true), "{guest:?}");
            // Without the rescue lines (from `init` stopping the normal start on) it waits.
            let stop = good
                .iter()
                .position(|l| l.contains("init boot: stopping the normal start"))
                .unwrap();
            assert_eq!(replay(&good[..stop]), Ok(false), "{guest:?}");
            // 6K-1b: and without the probe finding no export disk.
            let probe: Vec<&str> = good
                .iter()
                .copied()
                .filter(|l| !l.contains("no export disk"))
                .collect();
            assert_eq!(replay(&probe), Ok(false), "{guest:?}");
            // Another service crashing or given up on, `accountd` crashing another way or its
            // lines under another tag, `accountd` starting from a record, or a rescue for
            // another cause: failed, wherever it comes.
            for bad in [
                "3.100 init logind crashed (exited with 1); restart 1 of 5 in 100 ms",
                "3.100 init gave up on logind",
                "3.100 init gave up on accountd2",
                "3.100 init gave up on xaccountd",
                "3.100 init xaccountd crashed (exited with 6); restart 1 of 5 in 100 ms",
                "3.100 init accountd2 crashed (exited with 6); restart 1 of 5 in 100 ms",
                "3.100 init accountd crashed (killed by 14); restart 1 of 5 in 100 ms",
                "3.100 init accountd crashed (exited with 61); restart 1 of 5 in 100 ms",
                "3.100 init accountd crashed (exited with 5); restart 1 of 5 in 100 ms",
                "3.100 logind accountd crashed (exited with 6); restart 1 of 5 in 100 ms",
                "3.100 logind gave up on accountd",
                "accountd crashed (exited with 6); restart 1 of 5 in 100 ms",
                "3.100 accountd  1 users, 1 groups (from storage)",
                "3.100 init boot: rescue (Blank)",
            ] {
                let log = noaccounts_log(&[bad]);
                let log: Vec<&str> = log.iter().map(String::as_str).collect();
                let e = replay(&log).unwrap_err();
                let text = bad.split_once(' ').map_or(bad, |(_, rest)| rest);
                assert!(e.contains(text), "{guest:?} {bad}: {e}");
            }
        }
    }

    /// KuraFS 6K-1: the rescue export boot, replayed over the log it is written for: both
    /// disks bound (the export disk's driver watching its medium, the system disk's not), the
    /// rescue with `/dev/blk1` in the rescue `kurafsd`'s view at once, and the change
    /// `block_resize` makes. It waits without the change line, and fails on the keep wait
    /// running out, on the system disk's driver seeing a change or watching, and on a size that
    /// never settled. The rescue boots without an export disk accept the keep wait's line, and
    /// get its 5 s more.
    #[test]
    fn the_rescue_export_boot_binds_both_disks_and_sees_the_resize() {
        let log = [
            "0.068 nsd namespace up",
            "0.135 devd virtio-blk → /dev/blk0",
            "0.140 devd virtio-blk1 → /dev/blk1",
            "0.142 virtio-blk 262144 sectors of 512 bytes",
            "0.143 virtio-blk1 131072 sectors of 512 bytes; clients end on a medium change",
            "1.956 kurafsd no Kura pool on blk0 (no partition table); nothing to log in to until \
             the rescue console",
            "1.997 init boot: rescue (Blank)",
            "2.021 init boot: rescue in place (drained)",
            "2.138 kurafsd no Kura pool on blk0 (no partition table); rescue: nothing to browse",
            "2.140 kurafsd rescue: export disk /dev/blk1, 131072 sectors",
            "2.163 init boot: rescue for Blank, access NoPool",
            "2.178 rescued rescue for Blank, access NoPool",
            "2.349 console1 attached 1",
            "3.000 virtio-blk1 medium changed: 196608 sectors; 0 clients ended",
        ];
        assert_eq!(196_608 * 512, 96 << 20);
        assert_eq!(131_072 * 512, qemu::EXPORT_DISK_BYTES);
        let fail = rescue_export_fail_on();
        for line in normal_nopool_fail_on() {
            assert!(fail.contains(&line), "{line:?}");
        }
        assert!(
            RESCUE_EXPORT_BOOT.contains(&qemu::Step::Monitor("block_resize disk1 96M")),
            "the monitor's name for the export drive is qemu.rs's disk1"
        );
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, RESCUE_EXPORT_BOOT);
            let replay = |lines: &[&str]| qemu::replay(&steps, &fail, lines);
            assert_eq!(replay(&log), Ok(true), "{guest:?}");
            assert_eq!(replay(&log[..log.len() - 1]), Ok(false), "{guest:?}");
            // 6K-1b: the resize waits for the probe's line.
            let probe = log
                .iter()
                .position(|l| l.contains("rescue: export disk"))
                .unwrap();
            let mut late = log.to_vec();
            let line = late.remove(probe);
            late.push(line);
            assert_eq!(replay(&late), Ok(false), "{guest:?}");
            for bad in [
                "2.100 init kurafsd: /dev/blk1 not bound after 5 s, started without it",
                "2.139 kurafsd rescue: no export disk",
                "2.139 kurafsd rescue: export disk /dev/blk1 not opened: status -107",
                "2.139 kurafsd rescue: export disk /dev/blk1 not usable: Io",
                "3.000 virtio-blk medium changed: 262144 sectors; 1 clients ended",
                "0.142 virtio-blk 262144 sectors of 512 bytes; clients end on a medium change",
                "3.000 virtio-blk1 medium changed: 131072 sectors (its size never settled); 0 \
                 clients ended",
                "0.143 virtio-blk1 unknown arguments: only end-on-change is taken",
            ] {
                let mut lines = log.to_vec();
                lines.insert(5, bad);
                assert!(replay(&lines).is_err(), "{guest:?} {bad}");
            }
        }
        // Without an export disk: accepted, by the rescue boots and by the normal boot.
        let line = format!("{} {}", EXPORT_DISK_NOT_BOUND.0, EXPORT_DISK_NOT_BOUND.1);
        for fail in [
            normal_nopool_fail_on(),
            normal_noaccounts_fail_on(),
            fail_on(NORMAL_BOOT_FAIL_ON),
        ] {
            assert!(
                !fail
                    .iter()
                    .any(|(tag, text)| (tag.is_empty() || *tag == "init") && line.contains(text)),
                "{line}"
            );
        }
        let real = nopool_normal_log();
        assert!(real.iter().any(|l| l.ends_with(EXPORT_DISK_NOT_BOUND.1)));
        let untimed: Vec<qemu::Step> = NORMAL_NOPOOL_BOOT
            .iter()
            .copied()
            .filter(|s| !matches!(s, qemu::Step::Within(_) | qemu::Step::Pause(_)))
            .collect();
        let replay = |lines: &[&str]| {
            qemu::replay(
                &guest_steps(guest::Guest::Arm, &untimed),
                &normal_nopool_fail_on(),
                lines,
            )
        };
        assert_eq!(replay(&real), Ok(true));
        // 6K-1b: it waits for the probe finding no export disk.
        let without: Vec<&str> = real
            .iter()
            .copied()
            .filter(|l| !l.contains("rescue: no export disk"))
            .collect();
        assert_eq!(replay(&without), Ok(false));
        assert_eq!(EXPORT_KEEP_WAIT_S, 5);
        // X5 (6K-1b): the boots without an export disk get the keep wait's seconds more, the
        // ones with an export disk do not.
        for steps in [
            NORMAL_NOPOOL_BOOT,
            NORMAL_NOACCOUNTS_BOOT,
            &no_pool_script(GRAPHICAL_CMDLINE),
        ] {
            assert_eq!(rescue_timeout(steps), Duration::from_secs(125));
        }
        for steps in [
            RESCUE_EXPORT_BOOT,
            RESCUE_EXPORT_POOL_BOOT,
        ] {
            assert_eq!(rescue_timeout(steps), Duration::from_secs(120));
        }
        assert_eq!(NORMAL_BOOT_TIMEOUT, 120);
        assert_eq!(
            include_str!("../../user-std/kurafsd/src/export.rs")
                .matches("\"rescue: no export disk\"")
                .count(),
            1
        );
        assert!(
            EXPORT_DISK_NOT_BOUND
                .1
                .contains(&format!("after {EXPORT_KEEP_WAIT_S} s"))
        );
        assert!(
            include_str!("../../user/sumi-rt/src/supervise.rs")
                .contains("\"{}: {d} not bound after {} s, started without it\"")
        );
    }

    /// KuraFS 6K-1b: the rescue export boot on a pool, replayed over the no-accounts log with
    /// the export disk bound: it waits for the rescue mounting the pool and the probe finding
    /// the export disk, and fails as the no-accounts boot does, and on the keep wait running
    /// out, the probe finding none or not using it, and any medium change.
    #[test]
    fn the_rescue_export_pool_boot_mounts_the_pool_and_finds_the_export_disk() {
        let fail = rescue_export_pool_fail_on();
        for line in normal_noaccounts_fail_on() {
            assert!(fail.contains(&line), "{line:?}");
        }
        let log: Vec<String> = noaccounts_log(&[])
            .into_iter()
            .filter(|l| !l.contains("/dev/blk1") && !l.contains("no export disk"))
            .flat_map(|l| {
                let mut lines = vec![l.clone()];
                if l.contains("virtio-blk blk0:") {
                    lines.push("1.111 devd virtio-blk1 → /dev/blk1".into());
                    lines.push(
                        "1.112 virtio-blk1 131072 sectors of 512 bytes; clients end on a \
                         medium change"
                            .into(),
                    );
                }
                if l.contains("rescue: pool on blk0") {
                    lines.push(format!("3.101 kurafsd {KURAFSD_EXPORT_DISK}"));
                }
                lines
            })
            .collect();
        let log: Vec<&str> = log.iter().map(String::as_str).collect();
        assert_eq!(131_072 * 512, qemu::EXPORT_DISK_BYTES);
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, RESCUE_EXPORT_POOL_BOOT);
            let replay = |lines: &[&str]| {
                qemu::replay_tolerating(&steps, &fail, NOACCOUNTS_TOLERATED, lines)
            };
            assert_eq!(replay(&log), Ok(true), "{guest:?}");
            for missing in [
                "virtio-blk1 →",
                "rescue: pool on blk0",
                "rescue: export disk",
            ] {
                let cut: Vec<&str> = log
                    .iter()
                    .copied()
                    .filter(|l| !l.contains(missing))
                    .collect();
                assert_eq!(replay(&cut), Ok(false), "{guest:?} {missing}");
            }
            for bad in [
                "3.050 init kurafsd: /dev/blk1 not bound after 5 s, started without it",
                "3.050 kurafsd rescue: no export disk",
                "3.050 kurafsd rescue: export disk /dev/blk1 not usable: Io",
                "3.050 virtio-blk1 medium changed: 196608 sectors; 1 clients ended",
                "3.050 virtio-blk medium changed: 262144 sectors; 1 clients ended",
                "3.050 init boot: rescue (Blank)",
            ] {
                let mut lines = log.clone();
                lines.insert(lines.len() - 1, bad);
                assert!(replay(&lines).is_err(), "{guest:?} {bad}");
            }
        }
    }

    /// The admin box has a monogram of its own for every program that can be named in it: a name
    /// added to `SYSTEM_IMAGES` without one in `dispd` fails here instead of showing `?`.
    #[test]
    fn every_system_image_has_a_monogram() {
        let dispd = include_str!("../../user-std/dispd/src/adminbox.rs");
        let (_, rest) = dispd.split_once("fn monogram(program: &str)").unwrap();
        let (arms, _) = rest.split_once("_ => \"?\",").unwrap();
        // Each arm is `"name" => "mark",`: the odd pieces between quotes, in pairs.
        let quoted: Vec<&str> = arms.split('"').skip(1).step_by(2).collect();
        let (names, marks): (Vec<_>, std::collections::BTreeSet<_>) =
            quoted.chunks(2).map(|arm| (arm[0], arm[1])).unzip();
        assert_eq!(names, sumi_abi::SYSTEM_IMAGES);
        assert_eq!(marks.len(), names.len(), "two programs share a mark");
    }

    /// Normal images omit the display diagnostics guarded by `test_log_frames`.
    /// Check every tagged step, including nested lines and failure windows.
    /// An empty tag could also match a test-only display line.
    fn check_first_boot_tags(steps: &[qemu::Step]) {
        use qemu::Step;
        for step in steps {
            let check = |tag: &str| assert!(!matches!(tag, "" | "dispd"), "{step:?}");
            match step {
                Step::Expect { tag, .. }
                | Step::ExpectFailure { tag, .. }
                | Step::Seen { tag, .. }
                | Step::Await { tag, .. }
                | Step::SeenAfter { tag, .. }
                | Step::ExpectAtMost { tag, .. }
                | Step::ExpectAtLeast { tag, .. }
                | Step::Forbid { tag, .. }
                | Step::Allow { tag, .. } => check(tag),
                Step::InOrder(lines) => {
                    for (tag, _) in *lines {
                        check(tag);
                    }
                }
                Step::Ends { .. }
                | Step::Monitor(_)
                | Step::Screendump { .. }
                | Step::Type(_)
                | Step::Secret(_)
                | Step::Batch(_)
                | Step::Part(_)
                | Step::Pause(_)
                | Step::Within(_)
                | Step::NotWithin(_) => {}
            }
        }
    }

    /// Delay each setup or login prompt in turn. Only console 1's own
    /// readiness may let the runner type the name. A final success line
    /// would hide a script that checked readiness too late, after typing.
    fn check_first_boot_prompts(steps: &[qemu::Step], fail: &[(&str, &str)], log: &[&str]) {
        let mut names = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| **s == qemu::Step::Type("carol\n"));
        for (i, line) in log.iter().enumerate() {
            let Some(("logind", LOGIND_SETUP_ASKED | LOGIND_LOGIN_READY)) = qemu::split_line(line)
            else {
                continue;
            };
            let (name, _) = names.next().expect("a name for each prompt");
            let mut through_name = steps[..=name].to_vec();
            through_name.push(qemu::Step::Expect {
                tag: "probe",
                text: "name sent",
            });
            let other = line.replace("console 1", "console 2");
            let probe = format!("{} probe name sent", line.split_once(' ').unwrap().0);
            let mut delayed = log[..i].to_vec();
            delayed.extend([other.as_str(), probe.as_str(), line]);
            assert_eq!(
                qemu::replay(&through_name, fail, &delayed),
                Ok(false),
                "typed before {line}"
            );
            delayed.push(&probe);
            assert_eq!(qemu::replay(&through_name, fail, &delayed), Ok(true));
        }
        assert!(names.next().is_none(), "a name without a prompt");
    }

    /// KuraFS 6M-3b-2, the `normal-firstboot` boots. Each script
    /// passes over the log it expects, waits without its last line, and fails on a login
    /// before the first administrator exists, the password in any line, a second setup or a
    /// creation on the second boot or the cut's, and a completion from a saved record on the
    /// first. The texts are the services' own.
    #[test]
    fn the_first_boot_scripts_take_only_their_own_logs() {
        let accountd = include_str!("../../user-std/accountd/src/program.rs");
        for text in [
            ACCOUNTD_SETUP_MODE,
            "first administrator {name} created",
            "provisioning completed from the saved record",
            "{} users, {} groups (from storage)",
        ] {
            assert!(accountd.contains(text), "{text}");
        }
        let logind = include_str!("../../user-std/logind/src/setup.rs");
        assert!(logind.contains("first administrator created on console {n}"));
        assert!(logind.contains("first administrator asked for on console {n}"));
        assert_eq!(
            LOGIND_SETUP_ASKED,
            "first administrator asked for on console 1"
        );
        assert!(
            include_str!("../../user-std/logind/src/dialogue.rs")
                .contains("\"login ready on console {n}\"")
        );
        assert_eq!(LOGIND_LOGIN_READY, "login ready on console 1");
        assert!(
            include_str!("../../user-std/logind/src/session.rs")
                .contains("\"{} logged in on {n} (session {number})\"")
        );
        assert!(
            include_str!("../../user-std/kurafsd/src/conn.rs")
                .contains("installation provisioned at commit {boundary}")
        );
        assert!(
            include_str!("../../user-std/kurafsd/src/system.rs")
                .contains("\"serving /sys /bin /usr /applications\"")
        );
        let consoled = include_str!("../../user-std/consoled/src/handover.rs");
        assert!(consoled.contains("\"session handed to {LOGIN}\""));
        assert!(consoled.contains("\"/admin/login\""));
        assert!(!include_str!("../../user/conf/console.conf").contains("test_log_frames"));
        let first = [
            "1.000 kurafsd serving /sys /bin /usr /applications",
            &format!("1.100 accountd {ACCOUNTD_SETUP_MODE}"),
            "1.200 console1 session handed to /admin/login",
            "1.300 logind first administrator asked for on console 1",
            "9.000 kurafsd installation provisioned at commit 9",
            "9.100 accountd first administrator carol created",
            "9.200 logind first administrator created on console 1",
            "9.300 logind login ready on console 1",
            "12.00 logind carol logged in on 1 (session 1)",
        ];
        let second_stage = format!("0.900 init {NORMAL_SECOND_STAGE}");
        let again = [
            second_stage.as_str(),
            "1.000 kurafsd serving /sys /bin /usr /applications",
            "1.100 accountd 2 users, 3 groups (from storage)",
            "1.200 console1 session handed to /admin/login",
            "6.000 logind login ready on console 1",
            "8.000 logind carol logged in on 1 (session 1)",
        ];
        let cut = [
            "1.000 kurafsd serving /sys /bin /usr /applications",
            "1.050 kurafsd installation provisioned at commit 9",
            "1.060 accountd provisioning completed from the saved record",
            "1.100 accountd 2 users, 3 groups (from storage)",
            second_stage.as_str(),
            "1.200 console1 session handed to /admin/login",
            "6.000 logind login ready on console 1",
            "8.000 logind carol logged in on 1 (session 1)",
        ];
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            for (script, fail, log, bad) in [
                (
                    NORMAL_FIRSTBOOT_BOOT,
                    firstboot_fail_on(false),
                    &first[..],
                    &[
                        "2.000 accountd provisioning completed from the saved record",
                        "2.000 accountd no account record in /var/private/accountd",
                        "2.000 logind cannot create the first administrator on 1: x",
                        "2.000 init accountd crashed (exited with 5)",
                        "2.000 init boot: rescue (AccountsMissing)",
                        "2.000 console1 sumi-firstboot-test",
                    ][..],
                ),
                (
                    NORMAL_FIRSTBOOT_AGAIN,
                    firstboot_fail_on(true),
                    &again[..],
                    &[
                        &format!("2.000 accountd {ACCOUNTD_SETUP_MODE}") as &str,
                        "2.000 accountd first administrator dave created",
                        "2.000 logind first administrator created on console 2",
                        "2.000 accountd sumi-firstboot-test",
                    ][..],
                ),
                (
                    NORMAL_FIRSTBOOT_CUT_BOOT,
                    firstboot_fail_on(true),
                    &cut[..],
                    &[
                        &format!("2.000 accountd {ACCOUNTD_SETUP_MODE}") as &str,
                        "2.000 accountd first administrator carol created",
                        "2.000 accountd cannot mark provisioning complete: x",
                    ][..],
                ),
            ] {
                let steps = guest_steps(guest, script);
                check_first_boot_tags(&steps);
                check_first_boot_prompts(&steps, &fail, log);
                assert_eq!(qemu::replay(&steps, &fail, log), Ok(true), "{guest:?}");
                assert_eq!(
                    qemu::replay(&steps, &fail, &log[..log.len() - 1]),
                    Ok(false),
                    "{guest:?}"
                );
                for line in bad {
                    let mut with = log.to_vec();
                    with.insert(4, line);
                    assert!(
                        qemu::replay(&steps, &fail, &with).is_err(),
                        "{guest:?}: {line}"
                    );
                }
            }
            // No login before the first administrator is created.
            let steps = guest_steps(guest, NORMAL_FIRSTBOOT_BOOT);
            let mut early = first.to_vec();
            early.insert(4, "8.000 logind test logged in on 2 (session 1)");
            let fail = firstboot_fail_on(false);
            assert!(qemu::replay(&steps, &fail, &early).is_err(), "{guest:?}");
            // A second administrator created after the first: failed.
            let mut twice = first.to_vec();
            twice.insert(7, "10.00 accountd first administrator dave created");
            assert!(qemu::replay(&steps, &fail, &twice).is_err(), "{guest:?}");
            let mut twice = first.to_vec();
            twice.insert(7, "10.00 logind first administrator created on console 2");
            assert!(qemu::replay(&steps, &fail, &twice).is_err(), "{guest:?}");
        }
        assert!(FIRSTBOOT_PASSWORD_LINE.starts_with(FIRSTBOOT_PASSWORD));
        assert!(qemu::type_keys(FIRSTBOOT_PASSWORD_LINE).is_ok());
        assert!(qemu::type_keys("Carol Example\n").is_ok());
    }

    /// The log of a no-accounts boot as `init` and its services would print it: the pool,
    /// `accountd`'s no-record line and crash at each of its restarts, `init`'s give-up and the
    /// rescue for missing accounts, with `extra` lines after the first crash.
    fn noaccounts_log(extra: &[&str]) -> Vec<String> {
        let mut log: Vec<String> = [
            "1.000 nsd namespace up",
            "1.100 devd virtio-blk → /dev/blk0",
            "1.110 virtio-blk blk0: 262144 sectors of 512 bytes",
            "1.500 kurafsd pool on blk0 at commit 7",
        ]
        .iter()
        .map(|l| l.to_string())
        .collect();
        for restart in 1..=5 {
            log.push(format!("2.{restart:03} accountd {ACCOUNTD_NO_RECORD}"));
            log.push(format!(
                "2.{restart:03} init accountd crashed (exited with 6); restart {restart} of 5 \
                 in 100 ms"
            ));
            if restart == 1 {
                log.extend(extra.iter().map(|l| l.to_string()));
            }
        }
        log.push(format!("2.900 accountd {ACCOUNTD_NO_RECORD}"));
        log.extend(
            [
                "2.901 init gave up on accountd",
                "2.902 init boot: rescue (AccountsMissing)",
                "2.903 init boot: stopping the normal start",
                "3.000 init boot: rescue in place (4 started)",
                "8.000 init kurafsd: /dev/blk1 not bound after 5 s, started without it",
                "8.100 kurafsd rescue: pool on blk0 at commit 7, read-only",
                "8.101 kurafsd rescue: no export disk",
                "8.200 init boot: rescue for AccountsMissing, access read-only",
            ]
            .iter()
            .map(|l| l.to_string()),
        );
        log
    }

    /// Phase 10 stage 3, Task 10: the normal boot finds the pool on its Kura disk and makes
    /// root's home there, with `/tmp` in `ramfsd`. Stage 4, Task 11 (R96, R97): the no-pool
    /// boot, on a disk of zeros, has no pool at all (no pool in RAM): `kurafsd` says so; since
    /// 6J-5 `init` goes to rescue within 10 s of that line and since 6G-R the boot waits for the
    /// recovery console attaching console 1, which no longer fails it; the log screen is up,
    /// and for a quiet window of 5 s no second stage starts, no pool appears and `kurafsd` does
    /// not stop; the no-pool line fails every other normal boot.
    #[test]
    fn homes_are_on_kura_with_or_without_a_pool() {
        let seen = |steps: &[qemu::Step], tag: &str, text: &str| {
            steps.iter().any(
                |s| matches!(s, qemu::Step::Seen { tag: g, text: t } if *g == tag && *t == text),
            )
        };
        assert!(seen(NORMAL_BOOT, "kurafsd", "pool on blk0 at commit"));
        assert!(seen(NORMAL_BOOT, "kurafsd", "homes made: 1"));
        let tmp = "/tmp: 64 MiB and at most 43662 files per user";
        assert!(seen(NORMAL_BOOT, "ramfsd", tmp));
        assert!(seen(
            NORMAL_BOOT,
            "console1",
            "session handed to /admin/login"
        ));
        let no_pool = ("kurafsd", "no Kura pool on blk0");
        assert!(NORMAL_BOOT_FAIL_ON.contains(&no_pool));
        assert_eq!(
            NORMAL_NOPOOL_BOOT,
            &[
                qemu::Step::Expect {
                    tag: "nsd",
                    text: "namespace up",
                },
                BLK_BOUND,
                BLK_UP,
                qemu::Step::Await {
                    tag: "kurafsd",
                    text: "no Kura pool on blk0 (",
                },
                qemu::Step::Within(10),
                qemu::Step::Expect {
                    tag: "init",
                    text: "boot: rescue (Blank)",
                },
                qemu::Step::Expect {
                    tag: "init",
                    text: "boot: rescue in place",
                },
                qemu::Step::Expect {
                    tag: "kurafsd",
                    text: "rescue: nothing to browse",
                },
                KURAFSD_NO_EXPORT,
                qemu::Step::Expect {
                    tag: "init",
                    text: "boot: rescue for Blank, access NoPool",
                },
                qemu::Step::Await {
                    tag: "rescued",
                    text: "rescue for Blank, access NoPool",
                },
                qemu::Step::Await {
                    tag: "console1",
                    text: "attached 1",
                },
                qemu::Step::Forbid {
                    tag: "console1",
                    text: "attached 1",
                },
                qemu::Step::Await {
                    tag: "logscreen",
                    text: "attached 12",
                },
                qemu::Step::Pause(NORMAL_NOPOOL_QUIET_MS),
                qemu::Step::Monitor("info status"),
            ]
        );
        assert_eq!(NORMAL_NOPOOL_QUIET_MS, 5000);
        let fail = normal_nopool_fail_on();
        assert!(!fail.contains(&no_pool));
        assert!(NORMAL_BOOT_FAIL_ON.contains(&INIT_RESCUE));
        assert!(!fail.contains(&INIT_RESCUE));
        assert!(
            !fail.contains(&("console1", "attached 1")),
            "the recovery console"
        );
        for line in [
            ("init", "second stage:"),
            ("init", "desktop start requested"),
            ("dispd", "protected form Entry"),
            ("kurafsd", "pool on blk0 at commit"),
            ("kurafsd", "stopping"),
            ("rescued", "not told why"),
            ("", " crashed ("),
            ("", "cannot start "),
            ("", "gave up on "),
            ("init", "services.conf:"),
            ("init", "boot: restart holding Shift"),
            ("init", "boot: Shift held"),
        ] {
            assert!(fail.contains(&line), "{line:?}");
        }
        let tmp = "/tmp: 61 MiB and at most 41615 files per user";
        for steps in [LOGIN_BOOT, FUDE_LOGIN] {
            assert!(seen(steps, "kurafsd", "homes made: 4"));
            assert!(seen(steps, "ramfsd", tmp));
        }
    }

    /// The normal no-pool boot's lines in the first AArch64 run of the boot suite (at
    /// faa94e08), with the escape codes taken out: the rescue, `rescued` and the recovery
    /// console attaching console 1, which then failed the boot.
    const NOPOOL_NORMAL_LOG: &[&str] = &[
        "  0.068  nsd      namespace up",
        "  0.135  devd     virtio-blk → /dev/blk0",
        "  0.142  devd     keyboard → /dev/kbd0",
        "  0.142  virtio-blk blk0: 262144 sectors of 512 bytes",
        "  0.148  devd     mouse → /dev/mouse0",
        "  0.230  dispd    claimed the screen 1280x800",
        "  0.454  logscreen attached 12",
        "  1.879  dispd    startup key: not held",
        "  1.880  init     boot: Shift not held",
        "  1.881  init     kurafsd: reserve held across restarts",
        "  1.943  init     boot: normal storage pending",
        "  1.956  kurafsd  no Kura pool on blk0 (no partition table); nothing to log in to until \
         the rescue console",
        "  1.996  init     boot: normal storage Blank",
        "  1.997  init     boot: rescue (Blank)",
        "  1.997  init     boot: stopping the normal start",
        "  2.019  init     stopped kurafsd (exited with 0) in 19 ms",
        "  2.021  init     boot: rescue in place (drained)",
        "  2.023  init     kurafsd: reserve held across restarts",
        "  2.121  ramfsd   /tmp: 16 MiB and at most 10915 files per user",
        "  2.138  kurafsd  no Kura pool on blk0 (no partition table); rescue: nothing to browse",
        "  2.163  init     boot: rescue storage Blank",
        "  2.163  init     boot: rescue for Blank, access NoPool",
        "  2.165  init     root job uses 10040 of its 97510 frames, 87470 free",
        "  2.178  rescued  rescue for Blank, access NoPool",
        "  2.349  console1 attached 1",
        "  2.362  console1 session handed to /admin/login",
        "  4.170  init     root job uses 14933 of its 97510 frames, 82577 free",
    ];

    /// [`NOPOOL_NORMAL_LOG`] with the rescue's lines since KuraFS 6K-1 put in where they come
    /// (the run predates them; its times left as they were): `init` starting the rescue
    /// `kurafsd` without the export disk after the keep wait (6K-1a), and its start's probe
    /// finding none (6K-1b).
    fn nopool_normal_log() -> Vec<&'static str> {
        let mut log = NOPOOL_NORMAL_LOG.to_vec();
        let at = log
            .iter()
            .position(|l| l.contains("rescue: nothing to browse"))
            .unwrap();
        log.insert(at + 1, "  2.139  kurafsd  rescue: no export disk");
        log.insert(
            at,
            "  2.120  init     kurafsd: /dev/blk1 not bound after 5 s, started without it",
        );
        log
    }

    /// The graphical no-pool boot's lines in the same run: no recovery stage, so `init` starts
    /// nothing more and `dispd` leaves the boot log in front; the run then timed out waiting
    /// for the rescue.
    const NOPOOL_GRAPHICAL_LOG: &[&str] = &[
        "  0.063  nsd      namespace up",
        "  0.087  init     desktop waiting desk-splash",
        "  0.136  devd     virtio-blk → /dev/blk0",
        "  0.143  devd     keyboard → /dev/kbd0",
        "  0.145  virtio-blk blk0: 262144 sectors of 512 bytes",
        "  0.152  devd     mouse → /dev/mouse0",
        "  0.221  init     kurafsd: reserve held across restarts",
        "  0.261  dispd    claimed the screen 1280x800",
        "  0.278  kurafsd  no Kura pool on blk0 (no partition table); nothing to log in to until \
         the rescue console",
        "  0.285  init     no system on Kura (IO); nothing more to start",
        "  0.286  init     root job uses 2565 of its 97136 frames, 94571 free",
        "  0.321  dispd    keyboard open",
        "  0.326  dispd    desktop request failed",
        "  0.327  dispd    no system, leaving boot log visible",
        "  0.418  logscreen attached 12",
        "  0.476  dispd    front 12 matches its buffer",
        "  1.822  dispd    startup key: not held",
        "  2.288  init     root job uses 9501 of its 97136 frames, 87635 free",
    ];

    /// A graphical boot that stops at the boot log used to pass. Retain the
    /// historical transcript as a negative case. Require the complete rescue
    /// handoff on both profiles and the visible foreground on the desktop.
    #[test]
    fn each_no_pool_boot_reaches_recovery_and_fails_on_a_forbidden_line() {
        let normal = no_pool_script("");
        let graphical = no_pool_script(GRAPHICAL_CMDLINE);
        let normal_fail = normal_nopool_fail_on();
        assert_eq!(normal, NORMAL_NOPOOL_BOOT);
        assert_eq!(GRAPHICAL_CMDLINE, "sumi.boot=graphical");
        // The timing steps: within 10 s of `kurafsd`'s line, then the quiet window last.
        for steps in [&normal, &graphical] {
            let within = steps
                .iter()
                .position(|s| *s == qemu::Step::Within(10))
                .unwrap();
            assert!(matches!(
                steps[within - 1],
                qemu::Step::Await { tag: "kurafsd", .. }
            ));
            assert!(matches!(
                steps[within + 1],
                qemu::Step::Expect { tag: "init", .. }
            ));
            assert_eq!(
                steps[steps.len() - 2..],
                [
                    qemu::Step::Pause(NORMAL_NOPOOL_QUIET_MS),
                    qemu::Step::Monitor("info status")
                ]
            );
        }
        let untimed = |steps: &[qemu::Step<'static>]| -> Vec<qemu::Step<'static>> {
            steps
                .iter()
                .copied()
                .filter(|s| !matches!(s, qemu::Step::Within(_) | qemu::Step::Pause(_)))
                .collect()
        };
        let normal = untimed(&normal);
        let graphical = untimed(&graphical);
        let normal_replay = |lines: &[&str]| qemu::replay(&normal, &normal_fail, lines);
        let graphical_replay = |lines: &[&str]| qemu::replay(&graphical, &normal_fail, lines);
        let nopool = nopool_normal_log();
        assert_eq!(normal_replay(&nopool), Ok(true));
        assert_eq!(graphical_replay(NOPOOL_GRAPHICAL_LOG), Ok(false));
        let mut desktop = nopool.clone();
        let splash = "  2.101  dispd    no system, leaving boot log visible";
        let foreground = "  2.276  dispd    front 1 matches its buffer";
        desktop.push(splash);
        desktop.push(foreground);
        desktop.push("  2.350  init     root job uses 12000 of its 96000 frames");
        assert_eq!(graphical_replay(&desktop), Ok(true));
        // The normal boot waits for the recovery console and for `rescued` told: the whole
        // log less either line does not complete. (A log cut short proves nothing: the
        // script reports done only on the line after its monitor command.)
        let attached = nopool
            .iter()
            .position(|l| l.contains("console1 attached 1"))
            .unwrap();
        let without = |text: &str| -> Vec<&'static str> {
            nopool
                .iter()
                .copied()
                .filter(|l| !l.contains(text))
                .collect()
        };
        assert_eq!(normal_replay(&without("console1 attached 1")), Ok(false));
        assert_eq!(normal_replay(&without("rescued  rescue for")), Ok(false));
        // Console 1 starts with the rescue stage, before `init` asks the rescue storage: it
        // may come before `init`'s report line, and the boot still passes.
        let mut early = without("console1 attached 1");
        let report = early
            .iter()
            .position(|l| l.contains("init     boot: rescue storage Blank"))
            .unwrap();
        early.insert(report, "  2.150  console1 attached 1");
        assert_eq!(normal_replay(&early), Ok(true));
        // `rescued` told another cause or access is not the boot's: it does not complete.
        let other: Vec<&str> = nopool
            .iter()
            .map(|l| {
                if l.contains("rescued  rescue for") {
                    "  2.178  rescued  rescue for Damaged, access Stopped"
                } else {
                    l
                }
            })
            .collect();
        assert_eq!(normal_replay(&other), Ok(false));
        // A second recovery console attaching fails it, also when the first came early.
        let mut again = nopool.to_vec();
        again.push("  3.000  console1 attached 1");
        let e = normal_replay(&again).unwrap_err();
        assert!(e.contains("console1 attached 1"), "{e}");
        let mut again = early.clone();
        again.push("  3.000  console1 attached 1");
        assert!(normal_replay(&again).is_err());
        // `rescued`'s lines are the ones it logs.
        let rescued = include_str!("../../user-std/rescued/src/main.rs");
        assert!(rescued.contains(r#"format_args!("not told why ({why})")"#));
        assert!(
            rescued.contains(r#"format_args!("rescue for {}, access {}", c.name(), a.name())"#)
        );
        assert_eq!(RESCUED_NOT_TOLD, ("rescued", "not told why"));
        // `rescued` not told why: failed, in place of its told line too.
        let lost = "  2.178  rescued  not told why (PEER_CLOSED)";
        let mut log = without("rescued  rescue for");
        log.insert(attached - 1, lost);
        let e = normal_replay(&log).unwrap_err();
        assert!(e.contains("not told why (PEER_CLOSED)"), "{e}");
        for missing in [
            splash,
            foreground,
            "console1 attached 1",
            "rescued  rescue for",
        ] {
            let partial: Vec<_> = desktop
                .iter()
                .copied()
                .filter(|l| !l.contains(missing))
                .collect();
            assert_eq!(graphical_replay(&partial), Ok(false), "{missing}");
        }
        assert_eq!(normal_replay(NOPOOL_GRAPHICAL_LOG), Ok(false));
        assert_eq!(graphical_replay(&nopool), Ok(false));
        // A forbidden line, put in after the last ordered step's line.
        let with = |log: &[&'static str], after: &str, bad: &'static str| -> Vec<&'static str> {
            let at = log.iter().position(|l| l.contains(after)).unwrap() + 1;
            let mut log = log.to_vec();
            log.insert(at, bad);
            log
        };
        let both = [
            "  2.500  init     second stage: 6 services from /sys/etc/services.conf",
            "  2.500  init     boot: restart holding Shift reaches the recovery console",
            "  2.500  init     boot: Shift held",
            "  2.500  init     desktop start requested",
            "  2.500  dispd    protected form Entry",
            "  2.500  kurafsd  pool on blk0 at commit 7",
            "  2.500  kurafsd  stopping",
            "  2.500  init     rescued crashed (exited with 1); restart 1 of 5 in 100 ms",
            "  2.500  init     gave up on rescued",
            "  2.500  init     cannot start rescued",
            "  2.500  rescued  not told why (PEER_CLOSED)",
        ];
        for bad in both {
            let text = &bad[18..];
            let log = with(&nopool, "console1 attached 1", bad);
            let e = normal_replay(&log).unwrap_err();
            assert!(e.contains(text), "normal {bad}: {e}");
            let log = with(&desktop, "leaving boot log visible", bad);
            let e = graphical_replay(&log).unwrap_err();
            assert!(e.contains(text), "graphical {bad}: {e}");
        }
        desktop.push("  3.000  console1 attached 1");
        assert!(graphical_replay(&desktop).is_err());
    }

    /// Phase 10 stage 4, Task 7: `/sys` and `/bin` are `kurafsd`'s in the normal, login and
    /// fude boots, which wait for its line after the pool's, and the login and fude boots fail
    /// on `kurafsd` crashing or ending. (Task 10: the system image's file service is gone, and
    /// no script or failing line names it.)
    #[test]
    fn sys_and_bin_are_kurafsds() {
        let serving = "serving /sys /bin /usr /applications";
        let seen = |steps: &[qemu::Step], tag: &str, text: &str| {
            steps.iter().any(
                |s| matches!(s, qemu::Step::Seen { tag: g, text: t } if *g == tag && *t == text),
            )
        };
        for steps in [NORMAL_BOOT, LOGIN_BOOT, FUDE_LOGIN] {
            assert!(seen(steps, "kurafsd", serving));
        }
        let at = |text: &str| {
            NORMAL_BOOT
                .iter()
                .position(|s| matches!(s, qemu::Step::Seen { tag: "kurafsd", text: t } if *t == text))
                .unwrap()
        };
        assert!(at("pool on blk0 at commit") < at(serving));
        for fail in [LOGIN_BOOT_FAIL_ON, FUDE_BOOT_FAIL_ON] {
            assert!(fail.contains(&("init", "kurafsd crashed")));
            assert!(fail.contains(&("init", "kurafsd ended")));
        }
    }

    /// Phase 10 stage 4, Task 9 (R94): the normal, login and fude boots wait for `init`'s
    /// second-stage line after `kurafsd` serves `/sys`, and its count is the number of `init`'s
    /// children in the build's second stage (`user/conf/services-system.conf`,
    /// `user/testconf/login-system.conf`).
    #[test]
    fn the_second_stage_starts_from_sys() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let count = |first: &str, second: &str| {
            let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
            let (_, second) = sumi_config::two_stage(&read(first), &read(second)).unwrap();
            second.children_of(sumi_config::ROOT).count()
        };
        let line = |n: usize| format!("second stage: {n} services from /sys/etc/services.conf");
        assert_eq!(
            NORMAL_SECOND_STAGE,
            line(count("user/conf/services.conf", "user/conf/services-system.conf"))
        );
        assert_eq!(
            LOGIN_SECOND_STAGE,
            line(count(
                "user/testconf/login.conf",
                "user/testconf/login-system.conf"
            ))
        );
        for (steps, text) in [
            (NORMAL_BOOT, NORMAL_SECOND_STAGE),
            (LOGIN_BOOT, LOGIN_SECOND_STAGE),
            (FUDE_LOGIN, LOGIN_SECOND_STAGE),
        ] {
            let at = |tag: &str, want: &str| {
                let seen = |s: &qemu::Step| {
                    matches!(s, qemu::Step::Seen { tag: g, text: t } if *g == tag && *t == want)
                };
                steps
                    .iter()
                    .position(seen)
                    .unwrap_or_else(|| panic!("{tag}: {want}"))
            };
            assert!(at("kurafsd", "serving /sys /bin /usr /applications") < at("init", text));
        }
    }

    /// Phase 12 part A: the login boot waits for the date `clockd` set, and fails at once with
    /// `clockd`'s own line when there is none (that line has `the date is ` in it too, so it
    /// must not pass for one).
    #[test]
    fn the_login_boot_waits_for_the_date() {
        assert!(LOGIN_BOOT.contains(&DATE_SET));
        let replay = |line: &str| {
            let line = format!("  1.000 clockd {line}");
            qemu::replay(&[DATE_SET], LOGIN_BOOT_FAIL_ON, &[&line])
        };
        assert_eq!(replay("the date is 2026-12-22 14:03 UTC"), Ok(true));
        assert_eq!(replay("the date is 2031-01-01 00:00 UTC"), Ok(true));
        for refused in [
            "no clock device: the date is not known",
            "the clock does not answer: the date is not known",
            "the clock says a time before 2026: the date is not known",
            "cannot set the clock: AccessDenied",
        ] {
            assert!(replay(refused).is_err(), "{refused}");
        }
    }

    /// Phase 12 part A: `uptime` says the real year in a view of `/tmp` alone and in one of the
    /// network alone, whatever the day is: `checker` logs each line, the count of real years in
    /// it is waited for, and a line from 1970 (what a program without a date says) fails the
    /// boot at once.
    #[test]
    fn the_date_is_right_in_narrow_views() {
        let old = qemu::Step::Forbid {
            tag: "checker",
            text: "Thu 1 Jan 1970",
        };
        let end = qemu::Step::Allow {
            tag: "checker",
            text: "Thu 1 Jan 1970",
        };
        let at = |step| FUDE_KEYS.iter().position(|s| *s == step).unwrap();
        let steps = &FUDE_KEYS[at(old)..=at(end)];
        let typed: Vec<&str> = steps
            .iter()
            .filter_map(|s| match s {
                qemu::Step::Type(line) => Some(*line),
                _ => None,
            })
            .collect();
        assert_eq!(typed.len(), 2);
        assert!(typed[0].starts_with("only /tmp -- uptime > /tmp/up.out; "));
        assert!(typed[1].starts_with("only net -- uptime > /tmp/upn.out; "));
        let good = [
            "  1.000 checker up.out: Tue 22 Dec 2026 15:03:07 CET, up 0:01:23",
            "  1.200 checker upy.out: 1",
            "  2.000 checker upn.out: Sat 5 Jul 2031 16:03:09 CEST, up 0:01:25",
            "  2.200 checker upny.out: 1",
        ];
        assert_eq!(qemu::replay(steps, &[], &good), Ok(true));
        assert_eq!(qemu::replay(steps, &[], &good[..3]), Ok(false));
        for i in [0, 2] {
            let mut lines = good;
            let old = lines[i].split("out: ").next().unwrap().to_string()
                + "out: Thu 1 Jan 1970 01:01:23 CET, up 0:01:23";
            lines[i] = &old;
            let why = qemu::replay(steps, &[], &lines).unwrap_err();
            assert!(why.contains("1970"), "{why}");
        }
        let mut lines = good;
        lines[3] = "  2.200 checker upny.out: 0";
        assert_eq!(qemu::replay(steps, &[], &lines), Ok(false));
    }

    /// The no-pool boot's disk: [`kura::KURA_DISK_BYTES`] of zeros, whatever was there.
    #[test]
    fn zero_disk_is_all_zeros() {
        let dir = std::env::temp_dir().join(format!("sumi-zero-disk-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("disk.img");
        fs::write(&path, b"EFI PART and more").unwrap();
        zero_disk(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, kura::KURA_DISK_BYTES);
        assert!(bytes.iter().all(|&b| b == 0));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn summary_matching_ok_lines_passes() {
        assert_eq!(check_summary(FULL), Ok(2));
    }

    #[test]
    fn summary_missing_fails() {
        assert!(check_summary("test a::one ... ok\n").is_err());
    }

    #[test]
    fn zero_passed_fails() {
        assert!(check_summary("ktest: should_panic_count 0\nktest: 0 passed\n").is_err());
    }

    #[test]
    fn summary_disagreeing_with_ok_lines_fails() {
        assert!(check_summary("test a::one ... ok\nktest: 2 passed\n").is_err());
        assert!(
            check_summary("test a::one ... ok\ntest a::two ... ok\nktest: 1 passed\n").is_err()
        );
    }

    #[test]
    fn sip_off_boot_needs_warning_ok_line_and_one_test() {
        let ok_line = format!("test {SIP_OFF_TEST} ... ok");
        let good = format!("[warn] sip  {SIP_OFF_WARNING}\n{ok_line}\nktest: 1 passed\n");
        assert_eq!(check_sip_off_boot(&good), Ok(()));
        let no_warning = format!("{ok_line}\nktest: 1 passed\n");
        assert!(check_sip_off_boot(&no_warning).is_err());
        let other = format!("{SIP_OFF_WARNING}\ntest a::b ... ok\nktest: 1 passed\n");
        assert!(check_sip_off_boot(&other).is_err(), "another test's line");
        let failed = format!("{SIP_OFF_WARNING}\ntest {SIP_OFF_TEST} ... FAILED\n");
        assert!(check_sip_off_boot(&failed).is_err());
        let two = format!("{SIP_OFF_WARNING}\n{ok_line}\ntest a::b ... ok\nktest: 2 passed\n");
        assert!(check_sip_off_boot(&two).is_err(), "more than the one test");
    }

    #[test]
    fn smp1_boot_needs_its_ok_line_and_one_test() {
        let ok_line = format!("test {SMP1_TEST} ... ok");
        assert_eq!(
            check_alone(&format!("{ok_line}\nktest: 1 passed\n"), SMP1_TEST),
            Ok(())
        );
        assert!(
            check_alone("ktest: 1 passed\n", SMP1_TEST).is_err(),
            "no ok line"
        );
        let other = "test a::b ... ok\nktest: 1 passed\n";
        assert!(
            check_alone(other, SMP1_TEST).is_err(),
            "another test's line"
        );
        let two = format!("{ok_line}\ntest a::b ... ok\nktest: 2 passed\n");
        assert!(
            check_alone(&two, SMP1_TEST).is_err(),
            "more than the one test"
        );
        let failed = format!("test {SMP1_TEST} ... FAILED\n");
        assert!(check_alone(&failed, SMP1_TEST).is_err());
    }

    #[test]
    fn ap_fail_boot_needs_warning_and_ok_line() {
        let ok_line = format!("test {AP_FAIL_TEST} ... ok");
        let good = format!("cpu  APIC id 1: {AP_FAIL_WARNING}\n{ok_line}\nktest: 1 passed\n");
        assert_eq!(check_ap_fail_boot(&good), Ok(()));
        let no_warning = format!("{ok_line}\nktest: 1 passed\n");
        assert!(check_ap_fail_boot(&no_warning).is_err());
        let failed = format!("{AP_FAIL_WARNING}\ntest {AP_FAIL_TEST} ... FAILED\n");
        assert!(check_ap_fail_boot(&failed).is_err());
    }

    #[test]
    fn ap_panic_boots_need_their_outcome() {
        let fail = Some(qemu::EXIT_FAILURE);
        let tail = "ktest: panic outside a test\n";
        let hold = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_HOLD_MESSAGE}\npanic: cores 1 did not stop\n\
             panic: 0 of 0 characters on screen\n{tail}"
        );
        assert_eq!(check_ap_panic_boot(&hold, fail, true), Ok(()));
        assert!(
            check_ap_panic_boot(&hold, Some(33), true).is_err(),
            "exit code"
        );
        assert!(check_ap_panic_boot(&hold, None, true).is_err(), "timed out");
        assert!(
            check_ap_panic_boot(&hold, fail, false).is_err(),
            "other mode"
        );
        let stolen = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_HOLD_MESSAGE}\n\
             panic: 70 of 70 characters on screen\n{tail}"
        );
        assert!(
            check_ap_panic_boot(&stolen, fail, true).is_err(),
            "lock taken"
        );
        let nested = format!("{hold}PANIC (nested)\n");
        assert!(check_ap_panic_boot(&nested, fail, true).is_err(), "nested");

        let late = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_LATE_MESSAGE}\n\
             panic: 70 of 70 characters on screen\nsmp: the late core halted itself\n{tail}"
        );
        assert_eq!(check_ap_panic_boot(&late, fail, false), Ok(()));
        let ran_on = late.replace("halted itself", "ran on after the panic");
        assert!(check_ap_panic_boot(&ran_on, fail, false).is_err(), "ran on");
        let stuck = format!("{late}panic: cores 1 did not stop\n");
        assert!(
            check_ap_panic_boot(&stuck, fail, false).is_err(),
            "not stopped"
        );
    }

    /// The login boot types only what its keys can (`qemu::type_keys`), and only after
    /// console 2's dialogue holds its input.
    /// Ruling L23: `cargo xtask test` runs Fude's host tests (after `user-std`'s), with the
    /// stable toolchain, offline, in the ignored `target/`.
    #[test]
    fn the_host_tests_run_fude_too() {
        assert_eq!(HOST_TEST_STEPS, ["root", "user-std", "frameworks", "fude"]);
        let cmd = fude_host_tests_command("/bin/cargo");
        assert_eq!(cmd.get_program(), "/bin/cargo");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "test",
                "--offline",
                "--manifest-path",
                "fude/Cargo.toml",
                "--target-dir",
                "target/fude-host"
            ]
        );
    }

    /// `host_tests` runs every step of [`HOST_TEST_STEPS`], in that order, and stops at one that
    /// fails: seen by a `cargo` that only writes down what it was asked.
    #[test]
    fn the_host_tests_run_every_step() {
        use std::os::unix::fs::PermissionsExt;
        let root = workspace_root();
        let dir = root.join("target/xtask-tests/host-tests");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ran = |fails: &str| {
            let cargo = dir.join(format!("cargo-{fails}"));
            let log = dir.join(format!("log-{fails}"));
            let script = format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$*\" in *{fails}/Cargo.toml*) exit 1;; esac\n",
                log.display()
            );
            fs::write(&cargo, script).unwrap();
            fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
            let passed = host_tests_with(&root, cargo.to_str().unwrap()).unwrap();
            let mut steps: Vec<String> = fs::read_to_string(&log)
                .unwrap()
                .lines()
                .map(|args| match args.split_once("--manifest-path ") {
                    Some((_, rest)) => rest.split('/').next().unwrap().to_owned(),
                    None => "root".to_owned(),
                })
                .collect();
            // `user-std` takes two commands.
            steps.dedup();
            (passed, steps)
        };
        let (passed, steps) = ran("none");
        assert!(passed);
        assert_eq!(steps, HOST_TEST_STEPS);
        let (passed, steps) = ran("frameworks");
        assert!(!passed);
        assert_eq!(steps, ["root", "user-std", "frameworks"]);
    }

    /// Every framework names its workspace, or a program that uses a crate of `crates/` too cannot
    /// load it (`frameworks/Cargo.toml` says why). A build of `frameworks/` alone does not show it.
    #[test]
    fn every_framework_names_its_workspace() {
        let dir = workspace_root().join("frameworks");
        let read = |path: PathBuf| -> toml::Table {
            fs::read_to_string(&path).unwrap().parse().unwrap()
        };
        let workspace = read(dir.join("Cargo.toml"));
        let members = workspace["workspace"]["members"].as_array().unwrap();
        assert!(!members.is_empty());
        for member in members {
            let member = member.as_str().unwrap();
            let manifest = read(dir.join(member).join("Cargo.toml"));
            let named = manifest["package"].get("workspace");
            assert_eq!(named.and_then(|w| w.as_str()), Some(".."), "{member}");
        }
    }

    /// The frameworks' host tests: their own workspace, offline, in the ignored `target/`.
    #[test]
    fn the_frameworks_tests_stay_in_target() {
        let cmd = frameworks_host_tests_command("/bin/cargo");
        assert_eq!(cmd.get_program(), "/bin/cargo");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "test",
                "--offline",
                "--manifest-path",
                "frameworks/Cargo.toml",
                "--target-dir",
                "target/frameworks-host"
            ]
        );
    }

    #[test]
    fn the_login_boot_types_what_it_can() {
        // `login-admin` (phase 7.6 Task 8) types as the login boot does.
        for script in [LOGIN_BOOT, LOGIN_ADMIN_BOOT] {
            let mut marked = false;
            for step in script {
                match step {
                    qemu::Step::Await {
                        tag: "dispd",
                        text: "screen 2 mark login",
                    } => marked = true,
                    qemu::Step::Type(text) | qemu::Step::Secret(qemu::Protected(text)) => {
                        assert!(marked, "typing before the login dialogue");
                        assert!(qemu::type_keys(text).is_ok(), "unsupported login key");
                    }
                    _ => {}
                }
            }
        }
    }

    /// Phase 7.6 Task 8: two files one command line writes, the second's name before the
    /// first's, reach the log in either order (`checker` lists a look's files by name, so a look
    /// between the two writes logs the first alone and one after both the second first): the
    /// script passes both ways. Before, `Expect` steps in name order waited for ever when the
    /// first file was logged alone (Task 3's z7 and Task 6's t2 had it).
    #[test]
    fn two_files_of_one_line_come_in_either_order() {
        let good = |steps: &[qemu::Step]| -> Vec<String> {
            steps
                .iter()
                .filter_map(|step| match step {
                    qemu::Step::Expect { tag, text }
                    | qemu::Step::Await { tag, text }
                    | qemu::Step::Seen { tag, text } => Some(format!(" 10.000  {tag:<8} {text}")),
                    qemu::Step::ExpectAtMost { tag, text, .. } => {
                        Some(format!(" 10.000  {tag:<8} {text} 120 ms"))
                    }
                    _ => None,
                })
                .collect()
        };
        for (steps, first, second) in [
            (FUDE_WAIT, "j9.out: 3", "j9b.out: 0"),
            (LOGIN_ACCOUNTS, "u10.out: 1", "u10e.out: "),
            (LOGIN_ACCOUNTS, "u11.out: 1", "u11e.out: "),
        ] {
            let log = good(steps);
            let a = log.iter().position(|l| l.contains(first)).unwrap();
            let b = log.iter().position(|l| l.contains(second)).unwrap();
            assert_eq!(b, a + 1, "{first} then {second}");
            let mut swapped = log.clone();
            swapped.swap(a, b);
            for lines in [&log, &swapped] {
                let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                assert_eq!(
                    qemu::replay(steps, &fude_fail_on(steps), &refs),
                    Ok(true),
                    "{first} and {second}: {:?}",
                    &lines[a..=b]
                );
            }
        }
    }

    /// Phase 7.6 Task 8 (spec §5.8): the login boot's privilege cases are `login-admin`'s, moved
    /// as they were but `grant2`, which restarts `rtc` (nothing waits for the keyboard), and so
    /// is the password prompt's idle timeout (Task 7's i1); the login boot keeps none of them.
    /// `login-admin` logs `test` in on console 2 and `guest` on 3 first, each check bounded as
    /// the login boot's are, and a box comes only on 2.
    #[test]
    fn login_admin_holds_the_privilege_cases() {
        let typed = |steps: &[qemu::Step<'static>]| -> Vec<&'static str> {
            steps
                .iter()
                .filter_map(|s| match *s {
                    qemu::Step::Type(line) => Some(line),
                    _ => None,
                })
                .collect()
        };
        let expects = |steps: &[qemu::Step<'static>]| -> Vec<(&'static str, &'static str)> {
            steps
                .iter()
                .filter_map(|s| match *s {
                    qemu::Step::Expect { tag, text } | qemu::Step::Await { tag, text } => {
                        Some((tag, text))
                    }
                    _ => None,
                })
                .collect()
        };
        let (login, admin) = (typed(LOGIN_BOOT), typed(LOGIN_ADMIN_BOOT));
        for line in [
            "after 5 devctl restart i8042\n",
            "grant2 rtc\n",
            "devctl restart i8042\n",
            "run fakebox\n",
            "run fakebox sudo devctl list\n",
            "run sudo devctl list\n",
            "killafter 4 sudo devctl list\n",
        ] {
            assert!(admin.contains(&line), "{line:?}");
            assert!(!login.contains(&line), "{line:?}");
        }
        assert!(!admin.contains(&"grant2 i8042\n"));
        let (login, admin) = (expects(LOGIN_BOOT), expects(LOGIN_ADMIN_BOOT));
        for want in [
            (
                "privd",
                "devices.restart i8042 for test: granted (password)",
            ),
            ("privd", "devices.restart rtc for test: granted (password)"),
            ("devd", "rtc crashed ("),
            ("devd", "rtc → /dev/rtc0"),
            ("checker", "second restart refused"),
            ("privd", "devices.restart i8042 for guest: refused (policy)"),
            ("dispd", "box still shown on 2"),
            ("checker", "sudo killed"),
            ("logind", "password idle on 5"),
            ("logind", "login incorrect for unknown user on 5"),
        ] {
            assert!(admin.contains(&want), "{want:?}");
            assert!(!login.contains(&want), "{want:?}");
        }
        // The name is typed only once the prompt has its echo back.
        let back = LOGIN_ADMIN_BOOT
            .iter()
            .position(|s| {
                matches!(
                    s,
                    qemu::Step::Expect {
                        tag: "console5",
                        text: "job 1 echo on"
                    }
                )
            })
            .unwrap();
        assert!(matches!(
            LOGIN_ADMIN_BOOT[back - 1..=back + 1],
            [
                qemu::Step::Expect {
                    text: "password idle on 5",
                    ..
                },
                _,
                qemu::Step::Type("x\n")
            ]
        ));
        // One i8042 restart for `test` (the first case's); `grant2`'s are `rtc`'s.
        let i8042 = (
            "privd",
            "devices.restart i8042 for test: granted (password)",
        );
        assert_eq!(admin.iter().filter(|w| **w == i8042).count(), 1);
        for want in [
            ("logind", "test logged in on 2 (session 1)"),
            ("logind", "guest logged in on 3 (session 2)"),
        ] {
            assert!(admin.contains(&want), "{want:?}");
        }
        let bounds: Vec<(u64, Option<u64>)> = LOGIN_ADMIN_BOOT
            .iter()
            .filter_map(|s| match s {
                qemu::Step::ExpectAtMost {
                    tag: "accountd",
                    text: "verify took",
                    max,
                    warn,
                } => Some((*max, *warn)),
                _ => None,
            })
            .collect();
        assert_eq!(bounds, [(2000, Some(800)); 2]);
        assert!(matches!(
            LOGIN_ADMIN_BOOT[0],
            qemu::Step::Forbid {
                tag: "",
                text: "sumi-test-password"
            }
        ));
    }

    /// Each fude boot (ruling L25) types only after console 2's dialogue holds its input, only
    /// keys QEMU can send, and each command line into Fude only after the previous line's
    /// `checker` result (ruling L13; an `Await` is a result too, since the steps after it wait
    /// for it), or, for `read -s`'s line, after the console's `echo off`; it logs `shelltest` in,
    /// whose shell is Fude (L24), and ends with `exit` ending the session. Keys that go elsewhere
    /// are not Fude's lines (plan 7e Task 6): a line typed while another console is in front (its
    /// login dialogue), and the one line typed into `dispd`'s admin box once it is up (`prompt on
    /// 2`). A root Fude's first line waits for `privd`'s word that it was started.
    #[test]
    fn the_fude_boots_type_what_they_can() {
        let count = pipeline_count();
        for (name, lines) in FUDE_BOOTS {
            let script = fude_boot_script(lines, &count);
            fude_boot_types_what_it_can(name, &script);
        }
    }

    /// Phase 7.6 Task 2c: the account tools' boots (`login-accounts` and `login-sudo` since
    /// Task 8) are fude boots' scripts in every way the others are (types only after the
    /// dialogue, one line a box, no line before the last one's answer); the lines typed on
    /// console 5 are `bob`'s, not the shell's on 2.
    #[test]
    fn login_admin_types_what_it_can() {
        let count = pipeline_count();
        for (name, lines) in LOGIN_FUDE_BOOTS {
            let script = fude_boot_script(lines, &count);
            fude_boot_types_what_it_can(name, &script);
        }
    }

    /// Phase 7.6 Task 2c: the lines `login-admin` waits for, one a step, in order, are its good
    /// log (`good`: what each `Expect` wants, with a time and its tag); each line a broken
    /// account tool would give instead fails the script at it: a box (`prompt on 2`) or `privd`'s
    /// `accounts.add admin` line between `useradd admin` and its status (the tool must refuse
    /// before it asks), a `bob` still listed after `userdel -r`, a box on bob's screen for the
    /// `sudo` he is no longer allowed. And a step's missing line leaves the script waiting.
    #[test]
    fn login_admin_tells_the_tools_apart() {
        // What each step of `steps` waits for, one line a step, in order.
        let good_of = |steps: &[qemu::Step]| -> Vec<String> {
            let mut good: Vec<String> = Vec::new();
            for step in steps {
                match step {
                    qemu::Step::Expect { tag, text }
                    | qemu::Step::Await { tag, text }
                    | qemu::Step::SeenAfter { tag, text } => {
                        good.push(format!(" 10.000  {tag:<8} {text}"));
                    }
                    qemu::Step::ExpectAtMost { tag, text, .. } => {
                        good.push(format!(" 10.000  {tag:<8} {text} 120 ms"));
                    }
                    _ => {}
                }
            }
            good
        };
        let walk_in = |steps: &[qemu::Step], lines: &[String]| {
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            qemu::replay(steps, &fude_fail_on(steps), &refs)
        };
        let good = good_of(LOGIN_ACCOUNTS);
        let sudo = good_of(LOGIN_SUDO);
        let lines = |good: &[String]| -> Vec<String> { good.to_vec() };
        let walk = |lines: &[String]| walk_in(LOGIN_ACCOUNTS, lines);
        assert_eq!(walk(&good), Ok(true));
        assert_eq!(walk_in(LOGIN_SUDO, &sudo), Ok(true));
        // `userdel -r`'s listing still has `bob`, after the `ls` was typed.
        let at = |text: &str| {
            good.iter()
                .position(|l| l.ends_with(text))
                .unwrap_or_else(|| panic!("{text}"))
        };
        let mut late = lines(&good);
        late.insert(
            at("u6.out: userdel: removed bob and his files") + 1,
            " 10.000  checker  u6l.out: bob".into(),
        );
        assert!(walk(&late).unwrap_err().contains("forbidden"), "{late:?}");
        // The tool asked `privd` for `useradd admin`: a box, or `privd`'s line.
        for extra in [
            " 10.000  dispd    prompt on 2",
            " 10.000  privd    accounts.add admin for shelltest: granted (password)",
        ] {
            let mut asked = lines(&good);
            asked.insert(
                at("u10e.out: useradd: a group named admin exists"),
                extra.into(),
            );
            assert!(walk(&asked).unwrap_err().contains("forbidden"), "{extra}");
            let mut asked = lines(&good);
            asked.insert(
                at("u11e.out: userdel: root is a system account"),
                extra.into(),
            );
            if extra.contains("dispd") {
                assert!(walk(&asked).unwrap_err().contains("forbidden"), "{extra}");
            }
        }
        // A box on bob's screen for the refused `sudo`.
        let mut boxed = lines(&good);
        boxed.insert(
            at("run-as-root id for bob: refused (policy)"),
            " 10.000  dispd    prompt on 5".into(),
        );
        assert!(walk(&boxed).unwrap_err().contains("forbidden"));
        // Nine `sudo`s: without the ninth's grant, the script waits.
        let mut eight = lines(&sudo);
        let last = eight
            .iter()
            .rposition(|l| l.ends_with("run-as-root id for shelltest: granted (password)"))
            .unwrap();
        eight.remove(last);
        assert_eq!(walk_in(LOGIN_SUDO, &eight), Ok(false));
        // Phase 7.6 Task 8 (l3, ruling 76-T4c-snap): a box for the third unread list fails the
        // script there; without `privd`'s refusal, or with the third granted, it waits.
        // The words in the brackets are read from `privd`'s source (`snapshots_busy`), so this
        // fails if they change there; the line around them is checked by `privd`'s own tests
        // (`outcome_line`).
        let privd = include_str!("../../user-std/privd/src/lib.rs");
        let words = "unread process or socket lists of this session";
        assert!(privd.contains("pub const SNAPSHOTS_PER_APP: usize = 2;"));
        assert!(privd.contains(&format!("\"{{SNAPSHOTS_PER_APP}} {words}\"")));
        let busy = format!("processes.list  for shelltest: refused (2 {words})");
        let at_busy = sudo.iter().position(|l| l.ends_with(&busy)).unwrap();
        let mut boxed = lines(&sudo);
        boxed.insert(at_busy, " 10.000  dispd    prompt on 2".into());
        assert!(
            walk_in(LOGIN_SUDO, &boxed)
                .unwrap_err()
                .contains("forbidden")
        );
        let mut granted = sudo[..at_busy].to_vec();
        granted.push(" 10.000  privd    processes.list  for shelltest: granted (password)".into());
        assert_eq!(walk_in(LOGIN_SUDO, &granted), Ok(false));
        let answer = sudo
            .iter()
            .position(|l| l.ends_with("lists: granted granted BUSY"))
            .unwrap();
        let mut three = sudo[..answer].to_vec();
        three.push(" 10.000  checker  lists: granted granted granted".into());
        assert_eq!(walk_in(LOGIN_SUDO, &three), Ok(false));
        // Final fix wave (v9, ruling 76-final-A): a box for the ninth `sudo` while eight views
        // live fails the script there; without its refusal, the script waits.
        let refused = sudo
            .iter()
            .position(|l| l.ends_with("v9.out: sudo: id: BUSY"))
            .unwrap();
        let mut boxed = lines(&sudo);
        boxed.insert(refused, " 10.000  dispd    prompt on 2".into());
        assert!(
            walk_in(LOGIN_SUDO, &boxed)
                .unwrap_err()
                .contains("forbidden")
        );
        let mut ran = lines(&sudo);
        ran[refused] = " 10.000  checker  v9.out: uid=0(root) gid=0(root)".into();
        assert_eq!(walk_in(LOGIN_SUDO, &ran), Ok(false));
        // The tools' own lines are the ones the script waits for (`checker` reads `/tmp`;
        // `sessiontest`'s answer is its own file's line, unnamed).
        for line in good.iter().chain(&sudo) {
            if line.ends_with("lists: granted granted BUSY") {
                continue;
            }
            if line.contains(" checker ") {
                let text = line.split(" checker ").nth(1).unwrap().trim();
                assert!(text.contains(".out: "), "{text}");
                assert!(text.len() <= 128, "{text}");
            }
        }
    }

    /// Phase 7.6 Task 4c: the `ps` steps tell a working `ps` from a broken one. Over the
    /// good log of each boot (what each `Expect` and `Await` wants, in order) the script
    /// passes; a narrowed `ps` that lists the shell (`/bin/fude` in `p3.out`: it was given the
    /// session, ruling 76-C8 m3) fails `fude-ps` at that line; a box on `guest`'s screen
    /// for `ps -a` fails `login-sudo` there (p6, pre-flight A17); and without the count of
    /// p5's three rows, or of p4's cut line, the script waits.
    #[test]
    fn the_ps_steps_tell_the_cases_apart() {
        let good = |steps: &[qemu::Step]| -> Vec<String> {
            steps
                .iter()
                .filter_map(|step| match step {
                    // A text may end in a space (`z6.out: `), which a log line's message
                    // never does (it is trimmed): the line goes on past it. A `Seen` (z7s,
                    // ruling 76-T5b-z7) is met in place too.
                    qemu::Step::Expect { tag, text }
                    | qemu::Step::Await { tag, text }
                    | qemu::Step::Seen { tag, text } => Some(format!(" 10.000  {tag:<8} {text}.")),
                    qemu::Step::ExpectAtMost { tag, text, .. } => {
                        Some(format!(" 10.000  {tag:<8} {text} 120 ms"))
                    }
                    _ => None,
                })
                .collect()
        };
        let walk = |steps: &[qemu::Step], lines: &[String]| {
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            qemu::replay(steps, &fude_fail_on(steps), &refs)
        };
        // The last line with `text` (p3's `/bin/ps`, not p1's).
        let at = |lines: &[String], text: &str| {
            lines
                .iter()
                .rposition(|l| l.contains(text))
                .unwrap_or_else(|| panic!("{text}"))
        };
        for (steps, texts) in [
            (
                FUDE_PS,
                &["p1c.out: 2", "/bin/sleep 5", "p3.out:   PID", "p4c.out: 1"][..],
            ),
            (
                LOGIN_SUDO,
                &[
                    "processes.list  for shelltest: granted (password)",
                    "p5c.out: 3",
                    "guest logged in on 3",
                    "processes.list  for guest: refused (policy)",
                ][..],
            ),
        ] {
            let log = good(steps);
            assert_eq!(walk(steps, &log), Ok(true));
            for text in texts {
                let mut missing = log.clone();
                missing.remove(at(&log, text));
                assert_eq!(walk(steps, &missing), Ok(false), "{text}");
            }
        }
        let mut shell = good(FUDE_PS);
        shell.insert(
            at(&shell, "p3.out:   PID") + 1,
            " 10.000  checker  p3.out:    23   5.1M  0:03.84  /bin/fude".into(),
        );
        assert!(walk(FUDE_PS, &shell).unwrap_err().contains("forbidden"));
        let mut boxed = good(LOGIN_SUDO);
        boxed.insert(
            at(&boxed, "processes.list  for guest: refused (policy)"),
            " 10.000  dispd    prompt on 3".into(),
        );
        assert!(walk(LOGIN_SUDO, &boxed).unwrap_err().contains("forbidden"));
    }

    fn fude_boot_types_what_it_can(name: &str, script: &[qemu::Step]) {
        let mut marked = false;
        let mut logged_in = false;
        let mut answered = true;
        // The console in front, and whether the admin box takes the next line.
        let mut front = 2;
        let mut boxed = false;
        // A program typed to (kibi, between its two pauses): its keys are not shell lines.
        let mut program = false;
        for step in script {
            match step {
                qemu::Step::Await {
                    tag: "dispd",
                    text: "screen 2 mark login",
                } => marked = true,
                qemu::Step::Expect {
                    tag: "logind",
                    text: "shelltest logged in on 2 (session 1)",
                } => logged_in = true,
                qemu::Step::Expect { tag: "checker", .. }
                | qemu::Step::ExpectAtLeast { tag: "checker", .. }
                | qemu::Step::ExpectAtMost { tag: "checker", .. }
                | qemu::Step::Await { tag: "checker", .. } => answered = true,
                // A root Fude started by `sudo fude` reads a line of its own: its start (after
                // the box) is the answer the line before it waits for (phase 7.6 Task 1).
                qemu::Step::Expect { tag: "privd", text }
                    if text.starts_with("run-as-root fude for ")
                        && text.ends_with(": granted (password)") =>
                {
                    answered = true;
                }
                // `passwd bob`'s box is followed by the two new passwords, typed to the tool
                // (phase 7.6 Task 2c): the grant is its answer.
                qemu::Step::Expect { tag: "privd", text }
                    if text.starts_with("accounts.change ")
                        && text.ends_with(": granted (password)") =>
                {
                    answered = true;
                }
                // `read -s` waits for its line once the console's echo is off.
                qemu::Step::Expect {
                    tag: "console2",
                    text: " echo off",
                } => answered = true,
                // A command line's run ended (a Ctrl+C's, fude-jobs' j3): the prompt is next.
                qemu::Step::Expect {
                    tag: "console2",
                    text: "terminal restored (job",
                } => answered = true,
                qemu::Step::Expect { tag: "dispd", text } if text.starts_with("prompt on 2") => {
                    boxed = true;
                }
                // Esc cancels the box: the next line is the shell's again.
                qemu::Step::Monitor("sendkey esc") if boxed => boxed = false,
                qemu::Step::Monitor(keys) => {
                    if let Some(n) = keys.strip_prefix("sendkey ctrl-alt-f") {
                        front = n.parse().unwrap_or(0);
                    }
                }
                qemu::Step::Pause(KIBI_UP) => program = true,
                qemu::Step::Pause(KIBI_DOWN) => program = false,
                qemu::Step::Type(text) => {
                    assert!(marked, "{text:?} typed before the dialogue");
                    assert!(qemu::type_keys(text).is_ok(), "{text:?}");
                    if boxed {
                        assert!(text.ends_with('\n'), "{text:?}: one line for the box");
                        boxed = false;
                    } else if logged_in && front == 2 && !program {
                        assert!(answered, "{text:?} typed before the last line's answer");
                        answered = false;
                    }
                }
                _ => {}
            }
        }
        assert!(logged_in, "{name}: shelltest never logs in");
        assert!(matches!(
            script.last(),
            Some(qemu::Step::Expect {
                tag: "logind",
                text: "session 1 ended"
            })
        ));
    }

    /// Phase 7.7 Task 7, fix round 1 (review I1): the shadow case of `cgreet smash` proves
    /// that a page a program wrote is never run only if the step can tell the two ends
    /// apart. The program writes `mov $42, %eax; ret` into its private page and calls it:
    /// a page that cannot be run gives the kernel's kill line and status 137; one that can
    /// gives status 42 and no kill line. The script, walked over each log: the first
    /// passes; any status under 137 fails at the line that reports it (not by the boot's
    /// time running out); 137 without a kill line, or a kill with another status, never
    /// completes.
    #[test]
    fn the_shadow_step_tells_a_kill_from_a_page_that_ran() {
        let open = FUDE_LIBS
            .iter()
            .position(|step| {
                matches!(
                    step,
                    qemu::Step::Allow {
                        tag: "",
                        text: KILLED
                    }
                )
            })
            .expect("the kill window");
        // Up to the `cgreet` that runs after the window, `FUDE_LIBS`' last step (phase 7.7
        // Task 8's steps and `cother` follow it in `FUDE_SUDO` since phase 7.6 Task 8).
        let after = FUDE_LIBS
            .iter()
            .position(|step| {
                matches!(
                    step,
                    qemu::Step::Expect {
                        tag: "checker",
                        text: "g10.out: cgreet: first 5 uid 1002"
                    }
                )
            })
            .expect("the cgreet after the window");
        let steps = &FUDE_LIBS[open..=after];
        let fail_on = fude_fail_on(FUDE_LIBS);
        let kill = " 39.189  user     cgreet: killed by #PF page fault at 0x2090a7f0a2f2, cr2 0x2090a7f0a2f2";
        let out = |what: &str, code: u32| format!(" 39.420  checker  k.out: {what} {code}");
        let first = [
            kill.to_string(),
            kill.to_string(),
            kill.to_string(),
            out("relro", 137),
            out("librelro", 137),
            out("text", 137),
        ];
        let after = " 40.497  checker  g10.out: cgreet: first 5 uid 1002".to_string();
        // What the program prints once its six bytes are in the page, before it calls them.
        let written = " 39.419  checker  s.out: cgreet: shadow written".to_string();
        let run = |last: &[String]| {
            let lines: Vec<&str> = first.iter().chain(last).map(String::as_str).collect();
            qemu::replay(steps, &fail_on, &lines)
        };
        // Written, then killed at the call: the step passes, and the script with it.
        // `checker` reports the two files in its own order.
        assert_eq!(
            run(&[
                kill.to_string(),
                written.clone(),
                out("shadow", 137),
                after.clone()
            ]),
            Ok(true)
        );
        assert_eq!(
            run(&[
                kill.to_string(),
                out("shadow", 137),
                written.clone(),
                after.clone()
            ]),
            Ok(true)
        );
        // (The kill line always comes first: the kernel logs it at the fault, and the shell
        // writes the status only once the process is gone.)
        // The written page ran: 42, and no kill. Failed at that line.
        for code in [42, 0, 1, 136] {
            let failed = run(&[written.clone(), out("shadow", code), after.clone()]);
            let why = failed.expect_err("a page that ran");
            assert!(
                why.contains(&format!("{code} is under 137")) && why.contains("k.out: shadow"),
                "{why}"
            );
        }
        // A kill with another status, the status without a kill, and a kill before the
        // bytes were written (the write itself faulting): never done.
        assert_eq!(
            run(&[
                kill.to_string(),
                written.clone(),
                out("shadow", 139),
                after.clone()
            ]),
            Ok(false)
        );
        assert_eq!(
            run(&[written.clone(), out("shadow", 137), after.clone()]),
            Ok(false)
        );
        assert_eq!(
            run(&[kill.to_string(), out("shadow", 137), after.clone()]),
            Ok(false)
        );
        // A kill line outside the window fails the boot as before.
        let late = run(&[
            kill.to_string(),
            written.clone(),
            out("shadow", 137),
            after.clone(),
            kill.to_string(),
        ]);
        assert!(
            late.expect_err("a kill after the window")
                .contains("forbidden")
        );
    }

    /// Phase 7.7 Task 8 (invariant A8): the broker's three locks' steps (`fude-sudo`'s since
    /// phase 7.6 Task 8) tell a closed window from an open one. The script from the first `sudo` line
    /// on, walked over logs: the log of a system with the three locks passes; each line a
    /// missing lock would give instead leaves the script waiting (the boot then fails by its
    /// time), and no line is met by another file's (`s1.out` and `s10.out`, uid 0 and uid
    /// 1002). Every `sudo` waits for the admin box before the password is typed.
    #[test]
    fn fude_libs_tells_the_locks_from_the_window() {
        // Phase 7.6 Task 8: those steps are `fude-sudo`'s now.
        let first = FUDE_SUDO
            .iter()
            .position(|step| matches!(step, qemu::Step::Type(text) if text.contains("sudo")))
            .expect("the first sudo line");
        let steps = &FUDE_SUDO[first..];
        let fail_on = fude_fail_on(FUDE_SUDO);
        let boxed = " 50.000  dispd    prompt on 2 for run cgreet as root";
        let granted = " 51.000  privd    run-as-root cgreet for shelltest: granted (password)";
        let o1_err = format!(" 61.000  checker  o1e.out: cother: {OTHER_LINKER_REFUSED}");
        let good = [
            boxed,
            granted,
            " 51.500  checker  s1.out: cgreet: first 5 uid 0",
            boxed,
            granted,
            " 53.500  checker  s2.out: cgreet: first 5 uid 0",
            " 55.000  checker  s3.out: cgreet: first 5 uid 1002",
            " 55.000  checker  s4.out: cgreet: preloaded 5 uid 1002",
            " 55.200  checker  s6.out: cgreet: second 5 uid 1002",
            " 55.200  checker  s7.out: cgreet: first 5 uid 1002",
            " 55.400  checker  s8.out: cgreet: load /alt/libshout.so: preloaded",
            " 55.400  checker  s8.out: cgreet: load /sys/lib/libshout.so: Error loading shared library /sys/lib/libshout.so: No such file or directory",
            " 55.400  checker  s8.out: exit 1",
            " 55.400  checker  s9.out: cgreet: load /alt/libshout.so: Error loading shared library /alt/libshout.so: Permission denied",
            " 55.400  checker  s9.out: cgreet: load /sys/lib/libshout.so: preloaded",
            " 55.400  checker  s9.out: exit 1",
            " 57.000  checker  s5.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)",
            " 57.000  checker  s5.out: Error relocating /bin/cgreet: greet_name: symbol not found",
            " 57.000  checker  s5.out: exit 127",
            boxed,
            granted,
            " 60.000  checker  s10.out: cgreet: first 5 uid 0",
            // Phase 7.7 Task 9: what `cother`'s step waits for, after the locks'.
            o1_err.as_str(),
            " 61.000  checker  o1.out: 126",
            // Phase 7.6 Task 1: the `sudo` view and environment.
            " 62.000  dispd    prompt on 2",
            " 63.000  privd    run-as-root fude for shelltest: granted (password)",
            " 63.400  checker  s11.out: uid=0(root) gid=0(root) groups=0(root)",
            " 64.000  dispd    prompt on 2",
            " 65.000  privd    run-as-root cat for shelltest: granted (password)",
            " 65.400  checker  s12.out: real",
            " 66.000  dispd    prompt on 2",
            " 67.000  privd    run-as-root fude for shelltest: granted (password)",
            " 67.400  checker  s13.out: uid=0(root) gid=0(root) groups=0(root)",
            " 68.000  dispd    prompt on 2",
            " 69.000  privd    run-as-root fude for shelltest: granted (password)",
            " 71.000  checker  s14.out: /home/root",
            " 71.200  checker  s14s.out: 0",
            " 72.000  dispd    prompt on 2",
            " 73.000  privd    run-as-root ls for shelltest: granted (password)",
            " 73.400  checker  s15.out: ls: .: permission denied",
            " 73.400  checker  s15.out: 1",
        ];
        assert_eq!(qemu::replay(steps, &fail_on, &good), Ok(true));
        // What an open window writes instead, a line at a time.
        let open: &[(&str, &str)] = &[
            // `LD_*` honoured by a root program.
            (
                "s1.out: cgreet: first 5 uid 0",
                "s1.out: cgreet: preloaded 5 uid 0",
            ),
            (
                "s2.out: cgreet: first 5 uid 0",
                "s2.out: cgreet: second 5 uid 0",
            ),
            // Not started as root at all.
            (
                "s1.out: cgreet: first 5 uid 0",
                "s1.out: cgreet: first 5 uid 1002",
            ),
            // The mark does nothing.
            (
                "s3.out: cgreet: first 5 uid 1002",
                "s3.out: cgreet: preloaded 5 uid 1002",
            ),
            // The mark set where it was not asked for.
            (
                "s4.out: cgreet: preloaded 5 uid 1002",
                "s4.out: cgreet: first 5 uid 1002",
            ),
            // The made view does not show another library (the control proves nothing).
            (
                "s6.out: cgreet: second 5 uid 1002",
                "s6.out: cgreet: first 5 uid 1002",
            ),
            // `sys` is not used: the view chooses a marked program's library.
            (
                "s7.out: cgreet: first 5 uid 1002",
                "s7.out: cgreet: second 5 uid 1002",
            ),
            (
                "s10.out: cgreet: first 5 uid 0",
                "s10.out: cgreet: second 5 uid 0",
            ),
            // A file opened through the view gives a marked program code.
            (
                "s9.out: cgreet: load /alt/libshout.so: Error loading shared library /alt/libshout.so: Permission denied",
                "s9.out: cgreet: load /alt/libshout.so: preloaded",
            ),
            // A marked program without `sys` falls back to its view.
            ("s5.out: exit 127", "s5.out: cgreet: first 5 uid 1002"),
            ("s5.out: exit 127", "s5.out: exit 1"),
        ];
        for (closed, opened) in open {
            let lines: Vec<String> = good
                .iter()
                .map(|line| line.replace(closed, opened))
                .collect();
            assert!(lines.iter().any(|line| line.contains(opened)), "{closed}");
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            assert_eq!(qemu::replay(steps, &fail_on, &lines), Ok(false), "{opened}");
        }
        // Each `sudo` is typed, then the box is waited for, then the password is typed.
        let sudos: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| {
                matches!(step, qemu::Step::Type(text)
                    if text.contains("sudo") && *text != "sumi-test-password\n")
            })
            .map(|(at, _)| at)
            .collect();
        assert_eq!(sudos.len(), 8);
        for at in sudos {
            assert!(
                matches!(
                    steps[at + 1..at + 3],
                    [
                        qemu::Step::Expect {
                            tag: "dispd",
                            text: "prompt on 2"
                        },
                        qemu::Step::Type("sumi-test-password\n")
                    ]
                ),
                "{:?}",
                steps[at]
            );
        }
        // Phase 7.6 Task 1: with the asker's view or environment reaching root, the steps
        // fail at once on the line that shows it (a `Forbid`), or never complete.
        let forbidden: &[(&str, &str)] = &[
            // s11: the made view's `/bin/id`.
            (
                "s11.out: uid=0(root) gid=0(root) groups=0(root)",
                "s11.out: fake: /bin/id",
            ),
            // s12: the made view's `/tmp/x`.
            ("s12.out: real", "s12.out: made"),
            // s13: the asker's `PATH`.
            (
                "s13.out: uid=0(root) gid=0(root) groups=0(root)",
                "s13.out: fake: /tmp/p/id",
            ),
            // s14: the asker's `HOME`, whose init file a root Fude ran.
            ("s14.out: /home/root", "s14f.out: fake"),
        ];
        for (closed, opened) in forbidden {
            let lines: Vec<String> = good
                .iter()
                .map(|line| line.replace(closed, opened))
                .collect();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            let failed = qemu::replay(steps, &fail_on, &lines).expect_err(opened);
            assert!(failed.contains("forbidden"), "{opened}: {failed}");
        }
        // s14's other half, and s15's: the asker's `HOME` kept, or a listing where root
        // cannot read: never done.
        for (closed, opened) in [
            ("s14.out: /home/root", "s14.out: /tmp/h"),
            ("s15.out: ls: .: permission denied", "s15.out: bin"),
            ("s15.out: 1", "s15.out: 0"),
        ] {
            let lines: Vec<String> = good
                .iter()
                .map(|line| line.replace(closed, opened))
                .collect();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            assert_eq!(qemu::replay(steps, &fail_on, &lines), Ok(false), "{opened}");
        }
        // One exit code for the marked start without `sys`, and only that one.
        assert_eq!(GREET_NO_IMAGE.matches("Permission denied").count(), 1);
        assert!(steps.iter().any(|step| matches!(
            step,
            qemu::Step::Expect {
                tag: "checker",
                text: "s5.out: exit 127"
            }
        )));
    }

    /// Phase 7.8 Task 5: `fude-code`, the seventh fude boot, is a fude boot like
    /// the others (on the login image, with their login and logout, failing on their lines),
    /// so every check of the boots' scripts in this file runs over it too. It allows nothing
    /// of the fail-on list: the kill line fails it anywhere. Its overwrite step waits for
    /// `cwait`'s first line before the overwrite is typed (pre-flight A3), and the two lines
    /// are matched in order, after the commands that make them.
    #[test]
    fn fude_code_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[6];
        assert_eq!(name, "fude-code");
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|step| format!("{step:?}")).collect()
        };
        assert_eq!(text(lines), text(FUDE_CODE));
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        assert!(
            text(&script).starts_with(&text(FUDE_LOGIN))
                && text(&script).ends_with(&text(FUDE_LOGOUT))
        );
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        assert_eq!(fude_fail_on(lines), fail_on(FUDE_BOOT_FAIL_ON));
        assert!(fude_fail_on(lines).contains(&("", KILLED)));
        // The overwrite: `one` is met, then the overwrite and `go` are typed, then `two`.
        let at = |wanted: &qemu::Step| {
            lines
                .iter()
                .position(|step| format!("{step:?}") == format!("{wanted:?}"))
                .unwrap_or_else(|| panic!("{wanted:?}"))
        };
        let one = at(&qemu::Step::Expect {
            tag: "checker",
            text: "x4.out: cwait: one",
        });
        let overwrite = at(&qemu::Step::Type("cp /bin/chello w; touch go; wait\n"));
        let two = at(&qemu::Step::Expect {
            tag: "checker",
            text: "x4.out: cwait: two",
        });
        assert!(one < overwrite && overwrite < two);
        assert_eq!(overwrite, one + 1);
        assert!(matches!(lines[one - 1], qemu::Step::Type(t) if t.ends_with("&\n")));
        // Every result it waits for is `checker`'s, and every refusal's line is pinned whole.
        for step in lines {
            if let qemu::Step::Expect { tag, .. } | qemu::Step::SeenAfter { tag, .. } = step {
                assert_eq!(*tag, "checker");
            }
        }
        for line in [
            CODE_NOT_EXECUTABLE,
            CODE_TOO_SHORT,
            CODE_NOT_FOR_ROOT,
            LIBRARY_NOT_EXECUTABLE,
            DLOPEN_NOT_EXECUTABLE,
        ] {
            assert!(
                line.len() <= 128,
                "{line}: checker cuts a line at 128 bytes"
            );
        }
    }

    /// The steps of `lines` as text, to compare scripts by.
    fn steps_text(steps: &[qemu::Step]) -> Vec<String> {
        steps.iter().map(|step| format!("{step:?}")).collect()
    }

    /// Phase 10 stage 3 Task 14: the `login-persist` boots' scripts differ in the lines on the
    /// accounts and homes only: the second boot sees five users and six groups and makes no
    /// home, the first the fixture's four and five, and makes the four homes.
    #[test]
    fn login_persist_scripts_differ_in_the_seen_lines() {
        let first = steps_text(&login_persist_boot_script(false));
        let second = steps_text(&login_persist_boot_script(true));
        let has = |script: &[String], text: &str| script.iter().any(|s| s.contains(text));
        let text = "5 users, 6 groups (from storage)";
        assert!(has(&second, text) && !has(&first, text), "{text}");
        for text in ["4 users, 5 groups (from storage)", "homes made: 4"] {
            assert!(has(&first, text) && !has(&second, text), "{text}");
        }
        // Boot 1 waits a commit interval and ends on a monitor command; boot 2 does not.
        assert!(has(&first, "Pause(6000)") && !has(&second, "Pause(6000)"));
        for second in [false, true] {
            let fail = login_persist_fail_on(second);
            assert!(fail.contains(&("privd", "failed (")));
            assert!(fail.contains(&("kurafsd", " failed: ")));
            assert!(fail.contains(&("init", "kurafsd ended")));
            // Only the second boot fails on a home made: the first makes the fixture's four.
            assert_eq!(fail.contains(&("kurafsd", "homes made")), second);
        }
        // A pre-prompt BUSY is neither a grant nor the expected missing
        // second target. Both final outcomes must still be observed.
        for outcome in ["granted (password)", "no eligible target"] {
            let line = format!("kura.clean approved cleanup for shelltest: {outcome}");
            assert!(has(&first, &line) && !has(&second, &line), "{line}");
        }
        // K9's step proves `/var/private` is there and empty (the final review's D): `p3.out`
        // is `0` only when `ls -a` ran and listed nothing; a missing directory or a refused
        // `sudo` writes `ls-failed`.
        let k9 = "sudo ls -a /var/private > /tmp/p3.ls && cat /tmp/p3.ls | wc -l > /tmp/p3.out \
                  || echo ls-failed > /tmp/p3.out";
        assert!(has(&first, k9) && !has(&second, k9));
        assert!(has(&first, "p3.out: 0"));
    }

    /// Whether `step` forbids the kill line (`Some(false)`), allows it (`Some(true)`), or
    /// neither.
    fn kill_step(step: &qemu::Step) -> Option<bool> {
        match *step {
            qemu::Step::Forbid {
                tag: "",
                text: KILLED,
            } => Some(false),
            qemu::Step::Allow {
                tag: "",
                text: KILLED,
            } => Some(true),
            _ => None,
        }
    }

    /// Phase 7.8 Task 10 (ruling 78-B7, 78-B8): `fude-tcc`, the eighth fude boot, is a fude
    /// boot like the others (on the login image, with their login and logout, failing on
    /// their lines), so every check of the boots' scripts in this file runs over it too. It
    /// allows the kill line only around `t10`'s one crash, the program `relro.c` makes, and
    /// forbids `relro: stored` from before that line is typed. Its overwrite step waits for
    /// `wait.c`'s first line before the overwrite is typed (pre-flight A3).
    #[test]
    fn fude_tcc_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[7];
        assert_eq!(name, "fude-tcc");
        assert_eq!(steps_text(lines), steps_text(FUDE_TCC));
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        // Its first step, which forbids the kill line, stands before the login.
        assert!(
            steps_text(&script[1..]).starts_with(&steps_text(FUDE_LOGIN))
                && steps_text(&script).ends_with(&steps_text(FUDE_LOGOUT))
        );
        assert_eq!(kill_step(&script[0]), Some(false));
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        let all = fail_on(FUDE_BOOT_FAIL_ON);
        let kept: Vec<_> = all.iter().copied().filter(|&(_, t)| t != KILLED).collect();
        assert_eq!(fude_fail_on(lines), kept);
        // The window: forbidden first (before the login), allowed once, forbidden again; one
        // line typed inside it, the crash's, and its kill line and code waited for there.
        let kill = kill_step;
        assert_eq!(kill(&lines[0]), Some(false));
        let windows: Vec<bool> = lines.iter().filter_map(kill).collect();
        assert_eq!(windows, [false, true, false]);
        let open = lines.iter().position(|s| kill(s) == Some(true)).unwrap();
        let shut = lines.iter().rposition(|s| kill(s) == Some(false)).unwrap();
        assert_eq!(
            steps_text(&lines[open + 1..shut]),
            steps_text(&[
                qemu::Step::Type(
                    "tcc -o k /sys/share/test/tcc/relro.c; ./k > t10.out; echo $? > t10s.out\n",
                ),
                qemu::Step::SeenAfter {
                    tag: "checker",
                    text: "t10.out: relro: storing",
                },
                qemu::Step::Expect {
                    tag: "user",
                    text: TCC_RELRO_KILLED,
                },
                qemu::Step::Expect {
                    tag: "checker",
                    text: "t10s.out: 137",
                },
            ])
        );
        let stored = lines
            .iter()
            .position(|step| {
                matches!(
                    *step,
                    qemu::Step::Forbid {
                        tag: "checker",
                        text: "t10.out: relro: stored"
                    }
                )
            })
            .expect("relro: stored is forbidden");
        assert!(stored < open);
        // The overwrite: `one` is met, then the overwrite and `go` are typed, then `two`.
        let at = |wanted: &qemu::Step| {
            lines
                .iter()
                .position(|step| format!("{step:?}") == format!("{wanted:?}"))
                .unwrap_or_else(|| panic!("{wanted:?}"))
        };
        let one = at(&qemu::Step::Expect {
            tag: "checker",
            text: "t9.out: cwait: one",
        });
        let overwrite = at(&qemu::Step::Type("cp h w; touch go; wait\n"));
        let two = at(&qemu::Step::Expect {
            tag: "checker",
            text: "t9.out: cwait: two",
        });
        assert_eq!(overwrite, one + 1);
        assert!(overwrite < two);
        assert!(matches!(lines[one - 1], qemu::Step::Type(t) if t.ends_with("&\n")));
        // The texts it pins are whole lines `checker` can show (it cuts at 128 bytes), and the
        // refusal of `-run` is TCC's text that xtask's own check looks for.
        for line in [TCC_BAD_LINE, TCC_NOT_EXECUTABLE, TCC_RUN_REFUSED] {
            assert!(line.len() <= 128, "{line}");
        }
        assert!(TCC_RUN_REFUSED.ends_with(tcc::RUN_REFUSED));
        assert!(TCC_BAD_LINE.contains("bad.c:3: error:"));
        // The status pins of 1 are whole: `checker`'s line for 126, 127 or 137 does not meet
        // them (Task 10's review, m3).
        for (file, pin) in [("t6", "t6.out: 1."), ("t12", "t12.out: 1.")] {
            assert!(
                lines.iter().any(|step| matches!(
                    *step,
                    qemu::Step::Expect { tag: "checker", text } | qemu::Step::SeenAfter { tag: "checker", text }
                        if text == pin
                )),
                "{pin}"
            );
            assert!(
                lines.iter().any(|step| matches!(*step, qemu::Step::Type(t)
                    if t.contains(&format!("echo $?. > {file}.out")))),
                "{file}"
            );
            for status in [126, 127, 137] {
                assert!(!format!("{file}.out: {status}.").contains(pin), "{pin}");
            }
        }
    }

    /// Phase 7.8 Task 10 (ruling 78-B7, 78-B8): `fude-tcc-libs`, the ninth fude boot, is a
    /// fude boot like the others, allowing nothing of the fail-on list (it has no
    /// crash). Every result it waits for is `checker`'s.
    #[test]
    fn fude_tcc_libs_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[8];
        assert_eq!(name, "fude-tcc-libs");
        assert_eq!(steps_text(lines), steps_text(FUDE_TCC_LIBS));
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        assert!(
            steps_text(&script).starts_with(&steps_text(FUDE_LOGIN))
                && steps_text(&script).ends_with(&steps_text(FUDE_LOGOUT))
        );
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        assert_eq!(fude_fail_on(lines), fail_on(FUDE_BOOT_FAIL_ON));
        for step in lines {
            if let qemu::Step::Expect { tag, .. } | qemu::Step::SeenAfter { tag, .. } = step {
                assert_eq!(*tag, "checker");
            }
        }
        for line in [
            TCC_LIBRARY_NOT_FOUND,
            TCC_LIBRARY_NOT_EXECUTABLE,
            TCC_DLOPEN_NOT_EXECUTABLE,
        ] {
            assert!(line.len() <= 128, "{line}");
        }
    }

    /// Phase 7.8 Task 11 (ruling 78-B8): `fude-tcc-static`, the tenth fude boot and the last,
    /// is a fude boot like the others (on the login image, with their login and logout,
    /// failing on their lines), so every check of the boots' scripts in this file runs over
    /// it too. It allows the kill line only around `s5`'s and `s7`'s crashes, the static
    /// programs `relro.c` (read-only data, ruling 78-B4) and `relro_libc.c` (musl's
    /// `.data.rel.ro` in the RELRO run, patch 7) make, and forbids `relro: stored` and
    /// `relro_libc: stored` from before those lines are typed.
    #[test]
    fn fude_tcc_static_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[9];
        assert_eq!(name, "fude-tcc-static");
        assert_eq!(steps_text(lines), steps_text(FUDE_TCC_STATIC));
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        // Its first step, which forbids the kill line, stands before the login.
        assert!(
            steps_text(&script[1..]).starts_with(&steps_text(FUDE_LOGIN))
                && steps_text(&script).ends_with(&steps_text(FUDE_LOGOUT))
        );
        assert_eq!(kill_step(&script[0]), Some(false));
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        let all = fail_on(FUDE_BOOT_FAIL_ON);
        let kept: Vec<_> = all.iter().copied().filter(|&(_, t)| t != KILLED).collect();
        assert_eq!(fude_fail_on(lines), kept);
        // The window: forbidden first, allowed once, forbidden again; two lines typed inside
        // it, the crashes' (`s5`, read-only data; `s7`, the RELRO run, patch 7), and each
        // one's kill line and code waited for there.
        let windows: Vec<bool> = lines.iter().filter_map(kill_step).collect();
        assert_eq!(windows, [false, true, false]);
        let open = lines
            .iter()
            .position(|s| kill_step(s) == Some(true))
            .unwrap();
        let shut = lines
            .iter()
            .rposition(|s| kill_step(s) == Some(false))
            .unwrap();
        assert_eq!(
            steps_text(&lines[open + 1..shut]),
            steps_text(&[
                qemu::Step::Type(
                    "tcc -static -o ks /sys/share/test/tcc/relro.c; ./ks > s5.out; echo $? > s5s.out\n",
                ),
                qemu::Step::SeenAfter {
                    tag: "checker",
                    text: "s5.out: relro: storing",
                },
                qemu::Step::Expect {
                    tag: "user",
                    text: TCC_STATIC_STORE_KILLED,
                },
                qemu::Step::Expect {
                    tag: "checker",
                    text: "s5s.out: 137",
                },
                qemu::Step::Type(
                    "tcc -static -o rl /sys/share/test/tcc/relro_libc.c; ./rl > s7.out; echo $? > s7s.out\n",
                ),
                qemu::Step::SeenAfter {
                    tag: "checker",
                    text: "s7.out: relro_libc: storing",
                },
                qemu::Step::Expect {
                    tag: "user",
                    text: TCC_STATIC_LIBC_STORE_KILLED,
                },
                qemu::Step::Expect {
                    tag: "checker",
                    text: "s7s.out: 137",
                },
            ])
        );
        for forbidden in ["s5.out: relro: stored", "s7.out: relro_libc: stored"] {
            let stored = lines
                .iter()
                .position(|step| {
                    matches!(
                        *step,
                        qemu::Step::Forbid { tag: "checker", text } if text == forbidden
                    )
                })
                .expect(forbidden);
            assert!(stored < open, "{forbidden}");
        }
        // Every program it links is static but `md`, the dynamic `-lm` one; and the
        // checker passes the static hello as a fixed-address file.
        let typed: Vec<&str> = lines
            .iter()
            .filter_map(|step| match step {
                qemu::Step::Type(text) => Some(*text),
                _ => None,
            })
            .collect();
        let links: Vec<&str> = typed
            .iter()
            .flat_map(|t| t.split("; "))
            .filter(|c| c.starts_with("tcc ") && !c.starts_with("tcc -c") && !c.contains("-ar"))
            .collect();
        assert_eq!(links.len(), 6, "{links:?}");
        for link in &links {
            assert_eq!(link.contains("-static"), !link.contains(" md "), "{link}");
        }
        assert!(typed.contains(&"elfcheck static /tmp/hs > s6.out\n"));
        // The kill lines it pins are the kernel's for the programs named `ks` and `rl`, not
        // `k`'s.
        assert!(TCC_STATIC_STORE_KILLED.starts_with("ks: "));
        assert!(TCC_STATIC_STORE_KILLED.ends_with(&TCC_RELRO_KILLED[1..]));
        assert!(TCC_STATIC_LIBC_STORE_KILLED.starts_with("rl: "));
        assert!(TCC_STATIC_LIBC_STORE_KILLED.ends_with(&TCC_RELRO_KILLED[1..]));
    }

    /// Phase 7.7 Task 6: `fude-libs`, the sixth fude boot, is a fude boot like the others (on
    /// the login image, with their login and logout, failing on their lines, allowing none),
    /// so every check of the boots' scripts in this file runs over it too. It runs the same
    /// C program twice, linked against `libc.so` and static, and `libc.so` itself as a
    /// command.
    #[test]
    fn fude_libs_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[5];
        assert_eq!(name, "fude-libs");
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|step| format!("{step:?}")).collect()
        };
        assert_eq!(text(lines), text(FUDE_LIBS));
        // The others keep their order (the boots' places and times are told by name).
        let names: Vec<&str> = FUDE_BOOTS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "fude",
                "fude-pipes",
                "fude-start",
                "fude-term",
                "fude-editor",
                "fude-libs",
                "fude-code",
                "fude-tcc",
                "fude-tcc-libs",
                "fude-tcc-static",
                "fude-kibi",
                "fude-tools",
                "fude-jobs",
                "fude-keys",
                "fude-views",
                "fude-stacks",
                "fude-nested",
                "fude-sudo",
                "fude-ps",
                "fude-wait",
                "fude-usr",
                "fude-net",
                "fude-ls"
            ]
        );
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        // Its first step forbids the kill line from before the login on (Task 7).
        assert!(
            text(&script[1..]).starts_with(&text(FUDE_LOGIN))
                && text(&script).ends_with(&text(FUDE_LOGOUT))
        );
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        // Phase 7.7 Task 7: it allows the kill line, around `cgreet smash` alone, and
        // forbids it everywhere else itself, from before the login on.
        let all = fail_on(FUDE_BOOT_FAIL_ON);
        let kept: Vec<_> = all.iter().copied().filter(|&(_, t)| t != KILLED).collect();
        assert_eq!(fude_fail_on(lines), kept);
        assert_eq!(kept.len() + 1, all.len());
        let kill = |step: &qemu::Step| match *step {
            qemu::Step::Forbid {
                tag: "",
                text: KILLED,
            } => Some(false),
            qemu::Step::Allow {
                tag: "",
                text: KILLED,
            } => Some(true),
            _ => None,
        };
        assert_eq!(kill(&lines[0]), Some(false));
        assert_eq!(kill(&script[0]), Some(false));
        let windows: Vec<bool> = lines.iter().filter_map(kill).collect();
        assert_eq!(windows, [false, true, false]);
        // Inside the window: two typed lines, and a kill line for each of the four crashes.
        // The last one's is waited for after its line is typed, in any order with its
        // exit code (fix round 1: the code is the ordered step, so a wrong one fails the
        // boot when it is read).
        let open = lines.iter().position(|s| kill(s) == Some(true)).unwrap();
        let shut = lines.iter().rposition(|s| kill(s) == Some(false)).unwrap();
        let inside = &lines[open + 1..shut];
        let typed_inside: Vec<&str> = inside
            .iter()
            .filter_map(|step| match step {
                qemu::Step::Type(text) => Some(*text),
                _ => None,
            })
            .collect();
        assert_eq!(
            typed_inside,
            [
                "for w in relro librelro text; do cgreet smash $w; echo $w $? >> k.out; done\n",
                "cgreet smash shadow > s.out; echo shadow $? >> k.out\n",
            ]
        );
        let shadow = inside
            .iter()
            .rposition(|step| matches!(step, qemu::Step::Type(_)))
            .unwrap();
        let kills = |steps: &[qemu::Step]| {
            steps
                .iter()
                .filter(|step| {
                    matches!(
                        step,
                        qemu::Step::Expect { tag: "user", text }
                        | qemu::Step::SeenAfter { tag: "user", text } if *text == GREET_KILLED
                    )
                })
                .count()
        };
        assert_eq!(kills(&inside[..shadow]), 3);
        assert_eq!(kills(&inside[shadow..]), 1);
        assert_eq!(GREET_KILLED, "cgreet: killed by #PF page fault at 0x");
        for what in ["relro", "librelro", "text", "shadow"] {
            let line = format!("k.out: {what} 137");
            assert!(
                inside.iter().any(|step| matches!(
                    step,
                    qemu::Step::Seen { tag: "checker", text }
                    | qemu::Step::Expect { tag: "checker", text } if *text == line
                )),
                "{line}"
            );
        }
        // The shadow case's exit code is read as a number, the step the script stands at
        // once its line is typed: any code under 137 fails the boot at that line.
        assert!(matches!(
            inside[shadow + 1..],
            [
                qemu::Step::SeenAfter { tag: "user", .. },
                qemu::Step::Seen {
                    tag: "checker",
                    text: "s.out: cgreet: shadow written"
                },
                qemu::Step::Seen {
                    tag: "checker",
                    text: "k.out: shadow 137"
                },
                qemu::Step::ExpectAtLeast {
                    tag: "checker",
                    text: "k.out: shadow ",
                    min: 137,
                    warn: None
                }
            ]
        ));
        // A `cgreet` runs after the window: the library is what it was.
        assert!(matches!(
            lines[shut + 1..shut + 3],
            [
                qemu::Step::Type("cgreet > g10.out\n"),
                qemu::Step::Expect {
                    tag: "checker",
                    text: "g10.out: cgreet: first 5 uid 1002"
                }
            ]
        ));
        // Phase 7.6 Task 8: the `sudo` steps are `fude-sudo`'s, after its `cd /tmp`: read on
        // as one list.
        assert!(matches!(
            FUDE_SUDO[..2],
            [
                qemu::Step::Type("cd /tmp; pwd > s0.out\n"),
                qemu::Step::Expect {
                    tag: "checker",
                    text: "s0.out: /tmp"
                }
            ]
        ));
        let whole: Vec<qemu::Step> = lines.iter().chain(&FUDE_SUDO[2..]).copied().collect();
        // `cother`'s refusal (phase 7.7 Task 9) comes after Task 8's locks, and the `sudo`
        // view's steps (phase 7.6 Task 1) after it, from their two `Forbid`s on.
        let task1 = whole
            .iter()
            .position(|step| {
                matches!(
                    step,
                    qemu::Step::Forbid {
                        tag: "checker",
                        text: "fake"
                    }
                )
            })
            .expect("the sudo view's steps");
        assert!(matches!(
            whole[task1 - 3..task1],
            [
                qemu::Step::Type("/sys/share/test/cother 2> /tmp/o1e.out; echo $? > /tmp/o1.out\n"),
                qemu::Step::SeenAfter {
                    tag: "checker",
                    text: OTHER_LINKER_REFUSED
                },
                qemu::Step::Expect {
                    tag: "checker",
                    text: "o1.out: 126"
                }
            ]
        ));
        // What it types, and the line of `checker` each waits for.
        let typed: Vec<&str> = whole
            .iter()
            .filter_map(|step| match step {
                qemu::Step::Type(text) => Some(*text),
                _ => None,
            })
            .collect();
        assert_eq!(
            typed,
            [
                "wc -c < /bin/chello > /tmp/d0.out\n",
                "chello one > /tmp/d1.out\n",
                "chello-static one > /tmp/d2.out\n",
                "/sys/lib/libc.so 2> /tmp/d3e.out; echo $? > /tmp/d3.out\n",
                "cd /tmp; cgreet > g1.out\n",
                "cgreet dlopen > g3.out\n",
                "LD_LIBRARY_PATH=/sys/lib/second cgreet > g4.out\n",
                "LD_PRELOAD=/sys/lib/libshout.so cgreet > g5.out\n",
                "cp /sys/lib/libshout.so x.so; wc -c < x.so > g6l.out\n",
                "LD_PRELOAD=/tmp/x.so cgreet > g6.out 2> g6.err; echo $? >> g6.out\n",
                "only /tmp -- cgreet > g7.out\n",
                "cp /sys/lib/libgreet.so .; LD_LIBRARY_PATH=/tmp cgreet 2> g8e.out; echo $? > g8.out\n",
                "cgreet text > g9.out\n",
                "for w in relro librelro text; do cgreet smash $w; echo $w $? >> k.out; done\n",
                "cgreet smash shadow > s.out; echo shadow $? >> k.out\n",
                "cgreet > g10.out\n",
                "LD_PRELOAD=/sys/lib/libshout.so sudo cgreet > /tmp/s1.out\n",
                "sumi-test-password\n",
                "LD_LIBRARY_PATH=/sys/lib/second sudo cgreet > /tmp/s2.out\n",
                "sumi-test-password\n",
                "stacktest secure\n",
                "stacktest secure-nosys\n",
                "stacktest secure-sudo\n",
                "sumi-test-password\n",
                "/sys/share/test/cother 2> /tmp/o1e.out; echo $? > /tmp/o1.out\n",
                // Phase 7.6 Task 1: the `sudo` view and environment (s11 to s15).
                "stacktest sudo-view-id\n",
                "sumi-test-password\n",
                "stacktest sudo-view-file\n",
                "sumi-test-password\n",
                "PATH=/tmp/p:/bin sudo fude -c id > s13.out\n",
                "sumi-test-password\n",
                "HOME=/tmp/h sudo fude; echo $? > s14s.out\n",
                "sumi-test-password\n",
                "echo $HOME > s14.out; exit\n",
                "cd ~; sudo ls > /tmp/s15.out 2>&1; echo $? >> /tmp/s15.out; cd /tmp\n",
                "sumi-test-password\n",
            ]
        );
        let expected: Vec<&str> = whole
            .iter()
            .filter_map(|step| match step {
                qemu::Step::Expect {
                    tag: "checker",
                    text,
                }
                | qemu::Step::SeenAfter {
                    tag: "checker",
                    text,
                } => Some(*text),
                _ => None,
            })
            .collect();
        assert_eq!(
            expected,
            [
                "d1.out: chello  argc 2 argv[1] one tls 9",
                "d2.out: chello  argc 2 argv[1] one tls 9",
                "d3e.out: libc.so: run a program, not the library",
                "d3.out: 126",
                "g1.out: cgreet: first 5 uid 1002",
                "g3.out: cgreet: dlopen first same 1",
                "g4.out: cgreet: second 5 uid 1002",
                "g5.out: cgreet: preloaded 5 uid 1002",
                "g6.out: cgreet: first 5 uid 1002",
                "g6.out: 0",
                "g7.out: cgreet: first 5 uid 1002",
                "g8e.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)",
                "g8.out: 127",
                "g9.out: cgreet: text mprotect 13 13 13 13 fixed 22 22 shared 13 13 wx 13 13 still first",
                "k.out: text 137",
                "g10.out: cgreet: first 5 uid 1002",
                "s1.out: cgreet: first 5 uid 0",
                "s2.out: cgreet: first 5 uid 0",
                "s3.out: cgreet: first 5 uid 1002",
                "s4.out: cgreet: preloaded 5 uid 1002",
                "s6.out: cgreet: second 5 uid 1002",
                "s7.out: cgreet: first 5 uid 1002",
                "s8.out: cgreet: load /alt/libshout.so: preloaded",
                "s8.out: cgreet: load /sys/lib/libshout.so: Error loading shared library /sys/lib/libshout.so: No such file or directory",
                "s8.out: exit 1",
                "s9.out: cgreet: load /alt/libshout.so: Error loading shared library /alt/libshout.so: Permission denied",
                "s9.out: cgreet: load /sys/lib/libshout.so: preloaded",
                "s9.out: exit 1",
                "s5.out: Error loading shared library libgreet.so: Permission denied (needed by /bin/cgreet)",
                "s5.out: exit 127",
                "s10.out: cgreet: first 5 uid 0",
                OTHER_LINKER_REFUSED,
                "o1.out: 126",
                SUDO_ID,
                "s12.out: real",
                "s13.out: uid=0(root)",
                "s14.out: /home/root",
                "s14s.out: 0",
                SUDO_HOME_REFUSED,
                SUDO_HOME_STATUS,
            ]
        );
        // The copy in `/tmp` must be there for `g6.out` to mean anything (A17).
        assert!(whole.iter().any(|step| matches!(
            step,
            qemu::Step::ExpectAtLeast {
                tag: "checker",
                text: "g6l.out: ",
                min: 1,
                warn: None
            }
        )));
        // `checker` reports `d3.out` and `d3e.out` in one pass, in its own order (the first
        // run met them the other way round and waited out its time): the exit code is the
        // ordered step, the line may come before or after it. The same for `g8.out` and
        // `g8e.out` (Task 7).
        for code in ["d3.out: 126", "g8.out: 127", "o1.out: 126"] {
            let at = whole
                .iter()
                .position(|step| matches!(step, qemu::Step::Expect { text, .. } if *text == code))
                .unwrap_or_else(|| panic!("{code}"));
            assert!(
                matches!(whole[at - 1], qemu::Step::SeenAfter { .. }),
                "{code}"
            );
        }
        // The dynamic program's file holds no C library: at most four pages.
        assert!(whole.iter().any(|step| matches!(
            step,
            qemu::Step::ExpectAtMost {
                tag: "checker",
                text: "d0.out:",
                max: DYNAMIC_CHELLO_MAX,
                warn: None,
            }
        )));
        assert_eq!(DYNAMIC_CHELLO_MAX, 16384);
        // Both programs are in the login image, and the dynamic one is `chello`.
        let bin = user::bin_names(image::Ramdisk::Login);
        assert!(
            bin.contains(&"chello") && bin.contains(&"chello-static"),
            "{bin:?}"
        );
    }

    /// Phase 7.6: `fude-kibi` is the seventh fude boot ([`FUDE_KIBI`]), and every `kibi`
    /// line gives kibi its time before keys are typed for it.
    #[test]
    fn fude_kibi_is_a_fude_boot() {
        let (name, lines) = FUDE_BOOTS[10];
        assert_eq!(name, "fude-kibi");
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|step| format!("{step:?}")).collect()
        };
        assert_eq!(text(lines), text(FUDE_KIBI));
        // Every line that starts kibi on the terminal is given its time before keys are typed
        // for it (the one with its input from a file types nothing for kibi).
        for (i, step) in FUDE_KIBI.iter().enumerate() {
            if let qemu::Step::Type(line) = step
                && line.starts_with("kibi ")
                && !line.contains(" < ")
            {
                assert!(
                    matches!(FUDE_KIBI[i + 1], qemu::Step::Pause(KIBI_UP)),
                    "step {}: {line:?}",
                    i + 1
                );
            }
        }
        // Each Review Focus line of the plan has its step.
        for text in [
            "e.out: abC",
            "c.out: xeditor kibi",
            "ro.out: ro 0",
            "ed.out: editor kibi",
        ] {
            assert!(
                FUDE_KIBI
                    .iter()
                    .any(|s| matches!(s, qemu::Step::Expect { text: t, .. } if *t == text)),
                "{text}"
            );
        }
    }

    /// Phase 7.6 Task 3: `fude-tools` is the last fude boot ([`FUDE_TOOLS`]); its first typed
    /// line is `cd /tmp` (pre-flight A19: `shelltest` starts in a home `checker` cannot read),
    /// every `.out` file it writes is a relative one that then lands in `/tmp`, and each of
    /// its steps (z1 to z7; Task 4c's p1 to p4) has the line it waits for.
    #[test]
    fn fude_tools_is_a_fude_boot() {
        let (name, lines) = FUDE_BOOTS[11];
        assert_eq!(name, "fude-tools");
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|step| format!("{step:?}")).collect()
        };
        assert_eq!(text(lines), text(FUDE_TOOLS));
        // Phase 7.6 Task 8: `ps` and the tool fixes are `fude-ps`'s, whose first line is
        // `cd /tmp` too.
        let ps_first = FUDE_PS.iter().find_map(|s| match s {
            qemu::Step::Type(line) => Some(*line),
            _ => None,
        });
        assert!(ps_first.is_some_and(|l| l.starts_with("cd /tmp; ")));
        let typed: Vec<&str> = FUDE_TOOLS
            .iter()
            .chain(FUDE_PS)
            .filter_map(|s| match s {
                qemu::Step::Type(line) => Some(*line),
                _ => None,
            })
            .collect();
        assert!(typed[0].starts_with("cd /tmp; "), "{:?}", typed[0]);
        assert!(typed.iter().all(|l| !l.contains("/tmp/")), "{typed:?}");
        for text in [
            "z1c.out: 1",
            "z2c.out: 1",
            "z3c.out: 1",
            "z4c.out: 1",
            "z5c.out: 1",
            "z6c.out: 1",
            // z7: the summer-name-only rule, in the C library and in `date -d`.
            "z7w.out: 13 CET",
            "z7d.out: 13 CET",
            "z7d.out: 14 CEST",
            // p1 to p4: `ps`.
            "p1c.out: 2",
            "/bin/sleep 5",
            "p3.out:   PID",
            "p4c.out: 1",
        ] {
            assert!(
                FUDE_TOOLS.iter().chain(FUDE_PS).any(|s| matches!(
                    s,
                    qemu::Step::Expect { tag: "checker", text: t } if *t == text
                )),
                "{text}"
            );
        }
        // z7s may come before or after z7w (ruling 76-T5b-z7): a `Seen`, not an `Expect`.
        assert!(FUDE_TOOLS.iter().any(|s| matches!(
            s,
            qemu::Step::Seen {
                tag: "checker",
                text: "z7s.out: 14 CEST"
            }
        )));
        // z6 compiles the C source the system image holds, and it is there.
        assert!(typed.iter().any(|l| l.contains("/sys/share/test/tcc/tz.c")));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(root.join(user::TEST_SOURCES).join("tz.c").is_file());
        // The boot is a fude boot in every way (types only after the dialogue, one line a
        // box, nothing before the last line's answer) and gains no kill window.
        let count = pipeline_count();
        fude_boot_types_what_it_can(name, &fude_boot_script(lines, &count));
        assert_eq!(fude_fail_on(lines), fail_on(FUDE_BOOT_FAIL_ON));
    }

    /// `fude-ps` waits for every one of the `cases` lines that `script` says when a case went
    /// right, in its order, in the file `out`, and runs it from where the image has it.
    fn waits_for_every_line(script: &str, out: &str, cases: usize) {
        let start = format!("{out}: ");
        let said = |line: &str| {
            let line = line.strip_prefix("echo '")?.strip_suffix('\'')?;
            Some(format!("{start}{line}"))
        };
        let said: Vec<String> = script.lines().filter_map(said).collect();
        let waits: Vec<&str> = FUDE_PS
            .iter()
            .filter_map(|step| match *step {
                qemu::Step::Expect {
                    tag: "checker",
                    text,
                } if text.starts_with(&start) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(waits, said);
        assert_eq!(said.len(), cases);
        // `checker` cuts what is longer.
        assert!(said.iter().all(|line| line.len() < 128));
        let run = FUDE_PS.iter().find_map(|step| match step {
            qemu::Step::Type(line) if line.contains(out) => Some(*line),
            _ => None,
        });
        let path = run
            .and_then(|line| line.strip_prefix("fude /sys/"))
            .and_then(|line| line.split(' ').next())
            .unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = user::test_sources(&root, image::Ramdisk::Login).unwrap();
        let (_, file) = files.iter().find(|(at, _)| at == path).unwrap();
        assert_eq!(file, script.as_bytes());
        // What the script says of a case that went wrong fails the boot.
        assert!(script.contains("    echo \"FAILED: $1\"\n"));
        assert!(fude_fail_on(FUDE_PS).contains(&("checker", "FAILED")));
    }

    #[test]
    fn fude_ps_waits_for_every_case_of_awk() {
        let script = include_str!("../../user/testprogs/files/awk.sh");
        waits_for_every_line(script, "k1.out", 6);
    }

    #[test]
    fn fude_ps_waits_for_every_case_of_mv() {
        let script = include_str!("../../user/testprogs/files/mv.sh");
        waits_for_every_line(script, "m1.out", 9);
        // It fills `/tmp`, which only this program does, and more than it leaves must not fit.
        let filler = include_str!("../../user-std/filler/src/main.rs");
        assert!(filler.contains("const LEAVE: u64 = 64 << 10;"));
        assert!(script.contains("while [ ${#big} -lt 131072 ]; do\n"));
    }

    /// The steps of `steps` before the first line typed that starts with `start`.
    fn steps_before<'a>(steps: &'a [qemu::Step<'a>], start: &str) -> &'a [qemu::Step<'a>] {
        let at = steps
            .iter()
            .position(|s| matches!(s, qemu::Step::Type(line) if line.starts_with(start)))
            .unwrap_or(steps.len());
        &steps[..at]
    }

    /// Phase 7.6 Task 5a: `fude-jobs`, the thirteenth fude boot, is a fude boot like the
    /// others, allowing nothing of the fail-on list. It starts with `cd /tmp` (pre-flight
    /// A19) and waits for `checker`'s lines of j1 and j2; the second `cat`'s line is typed
    /// only after the first's Ctrl+D, and j2's line while the sleep runs. Task 5b adds j4 to
    /// j7, each line typed after the one before it was answered.
    #[test]
    fn fude_jobs_is_a_fude_boot() {
        let (name, lines) = FUDE_BOOTS[12];
        assert_eq!(name, "fude-jobs");
        let text = |steps: &[qemu::Step]| -> Vec<String> {
            steps.iter().map(|step| format!("{step:?}")).collect()
        };
        assert_eq!(text(lines), text(FUDE_JOBS));
        // Phase 7.6 Task 8: from j8 on the steps are `fude-wait`'s, whose first line is
        // `cd /tmp` too.
        let wait_first = FUDE_WAIT.iter().find_map(|s| match s {
            qemu::Step::Type(line) => Some(*line),
            _ => None,
        });
        assert!(wait_first.is_some_and(|l| l.starts_with("cd /tmp; ")));
        let typed: Vec<&str> = FUDE_JOBS
            .iter()
            .chain(FUDE_WAIT)
            .filter_map(|s| match s {
                qemu::Step::Type(line) => Some(*line),
                _ => None,
            })
            .collect();
        assert!(typed[0].starts_with("cd /tmp; "), "{:?}", typed[0]);
        assert!(typed.iter().all(|l| !l.contains("/tmp/")), "{typed:?}");
        let expects: Vec<&str> = FUDE_JOBS
            .iter()
            .chain(FUDE_WAIT)
            .filter_map(|s| match s {
                qemu::Step::Expect {
                    tag: "checker",
                    text,
                }
                | qemu::Step::Await {
                    tag: "checker",
                    text,
                } => Some(*text),
                _ => None,
            })
            .collect();
        assert_eq!(
            expects,
            [
                "j0.out: go",
                "j1.out: one",
                "j1b.out: two",
                "j2a.out: go",
                "j2.out: typed",
                "j3a.out: go",
                "j3b.out: after",
                "j4.out: three",
                "j5.out: twenty",
                "j5t.out: streams 011 ",
                "j6e.out: fude: ls: not run: the rule \"always ls = /home/shelltest/nope\" cannot be applied: /home/shelltest/nope does not exist",
                "j6.out: 126",
                "j7.out: 1002 1002",
                "j7e.out: 0",
                "w0.out: /tmp",
                "j8.out: a",
                "j8.out: b",
                "j8.out: c",
                "j9.out: 3",
                "j9b.out: 0",
                "j10a.out: a",
                "j10b.out: 0 p",
                "j11.out: 143",
                "j11s.out: 0",
                "j12s.out: 0 1",
                "j13.out: three",
                "j13s.out: 0",
                "j14.out: error: failed to execute command 'sleep': not enough memory"
            ]
        );
        // Task 5b: j5's pipelines have 20 stages (`echo` and 19 programs, 18 `cat`s made by
        // the loop and one more), j6's line fits `checker`'s 128 bytes, and j7's `fude -c`
        // runs narrowed.
        let j5 = typed.iter().position(|l| l.starts_with("p=cat; ")).unwrap();
        assert!(typed[j5].contains("{2..18}") && typed[j5].contains("echo twenty|$p|cat "));
        assert!(typed[j5 + 1].contains("{ sleep 5; echo t; }|$p|ttytest streams "));
        assert!(expects.iter().all(|e| e.len() <= 128), "{expects:?}");
        assert!(
            typed
                .iter()
                .any(|l| l.starts_with("only /tmp -- env -i /bin/fude -c "))
        );
        // Task 5d: j10 to j12 start `&` lists that are not pipelines of plain commands; j12's
        // has no `;` after its `&` (pre-flight A16).
        assert!(
            typed
                .iter()
                .any(|l| l.starts_with("{ sleep 1; ") && l.contains("}& p=$!;"))
        );
        assert!(
            typed
                .iter()
                .any(|l| l.starts_with("f() { sleep 30; }; f& "))
        );
        assert!(
            typed
                .iter()
                .any(|l| l.starts_with("x=1; { echo $x $$ $BASHPID") && l.contains("}& wait;"))
        );
        // Task 5d fix round 1: j13's list writes to the shell's fd 3 (review I1), and its
        // stderr goes to a file no `checker` line of which may say `error` or `fude`, and
        // that holds no line but the shell's job line.
        assert!(typed.iter().any(|l| l.starts_with("exec 3>j13.out; ")
            && l.contains("{ { echo three>&3; }& wait; } 2>j13e.out;")
            && l.contains("grep -v -c '^\\[' j13e.out>j13s.out")));
        for text in ["j13e.out: error", "j13e.out: fude"] {
            assert!(
                steps_before(FUDE_WAIT, "exec 3>j13.out; ").iter().any(
                    |s| matches!(s, qemu::Step::Forbid { tag: "checker", text: t } if *t == text)
                ),
                "{text}"
            );
        }
        // Fix round 1: j8 reads fd 3 in a loop whose output a program sorts.
        assert!(
            typed
                .iter()
                .any(|l| l.contains("exec 3<j8.in; while read -u 3 x"))
        );
        let steps = text(FUDE_JOBS);
        let at = |step: qemu::Step| {
            let want = format!("{step:?}");
            steps.iter().position(|s| *s == want).unwrap()
        };
        assert!(at(qemu::Step::Type("two\n")) > at(qemu::Step::Monitor("sendkey ctrl-d")));
        // j3: `j3.out` is forbidden from before its line is typed, to the end; the line is
        // typed while the sleep runs and Ctrl+C comes right after it.
        let forbid = at(qemu::Step::Forbid {
            tag: "checker",
            text: "j3.out",
        });
        let late = at(qemu::Step::Type("echo late > j3.out\n"));
        assert!(forbid < late);
        assert_eq!(
            steps[late + 1],
            format!("{:?}", qemu::Step::Monitor("sendkey ctrl-c"))
        );
        assert!(
            !steps[forbid..]
                .iter()
                .any(|s| s.starts_with("Allow") && s.contains("j3.out"))
        );
        assert!(typed[3].ends_with("; sleep 5\n"), "{:?}", typed[3]);
        let count = pipeline_count();
        fude_boot_types_what_it_can(name, &fude_boot_script(lines, &count));
        assert_eq!(fude_fail_on(lines), fail_on(FUDE_BOOT_FAIL_ON));
    }

    /// Plan 7e Task 5: the fude boots' pipeline count is filled in, once, with the number of
    /// the login image's programs whose names have an `e` (two digits or more, ruling L16).
    #[test]
    fn the_fude_boot_counts_the_programs_with_an_e() {
        let count = pipeline_count();
        let n: usize = count.strip_prefix("count.out: ").unwrap().parse().unwrap();
        assert!((10..100).contains(&n), "{count}");
        let expected = user::bin_names(image::Ramdisk::Login)
            .into_iter()
            .filter(|name| name.contains('e'))
            .count();
        assert_eq!(n, expected);
        let scripts: Vec<Vec<qemu::Step>> = FUDE_BOOTS
            .iter()
            .map(|(_, lines)| fude_boot_script(lines, &count))
            .collect();
        for ((_, lines), script) in FUDE_BOOTS.iter().zip(&scripts) {
            assert_eq!(
                script.len(),
                FUDE_LOGIN.len() + lines.len() + FUDE_LOGOUT.len()
            );
        }
        let script: Vec<&qemu::Step> = scripts.iter().flatten().collect();
        let filled: Vec<&&qemu::Step> = script
            .iter()
            .filter(|s| matches!(s, qemu::Step::Expect { text, .. } if *text == count))
            .collect();
        assert_eq!(filled.len(), 1);
        assert!(script.iter().all(|s| !matches!(
            s,
            qemu::Step::Expect {
                text: PIPELINE_COUNT,
                ..
            }
        )));
    }

    /// No line a fude boot waits for would fail it.
    #[test]
    fn the_fude_boot_never_fails_on_what_it_expects() {
        let count = pipeline_count();
        for (_, lines) in FUDE_BOOTS {
            fude_boot_never_fails_on_what_it_expects(
                &fude_boot_script(lines, &count),
                &fude_fail_on(lines),
            );
        }
        // Ruling L25: the login boot's lines, and a program of the session killed by a fault.
        for line in LOGIN_BOOT_FAIL_ON {
            assert!(FUDE_BOOT_FAIL_ON.contains(line), "{line:?}");
        }
        assert!(FUDE_BOOT_FAIL_ON.contains(&("", "killed by #")));
        assert!(FUDE_BOOT_FAIL_ON.contains(&("user", KILLED_AT_TOUCH)));
        assert_eq!(FUDE_BOOT_TIMEOUT, 300);
    }

    /// Phase 7.5b Task 3: a fude boot fails on every line of [`FUDE_BOOT_FAIL_ON`] but those its
    /// script allows; those it forbids itself from the start, so they fail it everywhere but in
    /// the window it opens. Only the fude-start boot opens one, for its kill, fude-term, for
    /// its two crashes, fude-libs, for `cgreet`'s four (phase 7.7 Task 7), fude-tcc for one
    /// store (phase 7.8 Task 10), and fude-tcc-static for two (phase 7.8 Task 11; phase 7.6
    /// Task 10).
    #[test]
    fn a_fude_boot_forbids_what_it_allows_outside_the_window() {
        for (name, lines) in FUDE_BOOTS {
            let allowed: Vec<(&str, &str)> = fail_on(FUDE_BOOT_FAIL_ON)
                .into_iter()
                .filter(|line| !fude_fail_on(lines).contains(line))
                .collect();
            if name == "fude-start" {
                assert_eq!(allowed, [("", KILLED), ("user", KILLED_AT_TOUCH)]);
            } else if name == "fude-usr" {
                assert_eq!(allowed, [("privd", "failed (")]);
            } else if ["fude-term", "fude-libs", "fude-tcc", "fude-tcc-static"].contains(&name) {
                assert_eq!(allowed, [("", KILLED)]);
            } else {
                assert!(allowed.is_empty(), "{name}: {allowed:?}");
            }
            for (tag, text) in allowed {
                let forbids = |step: &qemu::Step| matches!(*step, qemu::Step::Forbid { tag: t, text: x } if (t, x) == (tag, text));
                let allows = |step: &qemu::Step| matches!(*step, qemu::Step::Allow { tag: t, text: x } if (t, x) == (tag, text));
                // Forbidden from the boot's start (the fail-on list no longer has it), allowed
                // once, forbidden again before the session ends.
                let script = fude_boot_script(lines, "");
                let allow = script.iter().position(allows).expect("allowed");
                let first = script.iter().position(forbids);
                let again = script.iter().rposition(forbids);
                // From the start: before the services start and the login, whose kills
                // would otherwise go unseen in this boot (Task 3 review m-2). Nothing but
                // `Forbid` steps comes before it.
                let start = script
                    .iter()
                    .position(|step| !matches!(step, qemu::Step::Forbid { .. }))
                    .expect("more than Forbid steps");
                assert!(first.is_some_and(|f| f < start), "{name}: forbidden first");
                assert!(start < allow, "{name}: {start}");
                assert!(again.is_some_and(|f| f > allow), "{name}: forbidden again");
            }
        }
    }

    fn fude_boot_never_fails_on_what_it_expects(script: &[qemu::Step], fail: &[(&str, &str)]) {
        for step in script {
            let (tag, text) = match *step {
                qemu::Step::Expect { tag, text }
                | qemu::Step::Seen { tag, text }
                | qemu::Step::Await { tag, text }
                | qemu::Step::SeenAfter { tag, text }
                | qemu::Step::ExpectAtMost { tag, text, .. }
                | qemu::Step::ExpectAtLeast { tag, text, .. } => (tag, text),
                _ => continue,
            };
            for &(t, x) in fail {
                assert!(
                    !((t.is_empty() || t == tag) && text.contains(x)),
                    "{tag}  {text:?} fails on ({t:?}, {x:?})"
                );
            }
        }
    }

    /// A check's error (here a screen-pixel timeout, as `graphical-hd`, `terminal` and
    /// `terminal-hd` hit) is reported as `xtask: <name> boot failed: <error>` like any other
    /// failed boot, and fails the run.
    #[test]
    fn a_check_error_is_a_failed_boot() {
        let error = "timed out waiting for screen pixels, waiting for step 49 Screendump";
        let mut outcome = Outcome {
            name: "terminal".into(),
            took: Duration::ZERO,
            transcript: String::new(),
            messages: Vec::new(),
            ok: true,
            placed: None,
        };
        outcome.record(Err(error.into()));
        assert!(!outcome.ok);
        let lines: Vec<&str> = outcome
            .messages
            .iter()
            .map(|m| match m {
                Message::Err(line) => line.as_str(),
                Message::Out(line) => panic!("a failure on stdout: {line}"),
            })
            .collect();
        assert_eq!(lines, [format!("xtask: terminal boot failed: {error}")]);
        assert!(!run_boots(1, vec![Box::new(move |_| outcome)]));

        let mut passed = Outcome {
            name: "terminal".into(),
            took: Duration::ZERO,
            transcript: String::new(),
            messages: Vec::new(),
            ok: true,
            placed: None,
        };
        passed.record(Ok(()));
        assert!(passed.ok && passed.messages.is_empty());
        assert!(run_boots(1, vec![Box::new(move |_| passed)]));
    }

    /// Review I-2: the cross-boot check runs once every placed boot ran and passed, and then a
    /// boot that logged no place fails it; a run of some boots, or with a failed one, is not
    /// checked.
    #[test]
    fn placed_check_fails_a_passed_boot_without_a_place() {
        let line = |n: u64| {
            Some(format!(
                "loaded at {:#x} stack {:#x} heap {:#x}",
                0x1000_0000_0000 + (n << 12),
                0x7000_0000_0000 + (n << 12),
                0x2000_0000_0000 + (n << 12)
            ))
        };
        let all = |lines: [Option<String>; 4], passed: [bool; 4]| -> Vec<_> {
            PLACED_BOOTS
                .iter()
                .zip(lines)
                .zip(passed)
                .map(|((boot, line), ok)| ((*boot).to_string(), ok, line))
                .collect()
        };
        let passed = [true; 4];
        assert_eq!(
            placed_check(&all([line(1), line(2), line(3), line(4)], passed)),
            Some(Ok(()))
        );
        assert_eq!(
            placed_check(&all([line(1), line(2), None, line(4)], passed)),
            Some(Err("fude-pipes logged no place".to_string()))
        );
        assert_eq!(
            placed_check(&all([None, None, None, None], passed)),
            Some(Err("login logged no place".to_string()))
        );
        assert!(matches!(
            placed_check(&all([line(1), line(1), line(3), line(4)], passed)),
            Some(Err(_))
        ));
        // A failed boot fails the run already; a run of some boots compares nothing.
        assert_eq!(
            placed_check(&all(
                [line(1), line(2), None, line(4)],
                [true, true, false, true]
            )),
            None
        );
        let some = all([line(1), line(2), line(3), line(4)], passed);
        assert_eq!(placed_check(&some[..3]), None);
        assert_eq!(placed_check(&[]), None);
    }

    /// Phase 7.5b Task 3 (invariant M9): `addresses_differ_across_boots` passes on lines whose
    /// addresses all differ, and fails on two boots that logged the same image, stack or heap
    /// address, or a line without three addresses.
    #[test]
    fn addresses_differ_detects_equal() {
        let line = |image: u64, stack: u64, heap: u64| {
            format!("loaded at {image:#x} stack {stack:#x} heap {heap:#x}")
        };
        let a = line(0x1234_5678_9000, 0x7f12_3456_7000, 0x1abc_def0_1000);
        let b = line(0x1234_5678_a000, 0x7f12_3456_8000, 0x1abc_def0_2000);
        let c = line(0x1334_5678_9000, 0x7f13_3456_7000, 0x1bbc_def0_1000);
        assert_eq!(
            addresses_differ(&[("login", &a), ("fude", &b), ("fude-pipes", &c)]),
            Ok(())
        );
        // Two equal lines fail.
        let err = addresses_differ(&[("login", &a), ("fude", &b), ("fude-pipes", &a)]).unwrap_err();
        assert!(
            err.contains("login and fude-pipes") && err.contains("image"),
            "{err}"
        );
        // So does one address alike, whichever.
        for (i, kind) in ["image", "stack", "heap"].iter().enumerate() {
            let mut parts = [0x1000_0000_1000u64, 0x7f00_0000_2000, 0x1000_0000_3000];
            let first = line(parts[0], parts[1], parts[2]);
            for p in &mut parts {
                *p += 0x1000_0000;
            }
            parts[i] -= 0x1000_0000;
            let second = line(parts[0], parts[1], parts[2]);
            let err = addresses_differ(&[("fude", &first), ("fude-start", &second)]).unwrap_err();
            assert!(err.contains(kind), "{kind}: {err}");
        }
        // A line that says no three addresses fails.
        assert!(addresses_differ(&[("login", "loaded at 0x1000 stack 0x2000")]).is_err());
        assert!(addresses_differ(&[("login", "loaded at 0x1000 stack zz heap 0x3")]).is_err());
        assert!(addresses_differ(&[("login", "nothing")]).is_err());
    }

    /// The login boot is tried again, on either architecture, only when QEMU exited before the
    /// guest printed a line; a failure the guest took part in, a matched fail line or a timeout
    /// never is.
    #[test]
    fn only_a_qemu_that_never_started_is_retried() {
        let never = "QEMU exited with exit status: 1, waiting for step 1 Expect { tag: \"nsd\", \
                     text: \"namespace up\" }; the last 0 lines:\n";
        assert!(qemu_never_started(never));
        assert!(qemu_never_started("QEMU exited, waiting for step 1; the last 0 lines:\n"));
        // The guest said something: a real early failure, reported at once.
        let panicked = "QEMU exited with exit status: 3, waiting for step 2; the last 1 lines:\n\
                        kernel panic";
        assert!(!qemu_never_started(panicked));
        assert!(!qemu_never_started(
            "line matched (\"\", \"cannot start \"): x, waiting for step 3; the last 0 lines:\n"
        ));
        assert!(!qemu_never_started("timed out, waiting for step 2; the last 0 lines:\n"));
    }

    /// `netcheck`'s steps (phase 11 milestone 2, Task 10) are lines the program logs, in the
    /// login boot; the host's payload is the count the echo line names; the ports and the echo
    /// address agree with the program, its configuration and the forwards; no step's line fails
    /// the boot, and the program's line for a machine without a card does.
    #[test]
    fn netcheck_steps_match_the_program() {
        let program = include_str!("../../user/testprogs/src/bin/netcheck.rs");
        let conf = include_str!("../../user/testconf/login-system.conf");
        let lines = |step: qemu::Step<'static>| match step {
            qemu::Step::InOrder(lines) => lines,
            other => panic!("not in order: {other:?}"),
        };
        let fail = [LOGIN_BOOT_FAIL_ON, NETCHECK_FAIL_ON, SERVICES_FAIL_ON].concat();
        let no_card = ("netcheck", "netcheck: no network card");
        assert!(NETCHECK_FAIL_ON.contains(&no_card));
        assert!(program.contains(&format!("\"{}\"", no_card.1)));
        for &(tag, text) in lines(NETCHECK) {
            assert_eq!(tag, "netcheck");
            let logged = text.replace(
                &format!("echoed {} bytes", NETCHECK_HOST_PAYLOAD.len()),
                "echoed {echoed} bytes",
            );
            assert!(program.contains(&format!("\"{logged}\"")), "{text}");
            for &(t, x) in &fail {
                assert!(!((t.is_empty() || t == tag) && text.contains(x)), "{text}");
            }
        }
        assert!(
            lines(NETCHECK)
                .iter()
                .any(|(_, t)| *t == "netcheck: echoed 30 bytes for the host")
        );
        assert_eq!(NETCHECK_HOST_PAYLOAD.len(), 30);
        assert!(program.contains(&format!(
            "const GRANTED_PORT: u16 = {};",
            net::GUEST_LISTEN_PORT
        )));
        assert!(program.contains(&format!("const HOST_ECHO_PORT: u16 = {};", net::ECHO_PORT)));
        let echo_addr = net::ECHO_ADDR.replace('.', ", ");
        assert!(program.contains(&format!("const HOST_ECHO: [u8; 4] = [{echo_addr}];")));
        let service = conf
            .split("[service netcheck]")
            .nth(1)
            .expect("login-system.conf has netcheck");
        assert!(service.contains(&format!("net_listen = tcp:{}", net::GUEST_LISTEN_PORT)));
        // `netd`'s lease line, as its own test has it, starts with the step's text.
        let netd = include_str!("../../user-std/netd/src/iface.rs");
        let qemu::Step::Seen { text, .. } = NETD_LEASE else {
            panic!("{NETD_LEASE:?}")
        };
        assert!(netd.contains(&format!(
            "\"{text} gateway 10.0.2.2 dns 10.0.2.3 (86400 s)\""
        )));
        // Both architectures check the lease and every step.
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, LOGIN_BOOT);
            assert!(
                steps.contains(&NETD_LEASE) && steps.contains(&NETCHECK),
                "{guest:?}"
            );
        }
        // `login-admin` runs `netcheck` without the forwards: its failure fails no boot but
        // the login boot.
        assert!(!LOGIN_ADMIN_BOOT.contains(&NETCHECK));
        for line in NETCHECK_FAIL_ON {
            assert!(!LOGIN_BOOT_FAIL_ON.contains(line), "{line:?}");
        }
    }

    /// The driver restart under `netcheck`'s transfer (phase 11 milestone 3, Task 9; ruling R1):
    /// its `netcheck` lines are the program's and fail nothing; `transfer started` ends the
    /// boot-time lines and `done` comes only after the restart; the steps come whole on both
    /// architectures, right after `test`'s first session starts on console 2 and its shell is
    /// up, the password only after `dispd`'s box is on 2 and under the boot's `Forbid` on it;
    /// and no other boot of the login image has them.
    #[test]
    fn netcheck_restart_steps_follow_the_first_login() {
        use qemu::Step;
        let program = include_str!("../../user/testprogs/src/bin/netcheck.rs");
        let fail = [LOGIN_BOOT_FAIL_ON, NETCHECK_FAIL_ON, SERVICES_FAIL_ON].concat();
        let Step::InOrder(boot_lines) = NETCHECK else {
            panic!("NETCHECK is in order")
        };
        assert_eq!(
            boot_lines.last(),
            Some(&("netcheck", "netcheck: transfer started"))
        );
        assert!(!boot_lines.iter().any(|(_, t)| *t == "netcheck: done"));
        assert!(program.contains("\"netcheck: transfer started\""));
        let mut lines = Vec::new();
        for step in NETCHECK_RESTART {
            match step {
                Step::Expect { tag, text } | Step::Await { tag, text } => lines.push((tag, text)),
                Step::InOrder(l) => lines.extend_from_slice(l),
                _ => {}
            }
        }
        for (tag, text) in lines {
            if tag == "netcheck" {
                assert!(program.contains(&format!("\"{text}\"")), "{text}");
            }
            for &(t, x) in &fail {
                assert!(!((t.is_empty() || t == tag) && text.contains(x)), "{text}");
            }
        }
        // Review I1: the restart waits until the transfer is going.
        assert_eq!(
            NETCHECK_RESTART[0],
            Step::Await {
                tag: "netcheck",
                text: "netcheck: transfer started"
            }
        );
        // The restart that `devctl` asks for, the driver `devd` knows.
        assert_eq!(
            NETCHECK_RESTART[1],
            Step::Type("devctl restart virtio-net\n")
        );
        // Review M1: `netcheck`'s lines may come before or after `checker`'s: not ordered on it.
        assert!(matches!(NETCHECK_RESTART[6], Step::InOrder(_)));
        assert!(
            include_str!("../../user/conf/drivers.conf").contains("virtio-net"),
            "devd knows the driver"
        );
        // The password only after the box is on the requester's screen.
        assert_eq!(
            NETCHECK_RESTART[2],
            Step::Expect {
                tag: "dispd",
                text: "prompt on 2"
            }
        );
        assert!(matches!(NETCHECK_RESTART[3], Step::Secret(_)));
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, LOGIN_BOOT);
            assert!(
                steps
                    .windows(NETCHECK_RESTART.len())
                    .any(|w| w == NETCHECK_RESTART),
                "{guest:?}"
            );
        }
        let at = LOGIN_BOOT
            .windows(NETCHECK_RESTART.len())
            .position(|w| w == NETCHECK_RESTART)
            .expect("the login boot restarts the driver");
        let first_login = LOGIN_BOOT
            .iter()
            .position(|s| {
                *s == Step::Expect {
                    tag: "logind",
                    text: "test logged in on 2 (session 1)",
                }
            })
            .unwrap();
        let shell_up = LOGIN_BOOT
            .iter()
            .position(|s| {
                *s == Step::Expect {
                    tag: "dispd",
                    text: "screen 2 user test",
                }
            })
            .unwrap();
        assert!(first_login < shell_up && shell_up < at);
        // Nothing switches screens or logs in between: console 2 is in front, `test` at its
        // prompt.
        for s in &LOGIN_BOOT[first_login..at + 1] {
            assert!(!matches!(s, Step::Monitor(_) | Step::Type(_)), "{s:?}");
        }
        // The boot's password `Forbid` is in force from its start.
        assert_eq!(
            LOGIN_BOOT[0],
            Step::Forbid {
                tag: "",
                text: "sumi-test-password"
            }
        );
        assert!(!LOGIN_BOOT[..at].contains(&Step::Allow {
            tag: "",
            text: "sumi-test-password"
        }));
        for steps in [LOGIN_ADMIN_BOOT] {
            assert!(!steps.contains(&NETCHECK_RESTART[0]));
            assert!(!steps.contains(&NETCHECK_RESTART[6]));
        }
    }

    /// Phase 11 milestone 4, Task 12: the network tools run in the login boot in `test`'s first
    /// session on console 2, before its other commands: right after the driver restart under
    /// `netcheck`'s transfer ([`NETCHECK_RESTART`]), and only once `netcheck`, `dnscheck` and
    /// `stdnet` are done, whose connections `net down` would take.
    #[test]
    fn tool_steps_follow_the_first_login() {
        use qemu::Step;
        let shell_up = Step::Expect {
            tag: "dispd",
            text: "screen 2 user test",
        };
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, &login_boot_script());
            let tools = net_tools::login_steps();
            let at = steps
                .windows(tools.len())
                .position(|w| w == tools)
                .expect("the login boot has them whole");
            let before = &steps[..at];
            let login = before.iter().position(|s| *s == shell_up).unwrap();
            assert_eq!(steps[at + tools.len()], Step::Type("env\n"));
            assert!(before.ends_with(&NETCHECK_RESTART));
            // Nothing else is typed first, and no other console is in front.
            for s in &before[login..at - NETCHECK_RESTART.len()] {
                assert!(!matches!(s, Step::Monitor(_) | Step::Type(_)), "{s:?}");
            }
            assert!(!tools.iter().any(|s| matches!(s, Step::Monitor(_))));
            // They are all there is besides the boot's own steps.
            let own: Vec<Step> = [before, &steps[at + tools.len()..]].concat();
            assert_eq!(own, guest_steps(guest, LOGIN_BOOT));
            // Any line they wait for would not fail the boot.
            let fail = login_boot_fail_on();
            fude_boot_never_fails_on_what_it_expects(&tools, &fail);
        }
        // Before `net down`, whoever uses the card is done.
        let tools = net_tools::login_steps();
        for (tag, text) in [
            ("netcheck", "netcheck: done"),
            ("dnscheck", "dnscheck: done"),
            ("stdnet", "stdnet: done"),
        ] {
            let done = tools.iter().position(|s| *s == Step::Await { tag, text });
            let down = tools
                .iter()
                .position(|s| *s == Step::Type("net down net0\n"));
            assert!(done.unwrap() < down.unwrap(), "{text}");
        }
        for steps in [LOGIN_ADMIN_BOOT, LOGIN_BOOT] {
            assert!(!steps.contains(&Step::Type("net\n")));
        }
    }

    /// Phase 11 milestone 4, Task 12: the web server and `nc`'s other side, and the `https` server
    /// (phase 12 part B, Task 6) and the language model (assistant design §4.1), start in every
    /// login image, each once and with a view of `netd` alone; their failures fail the login boot
    /// and `fude-net`, which use them.
    #[test]
    fn the_tools_peers_are_services_of_the_login_images() {
        let conf = include_str!("../../user/testconf/login-system.conf");
        for (folder, name, program) in [
            (
                "/boot/bin",
                "httpfake",
                include_str!("../../user/testprogs/src/bin/httpfake.rs"),
            ),
            (
                "/boot/bin",
                "ncpeer",
                include_str!("../../user/testprogs/src/bin/ncpeer.rs"),
            ),
            (
                "/sys/services",
                "tlsfake",
                include_str!("../../user-std/tlsfake/src/main.rs"),
            ),
            (
                "/sys/services",
                "llmfake",
                include_str!("../../user-std/llmfake/src/main.rs"),
            ),
        ] {
            let at = conf.find(&format!("[service {name}]\n")).expect(name);
            let section: Vec<&str> = conf[at..].split("\n\n").next().unwrap().lines().collect();
            for line in [
                "parent = init",
                &format!("program = {folder}/{name}"),
                "restart = never",
                "ns = /boot /svc/net",
            ] {
                assert!(section.contains(&line), "{name}: {line}");
            }
            assert!(program.contains(&format!("\"{name}: ready\"")));
            assert!(program.contains(&format!("\"{name}: FAIL ")));
            for want in [
                (name, &*format!("{name}: FAIL ")),
                ("init", &format!("{name} crashed")),
            ] {
                assert!(NET_PEERS_FAIL_ON.contains(&want), "{want:?}");
                let (tag, text) = want;
                assert!(net_tools::FUDE.contains(&qemu::Step::Forbid { tag, text }));
            }
        }
    }

    /// Phase 11 milestone 4, Task 12: `fude-net` is a fude boot like the others, allowing
    /// nothing of the fail-on list. Its first steps forbid the peers' failures from before the
    /// login on.
    #[test]
    fn fude_net_is_a_fude_boot() {
        assert_eq!(FUDE_BOOTS.len(), 23);
        let (name, lines) = FUDE_BOOTS[21];
        assert_eq!(name, "fude-net");
        assert_eq!(steps_text(lines), steps_text(net_tools::FUDE));
        let count = pipeline_count();
        let script = fude_boot_script(lines, &count);
        assert!(
            steps_text(&script[NET_PEERS_FAIL_ON.len()..]).starts_with(&steps_text(FUDE_LOGIN))
                && steps_text(&script).ends_with(&steps_text(FUDE_LOGOUT))
        );
        fude_boot_types_what_it_can(name, &script);
        fude_boot_never_fails_on_what_it_expects(&script, &fude_fail_on(lines));
        assert_eq!(fude_fail_on(lines), fail_on(FUDE_BOOT_FAIL_ON));
        // The same on both architectures: loopback alone.
        let x86 = guest_steps(guest::Guest::X86, lines);
        assert_eq!(x86, guest_steps(guest::Guest::Arm, lines));
    }

    /// `dnscheck`'s and `dnsfake`'s steps (phase 11 milestone 3, Task 9) are lines the programs
    /// log (and `dnsd`'s its program's), in the login boot; no step's line fails the boot, and
    /// the program's line for no DNS server does; the fail lines are the login boot's alone; the
    /// configuration starts `dnsfake` before `dnscheck`, with the views the plan gives; and
    /// the addresses agree with the programs and the login disk's `/etc` files.
    #[test]
    fn dnscheck_steps_match_the_programs() {
        use qemu::Step;
        let check = include_str!("../../user/testprogs/src/bin/dnscheck.rs");
        let fake = include_str!("../../user/testprogs/src/bin/dnsfake.rs");
        let dnsd = include_str!("../../user-std/dnsd/src/program.rs");
        let conf = include_str!("../../user/testconf/login-system.conf");
        let lines = |step: Step<'static>| match step {
            Step::InOrder(lines) => lines,
            other => panic!("not in order: {other:?}"),
        };
        let fail = [
            LOGIN_BOOT_FAIL_ON,
            NETCHECK_FAIL_ON,
            DNSCHECK_FAIL_ON,
            SERVICES_FAIL_ON,
        ]
        .concat();
        for &(tag, text) in lines(DNSCHECK) {
            assert_eq!(tag, "dnscheck");
            assert!(check.contains(&format!("\"{text}\"")), "{text}");
            for &(t, x) in &fail {
                assert!(!((t.is_empty() || t == tag) && text.contains(x)), "{text}");
            }
        }
        let no_server = ("dnscheck", "dnscheck: no DNS server");
        assert!(DNSCHECK_FAIL_ON.contains(&no_server));
        assert!(check.contains(&format!("\"{} ok\"", no_server.1)));
        for (step, program) in [(DNSD_SERVING, dnsd), (DNSFAKE_READY, fake)] {
            let Step::Seen { tag, text } = step else {
                panic!("{step:?}")
            };
            assert!(program.contains(&format!("\"{text}\"")), "{text}");
            for &(t, x) in &fail {
                assert!(!((t.is_empty() || t == tag) && text.contains(x)), "{text}");
            }
        }
        // The answers `dnsfake` gives are those `dnscheck` wants.
        assert!(fake.contains("const FAKE: [u8; 4] = [10, 0, 2, 77];"));
        assert!(check.contains("const FAKE: [u8; 4] = [10, 0, 2, 77];"));
        assert!(fake.contains("const SPOOFED: [u8; 4] = [10, 0, 2, 78];"));
        assert!(check.contains("const SPOOFED: [u8; 4] = [10, 0, 2, 78];"));
        // The forged (wrong-id) reply carries another address, so taking it fails `dnscheck`.
        assert!(fake.contains("const FORGED: [u8; 4] = [10, 0, 2, 66];"));
        assert!(fake.contains("reply(q, q.id ^ 1, Some(FORGED))"));
        assert_eq!(image::LOGIN_NET_CONF, "net0 = dhcp dns 127.0.0.1\n");
        // The services: `dnsfake` first, each started once, with the plan's views.
        let fake_at = conf.find("[service dnsfake]").expect("dnsfake configured");
        let check_at = conf
            .find("[service dnscheck]")
            .expect("dnscheck configured");
        assert!(fake_at < check_at);
        let has = |at: usize, line: &str| {
            let section = conf[at..].split("\n\n").next().unwrap();
            section.lines().any(|l| l == line)
        };
        assert!(has(fake_at, "ns = /boot /svc/net"));
        assert!(has(check_at, "ns = /boot /svc/net /svc/dns"));
        for at in [fake_at, check_at] {
            assert!(has(at, "restart = never") && has(at, "parent = init"));
        }
        // Both architectures check every step.
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, LOGIN_BOOT);
            for step in [DNSD_SERVING, DNSFAKE_READY, DNSCHECK] {
                assert!(steps.contains(&step), "{guest:?}: {step:?}");
            }
        }
        // `login-admin` (and the Doom boot) run `dnscheck` unchecked; its fail lines fail only
        // the login boot.
        assert!(!LOGIN_ADMIN_BOOT.contains(&DNSCHECK));
        for line in DNSCHECK_FAIL_ON {
            assert!(!LOGIN_BOOT_FAIL_ON.contains(line), "{line:?}");
        }
    }

    /// `stdnet`'s steps (phase 11 milestone 5, Task 4) are the program's cases, all of them and in
    /// its order; its limits end a case before the boot is given up for its silence
    /// ([`qemu::QUIET`]); the login boot types nothing after `test`'s login until both runs are
    /// over; no line waited for fails the boot, and only the login boot fails on `stdnet`'s
    /// failures; the configuration gives the first run the grant the program binds with and the
    /// second no network; and the program's addresses and its page are the ones the others serve.
    #[test]
    fn stdnet_steps_match_the_program() {
        use qemu::Step;
        let program = include_str!("../../user-std/stdnet/src/main.rs");
        let conf = include_str!("../../user/testconf/login-system.conf");
        // The names in a table of cases: `("name", function),` a line.
        let cases = |table: &str| -> Vec<&str> {
            let at = program.find(&format!("const {table}: ")).expect(table);
            let body = program[at..].split_once("&[(&str, Case)] = &[").unwrap().1;
            let body = body.split_once("];").unwrap().0;
            body.split("(\"")
                .skip(1)
                .map(|c| c.split_once('"').unwrap().0)
                .collect()
        };
        // A case that hangs, or waits in vain for something to start, says so before the boot is
        // given up for its silence: after the login nothing is typed until `stdnet` is done.
        let limit = |name: &str| -> Duration {
            let start = format!("const {name}: Duration = Duration::from_");
            let (_, rest) = program.split_once(&start).expect(name);
            let (unit, rest) = rest.split_once('(').unwrap();
            let n = rest.split_once(')').unwrap().0.parse().unwrap();
            match unit {
                "secs" => Duration::from_secs(n),
                "millis" => Duration::from_millis(n),
                _ => panic!("{name}: from_{unit}"),
            }
        };
        let (case, step) = (limit("CASE_WAIT"), limit("STEP_WAIT"));
        assert!(
            case + Duration::from_secs(5) <= qemu::QUIET.between,
            "{case:?}"
        );
        let lookup = Duration::from_millis(sumi_proto::dns::TIMEOUT_DEFAULT_MS.into());
        // A wait's last try, a connect or a lookup, and then a connection's next step.
        let started = limit("START_WAIT") + limit("RETRY");
        assert!(started + lookup.max(step) < case, "{started:?}, {case:?}");
        assert!(started + step + step < case, "{started:?}, {case:?}");

        let line = |name: &str| ("stdnet", format!("stdnet: {name} ok"));
        assert!(program.contains("\"stdnet: {name} ok\""));
        assert!(program.contains("\"stdnet: FAIL {name}: {why}\""));
        assert!(program.contains("\"stdnet: done\""));

        let Step::InOrder(lines) = STDNET else {
            panic!("{STDNET:?}")
        };
        let mut want: Vec<(&str, String)> = cases("CASES").into_iter().map(line).collect();
        want.push(("stdnet", "stdnet: done".to_string()));
        let got: Vec<_> = lines.iter().map(|&(g, t)| (g, t.to_string())).collect();
        assert_eq!(got, want);
        assert_eq!(cases("NONET_CASES"), ["no_network"]);
        assert_eq!(
            STDNET_OVER,
            [
                Step::Await {
                    tag: "stdnet",
                    text: lines.last().unwrap().1
                },
                Step::Await {
                    tag: "stdnet-nonet",
                    text: &line("no_network").1
                },
            ]
        );

        let fail = login_boot_fail_on();
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            let steps = guest_steps(guest, &login_boot_script());
            assert!(steps.contains(&STDNET), "{guest:?}");
            let over = steps
                .windows(STDNET_OVER.len())
                .position(|w| w == STDNET_OVER)
                .expect("the login boot waits for both");
            for typed in ["devctl restart virtio-net\n", "net down net0\n"] {
                let at = steps.iter().position(|s| *s == Step::Type(typed));
                assert!(over < at.expect(typed), "{guest:?}: {typed}");
            }
            fude_boot_never_fails_on_what_it_expects(&[STDNET], &fail);
            fude_boot_never_fails_on_what_it_expects(&STDNET_OVER, &fail);
        }
        assert!(!LOGIN_ADMIN_BOOT.contains(&STDNET));
        for line in STDNET_FAIL_ON {
            assert!(!LOGIN_BOOT_FAIL_ON.contains(line), "{line:?}");
        }

        let section = |name: &str| -> Vec<&str> {
            let at = conf.find(&format!("[service {name}]\n")).expect(name);
            conf[at..].split("\n\n").next().unwrap().lines().collect()
        };
        let (first, second) = (section("stdnet"), section("stdnet-nonet"));
        for service in [&first, &second] {
            for line in [
                "parent = init",
                "program = /boot/bin/stdnet",
                "restart = never",
            ] {
                assert!(service.contains(&line), "{service:?}: {line}");
            }
        }
        assert!(first.contains(&"ns = /boot /svc/net /svc/dns"));
        assert!(first.contains(&"net_listen = tcp:7072"));
        assert!(second.contains(&"ns = /boot"));
        assert!(second.contains(&"args = nonet"));
        assert!(!second.iter().any(|l| l.starts_with("net_listen")));
        assert!(program.contains("const GRANTED_PORT: u16 = 7072;"));
        assert!(!conf.contains("7073"), "a port that no grant is for");

        // `httpfake`'s page, and `echo.test` where the login disk's `/etc/hosts` has it.
        let page = include_str!("../../user/testprogs/src/pages.rs");
        let text = r#"&str = "sumi fetch ok\n";"#;
        assert!(page.contains(&format!("pub const PAGE: {text}")));
        assert!(program.contains(&format!("const PAGE: {text}")));
        let echo = net::ECHO_ADDR.replace('.', ", ");
        assert!(program.contains(&format!("const ECHO: Ipv4Addr = Ipv4Addr::new({echo});")));
    }

    /// The login boot fails on every line `stdnet` or `init` logs when a run of `stdnet` goes
    /// wrong, and on none it logs when it goes well.
    #[test]
    fn the_login_boot_fails_when_stdnet_does() {
        let fail = login_boot_fail_on();
        let script = login_boot_script();
        let feed = |line: &str| qemu::replay(&script, &fail, &[line]);
        for name in ["stdnet", "stdnet-nonet"] {
            for line in [
                format!("{name}  stdnet: FAIL peek: not done after 50 s"),
                format!("{name}  stdnet: FAIL udp: the case panicked at src/main.rs:1:2: why"),
                format!("init  {name} crashed (exited with 1); not restarted"),
                format!("init  {name} crashed (killed by 14); not restarted"),
                format!("init  cannot start {name}: program: NOT_FOUND"),
                format!("init  {name} crashed (not started); not restarted"),
            ] {
                let end = feed(&format!("  9.000  {line}"));
                assert!(
                    end.as_ref().is_err_and(|e| e.contains(&line)),
                    "{line}: {end:?}"
                );
            }
            for line in [
                format!("{name}  stdnet: peek ok"),
                format!("{name}  stdnet: done"),
                format!("init  {name} ended (exited with 0); not restarted"),
            ] {
                assert_eq!(feed(&format!("  9.000  {line}")), Ok(false), "{line}");
            }
        }
    }

    /// No line the login boot waits for would fail it: no fail-on text of its tag (or of any
    /// tag) is in a step's text (re-review N2: `logind  session slot` would have failed every
    /// boot at `5 session slots reserved`).
    #[test]
    fn the_login_boot_never_fails_on_what_it_expects() {
        let fail = [LOGIN_BOOT_FAIL_ON, SERVICES_FAIL_ON].concat();
        // `login-admin` (phase 7.6 Task 8) fails on the same lines.
        for step in LOGIN_BOOT.iter().chain(LOGIN_ADMIN_BOOT) {
            let (tag, text) = match *step {
                qemu::Step::Expect { tag, text }
                | qemu::Step::Seen { tag, text }
                | qemu::Step::Await { tag, text }
                | qemu::Step::SeenAfter { tag, text }
                | qemu::Step::ExpectAtMost { tag, text, .. }
                | qemu::Step::ExpectAtLeast { tag, text, .. } => (tag, text),
                _ => continue,
            };
            for &(t, x) in &fail {
                assert!(
                    !((t.is_empty() || t == tag) && text.contains(x)),
                    "{tag}  {text:?} fails on ({t:?}, {x:?})"
                );
            }
        }
    }

    /// The lines (from 1) of `text` that compare a uid with 0 (`uid == 0`, `uid() == 0`,
    /// `0 == uid`, `uid != 0`, however spaced).
    fn uid_gates(text: &str) -> Vec<usize> {
        const GATES: &[&str] = &["uid==0", "uid()==0", "0==uid", "uid!=0", "uid()!=0"];
        text.lines()
            .enumerate()
            .filter(|(_, line)| {
                // The spaces around `==` and `!=` dropped.
                let chars: Vec<char> = line.chars().collect();
                let mut squeezed = String::new();
                for (i, &c) in chars.iter().enumerate() {
                    if c.is_whitespace() {
                        let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                        if squeezed.ends_with('=') || matches!(next, Some('=' | '!')) {
                            continue;
                        }
                    }
                    squeezed.push(c);
                }
                let word =
                    |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                GATES.iter().any(|g| {
                    squeezed.match_indices(g).any(|(at, _)| {
                        // A whole number: not `uid == 01`, not `10 == uid`.
                        !word(squeezed[at + g.len()..].chars().next())
                            && !(g.starts_with('0') && word(squeezed[..at].chars().last()))
                    })
                })
            })
            .map(|(i, _)| i + 1)
            .collect()
    }

    /// The scanner of `no_uid_gates` finds a gate on uid 0 however it is spaced, and nothing
    /// else.
    #[test]
    fn uid_gates_are_found() {
        let text = "let a = s.uid == 0;\nif uid()==0 {\nif 0 == uid {}\nlet b = uid != 0;\n\
                    let c = uid == 10;\nlet d = gid == 0;\n// uid == 0 in a comment\n";
        assert_eq!(uid_gates(text), [1, 2, 3, 4, 7]);
    }

    /// The 7.7 fix wave (Task 1's review, m4): the floor the login boot checks is the number
    /// the configuration's tests take the root job to have (invariant V5): two constants in
    /// two crates, kept equal by hand until this test, and lowered together once already.
    #[test]
    fn the_root_frames_floor_is_the_configs_number() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/sumi-config/src/tests.rs");
        let source = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = source
            .lines()
            .filter_map(|line| line.strip_prefix("const ROOT_FRAMES: u64 = "))
            .collect();
        let [value] = lines[..] else {
            panic!(
                "{}: {} lines define ROOT_FRAMES",
                path.display(),
                lines.len()
            );
        };
        let value: u64 = value
            .trim_end_matches(';')
            .replace('_', "")
            .parse()
            .unwrap_or_else(|e| panic!("ROOT_FRAMES = {value}: {e}"));
        assert_eq!(
            ROOT_FRAMES_FLOOR,
            value,
            "ROOT_FRAMES_FLOOR (xtask/src/main.rs) and ROOT_FRAMES ({})",
            path.display()
        );
    }

    /// Invariant V5: the shipped configuration's boot and the login boot both fail if the root
    /// job has fewer frames than the configurations are checked against. A step waits for its
    /// line after the last one's, so this one has to come where the kernel logs it.
    #[test]
    fn the_normal_and_login_boots_check_the_root_frames_floor() {
        for guest in [guest::Guest::X86, guest::Guest::Arm] {
            for script in [NORMAL_BOOT, LOGIN_BOOT] {
                let steps = guest_steps(guest, script);
                let floor = steps.iter().position(|s| *s == ROOT_FRAMES_ENOUGH);
                let later = steps.iter().position(|s| match s {
                    qemu::Step::Expect { tag, .. } => ["initrd", "nsd"].contains(tag),
                    _ => false,
                });
                assert!(floor.unwrap() < later.unwrap());
            }
        }
    }

    /// Invariant N10 (plan 7d Task 5): no code of the system gates on uid 0. Only `privd`
    /// decides by user and group (its policy, where root is asked like anyone), `ramfsd` (and
    /// `sumi-ramfs`) by owner, group and mode, `logind`'s dialogue and `accountd` by the
    /// account; everything else decides by capability. A comparison of a uid with 0 anywhere
    /// else in the kernel, the crates or the programs fails this test (comments too: say it
    /// another way). `xtask` itself (the build, not the system) and the vendored code are not
    /// looked at.
    #[test]
    fn no_uid_gates() {
        const ALLOWED: &[&str] = &[
            "user-std/privd/",
            "user-std/ramfsd/",
            "crates/sumi-ramfs/",
            "crates/sumi-policy/",
            "user-std/logind/src/dialogue.rs",
            "user-std/accountd/",
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut found = Vec::new();
        let mut stack: Vec<PathBuf> = ["kernel", "crates", "user", "user-std", "frameworks"]
            .iter()
            .map(|d| root.join(d))
            .collect();
        let mut files = 0;
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|n| n != "target") {
                        stack.push(path);
                    }
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let rel = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if ALLOWED.iter().any(|a| rel.starts_with(a)) {
                    continue;
                }
                files += 1;
                let text = fs::read_to_string(&path).unwrap();
                for line in uid_gates(&text) {
                    found.push(format!("{rel}:{line}"));
                }
            }
        }
        assert!(files > 100, "only {files} files looked at");
        assert!(found.is_empty(), "uid 0 gates (N10): {found:?}");
    }

    /// Rulings K12 and T2-I2: the login boot fails each of its five bounded password checks
    /// (`test`'s three logins, `guest`'s login and its `CHANGE_OWN`) past 2000 ms and warns
    /// past 800 ms.
    #[test]
    fn the_login_boot_bounds_each_check() {
        let bounds: Vec<(u64, Option<u64>)> = LOGIN_BOOT
            .iter()
            .filter_map(|s| match s {
                qemu::Step::ExpectAtMost {
                    tag: "accountd",
                    text: "verify took",
                    max,
                    warn,
                } => Some((*max, *warn)),
                _ => None,
            })
            .collect();
        assert_eq!(bounds, [(2000, Some(800)); 5]);
    }

    #[test]
    fn only_the_consoles_and_login_boots_change_mode() {
        assert_eq!(
            services_resolution(image::Ramdisk::Consoles),
            Some((1920, 1200))
        );
        // Ruling K8: the login boot runs at the consoles' size.
        assert_eq!(
            services_resolution(image::Ramdisk::Login),
            Some((1920, 1200))
        );
        assert_eq!(services_resolution(image::Ramdisk::Normal), None);
        assert_eq!(services_resolution(image::Ramdisk::Services), None);
        // The normal boot's claim is in the firmware's mode, and the consoles boot's in its own.
        assert_eq!(FIRMWARE_CLAIM, format!("claimed the screen {FIRMWARE_FB}"));
        let (w, h) = MEASURE_RESOLUTION;
        assert!(MEASURE_FB_LINE.starts_with(&format!("{w}x{h},")));
        let claims = |script: &[qemu::Step]| {
            script
                .iter()
                .filter_map(|s| match s {
                    qemu::Step::Expect { tag: "dispd", text }
                    | qemu::Step::Seen { tag: "dispd", text }
                        if text.starts_with("claimed the screen") =>
                    {
                        Some(text.to_string())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(claims(NORMAL_BOOT), [FIRMWARE_CLAIM]);
        assert_eq!(
            claims(CONSOLES_BOOT),
            [
                format!("claimed the screen {w}x{h}"),
                "claimed the screen".into()
            ]
        );
    }

    #[test]
    fn only_the_measurement_runs_at_1920x1200() {
        assert_eq!(
            resolution(&format!("ktest={BLIT_COST_TEST}")),
            Some((1920, 1200))
        );
        assert_eq!(
            resolution(&format!("a ktest={BLIT_COST_TEST} ktest_repeat=3")),
            Some((1920, 1200))
        );
        assert_eq!(resolution(""), None, "the full test boot");
        assert_eq!(resolution(&format!("ktest={SMP1_TEST}")), None);
        assert_eq!(resolution(&format!("ktest={BLIT_COST_TEST}x")), None);
        assert_eq!(resolution("sumi.sip=off"), None);
    }

    #[test]
    fn blit_cost_boot_needs_the_mode_its_ok_line_and_the_numbers() {
        let fb = "\u{1b}[90m  0.008\u{1b}[0m  fb       1920x1200, stride 1920, 32 bpp   \
                  \u{1b}[32mok\u{1b}[0m\n";
        let numbers = "frame 1920x1170 3.0 ms; line 1920x17 0.0 ms; scroll 2.9 ms; \
                       x6 320x200 3.7 ms; x6 indexed 3.7 ms";
        let measured = format!("  0.363  blit_cost {numbers}\n");
        let ok = format!("test {BLIT_COST_TEST} ... ok\nktest: 1 passed\n");
        let good = format!("{fb}{measured}{ok}");
        assert_eq!(check_blit_cost_boot(&good), Ok(numbers.to_owned()));
        let padded = good.replace(MEASURE_FB_LINE, ARM_MEASURE_FB_LINE);
        assert_eq!(check_blit_for(&padded, ARM_MEASURE_FB_LINE), Ok(numbers.to_owned()));
        assert!(check_blit_for(&good, ARM_MEASURE_FB_LINE).is_err());
        assert!(check_blit_cost_boot(&padded).is_err());
        let small = good.replace("1920x1200, stride 1920", "1280x800, stride 1280");
        assert!(check_blit_cost_boot(&small).is_err(), "another mode");
        assert!(
            check_blit_cost_boot(&format!("{fb}{ok}")).is_err(),
            "no numbers"
        );
        assert!(
            check_blit_cost_boot(&format!("{fb}{measured}")).is_err(),
            "no ok line"
        );
        let skipped = format!("{fb}  0.363  user  blit_cost: the screen is 1280x800\n{ok}");
        assert!(check_blit_cost_boot(&skipped).is_err(), "skipped");
    }

    #[test]
    fn jobs_come_from_the_flag_then_the_environment() {
        assert_eq!(parse_jobs(None, None), Ok(DEFAULT_JOBS));
        assert_eq!(DEFAULT_JOBS, 3);
        assert_eq!(parse_jobs(None, Some("")), Ok(DEFAULT_JOBS), "empty: unset");
        assert_eq!(parse_jobs(None, Some("5")), Ok(5));
        assert_eq!(parse_jobs(Some("2"), Some("5")), Ok(2), "the flag wins");
        assert_eq!(parse_jobs(Some("1"), None), Ok(1));
        assert!(parse_jobs(Some("0"), None).is_err());
        assert!(parse_jobs(Some("x"), None).is_err());
        assert!(parse_jobs(Some("-1"), Some("4")).is_err());
        assert!(parse_jobs(None, Some("0")).is_err());
        let e = parse_jobs(None, Some("many")).unwrap_err();
        assert!(e.contains(JOBS_VAR) && e.contains("many"), "{e}");
        let e = parse_jobs(Some("0"), Some("4")).unwrap_err();
        assert!(e.contains("--jobs"), "{e}");
    }

    #[test]
    fn boot_names_can_name_a_directory_qemu_takes() {
        assert_eq!(
            boot_name(
                "panic",
                "sumi_kernel::mm::pmm::tests::pmm_init_twice_panics"
            ),
            "panic.mm.pmm.tests.pmm_init_twice_panics"
        );
        assert_eq!(boot_name("ktest", "a b,c:d/e"), "ktest.a_b_c_d_e");
        let files = Files::in_dir(&Path::new(BOOTS_DIR).join(boot_name("panic", SMP1_TEST)));
        assert!(!files.esp.to_str().unwrap().contains([':', ',']));
    }

    #[test]
    fn one_run_is_checked_alone() {
        let name = "a::one";
        assert_eq!(
            check_repeat("test a::one ... ok\nktest: 1 passed\n", name, 1),
            Ok(())
        );
        assert!(
            check_repeat("ktest: 1 passed\n", name, 1).is_err(),
            "no ok line"
        );
        assert!(
            check_repeat("test a::two ... ok\nktest: 1 passed\n", name, 1).is_err(),
            "another test"
        );
        assert!(
            check_repeat(
                "test a::one ... ok\ntest a::one ... ok\nktest: 2 passed\n",
                name,
                1
            )
            .is_err(),
            "an extra ok line"
        );
        assert!(check_repeat("test a::one ... FAILED\n", name, 1).is_err());
        // A `should_panic` test passes on its line.
        let panicked = "PANIC: boom\ntest a::one ... ok (panicked as expected)\n";
        assert_eq!(check_repeat(panicked, name, 1), Ok(()));
    }

    #[test]
    fn five_runs_need_five_ok_lines_and_the_repeat_line() {
        let name = "a::one";
        let ok = |n: usize| "test a::one ... ok\n".repeat(n);
        let good = format!("{}ktest: a::one passed 5 times\nktest: 5 passed\n", ok(5));
        assert_eq!(check_repeat(&good, name, 5), Ok(()));
        let four = format!("{}ktest: a::one passed 5 times\nktest: 5 passed\n", ok(4));
        assert!(check_repeat(&four, name, 5).is_err(), "an ok line missing");
        let six = format!("{}ktest: a::one passed 5 times\nktest: 5 passed\n", ok(6));
        assert!(check_repeat(&six, name, 5).is_err(), "an extra ok line");
        let six_summed = format!("{}ktest: a::one passed 6 times\nktest: 6 passed\n", ok(6));
        assert!(check_repeat(&six_summed, name, 5).is_err(), "six runs");
        let other = format!(
            "{}test a::two ... ok\nktest: a::one passed 5 times\nktest: 6 passed\n",
            ok(5)
        );
        assert!(check_repeat(&other, name, 5).is_err(), "another test ran");
        let no_line = format!("{}ktest: 5 passed\n", ok(5));
        assert!(check_repeat(&no_line, name, 5).is_err(), "no repeat line");
        let no_summary = format!("{}ktest: a::one passed 5 times\n", ok(5));
        assert!(check_repeat(&no_summary, name, 5).is_err(), "no summary");
        let panicked = "test a::one ... ok (panicked as expected)\n";
        assert!(
            check_repeat(panicked, name, 5).is_err(),
            "a should_panic test"
        );
    }

    #[test]
    fn should_panic_boot_needs_its_ok_line() {
        let out = "PANIC: boom\ntest a::boom ... ok (panicked as expected)\n";
        assert!(panicked_as_expected(out, "a::boom"));
        assert!(
            !panicked_as_expected(out, "a::other"),
            "another test's line"
        );
        assert!(!panicked_as_expected(out, "a::b"), "prefix of the name");
        assert!(
            !panicked_as_expected("PANIC: boom\n", "a::boom"),
            "no line at all"
        );
        assert!(!panicked_as_expected(
            "test a::boom ... FAILED (did not panic)\n",
            "a::boom"
        ));
    }
}
