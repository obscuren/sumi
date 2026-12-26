//! ARM image and QEMU launcher. Boot checks always use a private scratch disk.
use crate::{guest::Guest, image, net::NetProfile, qemu};
use std::{
    fs,
    path::Path,
    process::{Command, ExitCode},
};

/// Keep each failure in the transcript even if a later boot succeeds.
pub fn matrix(root: &Path, hvf: bool) -> Result<bool, String> {
    let _lock = crate::lock_dir(root.join("target/sumi/aarch64/boot-check"))?;
    let mut passed = true;
    for cpu in ["max", "cortex-a72"]
        .into_iter()
        .chain(hvf.then_some("host"))
    {
        for cores in ["1", "2", "4"] {
            let args = ["--cpu", cpu, "--cores", cores];
            let command = format!("boot-check --arch aarch64 {}", args.join(" "));
            println!("xtask: {command}");
            passed &= crate::gate(&command, check(root, args.into_iter().map(String::from)));
        }
    }
    passed &= crate::gate(
        "boot-check --arch aarch64 --blank",
        check(root, std::iter::once("--blank".into())),
    );
    Ok(passed)
}

pub fn check(root: &Path, mut args: impl Iterator<Item = String>) -> Result<ExitCode, String> {
    let mut blank = false;
    let mut cores = None;
    let mut cpu = None;
    while let Some(option) = args.next() {
        match option.as_str() {
            "--blank" if !blank => blank = true,
            "--cores" if cores.is_none() => {
                cores = Some(
                    args.next()
                        .and_then(|v| v.parse::<u32>().ok())
                        .filter(|v| (1..=4).contains(v))
                        .ok_or("expected --cores 1..4")?,
                );
            }
            "--cpu" if cpu.is_none() => {
                cpu = Some(match args.next().as_deref() {
                    Some("max") => "max",
                    Some("host") if cfg!(target_os = "macos") && Guest::native()? == Guest::Arm => {
                        "host"
                    }
                    Some("cortex-a72") => "cortex-a72",
                    _ => {
                        return Err(
                            "expected --cpu max, cortex-a72, or host (native macOS ARM)".into()
                        );
                    }
                });
            }
            _ => return Err(format!("unknown or repeated boot-check option {option}")),
        }
    }
    let cores = cores.unwrap_or(1);
    let cpu = cpu.unwrap_or("max");
    let dir = root.join("target/sumi/aarch64/boot-check");
    let esp = kernel(root, &dir, true)?;
    let io = |e: std::io::Error| e.to_string();
    let mut archive = sumi_initrd::Writer::new();
    for dir in ["bin", "etc"] {
        archive.add_dir(dir).map_err(|e| format!("{e:?}"))?;
    }
    // std-rules requires clock readings from at least two distinct CPUs.
    let config: &[u8] = if cores == 1 {
        br#"[service hellostd]
parent = init
program = /boot/bin/hello-std
restart = never
args = one two
"#
    } else {
        br#"[service stdrules]
parent = init
program = /boot/bin/std-rules
restart = never
ns = /boot
grants = job
"#
    };
    let mut services = include_str!("../../user/testconf/arm-boot-services.conf")
        .as_bytes()
        .to_vec();
    services.extend_from_slice(config);
    archive
        .add_file(
            "etc/console.conf",
            include_bytes!("../../user/conf/console.conf"),
        )
        .map_err(|e| format!("{e:?}"))?;
    archive
        .add_file(
            "etc/drivers.conf",
            include_bytes!("../../user/conf/drivers-arm.conf"),
        )
        .map_err(|e| format!("{e:?}"))?;
    archive
        .add_file("etc/services.conf", &services)
        .map_err(|e| format!("{e:?}"))?;
    archive
        .add_file("etc/arch", b"aarch64")
        .map_err(|e| format!("{e:?}"))?;
    crate::user::arm_boot_programs(root, &mut archive)?;
    if blank {
        archive
            .add_file("etc/blank", b"")
            .map_err(|e| format!("{e:?}"))?;
    }
    let initrd = archive.finish();
    image::write_initrd(&esp, &initrd)?;
    fs::write(
        esp.join("boot/limine/limine.conf"),
        image::limine_conf("arm-boot-check", None),
    )
    .map_err(io)?;
    // No network card: the boot module here has no driver for one, and no step uses a network.
    let mut cmd = machine(&dir, cpu, cores, None)?;
    cmd.arg("-no-reboot");
    let now = crate::kura::now_ns();
    let name = format!("scratch-{now}.img");
    let disk = dir.join(&name);
    let mut system = Vec::new();
    if blank {
        cmd.args([
            "-blockdev",
            "driver=null-co,node-name=data,size=134217728,read-zeroes=on",
        ]);
    } else {
        // Root alone, written directly into the scratch pool (KuraFS 6M-2).
        let seed = crate::kura::Seed {
            accounts: crate::accounts::files_for(root, crate::accounts::Source::RootOnly)?,
            console_conf: include_bytes!("../../user/conf/console.conf").to_vec(),
            applications: Vec::new(),
            etc_files: Vec::new(),
        };
        let archive = sumi_initrd::Archive::new(&initrd);
        system.push(image::SysFile{path:"etc/services.conf".into(),mode:0o644,data:b"[service diskhello]\nparent = init\nprogram = /sys/services/hello-std\nrestart = never\nargs = from-kura\n".to_vec()});
        system.push(image::SysFile {
            path: "services/hello-std".into(),
            mode: 0o755,
            data: archive
                .find("bin/hello-std")
                .ok_or("missing hello-std")?
                .to_vec(),
        });
        if disk.exists() {
            return Err("scratch disk name collision".into());
        }
        crate::kura::make_image(&disk, crate::kura::KURA_DISK_BYTES, false, now, &seed)?;
        crate::kura::sync_sys(&disk, &system, now)?;
        cmd.args(["-drive", &format!("if=none,id=data,format=raw,file={name}")]);
    }
    cmd.args([
        "-device",
        "virtio-blk-pci,drive=data,disable-legacy=on,addr=0x2",
    ]);
    let status = qemu::run_serial(cmd, 90, &qemu::Console::live(), &mut |_| {})?;
    fs::write(
        dir.join(format!("serial-{cpu}-{cores}-{blank}.log")),
        &status.output,
    )
    .map_err(io)?;
    if !passed(status.code, &status.output, cores, blank)
        || (cpu == "cortex-a72" && !status.output.contains("seeded from device tree rng-seed"))
    {
        return Err(format!(
            "ARM boot check failed ({:?}), see {}",
            status.code,
            dir.display()
        ));
    }
    if !blank {
        if !crate::kura::check_image(&disk)?.is_clean() {
            return Err("ARM scratch pool did not check clean".into());
        }
        crate::kura::check_sys_files(&disk, &system)?;
        fs::remove_file(disk).map_err(io)?;
        println!("xtask: ARM Kura check and system file comparison passed");
    }
    Ok(ExitCode::SUCCESS)
}

/// Firmware poweroff also exits with zero after a panic. Require every
/// milestone in order, exactly one kernel entry and a complete final record.
fn passed(code: Option<i32>, output: &str, cores: u32, blank: bool) -> bool {
    let banner = "Sumi aarch64 EL1 counter=";
    if code != Some(0) || output.contains("ARM panic:") || output.matches(banner).count() != 1 {
        return false;
    }
    let mut lines = output.lines();
    let cpu = format!(" CPUs={cores} display=");
    let steps = [
        banner,
        "DTB Platform",
        "PMM:",
        "■ Sumi ",
        "heap: shared allocator round trip passed",
        "log: framebuffer and ring passed",
        "ChaCha20: generation and erasure passed",
        "GICv3 ITS: PCI MSI-X enabled",
        "GICv3: ",
        "context: 64 ",
        "GICv3: 3 timer ",
        "RAM=",
        "VM: isolation, protection and reclamation passed",
        "EL0 interp_stub: exit=70",
        "EL0 fault_null: translation fault at 0",
        "EL0 relro_write: write permission fault in RELRO",
        "entering EL0 exit_zero",
        "EL0 exit_zero: RELRO=4096 exit=0",
        "EL0 demand faults: ",
        "scheduler: timer preemption passed",
        "scheduler: sleep and join passed for ",
        "objects: mutex, timer, port and job charges passed",
        "uaccess: recoverable load, store and word faults passed",
        "process: bad_ptr",
        "process: copy_fault",
        "process: read_fault",
        "process: handle_rules",
        "process: chan_rules",
        "process: stack_small",
        "process: deep_main",
        "process: vmo_rules",
        "process: hello-std",
        "process: cores",
        "process: 10 syscall fixtures passed",
        if blank {
            "virtio-blk: MSI-X delivered, blank disk detected"
        } else {
            "virtio-blk: MSI-X delivered, Kura service launched"
        },
        if cores == 1 {
            "services: init, nsd and hellostd passed"
        } else {
            "services: init, nsd and stdrules passed"
        },
    ];
    for step in steps {
        let Some(line) = lines.find(|line| qemu::strip_ansi(line).starts_with(step)) else {
            return false;
        };
        if step == "■ Sumi " && !qemu::strip_ansi(line).ends_with("  aarch64") {
            return false;
        }
        if step == "GICv3: " && line != format!("GICv3: {} secondary CPUs acknowledged", cores - 1)
        {
            return false;
        }
        if step == "GICv3: 3 timer "
            && line != format!("GICv3: 3 timer interrupts on each of {cores} CPUs")
        {
            return false;
        }
        if step == "scheduler: sleep and join passed for "
            && line != format!("{step}{cores} workers")
        {
            return false;
        }
        if step == "EL0 demand faults: "
            && !line
                .strip_prefix(step)
                .and_then(|s| s.strip_suffix(", all charges returned"))
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n > 0)
        {
            return false;
        }
        if step == "RAM=" && !line.contains(&cpu) {
            return false;
        }
    }
    lines.next() == Some("Sumi ARM boot check passed") && lines.all(|line| line.is_empty())
}

pub(crate) fn kernel(root: &Path, dir: &Path, check: bool) -> Result<std::path::PathBuf, String> {
    build_kernel(root, dir, check, None, false)
}
pub(crate) fn build_kernel(
    root: &Path,
    dir: &Path,
    check: bool,
    fixtures: Option<&crate::user::Elfs>,
    lint: bool,
) -> Result<std::path::PathBuf, String> {
    let target = Guest::Arm.kernel();
    let output = if fixtures.is_some() {
        "target/kernel-arm-tests"
    } else if check {
        "target/sumi/aarch64/cargo/kernel-check"
    } else {
        "target/sumi/aarch64/cargo/kernel"
    };
    let compile = |subcommand: &str| -> Result<(), String> {
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command
            .current_dir(root)
            .env(
                "RUSTFLAGS",
                "-C relocation-model=static -C link-arg=-zmax-page-size=4096",
            )
            .args([
                subcommand,
                "-p",
                "sumi-kernel",
                "--release",
                "--target",
                target,
                "--target-dir",
                output,
            ]);
        if let Some(programs) = fixtures {
            command
                .args(["--features", "ktest"])
                .envs(programs.iter().map(|(key, path)| (*key, path)));
        }
        if crate::desktop_memory::selected() == crate::desktop_memory::Memory::EightGiB {
            command.args(["--features", "desktop-capacity"]);
        }
        if check {
            command.args(["--features", "arm-boot-check"]);
        }
        if subcommand == "clippy" {
            command.args(["--no-deps", "--", "-D", "warnings"]);
        }
        let status = command.status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("ARM kernel {subcommand} failed"));
        }
        Ok(())
    };
    if lint {
        compile("clippy")?;
    }
    compile("build")?;
    image::ensure_limine(root)?;
    let esp = dir.join("esp");
    let io = |e: std::io::Error| e.to_string();
    fs::create_dir_all(esp.join("EFI/BOOT")).map_err(io)?;
    fs::create_dir_all(esp.join("boot/limine")).map_err(io)?;
    fs::copy(
        root.join("target/limine/BOOTAA64.EFI"),
        esp.join("EFI/BOOT/BOOTAA64.EFI"),
    )
    .map_err(io)?;
    fs::copy(
        root.join(output).join(target).join("release/sumi-kernel"),
        esp.join("boot/sumi-kernel"),
    )
    .map_err(io)?;
    Ok(esp)
}
// Keep the same GICv3 and ITS on TCG and HVF. Apple's in-kernel
// interrupt controller exposes a different MSI interface on newer QEMU.
const VIRT: &str = "virt,gic-version=3,acpi=off,highmem=off,kernel-irqchip=off";

fn virt_machine() -> &'static str {
    match crate::desktop_memory::selected() {
        crate::desktop_memory::Memory::Low => VIRT,
        // Keep PCI and GIC apertures below guest RAM on both profiles.
        crate::desktop_memory::Memory::EightGiB => {
            "virt,gic-version=3,acpi=off,highmem=on,highmem-ecam=off,highmem-mmio=off,highmem-redists=off,kernel-irqchip=off"
        }
    }
}

/// Probe a paused machine without opening an ESP or a data disk. Guest failures
/// after startup must always reach the caller, even during automatic selection.
pub(crate) fn probe_hvf() -> Result<(), String> {
    use std::{io::Write, process::Stdio};
    if !cfg!(target_os = "macos") || Guest::native()? != Guest::Arm {
        return Err("HVF requires a native ARM Mac".into());
    }
    let mut child = Command::new(qemu::emulator(Guest::Arm))
        .args([
            "-machine",
            virt_machine(),
            "-cpu",
            "host",
            "-accel",
            "hvf",
            "-m",
            crate::desktop_memory::selected().qemu(),
            "-smp",
            "4",
            "-display",
            "none",
            // The guest never runs. This keeps QEMU from adding its default network card.
            "-nic",
            "none",
            "-serial",
            "none",
            "-monitor",
            "stdio",
            "-S",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child.stdin.take().unwrap().write_all(b"quit\n");
    let result = child.wait_with_output().map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_owned());
    }
    sent.map_err(|e| e.to_string())
}

fn automatic_hvf() -> Result<(), String> {
    // QEMU 9.1 aborts inside hvf_vcpu_exec on this display workload.
    // Keep an explicit HVF request available for testing other versions.
    let version = qemu::doctor(Guest::Arm)?;
    if version.starts_with("QEMU emulator version 9.1.") {
        return Err("QEMU 9.1 HVF can abort during graphical input".into());
    }
    probe_hvf()
}

pub fn launch_cpu(headless: bool) -> Result<&'static str, String> {
    let choice = match std::env::var("SUMI_ARM_ACCEL") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => if headless { "tcg" } else { "auto" }.to_owned(),
        Err(e) => return Err(e.to_string()),
    };
    match choice.as_str() {
        "tcg" => Ok("max"),
        "hvf" => probe_hvf().map(|()| "host"),
        "auto" => match automatic_hvf() {
            Ok(()) => Ok("host"),
            Err(reason) => {
                eprintln!("xtask: using TCG because HVF preflight failed ({reason})");
                Ok("max")
            }
        },
        _ => Err("SUMI_ARM_ACCEL expects auto, hvf or tcg".into()),
    }
}

pub(crate) fn machine(
    dir: &Path,
    cpu: &str,
    cores: u32,
    net: Option<NetProfile>,
) -> Result<Command, String> {
    let io = |e: std::io::Error| e.to_string();
    let firmware = qemu::firmware(Guest::Arm);
    fs::copy(firmware.join("edk2-arm-vars.fd"), dir.join("vars.fd")).map_err(io)?;
    Ok(command(
        dir,
        cpu,
        cores,
        Path::new("vars.fd"),
        Path::new("esp"),
        net,
    ))
}

/// The machine, with the network card of x86's behind `net` ([`crate::net::args`]), or with none.
pub fn command(
    dir: &Path,
    cpu: &str,
    cores: u32,
    vars: &Path,
    esp: &Path,
    net: Option<NetProfile>,
) -> Command {
    let firmware = qemu::firmware(Guest::Arm);
    let mut cmd = Command::new(qemu::emulator(Guest::Arm));
    cmd.current_dir(dir)
        .args([
            "-machine",
            virt_machine(),
            "-cpu",
            cpu,
            "-accel",
            if cpu == "host" {
                "hvf"
            } else {
                "tcg,thread=multi"
            },
            "-m",
            crate::desktop_memory::selected().qemu(),
            "-smp",
            &cores.to_string(),
            "-serial",
            "stdio",
        ]);
    crate::gpu::devices(&mut cmd, Guest::Arm);
    cmd.args([
        "-device",
        "virtio-keyboard-pci,disable-legacy=on,addr=0x4",
        "-device",
        "virtio-mouse-pci,disable-legacy=on,addr=0x5",
    ]);
    match net {
        Some(profile) => cmd.args(crate::net::args(profile)),
        None => cmd.args(["-nic", "none"]),
    };
    cmd.args([
        "-drive",
        &format!(
            "if=pflash,format=raw,readonly=on,file={}",
            firmware.join("edk2-aarch64-code.fd").display()
        ),
        "-drive",
        &format!("if=pflash,format=raw,file={}", vars.display()),
        "-drive",
        &format!("if=none,id=esp,format=raw,file=fat:rw:{}", esp.display()),
        "-device",
        "virtio-blk-pci,drive=esp,bootindex=0,disable-legacy=on,addr=0x3",
    ]);
    cmd
}

/// What a launch does to the disk it attaches.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum DiskUse {
    /// Explicit `build` output: made or refreshed on the host.
    Build,
    /// A disposable scripted boot: a fresh image every time.
    Scratch,
    /// An interactive boot: the disk is attached as found, after its sealed `sys` is brought
    /// up to this build when it is safe to (never creating or replacing it).
    Interactive,
    /// Any other boot: attached byte for byte.
    AsFound,
}

fn disk_use(build_only: bool, headless: bool, scripted: bool) -> DiskUse {
    if build_only {
        DiskUse::Build
    } else if headless && scripted {
        DiskUse::Scratch
    } else if !headless {
        DiskUse::Interactive
    } else {
        DiskUse::AsFound
    }
}

/// The network of a launch: a scripted boot's is the checks', and any other's is `run`'s, as on
/// x86.
fn network(headless: bool, scripted: bool) -> NetProfile {
    if headless && scripted {
        NetProfile::Check
    } else {
        NetProfile::Run
    }
}

/// The lock and selection for a disk that is attached as found. An interactive launch first
/// refreshes a safe existing disk's `/sys` under the lock, as x86 `run` does; an unsafe,
/// full or missing one is attached (or left out) unchanged.
fn attach_existing<'a>(
    use_of_disk: DiskUse,
    mode: crate::kura::RunMode,
    disk: &'a Path,
    sys: &[image::SysFile],
) -> Result<(fs::File, Option<&'a Path>), String> {
    mode.attach(
        Guest::Arm,
        disk,
        (use_of_disk == DiskUse::Interactive).then_some(sys),
    )
}

// Owner-only, existing directories as well as fresh ones. The ESP held account hashes before
// KuraFS 6M-2; kept as defence in depth.
fn private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir)
        .and_then(|_| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
        .map_err(|e| format!("{}: {e}", dir.display()))
}

#[allow(clippy::too_many_arguments)]
pub fn launch(
    root: &Path,
    build_only: bool,
    console: bool,
    cmdline: String,
    headless: bool,
    timeout: Option<u64>,
    login: Option<bool>,
    fude: Option<&[qemu::Step]>,
    mode: crate::kura::RunMode,
) -> Result<ExitCode, String> {
    use crate::kura;
    let recovery = mode != kura::RunMode::Ordinary;
    if recovery && (build_only || login.is_some() || fude.is_some()) {
        return Err("explicit recovery is available only with run".into());
    }
    if cmdline.contains(['\n', '\r']) {
        return Err("the kernel command line must not contain a newline".into());
    }
    let cpu = if build_only {
        "max"
    } else {
        launch_cpu(headless)?
    };
    if !build_only {
        println!(
            "xtask: aarch64 virt, {}",
            if cpu == "host" {
                "HVF (host)"
            } else {
                "TCG (max)"
            }
        );
    }
    let (which, cmdline) = if fude.is_some() {
        (image::Ramdisk::Login, String::new())
    } else {
        crate::run_profile(build_only || console, cmdline)
    };
    let dir = root.join(if fude.is_some() {
        "target/sumi/aarch64/fude"
    } else if login.is_some() && headless {
        "target/sumi/aarch64/login"
    } else {
        "target/sumi/aarch64/system"
    });
    private_dir(&dir)?;
    let esp = kernel(root, &dir, false)?;
    let _c_lock = crate::lock_dir(root.join("target/sumi/aarch64/musl-lock"))?;
    // The operator may drive an installer over a monitor. Even without
    // a local window, graphical installation media needs the real desktop
    // and Edit in the payload covered by the boot module's pin.
    let local = !headless || mode == kura::RunMode::InstallMedia;
    let (mut initrd, sys, applications) = image::arm_files(root, which, local, mode)?;
    drop(_c_lock);
    if recovery {
        initrd = image::recovery_module(&initrd)?;
    }
    if login.is_some() && headless {
        // As `Image::with_launcher`.
        initrd = image::without_kokoro(&initrd)?;
    }
    image::write_initrd(&esp, &initrd)?;
    let io = |e: std::io::Error| e.to_string();
    let boot_args = if login == Some(true) || fude.is_some() {
        format!("{cmdline} sumi.display=1920x1200")
    } else {
        cmdline.clone()
    };
    fs::write(
        esp.join("boot/limine/limine.conf"),
        image::limine_conf(&boot_args, None),
    )
    .map_err(io)?;
    // Separate interactive and automated account sets. Never refresh an x86 disk.
    let state = match (build_only, headless, console) {
        (true, _, _) => dir.join("build"),
        (false, true, true) => dir.join("scratch-console"),
        (false, true, false) => dir.join("scratch-graphical"),
        (false, false, _) => root.join("run/aarch64"),
    };
    private_dir(&state)?;
    let scripted = login.is_some() || fude.is_some();
    let use_of_disk = disk_use(build_only, headless, scripted);
    let fresh = use_of_disk == DiskUse::Scratch;
    let disk = if fresh {
        dir.join("login.img")
    } else if !headless && !build_only {
        state.join("disk.img")
    } else {
        kura::run_disk_path(&state)
    };
    // Only explicit build output and disposable scripted boots may be made or populated
    // here. Interactive boots may only refresh `sys` of an existing safe disk, in
    // `attach_existing`; every other boot attaches the source exactly as found.
    let (_lock, selected) = if matches!(use_of_disk, DiskUse::Build | DiskUse::Scratch) {
        let lock = kura::lock_disk(&disk)?;
        // Only creation paths need account seeds. In particular a damaged
        // local account file cannot prevent explicit recovery.
        let accounts = crate::accounts::files_for(root, crate::accounts::source(which, !headless))?;
        let seed = kura::Seed {
            accounts,
            console_conf: image::console_conf_of(&initrd)?,
            // These are console builds and scripted disks only. The local
            // desktop attaches an existing run disk. Never repopulate its
            // applications volume, even when the pinned sys carries Edit.
            applications,
            // The guest check files of `dnsd` and `llmd` on a Fude boot's disk; none on any
            // other, which keeps slirp's DNS forwarder.
            etc_files: image::login_etc_files(which),
        };
        if fresh {
            kura::make_image(&disk, kura::RUN_DISK_BYTES, true, kura::now_ns(), &seed)?;
        } else {
            let (_, message) = kura::keep_disk(disk.clone(), kura::now_ns(), &seed)?;
            if let Some(message) = message {
                eprintln!("{message}");
            }
        }
        let synced = kura::sync_sys(&disk, &sys, kura::now_ns())?;
        println!(
            "xtask: ARM system at {} ({} written, {} kept)",
            disk.display(),
            synced.written,
            synced.kept
        );
        if build_only {
            return Ok(ExitCode::SUCCESS);
        }
        (lock, Some(disk.as_path()))
    } else {
        attach_existing(use_of_disk, mode, &disk, &sys)?
    };
    let media = if mode == kura::RunMode::InstallMedia {
        let out = crate::kura_boot::media_dir(root, Guest::Arm)?;
        Some(crate::install::write_media(
            &out,
            Guest::Arm,
            which,
            &initrd,
            &sys,
        )?)
    } else {
        None
    };
    let make = || {
        let mut cmd = machine(&dir, cpu, 4, Some(network(headless, scripted)))?;
        qemu::attach_run_disks(&mut cmd, Guest::Arm, selected, media.as_ref())?;
        Ok::<_, String>(cmd)
    };
    if let Some(lines) = fude {
        let monitor = dir.join(crate::MONITOR_SOCKET);
        let mut cmd = make()?;
        cmd.args([
            "-display",
            "none",
            "-monitor",
            &format!("unix:{},server,nowait", monitor.display()),
        ]);
        let count = crate::pipeline_count();
        let steps = crate::guest_steps(Guest::Arm, &crate::fude_boot_script(lines, &count));
        qemu::run_until(
            cmd,
            &steps,
            &crate::fude_fail_on(lines),
            false,
            std::time::Duration::from_secs(crate::FUDE_BOOT_TIMEOUT),
            Some(&monitor),
            &qemu::Console::live(),
        )?;
        println!("xtask: ARM Fude boot passed");
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(large) = login.filter(|_| headless) {
        let headless_machine = || {
            let mut cmd = make()?;
            cmd.args(["-display", "none"]);
            Ok(cmd)
        };
        crate::desktop::login::check_machine(
            headless_machine,
            &dir,
            &qemu::Console::live(),
            timeout.unwrap_or(crate::desktop::WALKTHROUGH_TIMEOUT),
            &cmdline,
            large,
            crate::guest::Guest::Arm,
        )?;
        eprintln!("xtask: ARM graphical login passed");
        return Ok(ExitCode::SUCCESS);
    }
    Ok(if qemu::run_machine(make()?, headless, timeout)? {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

pub fn ktest(root: &Path, name: &str, runs: u32, cores: u32) -> Result<ExitCode, String> {
    let cpu = launch_cpu(true)?;
    if !(1..=4).contains(&cores)
        || !(1..=1000).contains(&runs)
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b':')
        || name.is_empty()
    {
        return Err("expected a kernel test name, 1..4 CPUs and 1..1000 runs".into());
    }
    let all = name == "all";
    if all && runs != 1 {
        return Err("--repeat requires one named test".into());
    }
    // A long SMP run and a single-test replay must never share writable firmware.
    let dir = root
        .join("target/sumi/aarch64/ktest")
        .join(if all { "suite" } else { "single" });
    let _lock = crate::lock_dir(dir.clone())?;
    let (fixtures, initrd) = image::arm_ktest(root)?;
    let esp = build_kernel(root, &dir, false, Some(&fixtures), all)?;
    image::write_initrd(&esp, &initrd)?;

    const SMP_ONE: &str = "sumi_kernel::arch::aarch64::smp::tests::smp1_smoke";
    const AP_FAILURE: &str = "sumi_kernel::arch::aarch64::smp::tests::core_indices_stay_dense";
    let boot = |name: &str, runs: u32| -> Result<String, String> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b':')
        {
            return Err("invalid kernel test name".into());
        }
        let batch = name == "all";
        let mut args = if batch {
            String::new()
        } else if runs == 1 {
            format!("ktest={name}")
        } else {
            format!("ktest={name} ktest_repeat={runs}")
        };
        let cores = if all && name == SMP_ONE { 1 } else { cores };
        if all && name == AP_FAILURE {
            args.push_str(" sumi.test_ap_fail");
        }
        if name == crate::SIP_OFF_TEST {
            args.push_str(" sumi.sip=off");
        }
        if name == crate::BLIT_COST_TEST {
            args.push_str(" sumi.display=1920x1200");
        }
        fs::write(
            esp.join("boot/limine/limine.conf"),
            image::limine_conf(&args, None),
        )
        .map_err(|e| e.to_string())?;
        let mut cmd = machine(&dir, cpu, cores, Some(NetProfile::Check))?;
        cmd.arg("-no-reboot");
        let status = qemu::run_serial(
            cmd,
            if batch {
                900
            } else {
                crate::repeat_timeout(runs)
            },
            &qemu::Console::live(),
            &mut |_| {},
        )?;
        fs::write(dir.join(format!("{name}.log")), &status.output).map_err(|e| e.to_string())?;
        if status.code != Some(0)
            || !status
                .output
                .lines()
                .any(|l| l.trim_end() == "ktest: ARM exit 16")
        {
            return Err(format!("ARM kernel test {name} failed"));
        }
        if batch {
            crate::check_summary(&status.output)?;
        } else {
            crate::check_repeat(&status.output, name, runs)?;
        }

        Ok(status.output)
    };
    let output = boot(name, runs)?;
    if all {
        let mut panics = std::collections::BTreeSet::new();
        let mut expected = None;
        for line in output.lines().map(str::trim_end) {
            if let Some(count) = line.strip_prefix("ktest: should_panic_count ") {
                expected = count.parse::<usize>().ok();
            }
            if let Some(test) = line.strip_prefix("ktest: should_panic ")
                && !panics.insert(test)
            {
                return Err(format!("duplicate should_panic test {test}"));
            }
        }
        if expected != Some(panics.len()) || panics.is_empty() {
            return Err("incomplete ARM should_panic list".into());
        }
        for test in panics {
            if !crate::panicked_as_expected(&boot(test, 1)?, test) {
                return Err(format!("{test} did not panic as expected"));
            }
        }
        boot(SMP_ONE, 1)?;
        boot(AP_FAILURE, 1)?;
        crate::check_sip_off_boot(&boot(crate::SIP_OFF_TEST, 1)?)?;
        let cost = boot(crate::BLIT_COST_TEST, 1)?;
        println!(
            "{}",
            crate::check_blit_for(&cost, crate::ARM_MEASURE_FB_LINE)?
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_interactive_arm_launch_refreshes_sys_in_place() {
        use crate::kura::RunMode::{InstallMedia, Ordinary, Recovery};
        let root = std::env::temp_dir().join(format!("xtask-arm-attach-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let disk = root.join("disk.img");
        let files = vec![image::SysFile {
            path: "etc/image".into(),
            mode: 0o644,
            data: b"new\n".to_vec(),
        }];
        // Missing: nothing attached, nothing made, in either mode.
        for mode in [DiskUse::Interactive, DiskUse::AsFound] {
            let (_lock, selected) = attach_existing(mode, Ordinary, &disk, &files).unwrap();
            assert_eq!(selected, None);
            assert!(!disk.exists());
        }
        crate::kura::make_image(&disk, 40 << 20, true, 1, &crate::kura::root_seed()).unwrap();
        let before = fs::read(&disk).unwrap();
        for (use_of_disk, mode) in [
            (DiskUse::AsFound, Ordinary),
            (DiskUse::AsFound, Recovery),
            (DiskUse::Interactive, Recovery),
            (DiskUse::Interactive, InstallMedia),
        ] {
            let (_lock, selected) = attach_existing(use_of_disk, mode, &disk, &files).unwrap();
            assert_eq!(selected, Some(disk.as_path()));
            assert!(fs::read(&disk).unwrap() == before);
        }
        {
            let (_lock, selected) =
                attach_existing(DiskUse::Interactive, Ordinary, &disk, &files).unwrap();
            assert_eq!(selected, Some(disk.as_path()));
        }
        assert!(fs::read(&disk).unwrap() != before);
        assert!(crate::kura::check_sys_files(&disk, &files).is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_build_and_scripted_headless_boots_prepare_a_disk_and_interactive_ones_refresh_sys() {
        for headless in [false, true] {
            for scripted in [false, true] {
                let want = match (headless, scripted) {
                    (true, true) => DiskUse::Scratch,
                    (false, _) => DiskUse::Interactive,
                    (true, false) => DiskUse::AsFound,
                };
                assert_eq!(disk_use(false, headless, scripted), want);
                assert_eq!(disk_use(true, headless, scripted), DiskUse::Build);
            }
        }
    }

    /// Only a scripted headless boot is kept off the real network: `run`, with a window or
    /// without, and a desktop a person uses have it, as on x86.
    #[test]
    fn only_scripted_headless_boots_are_kept_off_the_network() {
        for (headless, scripted, want) in [
            (false, false, NetProfile::Run),
            (false, true, NetProfile::Run),
            (true, false, NetProfile::Run),
            (true, true, NetProfile::Check),
        ] {
            assert_eq!(network(headless, scripted), want, "{headless} {scripted}");
        }
    }
    const GOOD: &str = "firmware
Sumi aarch64 EL1 counter=1000000000
DTB Platform {}
PMM: 123 frames
■ Sumi 0.1.0  aarch64
heap: shared allocator round trip passed
log: framebuffer and ring passed
ChaCha20: generation and erasure passed
GICv3 ITS: PCI MSI-X enabled
GICv3: 3 secondary CPUs acknowledged
context: 64 rounds
GICv3: 3 timer interrupts on each of 4 CPUs
RAM=123 CPUs=4 display=1024x768
VM: isolation, protection and reclamation passed
EL0 interp_stub: exit=70
EL0 fault_null: translation fault at 0
EL0 relro_write: write permission fault in RELRO
entering EL0 exit_zero
EL0 exit_zero: RELRO=4096 exit=0
EL0 demand faults: 4, all charges returned
scheduler: timer preemption passed
scheduler: sleep and join passed for 4 workers
objects: mutex, timer, port and job charges passed
uaccess: recoverable load, store and word faults passed
process: bad_ptr
process: copy_fault
process: read_fault
process: handle_rules
process: chan_rules
process: stack_small
process: deep_main
process: vmo_rules
process: hello-std
process: cores
process: 10 syscall fixtures passed
virtio-blk: MSI-X delivered, Kura service launched
services: init, nsd and stdrules passed
Sumi ARM boot check passed
";
    #[test]
    fn serial_outcome_needs_exit_and_complete_evidence() {
        assert!(passed(Some(0), GOOD, 4, false));
        for code in [None, Some(33), Some(1)] {
            assert!(!passed(code, GOOD, 4, false));
        }
        assert!(!passed(Some(0), GOOD, 1, false));
        for bad in [
            GOOD.repeat(2),
            GOOD.replace("Kura service launched", "blank disk detected"),
            GOOD.replace("MSI-X delivered", "INTx"),
            GOOD.replace("each of 4", "each of 1"),
            GOOD.replace("3 secondary", "2 secondary"),
            GOOD.replace("ChaCha20", "missing"),
            GOOD.replace("GICv3:", "ARM panic:"),
            GOOD.replace("exit=0", "exit=1"),
            GOOD.replace("PMM:", "missing"),
            GOOD.replace("faults: 4", "faults: 0"),
            GOOD.replace("VM:", "missing"),
            GOOD.replace("write permission fault", "translation fault"),
            GOOD.replace("4 workers", "1 workers"),
            GOOD.replace("timer preemption passed", "timer preemption failed"),
            GOOD.replace("process: hello-std", "missing"),
            GOOD.replace("10 syscall", "9 syscall"),
            GOOD.replace("uaccess:", "missing"),
            GOOD.replace("stdrules", "hellostd"),
            GOOD.replace("heap:", "missing"),
            GOOD.replace("  aarch64", "  x86_64"),
            GOOD.replace("check passed", "check pass"),
        ] {
            assert!(!passed(Some(0), &bad, 4, false));
        }
    }
}
