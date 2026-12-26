//! Launches the Sumi image in QEMU.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::guest::Guest;
use crate::key_room::{self, KeyRoom};
use crate::net::NetProfile;
use crate::pace::Pace;

/// A linked worktree may share the primary checkout's ignored QEMU installation.
/// Avoid searching arbitrary ancestors (including for archives and bare repositories).
fn primary_checkout(root: &Path) -> Option<PathBuf> {
    if !root.join(".git").is_file() {
        return None;
    }
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let common = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?.trim_end());
    if !common.is_absolute() || !common.ends_with(".git") {
        return None;
    }
    Some(common.parent()?.to_owned())
}

/// Select the executable and its matching firmware together, per architecture.
fn installation(root: &Path, primary: Option<&Path>, guest: Guest) -> (PathBuf, PathBuf) {
    let name = match guest {
        Guest::Arm => "qemu-system-aarch64",
        Guest::X86 => "qemu-system-x86_64",
    };
    for checkout in std::iter::once(root).chain(primary) {
        let prefix = checkout.join("third_party-fetched/qemu");
        let binary = prefix.join("bin").join(name);
        if binary.is_file() {
            return (binary, prefix.join("share/qemu"));
        }
    }
    (name.into(), "/opt/homebrew/share/qemu".into())
}

fn selected(guest: Guest) -> (PathBuf, PathBuf) {
    static PRIMARY: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let root = crate::workspace_root();
    let primary = PRIMARY.get_or_init(|| primary_checkout(&root));
    installation(&root, primary.as_deref(), guest)
}

pub fn emulator(guest: Guest) -> PathBuf {
    selected(guest).0
}

pub fn firmware(guest: Guest) -> PathBuf {
    std::env::var_os("SUMI_QEMU_SHARE")
        .map(PathBuf::from)
        .unwrap_or_else(|| selected(guest).1)
}

pub fn doctor(guest: Guest) -> Result<String, String> {
    let program = emulator(guest);
    let version = Command::new(&program)
        .arg("--version")
        .output()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    if !version.status.success() {
        return Err(format!("{} --version failed", program.display()));
    }
    for file in firmware_files(guest) {
        let path = firmware(guest).join(file);
        if !path.is_file() {
            return Err(format!("{} missing, set SUMI_QEMU_SHARE", path.display()));
        }
    }
    Ok(format!(
        "{} ({})",
        String::from_utf8_lossy(&version.stdout)
            .lines()
            .next()
            .unwrap_or_default(),
        program.display()
    ))
}

/// Qualification fingerprints exactly the files the guest doctor requires.
pub(crate) fn firmware_files(guest: Guest) -> [&'static str; 3] {
    match guest {
        Guest::Arm => [
            "edk2-aarch64-code.fd",
            "edk2-arm-vars.fd",
            "vgabios-bochs-display.bin",
        ],
        Guest::X86 => [
            "edk2-x86_64-code.fd",
            "edk2-i386-vars.fd",
            "vgabios-stdvga.bin",
        ],
    }
}

/// Exit code QEMU reports when the kernel wrote `QemuExit::Success` to the debug-exit port.
const EXIT_SUCCESS: i32 = 33;
/// Exit code QEMU reports when the kernel wrote `QemuExit::Failure` to the debug-exit port.
pub const EXIT_FAILURE: i32 = 35;

/// Result of a test boot ([`run_test`]).
pub struct Status {
    /// Whether QEMU exited with code 33 (a timeout is a failure).
    pub success: bool,
    /// QEMU's real exit code (33/35 from the kernel's debug-exit); `None` if killed by the timeout.
    pub code: Option<i32>,
    /// Everything the kernel printed to the serial port.
    pub output: String,
}

/// The number of cores QEMU gives the machine, but for the single-core test boot.
pub const CORES: u32 = 4;

/// The writable files a boot uses, relative to the workspace root: the ESP directory, the
/// firmware's variable store and the virtio disk's image. Boots that run at the same time
/// each have their own ([`Files::in_dir`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files {
    pub guest: crate::guest::Guest,
    pub cpu: &'static str,
    pub esp: PathBuf,
    pub vars: PathBuf,
    pub disk: PathBuf,
}

impl Files {
    /// The files `build`, `run` and `screenshot` use: `target/sumi/esp`,
    /// `target/sumi/ovmf-vars.fd` and [`DISK_IMAGE`].
    pub fn shared() -> Files {
        Files {
            guest: crate::guest::Guest::X86,
            cpu: "max",
            esp: PathBuf::from("target/sumi/esp"),
            vars: PathBuf::from("target/sumi/ovmf-vars.fd"),
            disk: PathBuf::from(DISK_IMAGE),
        }
    }

    /// The files of a boot with its own directory `dir` (relative to the workspace root):
    /// `esp`, `ovmf-vars.fd` and `disk.img` in it.
    pub fn in_dir(dir: &Path) -> Files {
        Files {
            guest: crate::guest::Guest::X86,
            cpu: "max",
            esp: dir.join("esp"),
            vars: dir.join("ovmf-vars.fd"),
            disk: dir.join("disk.img"),
        }
    }

    /// A path as QEMU's `-drive` option takes it: `,` separates options and `fat:` drives take
    /// the text after the last `:` as the directory, so neither may appear.
    fn arg(path: &Path) -> &str {
        let s = path.to_str().expect("boot paths are UTF-8");
        assert!(
            !s.contains([',', ':']),
            "a boot path QEMU cannot take: {s:?}"
        );
        s
    }
}

/// Where a boot's serial output (and the xtask lines about it) goes: echoed as it arrives
/// (one boot at a time), or kept for the caller to print with the boot's result (boots run in
/// parallel). Either way the lines are kept until [`Console::take`], for [`Console::find`].
/// Clones share the kept text.
#[derive(Clone)]
pub struct Console {
    live: bool,
    trace: Option<Arc<crate::runner::qualification::BootTrace>>,
    text: Arc<Mutex<String>>,
}

impl Console {
    /// Echoes every line at once.
    pub fn live() -> Console {
        Console {
            live: true,
            text: Arc::default(),
            trace: None,
        }
    }

    /// Keeps every line for [`Console::take`].
    pub fn kept() -> Console {
        Console {
            live: false,
            text: Arc::default(),
            trace: None,
        }
    }

    /// The script observer sees only step kinds and detached files. Raw
    /// console text remains in memory for the existing matchers.
    pub(crate) fn recording(trace: Arc<crate::runner::qualification::BootTrace>) -> Self {
        Self {
            trace: Some(trace),
            ..Self::kept()
        }
    }

    /// Prints or keeps `line` (kept either way, for [`Console::find`]).
    pub fn line(&self, line: &str) {
        if self.live {
            println!("{line}");
        }
        let mut text = self.text.lock().unwrap_or_else(|e| e.into_inner());
        text.push_str(line);
        text.push('\n');
    }

    /// The message (ANSI codes stripped) of the first line kept so far with the tag `tag` whose
    /// message contains `text` (as a boot step matches: [`split_line`]).
    pub fn find(&self, tag: &str, text: &str) -> Option<String> {
        let kept = self.text.lock().unwrap_or_else(|e| e.into_inner());
        kept.lines().find_map(|line| {
            let line = strip_ansi(line);
            let (t, message) = split_line(&line)?;
            (t == tag && message.contains(text)).then(|| message.to_owned())
        })
    }

    /// A snapshot of selected service lines, excluding monitor commands.
    pub fn service_log(&self, tags: &[&str]) -> String {
        let kept = self.text.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::new();
        for line in kept.lines() {
            let line = strip_ansi(line);
            if split_line(&line).is_some_and(|(tag, _)| tags.contains(&tag)) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out
    }

    /// The lines kept so far (none if live: they were printed), leaving none kept.
    pub fn take(&self) -> String {
        let text = std::mem::take(&mut *self.text.lock().unwrap_or_else(|e| e.into_inner()));
        if self.live { String::new() } else { text }
    }
}

/// The QEMU command shared by every mode (machine, serial, firmware, the ESP, the virtio
/// disk and the network card), for a machine with `cores` cores booting from `files`.
/// A reset ends QEMU (`-no-reboot`), so a kernel that resets the machine never boots twice by
/// accident. The network is the checks' ([`NetProfile::Check`]): an automated session never
/// reaches the real network.
pub(crate) fn base_command(root: &Path, files: &Files, cores: u32) -> Command {
    machine_command(root, files, cores, false, NetProfile::Check)
}

/// The x86 run path uses only the locked image selected for this boot.
/// In particular, never fall back to the shared screenshot disk. Its network is `run`'s
/// ([`NetProfile::Run`]: full outgoing access).
pub(crate) fn run_command(
    root: &Path,
    disk: Option<&Path>,
    media: Option<&crate::install::Media>,
) -> Result<Command, String> {
    let mut cmd = boot_devices(root, &Files::shared(), CORES, true, NetProfile::Run);
    attach_run_disks(&mut cmd, Guest::X86, disk, media)?;
    Ok(cmd)
}

/// Only a launch with fresh, read-only installation media identifies a blank
/// target. The operator can compare this launch's ID with the console, even
/// when two candidate images have identical sizes and all-zero contents.
/// The ID belongs to one QEMU attachment, never to the persistent image.
/// It cannot replace the guest's complete blank check under exclusive access.
pub(crate) fn attach_run_disks(
    cmd: &mut Command,
    guest: Guest,
    disk: Option<&Path>,
    media: Option<&crate::install::Media>,
) -> Result<(), String> {
    use password_hash::rand_core::{OsRng, RngCore};

    let Some(media) = media else {
        attach_disk(cmd, guest, disk);
        return Ok(());
    };
    if let Some(path) = disk {
        let mut bytes = [0; 8];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| "cannot identify the installation target")?;
        let serial = std::num::NonZeroU64::new(u64::from_be_bytes(bytes))
            .ok_or("invalid installation target ID")?;
        println!(
            "xtask: installation target {} ID {serial:016X}",
            path.display()
        );
        primary_device(cmd, guest, path, &format!(",serial={serial:016X}"));
    }
    attach_install_disk(cmd, media);
    Ok(())
}

pub(crate) fn attach_disk(cmd: &mut Command, guest: Guest, disk: Option<&Path>) {
    if let Some(path) = disk {
        primary_device(cmd, guest, path, "");
    }
}

fn primary_device(cmd: &mut Command, guest: Guest, path: &Path, serial: &str) {
    let slot = match guest {
        Guest::X86 => 3,
        Guest::Arm => 2,
    };
    cmd.args([
        "-drive",
        &format!("if=none,id=disk0,format=raw,file={}", Files::arg(path)),
        "-device",
        &format!("virtio-blk-pci,drive=disk0,disable-legacy=on,addr=0x{slot}{serial}"),
    ]);
}

/// The PCI slot of the export disk (KuraFS 6K-1; owner ruling Q8: one export disk, blk1, in
/// rescue only), on both guests: drivers.conf and drivers-arm.conf name it as `@00:08.0`, past
/// every other device xtask attaches (x86: the boot display 2, the system disk 3; ARM: the boot
/// display 1, the system disk 2, the ESP 3, the keyboard 4, the mouse 5; both: the GPU 6, the
/// network card 7).
pub(crate) const EXPORT_SLOT: u8 = 8;

/// The export disk's size in bytes: 64 MiB of zeros, sparse.
pub(crate) const EXPORT_DISK_BYTES: u64 = 64 << 20;

/// A disposable export disk: only [`fresh_export_image`] makes one, so no boot ever attaches
/// an image it did not just write.
pub(crate) struct ExportImage(PathBuf);

/// Writes (again) the export disk of the boot in `dir`, `dir/export.img`: [`EXPORT_DISK_BYTES`]
/// of zeros, sparse; whatever an earlier run left there is gone. The old file is removed and
/// a new one made with `create_new` (6K-1b), so a link left at that name is removed, never
/// followed: nothing outside `dir` is ever written.
pub(crate) fn fresh_export_image(dir: &Path) -> Result<ExportImage, String> {
    let path = dir.join("export.img");
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("cannot remove {}: {e}", path.display()));
        }
        _ => {}
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.set_len(EXPORT_DISK_BYTES)
        .map_err(|e| format!("cannot size {}: {e}", path.display()))?;
    Ok(ExportImage(path))
}

/// Attaches `image` as the export disk: drive `disk1` (the monitor's `block_resize disk1 …`),
/// at [`EXPORT_SLOT`].
pub(crate) fn attach_export_disk(cmd: &mut Command, image: &ExportImage) {
    cmd.args([
        "-drive",
        &format!("if=none,id=disk1,format=raw,file={}", Files::arg(&image.0)),
        "-device",
        &format!("virtio-blk-pci,drive=disk1,disable-legacy=on,addr=0x{EXPORT_SLOT:x}"),
    ]);
}

/// Reuse the recovery-only second slot for installation. QEMU reports
/// VIRTIO_BLK_F_RO so even a guest writer cannot modify this payload.
pub(crate) fn attach_install_disk(cmd: &mut Command, media: &crate::install::Media) {
    cmd.args([
        "-drive",
        &format!(
            "if=none,id=disk1,format=raw,readonly=on,file={}",
            Files::arg(media.path())
        ),
        "-device",
        &format!("virtio-blk-pci,drive=disk1,disable-legacy=on,addr=0x{EXPORT_SLOT:x}"),
    ]);
}

/// [`base_command`], where a reset restarts the machine instead if `allow_reset`, with the
/// network `net`.
fn machine_command(
    root: &Path,
    files: &Files,
    cores: u32,
    allow_reset: bool,
    net: NetProfile,
) -> Command {
    let mut cmd = boot_devices(root, files, cores, allow_reset, net);
    attach_disk(&mut cmd, files.guest, Some(&files.disk));
    cmd
}

/// The machine without its system disk, with the network `net`.
fn boot_devices(
    root: &Path,
    files: &Files,
    cores: u32,
    allow_reset: bool,
    net: NetProfile,
) -> Command {
    if files.guest == crate::guest::Guest::Arm {
        let mut cmd =
            crate::arm_boot::command(root, files.cpu, cores, &files.vars, &files.esp, Some(net));
        if !allow_reset {
            cmd.arg("-no-reboot");
        }
        return cmd;
    }
    let mut cmd = Command::new(emulator(Guest::X86));
    crate::gpu::devices(&mut cmd, Guest::X86);
    cmd.current_dir(root)
        .args([
            "-machine",
            "q35",
            "-cpu",
            "max",
            "-m",
            crate::desktop_memory::selected().qemu(),
            "-smp",
            &cores.to_string(),
            // Multi-threaded TCG: the vCPUs run truly in parallel on host threads, so races
            // between cores can show.
            "-accel",
            "tcg,thread=multi",
        ])
        .args(if allow_reset {
            &[][..]
        } else {
            &["-no-reboot"][..]
        })
        .args(["-serial", "stdio"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .args([
            "-drive",
            &format!(
                "if=pflash,format=raw,readonly=on,file={}",
                Files::arg(&firmware(Guest::X86).join("edk2-x86_64-code.fd"))
            ),
        ])
        .args([
            "-drive",
            &format!("if=pflash,format=raw,file={}", Files::arg(&files.vars)),
        ])
        // The ESP as an IDE disk that the firmware boots first.
        .args([
            "-drive",
            &format!(
                "if=none,id=esp,format=raw,file=fat:rw:{}",
                Files::arg(&files.esp)
            ),
        ])
        .args(["-device", "ide-hd,drive=esp,bootindex=0"])
        // The network card at 00:07.0. Naming a `-netdev` also keeps q35 from adding its
        // default e1000e card.
        .args(crate::net::args(net));
    cmd
}

/// The QEMU command for a boot check: [`base_command`] on `cores` cores, without a display.
pub fn headless_command(root: &Path, files: &Files, cores: u32) -> Command {
    headless_command_with(root, files, cores, NetProfile::Check)
}

/// Exercise the launcher's locked selection, including an absent device,
/// without inheriting the interactive machine's network or reboot policy.
pub(crate) fn recovery_check(root: &Path, files: &Files, disk: Option<&Path>) -> Command {
    let mut cmd = boot_devices(root, files, CORES, false, NetProfile::Check);
    attach_disk(&mut cmd, files.guest, disk);
    cmd.args(["-display", "none"]);
    cmd
}

/// [`headless_command`] with the network `net` (the login boot's forwards, phase 11
/// milestone 2 Task 10).
pub fn headless_command_with(root: &Path, files: &Files, cores: u32, net: NetProfile) -> Command {
    let mut cmd = machine_command(root, files, cores, false, net);
    cmd.args(["-display", "none"]);
    cmd
}

/// The QEMU command for a boot check whose kernel restarts the machine on purpose (the panic
/// page's boots): [`headless_command`] without `-no-reboot`, so a reset (RAM kept, as on a
/// warm restart) boots the same ESP again.
pub fn command_allowing_reset(root: &Path, files: &Files, cores: u32) -> Command {
    let mut cmd = machine_command(root, files, cores, true, NetProfile::Check);
    cmd.args(["-display", "none"]);
    cmd
}

/// The shared virtio disk's image, relative to the workspace root (`screenshot` makes a new
/// Kura disk there; `run` keeps one of its own, `kura::RUN_DISK`).
pub const DISK_IMAGE: &str = "target/sumi/disk.img";

/// Boots headless with a QEMU monitor, waits `after` seconds, saves a PNG screendump of the
/// display to `out` and quits QEMU.
pub fn screenshot(root: &Path, files: &Files, out: &Path, after: u64) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let out = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(out)
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&out);
    let sock = root.join(files.esp.parent().unwrap()).join("monitor.sock");
    let _ = std::fs::remove_file(&sock);

    let mut cmd = base_command(root, files, CORES);
    cmd.args(["-display", "none"])
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", sock.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let child = KillOnDrop::spawn(&mut cmd)?;
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut mon = loop {
            match UnixStream::connect(&sock) {
                Ok(s) => break s,
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!("cannot connect to the QEMU monitor: {e}"));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        mon.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_secs(after));
        mon.write_all(format!("screendump {} -f png\n", out.display()).as_bytes())
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sink = [0u8; 4096];
        while !out.exists() || std::fs::metadata(&out).map_or(true, |m| m.len() == 0) {
            let _ = mon.read(&mut sink); // drain monitor output; also paces the loop
            if Instant::now() >= deadline {
                return Err("screendump produced no file".into());
            }
        }
        // Give QEMU a moment to finish writing before quitting.
        std::thread::sleep(Duration::from_millis(500));
        let _ = mon.write_all(b"quit\n");
        Ok(())
    })();
    drop(child);
    let _ = std::fs::remove_file(&sock);
    result
}

/// Boots from `files` on [`CORES`] cores with the serial port on the terminal (and a display
/// window unless `headless`), until QEMU exits or after `timeout` seconds; whether it exited
/// with 0 or was stopped by the timeout.
pub fn run(
    root: &Path,
    files: &Files,
    headless: bool,
    timeout: Option<u64>,
) -> Result<bool, String> {
    // A user-requested restart should boot the same disk again. Ordinary
    // boot checks keep -no-reboot so an unexpected reset still fails them.
    run_machine(
        machine_command(root, files, CORES, true, NetProfile::Run),
        headless,
        timeout,
    )
}
pub fn run_machine(mut cmd: Command, headless: bool, timeout: Option<u64>) -> Result<bool, String> {
    if headless {
        cmd.args(["-display", "none"]);
    }
    // Killed when this returns, whichever way.
    let mut child = KillOnDrop::spawn(&mut cmd)?;
    let deadline = timeout.map(|s| Instant::now() + Duration::from_secs(s));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status.success());
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A QEMU child that is killed (and waited for) when dropped, however its owner leaves: a
/// boot task that panics or returns early (an `on_line` or console panic, a failed `try_wait`)
/// would otherwise leave QEMU running at full speed beside the other boots, since a
/// [`Child`] does not kill on drop.
struct KillOnDrop(Child);

impl KillOnDrop {
    fn spawn(cmd: &mut Command) -> Result<KillOnDrop, String> {
        cmd.spawn()
            .map(KillOnDrop)
            .map_err(|e| format!("failed to start qemu: {e}"))
    }
}

impl std::ops::Deref for KillOnDrop {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for KillOnDrop {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // Errors only mean it has already exited and been reaped.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// How often [`run_test`] looks whether QEMU has exited while no serial line comes.
const POLL: Duration = Duration::from_millis(100);

/// A test boot: boots from `files` on `cores` cores without a display, until QEMU exits or
/// after `timeout` seconds. Each serial line goes to `console` and to `on_line` as it arrives
/// (`on_line` runs on the calling thread), and all of them are returned in the status.
pub fn run_test(
    root: &Path,
    files: &Files,
    timeout: u64,
    cores: u32,
    console: &Console,
    on_line: &mut dyn FnMut(&str),
) -> Result<Status, String> {
    run_serial(base_command(root, files, cores), timeout, console, on_line)
}

pub fn run_serial(
    mut cmd: Command,
    timeout: u64,
    console: &Console,
    on_line: &mut dyn FnMut(&str),
) -> Result<Status, String> {
    cmd.args(["-display", "none"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = KillOnDrop::spawn(&mut cmd)?;
    let out = child.stdout.take().ok_or("qemu has no stdout")?;
    let (tx, rx) = mpsc::channel();
    // Ends when QEMU's stdout closes (it exited or was killed).
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut output = String::new();
    let mut take = |line: String| {
        console.line(&line);
        on_line(&line);
        output.push_str(&line);
        output.push('\n');
    };
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let code = loop {
        match rx.recv_timeout(POLL) {
            Ok(line) => take(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Stdout closed: QEMU is exiting; `try_wait` sees it soon.
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.code();
        }
        if Instant::now() >= deadline {
            break None;
        }
    };
    // Killed if it still runs (the timeout), so that its stdout closes.
    drop(child);
    // What QEMU wrote before it ended.
    let _ = reader.join();
    for line in rx.try_iter() {
        take(line);
    }
    Ok(Status {
        success: code == Some(EXIT_SUCCESS),
        code,
        output,
    })
}

/// Scripted test credential. Never include it in monitor or timeout diagnostics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Protected<'a>(pub &'a str);
impl std::fmt::Debug for Protected<'_> {
    fn fmt(&self, f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// One step of a boot check's script ([`run_until`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<'a> {
    /// Final step only. Require an actual successful machine exit.
    Ends {
        within_s: u64,
    },
    /// Wait for a log line with this tag (empty: any) whose message contains `text`.
    Expect { tag: &'a str, text: &'a str },
    /// Require exactly this service diagnostic at this step, even when it
    /// matches a general failure rule. Only this one occurrence qualifies.
    /// Panic and explicit `Forbid` checks still apply.
    ExpectFailure {
        tag: &'a str,
        text: &'a str,
    },
    /// Like `Expect`, but in any order: met by a matching line at any time during the run,
    /// before or after the steps around it. The script is done when every step is met.
    Seen { tag: &'a str, text: &'a str },
    /// Like `Seen`, met by a matching line at any time during the run (before it is reached
    /// too), but the ordered steps after it wait until it is met: for a line that may come
    /// before the steps around it and must have come before the next (plan 7d Task 4: a
    /// login dialogue's mark, before its console is typed on).
    Await { tag: &'a str, text: &'a str },
    /// Like `Seen`, but met only by a line after the steps before it are met: for a line that
    /// comes again after an event, in any order with the steps around it (task 4 review M10:
    /// a dialogue's mark after `dispd` restarts).
    SeenAfter { tag: &'a str, text: &'a str },
    /// Like `Seen` (it holds no order up), but for lines `(tag, text)` that must come in this
    /// order, each after the one before, other lines between them: met at the last (shutdown
    /// Task 5: one supervisor's stops, last started first). A line out of turn counts for
    /// nothing.
    InOrder(&'a [(&'a str, &'a str)]),
    /// Send this command to the QEMU monitor (HMP) once the steps before it are met; the
    /// run needs a monitor socket. Consecutive commands go [`MONITOR_GAP`] apart.
    Monitor(&'a str),
    /// Capture a fresh PPM. If requested, repeat only this command until
    /// the specified pixels match or the step or run deadline expires.
    Screendump {
        capture: &'a Path,
        wait_for: Option<PixelMatch<'a>>,
    },
    /// Type this text on the QEMU monitor once the steps before it are met: one `sendkey` a
    /// character ([`type_keys`]: printable ASCII and `\n` for Return), each held
    /// [`TYPE_HOLD_MS`] and at least [`TYPE_GAP`] apart (plan 7d Task 4, ruling L26). Every key
    /// waits until the keyboard has room for it ([`KeyRoom`]).
    Type(&'a str),
    Secret(Protected<'a>),
    /// Press these keys (QEMU's names, `meta_l-v`) once the steps before it are met. All go to QEMU
    /// in one write, so none waits for the answer to the one before, and each is held
    /// [`BATCH_HOLD_MS`]. The last has to differ from the others, or the run fails. For a press
    /// that has to come before the guest has done what the one before it asks for. They must not
    /// fill the keyboard ([`key_room::MOST`]), or nothing starts.
    Batch(&'a [&'a str]),
    /// The steps from here on, up to the next `Part`, check this. An error names it first. Met as
    /// soon as it is reached.
    Part(&'a str),
    /// Wait this many milliseconds before the next monitor command or typed key; met as soon
    /// as it is reached (phase 7.6: a program started by a typed line, kibi, has its job in
    /// front before the keys meant for it are typed).
    Pause(u64),
    /// The next ordered step must be met within this many seconds of the steps before it
    /// (wall-clock time); met as soon as it is reached.
    Within(u64),
    /// Like `Expect`, and the number after `text` in the line (`verify took 612 ms`) must be
    /// at most `max`: a larger one, or none, fails the run (ruling K9). One past `warn` still
    /// meets it, and the run prints a warning (ruling T2-I2).
    ExpectAtMost {
        tag: &'a str,
        text: &'a str,
        max: u64,
        warn: Option<u64>,
    },
    /// `ExpectAtMost` turned round: the number after `text` must be at least `min`; under
    /// `warn` it still meets it, with a warning (ruling T6-NC1: the login boot's machine room).
    ExpectAtLeast {
        tag: &'a str,
        text: &'a str,
        min: u64,
        warn: Option<u64>,
    },
    /// The next ordered step must *not* be met within this many seconds of the steps before
    /// it (wall-clock time): a lower bound, as `Within` is an upper one; met as soon as it is
    /// reached (ruling K9). Task 4's login boot is the first to use it.
    NotWithin(u64),
    /// From here on, a line matching `(tag, text)` fails the run, until a matching `Allow`;
    /// met as soon as it is reached (ruling K9).
    Forbid { tag: &'a str, text: &'a str },
    /// Ends the `Forbid` window with the same `(tag, text)`; met as soon as it is reached.
    Allow { tag: &'a str, text: &'a str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelMatch<'a> {
    pub reference: PixelSource<'a>,
    pub from: (usize, usize),
    pub to: (usize, usize),
    pub alternate: Option<(usize, usize)>,
    pub size: (usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelSource<'a> {
    Screenshot(&'a Path),
    Complement {
        reference: &'a Path,
        previous: &'a Path,
    },
    Solid([u8; 3]),
}

impl PixelMatch<'_> {
    /// The previous capture can show either target, or both. Wait for
    /// any missing region rather than accepting the same region twice.
    pub fn complements(
        &self,
        reference: &[u8],
        previous: &[u8],
        capture: &[u8],
    ) -> Result<bool, String> {
        let left = Self {
            alternate: None,
            ..*self
        };
        let right = Self {
            to: self.alternate.ok_or("missing alternate pixel target")?,
            ..left
        };
        let a = left.matches(reference, previous)?;
        let b = right.matches(reference, previous)?;
        let x = left.matches(reference, capture)?;
        let y = right.matches(reference, capture)?;
        Ok((a || b) && (x || y) && (a || x) && (b || y))
    }

    pub fn matches(&self, reference: &[u8], capture: &[u8]) -> Result<bool, String> {
        if let Some(to) = self.alternate {
            let first = PixelMatch {
                alternate: None,
                ..*self
            };
            let second = PixelMatch { to, ..first };
            return Ok(first.matches(reference, capture)? | second.matches(reference, capture)?);
        }
        if let PixelSource::Solid(rgb) = self.reference {
            let (w, h, actual) = ppm(capture)?;
            let (x, y) = self.to;
            if self.size != (1, 1) || x >= w || y >= h {
                return Err("invalid single-pixel comparison".into());
            }
            let at = 3 * (y * w + x);
            return Ok(actual[at..at + 3] == rgb);
        }
        let (w, h, expected) = ppm(reference)?;
        let (cw, ch, actual) = ppm(capture)?;
        let (width, height) = self.size;
        if (w, h) != (cw, ch)
            || width == 0
            || height == 0
            || [self.from, self.to].iter().any(|&(x, y)| {
                x.checked_add(width).is_none_or(|right| right > w)
                    || y.checked_add(height).is_none_or(|bottom| bottom > h)
            })
        {
            return Err(format!(
                "invalid pixel comparison for {w}x{h} and {cw}x{ch}"
            ));
        }
        Ok((0..height).all(|row| {
            let start = |(x, y)| 3 * ((y + row) * w + x);
            let a = start(self.from);
            let b = start(self.to);
            expected[a..a + 3 * width] == actual[b..b + 3 * width]
        }))
    }
}

fn check_screendump(
    capture: &Path,
    wait_for: Option<PixelMatch<'_>>,
    answer: &str,
) -> Result<bool, String> {
    if !answer.trim().is_empty() {
        return Err(format!("screendump failed: {}", answer.trim()));
    }
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let pixels = read(capture)?;
    match wait_for {
        Some(check) => match check.reference {
            PixelSource::Screenshot(path) => check.matches(&read(path)?, &pixels),
            PixelSource::Complement {
                reference,
                previous,
            } => check.complements(&read(reference)?, &read(previous)?, &pixels),
            PixelSource::Solid(_) => check.matches(&[], &pixels),
        },
        None => ppm(&pixels).map(|_| true),
    }
}

/// The `sendkey` commands that type `text`: one a character, held [`TYPE_HOLD_MS`], or the
/// first character no key types. Every printable ASCII character and `\n` (Return) types, on
/// the `us` layout (ruling L26): the shifted ones as `shift-<key>`.
pub fn type_keys(text: &str) -> Result<Vec<String>, char> {
    text.chars()
        .map(|c| {
            let key = match c {
                'a'..='z' | '0'..='9' => c.to_string(),
                'A'..='Z' => format!("shift-{}", c.to_ascii_lowercase()),
                ' ' => "spc".into(),
                '\n' => "ret".into(),
                _ => match punctuation(c) {
                    Some((key, false)) => key.into(),
                    Some((key, true)) => format!("shift-{key}"),
                    None => return Err(c),
                },
            };
            Ok(format!("sendkey {key} {TYPE_HOLD_MS}"))
        })
        .collect()
}

/// The `us` key (QEMU's name) that types the punctuation character `c`, and whether with Shift.
fn punctuation(c: char) -> Option<(&'static str, bool)> {
    Some(match c {
        '-' => ("minus", false),
        '_' => ("minus", true),
        '=' => ("equal", false),
        '+' => ("equal", true),
        '[' => ("bracket_left", false),
        '{' => ("bracket_left", true),
        ']' => ("bracket_right", false),
        '}' => ("bracket_right", true),
        '\\' => ("backslash", false),
        '|' => ("backslash", true),
        ';' => ("semicolon", false),
        ':' => ("semicolon", true),
        '\'' => ("apostrophe", false),
        '"' => ("apostrophe", true),
        ',' => ("comma", false),
        '<' => ("comma", true),
        '.' => ("dot", false),
        '>' => ("dot", true),
        '/' => ("slash", false),
        '?' => ("slash", true),
        '`' => ("grave_accent", false),
        '~' => ("grave_accent", true),
        '!' => ("1", true),
        '@' => ("2", true),
        '#' => ("3", true),
        '$' => ("4", true),
        '%' => ("5", true),
        '^' => ("6", true),
        '&' => ("7", true),
        '*' => ("8", true),
        '(' => ("9", true),
        ')' => ("0", true),
        _ => return None,
    })
}

/// The number right after `text` in `line` (spaces skipped, and an `at least ` the room line
/// puts before it), if both are there.
fn number_after(line: &str, text: &str) -> Option<u64> {
    let (_, rest) = line.split_once(text)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("at least ").unwrap_or(rest).trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// A QEMU human monitor (HMP) on a unix socket (`-monitor unix:<path>,server,nowait`).
pub struct Monitor {
    stream: std::os::unix::net::UnixStream,
}

/// How long [`Monitor::connect_within`] waits for QEMU to open its socket, and a command for its
/// answer.
const MONITOR_WAIT: Duration = Duration::from_secs(10);

/// The least time after a `Step::Monitor` command before the next command, so that input
/// events (a `sendkey` holds its keys for 100 ms unless told otherwise) do not overlap.
pub const MONITOR_GAP: Duration = Duration::from_millis(200);

/// How long a `Step::Type` key is held, in milliseconds (ruling L26): `sendkey <keys> 20`.
pub const TYPE_HOLD_MS: u64 = 20;

/// The least time after a `Step::Type` key before the next command (ruling L26): past its
/// hold, so that two keys never overlap.
pub const TYPE_GAP: Duration = Duration::from_millis(50);

/// How long no command goes after a line that says that `dispd` hears no key for 500 ms. Nothing
/// tells from outside when they are over.
const KEYS_HEARD: Duration = Duration::from_millis(700);

/// When the next command may go after `line` came at `now`, if it could go at `next` before.
fn after_line(line: &str, next: Instant, now: Instant) -> Instant {
    // A box, a sheet or a form is on the screen, and cannot have been read yet (D7x). Or
    // something was lost or went away, and the screen waits for a pause (D7v). `input lost` is
    // not here: that comes in the middle of a line, and its rest must not run.
    const DEAF: [&str; 8] = [
        "prompt on ",
        "protected form ",
        "protected review shown",
        "GPU recovery verified",
        "keyboard open again",
        "mouse open again",
        " withdrawn",
        "desktop retired",
    ];
    if DEAF.iter().any(|text| matches(line, "dispd", text)) {
        return next.max(now + KEYS_HEARD);
    }
    next
}

/// How long a `Step::Batch` key is held, in milliseconds. QEMU itself queues the keys that come
/// meanwhile, so they do not overlap.
pub const BATCH_HOLD_MS: u64 = 1;

/// The monitor's prompt, after its greeting and after each command's answer.
const MONITOR_PROMPT: &str = "(qemu) ";

impl Monitor {
    /// Allow up to `wait` for the monitor socket and its greeting.
    fn connect_within(path: &Path, wait: Duration) -> Result<Monitor, String> {
        let deadline = Instant::now() + wait;
        let stream = loop {
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!(
                        "cannot connect to the QEMU monitor {}: {e}",
                        path.display()
                    ));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let mut monitor = Monitor { stream };
        monitor.until_prompt("", deadline)?;
        Ok(monitor)
    }

    /// Sends `command` (one line) and returns the monitor's answer, up to its next prompt
    /// (ANSI stripped; the echoed command included).
    fn command_until(&mut self, command: &str, deadline: Instant) -> Result<String, String> {
        if command.contains(['\n', '\r']) {
            return Err(format!("a monitor command is one line: {command:?}"));
        }
        self.send(command, deadline)?;
        self.until_prompt("", deadline)
    }

    /// Sends commands, one on each line, in one write: QEMU gets the next without having to answer
    /// the one before. Returns the answers up to the prompt after the last, which has to differ from
    /// the others.
    fn lines_until(&mut self, lines: &str, deadline: Instant) -> Result<String, String> {
        self.send(lines, deadline)?;
        self.until_prompt(last_line(lines), deadline)
    }

    fn send(&mut self, lines: &str, deadline: Instant) -> Result<(), String> {
        use std::io::Write;
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or("monitor timed out")?;
        self.stream
            .set_write_timeout(Some(left))
            .map_err(|e| format!("monitor: {e}"))?;
        self.stream
            .write_all(format!("{lines}\n").as_bytes())
            .map_err(|e| format!("monitor: cannot send {lines:?}: {e}"))
    }

    /// Reads until the prompt, after the echo of `command` if it is not empty, or the deadline.
    fn until_prompt(&mut self, command: &str, deadline: Instant) -> Result<String, String> {
        use std::io::Read;
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let text = strip_ansi(&String::from_utf8_lossy(&got));
            if let Some(answer) = text.strip_suffix(MONITOR_PROMPT)
                && answer.contains(command)
            {
                return Ok(answer.to_owned());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("monitor: no prompt after {text:?}"));
            }
            self.stream
                .set_read_timeout(Some(left))
                .map_err(|e| format!("monitor: {e}"))?;
            match self.stream.read(&mut buf) {
                Ok(0) => return Err("monitor: QEMU closed the socket".into()),
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("monitor: {e}")),
            }
        }
    }
}

/// The last of the commands that go in one write.
fn last_line(commands: &str) -> &str {
    commands.rsplit('\n').next().unwrap_or(commands)
}

/// How many serial lines a failed boot check quotes.
const QUOTED_LINES: usize = 40;

/// How long a failed boot check keeps reading serial output for its quote.
const AFTER_FAILURE: Duration = Duration::from_secs(1);

/// How long a failed boot check waits for the picture of its screen.
const LAST_PICTURE: Duration = Duration::from_secs(10);

/// How long a boot check that failed on silence may ask for the states of its cores, the wait
/// between the two looks included.
const LAST_CORES: Duration = Duration::from_secs(4);

/// The time between the two looks at the cores.
const CORES_APART: Duration = Duration::from_secs(1);

/// Where the picture of a failed boot goes: beside the socket of its monitor.
fn picture_path(monitor: &Path) -> PathBuf {
    monitor.with_file_name("failed.png")
}

/// Takes a picture of the screen, as the lines do not say what a person would see. A machine that
/// does not answer, or that has no screen, gives none.
fn last_picture(
    connected: &mut Option<Monitor>,
    monitor: &Path,
    wait: Duration,
) -> Option<PathBuf> {
    let deadline = Instant::now() + wait;
    let path = picture_path(monitor);
    let command = format!("screendump {} -f png", path.display());
    connection(connected, monitor, wait)?
        .command_until(&command, deadline)
        .ok()?;
    // After a command without an answer this prompt can be that of the one before. So look for the
    // end of the file.
    loop {
        if std::fs::read(&path).is_ok_and(|png| png.ends_with(b"IEND\xae\x42\x60\x82")) {
            return Some(path);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The connection to the monitor, made now if there is none yet.
fn connection<'a>(
    connected: &'a mut Option<Monitor>,
    path: &Path,
    wait: Duration,
) -> Option<&'a mut Monitor> {
    if connected.is_none() {
        *connected = Some(Monitor::connect_within(path, wait).ok()?);
    }
    connected.as_mut()
}

/// Where the states of the cores of a silent boot go: beside its picture.
fn cores_path(monitor: &Path) -> PathBuf {
    monitor.with_file_name("failed-cores.txt")
}

/// What to ask QEMU about the cores of the machine that `cmd` starts. On x86 the registers say
/// whether a core halts (`HLT=1`), and its local APIC whether its timer runs and what waits for it.
/// An ARM core that waits stands at the `wfi` of the idle loop; its timer is not to be had here.
fn core_questions(cmd: &Command) -> Vec<String> {
    let mut asked = vec!["info cpus".to_owned(), "info registers -a".to_owned()];
    let arm = cmd
        .get_program()
        .to_string_lossy()
        .ends_with("qemu-system-aarch64");
    if !arm {
        let args: Vec<_> = cmd.get_args().filter_map(|arg| arg.to_str()).collect();
        let cores = args
            .windows(2)
            .find(|pair| pair[0] == "-smp")
            .and_then(|pair| pair[1].parse().ok())
            .unwrap_or(1);
        asked.extend((0..cores).map(|core| format!("info lapic {core}")));
    }
    asked
}

/// Asks for the states of the cores twice, `apart` from each other: a core that goes on differs, one
/// that spins or halts stands still. All of it takes no longer than `wait`. The file holds what came
/// until then and says what did not. It can hold what programs had in registers, so the
/// console gets its name only.
fn last_cores(
    connected: &mut Option<Monitor>,
    monitor: &Path,
    questions: &[String],
    apart: Duration,
    wait: Duration,
) -> Option<PathBuf> {
    let start = Instant::now();
    let deadline = start + wait;
    let qemu = connection(connected, monitor, wait)?;
    let mut text = String::new();
    'looks: for look in 0..2 {
        if look > 0 {
            // After the first look, however long that took.
            let left = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(apart.min(left));
        }
        for question in questions {
            let at = start.elapsed().as_millis();
            text.push_str(&format!("== {question} (after {at} ms)\n"));
            // An answer that comes late to an earlier command is not taken for this one's.
            match qemu.lines_until(question, deadline) {
                Ok(answer) => {
                    let answer = answer.rsplit_once(question).map_or("", |(_, a)| a);
                    text.push_str(&answer.replace('\r', ""));
                    text.push('\n');
                }
                Err(_) => {
                    text.push_str("no answer from QEMU\n");
                    break 'looks;
                }
            }
        }
    }
    let path = cores_path(monitor);
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// How busy this computer is: its load in the last minute and its processors. A boot that fails on
/// a limit at a high load says little about Sumi.
fn host_load() -> Option<String> {
    let out = Command::new("uptime").env("LC_ALL", "C").output().ok()?;
    let load = load_in(&String::from_utf8_lossy(&out.stdout))?;
    let cores = std::thread::available_parallelism().ok()?;
    let busy = if load > cores.get() as f64 {
        ", so it was busy"
    } else {
        ""
    };
    Some(format!(
        "this computer had a load of {load:.0} on {cores} processors{busy}"
    ))
}
/// The first of the three numbers after "load average" (Linux) or "load averages" (macOS).
fn load_in(uptime: &str) -> Option<f64> {
    let (_, rest) = uptime.split_once("load average")?;
    let first = rest.split_once(':')?.1.split_whitespace().next()?;
    first.trim_end_matches(',').parse().ok()
}

/// Appends `line` to the last [`QUOTED_LINES`] lines.
fn keep(last: &mut VecDeque<String>, line: String) {
    if last.len() == QUOTED_LINES {
        last.pop_front();
    }
    last.push_back(line);
}

/// Feeds `script` the serial lines already queued on `rx`, without waiting for more: a run
/// whose script is done still fails on a failing line that came before its end (Task 11: the
/// lines that queued while its last monitor command waited out a `Pause`, as in the no-pool
/// boot's quiet window, are otherwise never read). Each line is kept in `last` for the quote.
fn feed_queued(
    script: &mut Script,
    rx: &mpsc::Receiver<String>,
    last: &mut VecDeque<String>,
    deadline: Instant,
) -> Result<(), String> {
    while let Ok(line) = rx.try_recv() {
        if Instant::now() >= deadline {
            return Err("timed out draining queued serial lines".into());
        }
        let progress = script.feed(&line);
        keep(last, line);
        if let Progress::Failed(why) = progress {
            return Err(why);
        }
    }
    Ok(())
}

/// Removes ANSI escape sequences (`ESC [ … final byte`, and any other `ESC x` pair).
pub fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            // Parameters and intermediates, up to the final byte (`@` to `~`).
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

/// Splits a kernel log line (ANSI already stripped) into its tag and message: the line starts
/// with the seconds since boot (`  0.003`), then the tag, then the message (pre-flight F30).
/// `None` for any other line: the banner, the ktest harness, the panic report.
pub fn split_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let (time, rest) = line.split_once(' ')?;
    let (secs, millis) = time.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(secs) || !digits(millis) {
        return None;
    }
    let rest = rest.trim_start();
    let (tag, message) = rest.split_once(' ').unwrap_or((rest, ""));
    (!tag.is_empty()).then(|| (tag, message.trim()))
}

/// Whether the line matches `(tag, text)`: a log line with that tag (an empty tag: any) whose
/// message contains `text`. With an empty tag, a line that is not a log line matches on its
/// whole text.
fn matches(line: &str, tag: &str, text: &str) -> bool {
    match split_line(line) {
        Some((t, message)) => (tag.is_empty() || t == tag) && message.contains(text),
        None => tag.is_empty() && line.contains(text),
    }
}

/// Where a script stands after a line.
#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Waiting,
    Done,
    Failed(String),
}

/// Replay a serial log, reporting the first failure or whether the script
/// was complete at the last line. Include a line after the last command
/// to observe its completion. Replay consumes `Monitor`, `Type`, `Secret`,
/// `Screendump` and `Pause` immediately, without I/O, pixel checks or
/// elapsed time. Use scripts without `Within`, `NotWithin` or `Ends`.
#[cfg(test)]
pub fn replay(steps: &[Step], fail_on: &[(&str, &str)], lines: &[&str]) -> Result<bool, String> {
    replay_tolerating(steps, fail_on, &[], lines)
}

/// [`replay`] for a boot checked by [`run_until_tolerating`].
#[cfg(test)]
pub fn replay_tolerating(
    steps: &[Step],
    fail_on: &[(&str, &str)],
    tolerated: &[Tolerated],
    lines: &[&str],
) -> Result<bool, String> {
    let mut script = Script::new(steps, fail_on, false).tolerating(tolerated);
    // A `Pause` holds up only the next command, never a line, and a `Part` nothing: met as soon as
    // it is reached, as `run_until` meets it.
    let send = |script: &mut Script| {
        loop {
            if script.monitor_commands().is_some() {
                script.sent();
            } else if script.take_pause().is_none() && script.take_part().is_none() {
                break;
            }
        }
    };
    send(&mut script);
    let mut done = script.progress() == Progress::Done;
    for line in lines {
        match script.feed(line) {
            Progress::Failed(why) => return Err(why),
            Progress::Done => done = true,
            Progress::Waiting => done = false,
        }
        send(&mut script);
    }
    Ok(done)
}

/// Walks a boot check's script over serial lines (the pure part of [`run_until`]).
struct Script<'a> {
    steps: &'a [Step<'a>],
    /// The next ordered step (`Expect`, `Monitor`, `Type`, or an `Await` not met yet).
    next: usize,
    /// Which steps are met (the `Seen` ones in any order).
    met: Vec<bool>,
    /// For each `InOrder` step, how many of its lines have come (0 for any other step).
    in_order: Vec<usize>,
    fail_on: &'a [(&'a str, &'a str)],
    /// The endings `fail_on` does not fail ([`run_until_tolerating`]).
    tolerated: &'a [Tolerated<'a>],
    /// How many more of the kernel's `PANIC` lines may pass without failing the run: one if
    /// the script allows a panic (ruling F11: only the panic page's boots, which panic on
    /// purpose, once), else none. Any panic past it fails at once.
    panics_allowed: usize,
    /// The open `Forbid` windows.
    forbidden: Vec<(&'a str, &'a str)>,
    /// Warnings of `ExpectAtMost` and `ExpectAtLeast` steps met past their `warn` number, not
    /// yet taken.
    warnings: Vec<String>,
}

impl<'a> Script<'a> {
    fn new(steps: &'a [Step<'a>], fail_on: &'a [(&'a str, &'a str)], allow_panic: bool) -> Self {
        let mut script = Self {
            steps,
            next: 0,
            met: vec![false; steps.len()],
            in_order: vec![0; steps.len()],
            fail_on,
            tolerated: &[],
            panics_allowed: usize::from(allow_panic),
            forbidden: Vec::new(),
            warnings: Vec::new(),
        };
        script.skip_met();
        script
    }

    /// The script with the endings `tolerated` ([`run_until_tolerating`]).
    fn tolerating(mut self, tolerated: &'a [Tolerated<'a>]) -> Self {
        self.tolerated = tolerated;
        self
    }

    /// Moves `next` past the `Seen` steps (met or not: they do not hold the order up), and
    /// meets the `Forbid` and `Allow` steps it reaches, opening and closing their windows.
    fn skip_met(&mut self) {
        loop {
            match self.steps.get(self.next) {
                Some(Step::Seen { .. } | Step::SeenAfter { .. } | Step::InOrder(_)) => {}
                Some(Step::Await { .. }) if self.met[self.next] => {}
                Some(&Step::Forbid { tag, text }) => {
                    self.forbidden.push((tag, text));
                    self.met[self.next] = true;
                }
                Some(&Step::Allow { tag, text }) => {
                    self.forbidden.retain(|&f| f != (tag, text));
                    self.met[self.next] = true;
                }
                _ => return,
            }
            self.next += 1;
        }
    }

    /// Feeds one serial line (ANSI stripped).
    fn feed(&mut self, line: &str) -> Progress {
        if line.trim_start().starts_with("PANIC") {
            if self.panics_allowed == 0 {
                return Progress::Failed(format!("kernel panic: {}", line.trim()));
            }
            self.panics_allowed -= 1;
        }
        // A missing-device test expects one precise failure of the normal
        // writer. Do not waive all startup errors or tolerate a second
        // failure of the same program in the recovery stage.
        let expected_failure = matches!(
            self.steps.get(self.next),
            Some(&Step::ExpectFailure { tag, text }) if split_line(line) == Some((tag, text))
        );
        if !expected_failure && let Some((tag, text)) = self
            .fail_on
            .iter()
            .find(|(tag, text)| matches(line, tag, text))
            .filter(|_| !ends_a_tolerated(line, self.tolerated))
        {
            return Progress::Failed(format!("line matched ({tag:?}, {text:?}): {}", line.trim()));
        }
        if let Some((tag, text)) = self
            .forbidden
            .iter()
            .find(|(tag, text)| matches(line, tag, text))
        {
            return Progress::Failed(format!(
                "line matched forbidden ({tag:?}, {text:?}): {}",
                line.trim()
            ));
        }
        for (i, step) in self.steps.iter().enumerate() {
            if let Step::Seen { tag, text } | Step::Await { tag, text } = step
                && matches(line, tag, text)
            {
                self.met[i] = true;
            }
            if let Step::InOrder(lines) = step
                && let Some(&(tag, text)) = lines.get(self.in_order[i])
                && matches(line, tag, text)
            {
                self.in_order[i] += 1;
                self.met[i] = self.in_order[i] == lines.len();
            }
            // Reached: `next` has passed it.
            if let Step::SeenAfter { tag, text } = step
                && i < self.next
                && matches(line, tag, text)
            {
                self.met[i] = true;
            }
        }
        self.skip_met();
        if expected_failure
            || matches!(self.steps.get(self.next),
                Some(Step::Expect { tag, text }) if matches(line, tag, text))
        {
            self.met[self.next] = true;
            self.next += 1;
            self.skip_met();
        } else if let Some(&Step::ExpectAtMost {
            tag,
            text,
            max,
            warn,
        }) = self.steps.get(self.next)
            && matches(line, tag, text)
        {
            match number_after(line, text) {
                Some(n) if n <= max => {
                    if let Some(w) = warn.filter(|&w| n > w) {
                        self.warnings.push(format!(
                            "step {}: {n} is over {w} (the bound is {max}): {}",
                            self.next + 1,
                            line.trim()
                        ));
                    }
                    self.met[self.next] = true;
                    self.next += 1;
                    self.skip_met();
                }
                Some(n) => {
                    return Progress::Failed(format!(
                        "step {}: {n} is over {max}: {}",
                        self.next + 1,
                        line.trim()
                    ));
                }
                None => {
                    return Progress::Failed(format!(
                        "step {}: no number after {text:?}: {}",
                        self.next + 1,
                        line.trim()
                    ));
                }
            }
        } else if let Some(&Step::ExpectAtLeast {
            tag,
            text,
            min,
            warn,
        }) = self.steps.get(self.next)
            && matches(line, tag, text)
        {
            match number_after(line, text) {
                Some(n) if n >= min => {
                    if let Some(w) = warn.filter(|&w| n < w) {
                        self.warnings.push(format!(
                            "step {}: {n} is under {w} (the bound is {min}): {}",
                            self.next + 1,
                            line.trim()
                        ));
                    }
                    self.met[self.next] = true;
                    self.next += 1;
                    self.skip_met();
                }
                Some(n) => {
                    return Progress::Failed(format!(
                        "step {}: {n} is under {min}: {}",
                        self.next + 1,
                        line.trim()
                    ));
                }
                None => {
                    return Progress::Failed(format!(
                        "step {}: no number after {text:?}: {}",
                        self.next + 1,
                        line.trim()
                    ));
                }
            }
        }
        self.progress()
    }

    /// The monitor commands of the `Monitor` or `Type` step the script has reached, if any (an
    /// error for a character no key types); the caller sends them and calls [`Script::sent`].
    fn monitor_commands(&self) -> Option<Result<Vec<String>, String>> {
        match self.steps.get(self.next) {
            Some(Step::Monitor(command)) => Some(Ok(vec![command.to_string()])),
            Some(Step::Screendump { capture, .. }) => {
                Some(Ok(vec![format!("screendump {}", capture.display())]))
            }
            Some(Step::Batch(keys)) => {
                // The end of the answers is known by the echo of the last key.
                let alone = keys
                    .split_last()
                    .is_some_and(|(last, rest)| !rest.contains(last));
                if !alone {
                    return Some(Err(format!(
                        "step {}: the last key of {keys:?} has to be there once",
                        self.next + 1
                    )));
                }
                let keys: Vec<_> = keys
                    .iter()
                    .map(|key| format!("sendkey {key} {BATCH_HOLD_MS}"))
                    .collect();
                Some(Ok(vec![keys.join("\n")]))
            }
            Some(Step::Secret(Protected(text))) => Some(type_keys(text).map_err(|_| "invalid protected input".to_string())),
            Some(Step::Type(text)) => Some(
                type_keys(text).map_err(|c| format!("step {}: no key types {c:?}", self.next + 1)),
            ),
            _ => None,
        }
    }

    /// How long after each command of the step [`Script::monitor_commands`] gave the next may
    /// go: [`TYPE_GAP`] after a key of a `Type` step or the keys of a `Batch` step, else
    /// [`MONITOR_GAP`].
    fn monitor_gap(&self) -> Duration {
        match self.steps.get(self.next) {
            Some(Step::Type(_) | Step::Secret(_) | Step::Batch(_)) => TYPE_GAP,
            _ => MONITOR_GAP,
        }
    }

    /// The monitor commands [`Script::monitor_commands`] gave were sent.
    fn sent(&mut self) {
        if self.monitor_commands().is_some() {
            self.met[self.next] = true;
            self.next += 1;
            self.skip_met();
        }
    }

    /// If the script has reached a `Pause` step: meets it and returns its time.
    fn take_pause(&mut self) -> Option<Duration> {
        let Some(&Step::Pause(ms)) = self.steps.get(self.next) else {
            return None;
        };
        self.met[self.next] = true;
        self.next += 1;
        self.skip_met();
        Some(Duration::from_millis(ms))
    }

    /// If the script has reached a `Part` step: meets it and returns what it names.
    fn take_part(&mut self) -> Option<&'a str> {
        let Some(&Step::Part(name)) = self.steps.get(self.next) else {
            return None;
        };
        self.met[self.next] = true;
        self.next += 1;
        self.skip_met();
        Some(name)
    }

    /// If the script has reached a `Within` step: meets it and returns its seconds and the
    /// index of the step it bounds.
    fn take_within(&mut self) -> Option<(u64, usize)> {
        let Some(&Step::Within(secs)) = self.steps.get(self.next) else {
            return None;
        };
        self.met[self.next] = true;
        self.next += 1;
        self.skip_met();
        Some((secs, self.next))
    }

    /// The warnings of the `ExpectAtMost` steps met past their `warn` number since the last
    /// call.
    fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// If the script has reached a `NotWithin` step: meets it and returns its seconds and the
    /// index of the step it bounds.
    fn take_not_within(&mut self) -> Option<(u64, usize)> {
        let Some(&Step::NotWithin(secs)) = self.steps.get(self.next) else {
            return None;
        };
        self.met[self.next] = true;
        self.next += 1;
        self.skip_met();
        Some((secs, self.next))
    }

    /// Whether step `i` is met.
    fn is_met(&self, i: usize) -> bool {
        self.met.get(i).copied().unwrap_or(true)
    }

    fn progress(&self) -> Progress {
        if self.met.iter().all(|&m| m) {
            Progress::Done
        } else {
            Progress::Waiting
        }
    }

    /// The steps the script waits for, for an error.
    fn waiting_for(&self) -> String {
        let waiting: Vec<String> = self
            .steps
            .iter()
            .enumerate()
            .filter(|&(i, step)| {
                !self.met[i]
                    && (i == self.next
                        || matches!(
                            step,
                            Step::Seen { .. }
                                | Step::Await { .. }
                                | Step::SeenAfter { .. }
                                | Step::InOrder(_)
                        ))
            })
            .map(|(i, step)| format!("step {} {step:?}", i + 1))
            .collect();
        if waiting.is_empty() {
            "nothing".into()
        } else {
            waiting.join(", ")
        }
    }
}

/// Runs a boot check: starts `cmd` (a QEMU command, e.g. [`headless_command`]), streams its
/// serial output line by line (to `console`, ANSI stripped for matching), and walks `script`: the
/// `Expect`, `Monitor` and `Type` steps in order, the `Seen` and `Await` steps in any (an `Await`
/// holding the order up until it is met). `Monitor` steps go to the
/// QEMU monitor at `monitor` (a unix socket `cmd` opens; connected to at the first such step).
/// Fails at once on a `PANIC` line (any past the first, if `allow_panic`) or a line matching
/// any `fail_on` `(tag, text)` (or an open `Forbid` window's), if QEMU exits first, if a
/// monitor command fails, if a step bounded by a `Within` step is late or one bounded by a
/// `NotWithin` step early, if an `ExpectAtMost` number is too large, if QEMU prints nothing
/// for too long ([`QUIET`]), or after `timeout` (even while lines keep coming); the error names
/// the steps it was waiting for and quotes the last 40 lines, and with a monitor it names a picture
/// of the screen (`failed.png` beside the socket). If the reason is a line that did not come, it
/// names the states of the cores too (`failed-cores.txt`, [`last_cores`]). It says how fast the
/// guest's clock ran ([`Pace`]) and how busy this computer was too. A clock that ran far too slow
/// or too fast gives a warning, also if the boot passes. QEMU is killed when done.
pub fn run_until(
    cmd: Command,
    script: &[Step],
    fail_on: &[(&str, &str)],
    allow_panic: bool,
    timeout: Duration,
    monitor: Option<&Path>,
    console: &Console,
) -> Result<(), String> {
    run_watched(
        cmd,
        script,
        fail_on,
        allow_panic,
        timeout,
        monitor,
        console,
        QUIET,
    )
}

/// One way a service is meant to end in a boot ([`run_until_tolerating`]): `name`, a child of
/// the supervisor `parent` (the tag of its lines), crashing with `cause` (as the supervisor
/// words it, `exited with 6`), restarted until `parent` gives up on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tolerated<'a> {
    pub parent: &'a str,
    pub name: &'a str,
    pub cause: &'a str,
}

/// [`run_until`] for a boot in which a service is meant to fail one way (KuraFS 6M-2, the
/// `normal-noaccounts` boot: `accountd` with no record exits 6): the supervisor's lines about
/// that ending, `NAME crashed (CAUSE)…` and `gave up on NAME` under the parent's tag
/// ([`ends_a_tolerated`]), fail the run on no `fail_on` entry. Every other line, the same
/// service crashing another way and any other service's crash or give-up included, is checked
/// as by [`run_until`].
pub fn run_until_tolerating(
    cmd: Command,
    script: &[Step],
    fail_on: &[(&str, &str)],
    tolerated: &[Tolerated],
    timeout: Duration,
    console: &Console,
) -> Result<(), String> {
    run_script(
        cmd, script, fail_on, tolerated, false, timeout, None, console, QUIET,
    )
}

/// Whether `line` is the supervisor's line about one of the endings `tolerated`: a log line
/// with the parent's tag whose message is `NAME crashed (CAUSE)…` or exactly `gave up on NAME`
/// (`log_end` and the `GiveUp` action in `user/sumi-rt/src/supervise.rs`).
fn ends_a_tolerated(line: &str, tolerated: &[Tolerated]) -> bool {
    let Some((tag, message)) = split_line(line) else {
        return false;
    };
    tolerated.iter().any(|t| {
        tag == t.parent
            && (message
                .strip_prefix(t.name)
                .and_then(|rest| rest.strip_prefix(" crashed ("))
                .and_then(|rest| rest.strip_prefix(t.cause))
                .is_some_and(|rest| rest.starts_with(')'))
                || message.strip_prefix("gave up on ") == Some(t.name))
    })
}

/// How long a boot check waits while QEMU prints nothing (ruling 76-T2c-hang: a red boot once
/// hung 52 minutes before its first line): for its first serial line, and for the next line
/// once it has printed, counted from that line or the last monitor command sent, whichever is
/// later. Either passing fails the boot at once, naming which.
#[derive(Clone, Copy, Debug)]
pub struct Quiet {
    pub first: Duration,
    pub between: Duration,
}

/// The boot checks' [`Quiet`]: the firmware prints within a few seconds of QEMU's start, and
/// the longest silence between two lines of a passing boot was 9.6 s (phase 7.6 Task 8, every
/// boot measured beside the owner's QEMU), so a minute of nothing is a boot that is stuck.
pub const QUIET: Quiet = Quiet {
    first: Duration::from_secs(60),
    between: Duration::from_secs(60),
};

/// [`run_until`] with its own [`Quiet`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_watched(
    cmd: Command,
    script: &[Step],
    fail_on: &[(&str, &str)],
    allow_panic: bool,
    timeout: Duration,
    monitor: Option<&Path>,
    console: &Console,
    quiet: Quiet,
) -> Result<(), String> {
    run_script(
        cmd,
        script,
        fail_on,
        &[],
        allow_panic,
        timeout,
        monitor,
        console,
        quiet,
    )
}

/// [`run_watched`] with the services whose ending lines pass `fail_on`
/// ([`run_until_tolerating`]).
#[allow(clippy::too_many_arguments)]
fn run_script(
    mut cmd: Command,
    script: &[Step],
    fail_on: &[(&str, &str)],
    tolerated: &[Tolerated],
    allow_panic: bool,
    timeout: Duration,
    monitor: Option<&Path>,
    console: &Console,
    quiet: Quiet,
) -> Result<(), String> {
    for step in script {
        if let Step::Batch(keys) = step {
            key_room::batch_bytes(keys)?;
        }
    }
    if let Some(path) = monitor {
        // The picture and the cores too: those of an earlier boot must not be taken for this one's.
        for path in [path, &picture_path(path), &cores_path(path)] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
            }
        }
    }
    // The script may just have replaced the initial pool with zeros. Take
    // the baseline at the actual launch boundary, once per machine start.
    let before = console
        .trace
        .as_ref()
        .map(|trace| trace.before(script, &cmd))
        .transpose()?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    let mut child = KillOnDrop::spawn(&mut cmd)?;
    let out = child.stdout.take().ok_or("qemu has no stdout")?;
    let (tx, rx) = mpsc::channel();
    // Ends when QEMU's stdout closes (it exited or was killed).
    let pid = child.id();
    let args = cmd
        .get_args()
        .filter_map(|s| s.to_str())
        .collect::<Vec<_>>();
    let device = if args.iter().any(|s| s.starts_with("virtio-gpu-pci,")) {
        "virtio"
    } else if args.iter().any(|s| s.starts_with("bochs-display,")) {
        "bochs"
    } else {
        "vga"
    };
    if let Some(accel) = args.windows(2).find(|a| a[0] == "-accel") {
        let accel = accel[1].split(',').next().unwrap_or_default();
        eprintln!("xtask: graphics device={device} accel={accel}");
    }
    let echo = console.clone();
    let reader = std::thread::spawn(move || {
        // Here, as the loop below takes a line late while it waits for the monitor.
        let mut pace = Pace::default();
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let at = Instant::now();
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if (crate::gpu::checking() && line.contains("scanout bench"))
                || (line.contains("windowd")
                    && (line.contains("bench ")
                        || line.contains("stress mixed ")
                        || line.contains("pipeline "))
                    && (line.ends_with(" begin")
                        || line.contains(" frames=")
                        || line.contains(" pointers=")))
            {
                crate::gpu::sample(pid, &line);
            }
            echo.line(&line);
            let line = strip_ansi(&line);
            pace.hear(&line, at);
            if tx.send(line).is_err() {
                break;
            }
        }
        pace
    });
    let started = Instant::now();
    let deadline = started + timeout;
    // When QEMU last said something (`None`: nothing yet), and when the last monitor command
    // went: what [`Quiet`] counts from.
    let mut heard: Option<Instant> = None;
    let mut last_sent = started;
    let (steps, exit_timeout) = match script.split_last() {
        Some((Step::Ends { within_s }, prefix)) => (prefix, Some(Duration::from_secs(*within_s))),
        _ => (script, None),
    };
    let mut script = Script::new(steps, fail_on, allow_panic).tolerating(tolerated);
    let mut last: VecDeque<String> = VecDeque::with_capacity(QUOTED_LINES);
    let mut connected: Option<Monitor> = None;
    // When the next monitor command may go (serial lines queue up meanwhile; none is lost).
    let mut next_send = Instant::now();
    let mut keys = KeyRoom::default();
    // A `Within` step's bound: (when, its seconds, the step it bounds).
    let mut within: Option<(Instant, u64, usize)> = None;
    // A `NotWithin` step's bound: (not before, its seconds, the step it bounds).
    let mut not_within: Option<(Instant, u64, usize)> = None;
    let mut part = None;
    // Whether the boot fails because a line did not come.
    let mut silent = false;
    let result = 'watch: loop {
        if let Some(name) = script.take_part() {
            part = Some(name);
            continue;
        }
        if let Some(pause) = script.take_pause() {
            next_send = next_send.max(Instant::now() + pause);
            continue;
        }
        if let Some((secs, step)) = script.take_within() {
            within = Some((Instant::now() + Duration::from_secs(secs), secs, step));
            continue;
        }
        if let Some((secs, step)) = script.take_not_within() {
            not_within = Some((Instant::now() + Duration::from_secs(secs), secs, step));
            continue;
        }
        if let Some((at, secs, step)) = not_within
            && script.is_met(step)
        {
            if Instant::now() < at {
                break Err(format!("step {} came within {secs}s, too soon", step + 1));
            }
            not_within = None;
        }
        if let Some((_, _, step)) = within
            && script.is_met(step)
        {
            within = None;
        }
        if let Some(commands) = script.monitor_commands() {
            let commands = match commands {
                Ok(c) => c,
                Err(e) => break Err(e),
            };
            let gap = script.monitor_gap();
            let batch = matches!(script.steps.get(script.next), Some(Step::Batch(_)));
            let secret = matches!(script.steps.get(script.next), Some(Step::Secret(_)));
            let dump = match script.steps[script.next] {
                Step::Screendump { capture, wait_for } => Some((capture, wait_for)),
                _ => None,
            };
            let until = within.map_or(deadline, |(at, _, _)| at.min(deadline));
            for command in &commands {
                let command = command.as_str();
                // Each command its gap ([`MONITOR_GAP`], or [`TYPE_GAP`] for a typed key)
                // after the last; none waits after itself, so a `NotWithin` step's clock starts
                // as the last key goes. A key also waits for room in the keyboard.
                next_send = keys.free_at(command, next_send.max(Instant::now()));
                if dump.is_some() && next_send >= until {
                    break 'watch Err("timed out waiting for screen pixels".into());
                }
                std::thread::sleep(next_send.saturating_duration_since(Instant::now()));
                if let Some((path, _)) = dump {
                    // A missing or failed HMP write must never reuse an old image.
                    if let Err(e) = std::fs::remove_file(path)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        break 'watch Err(format!("cannot remove {}: {e}", path.display()));
                    }
                }
                let now = Instant::now();
                let wait = if dump.is_some() {
                    MONITOR_WAIT.min(until.saturating_duration_since(now))
                } else {
                    MONITOR_WAIT
                };
                let sent = match (&mut connected, monitor) {
                    (Some(m), _) if batch => m.lines_until(command, now + wait),
                    (Some(m), _) => m.command_until(command, now + wait),
                    (None, Some(path)) => Monitor::connect_within(path, wait).and_then(|mut m| {
                        let answer = if batch {
                            m.lines_until(command, now + wait)
                        } else {
                            m.command_until(command, now + wait)
                        };
                        connected = Some(m);
                        answer
                    }),
                    (None, None) => Err("a Monitor step, but no monitor socket".into()),
                };
                let answer = match sent {
                    Ok(answer) => answer,
                    Err(_) if secret => break 'watch Err("protected input failed".into()),
                    Err(e) => break 'watch Err(e),
                };
                // The monitor echoes the command as it is typed (redrawn per
                // keystroke): its answer is what follows the last echo.
                let answer = answer
                    .rsplit_once(last_line(command))
                    .map_or(answer.as_str(), |(_, a)| a);
                if !secret {
                    console.line(&format!("xtask: monitor {command:?}: {}", answer.trim()));
                }
                last_sent = Instant::now();
                keys.sent(command, last_sent);
                next_send = last_sent + gap;
                if let Some((path, wait_for)) = dump {
                    match check_screendump(path, wait_for, answer) {
                        Err(e) => break 'watch Err(e),
                        Ok(_) if Instant::now() >= until => {
                            break 'watch Err("timed out waiting for screen pixels".into());
                        }
                        Ok(false) => continue 'watch,
                        Ok(true) => {}
                    }
                }
            }
            script.sent();
            continue;
        }
        if script.progress() == Progress::Done {
            if let Some(wait) = exit_timeout {
                let until = deadline.min(Instant::now() + wait);
                break loop {
                    if Instant::now() >= until {
                        break Err("QEMU did not exit after shutdown".into());
                    }
                    match child.try_wait() {
                        Ok(Some(status)) if status.success() => {
                            // Wait for the serial reader too. A last queued failure
                            // must still fail a clean machine exit.
                            while !reader.is_finished() && Instant::now() < until {
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            break feed_queued(&mut script, &rx, &mut last, until);
                        }
                        Ok(Some(status)) => break Err(format!("QEMU exited with {status}")),
                        Err(e) => break Err(e.to_string()),
                        Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                    }
                };
            }
            break feed_queued(&mut script, &rx, &mut last, deadline);
        }
        // Ruling 76-T2c-hang: the deadline holds even while lines keep coming (a line queued
        // at every look would otherwise never let the wait below time out), and a QEMU that
        // says nothing for too long fails the boot long before it.
        let now = Instant::now();
        if now >= deadline {
            silent = true;
            break Err(format!("timed out after {}s", timeout.as_secs()));
        }
        let quiet_until = match heard {
            None => started + quiet.first,
            Some(at) => at.max(last_sent) + quiet.between,
        };
        if now >= quiet_until {
            silent = true;
            break Err(match heard {
                None => format!(
                    "QEMU printed nothing within {}s of its start",
                    quiet.first.as_secs()
                ),
                Some(_) => format!("no serial line for {}s", quiet.between.as_secs()),
            });
        }
        let until = within
            .map_or(deadline, |(at, _, _)| at.min(deadline))
            .min(quiet_until);
        let line = match rx.recv_timeout(until.saturating_duration_since(now)) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => match within {
                Some((at, secs, step)) if at < deadline && Instant::now() >= at => {
                    silent = true;
                    break Err(format!("step {} not within {secs}s", step + 1));
                }
                // The deadline or the silence: told at the top of the loop.
                _ => continue,
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("QEMU exited".into()),
        };
        let now = Instant::now();
        heard = Some(now);
        next_send = after_line(&line, next_send, now);
        let progress = script.feed(&line);
        for warning in script.take_warnings() {
            console.line(&format!("xtask: warning: {warning}"));
        }
        keep(&mut last, line);
        if let Progress::Failed(why) = progress {
            // What follows a failure (a panic's message is on the next line) belongs in the
            // quote: keep reading for a moment.
            let until = Instant::now() + AFTER_FAILURE;
            while let Ok(line) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                keep(&mut last, line);
            }
            break Err(why);
        }
    };
    let load = result.is_err().then(host_load).flatten();
    let picture = match monitor {
        Some(monitor) if result.is_err() && matches!(child.try_wait(), Ok(None)) => {
            last_picture(&mut connected, monitor, LAST_PICTURE)
        }
        _ => None,
    };
    let cores = match monitor {
        Some(monitor) if silent && matches!(child.try_wait(), Ok(None)) => {
            let questions = core_questions(&cmd);
            last_cores(&mut connected, monitor, &questions, CORES_APART, LAST_CORES)
        }
        _ => None,
    };
    // Killed, so that its stdout closes and the reader ends.
    drop(child);
    let pace = reader.join().unwrap_or_default();
    if let Some(warning) = pace.warning() {
        console.line(&format!("xtask: warning: {warning}"));
    }
    if let Some(path) = monitor {
        let _ = std::fs::remove_file(path);
    }
    if let (Some(trace), Some(before)) = (&console.trace, before) {
        trace.stopped(before, result.is_ok())?;
    }
    result.map_err(|why| {
        let quoted: Vec<&str> = last.iter().map(String::as_str).collect();
        let part = part.map(|p| format!("{p}: ")).unwrap_or_default();
        let picture = picture
            .map(|path| format!("; the screen then: {}", path.display()))
            .unwrap_or_default();
        let cores = cores
            .map(|path| format!("; its cores then: {}", path.display()))
            .unwrap_or_default();
        let clock = pace.told().map(|c| format!("; {c}")).unwrap_or_default();
        let load = load.map(|load| format!("; {load}")).unwrap_or_default();
        format!(
            "{part}{why}, waiting for {}{picture}{cores}{clock}{load}; the last {} lines:\n{}",
            script.waiting_for(),
            quoted.len(),
            quoted.join("\n")
        )
    })
}

/// QEMU HMP screendump. Consume exactly the header delimiter, never any
/// leading pixel bytes even if they happen to be ASCII whitespace.
pub fn ppm(ppm: &[u8]) -> Result<(usize, usize, &[u8]), String> {
    // The header: `P6`, width, height, the largest value, each after white space, then one
    // white space byte and the pixels.
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while ppm.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let start = at;
        while ppm.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
            at += 1;
        }
        if start == at {
            return Err("not a PPM: its header ends early".into());
        }
        fields.push(&ppm[start..at]);
    }
    at += 1;
    if fields[0] != b"P6" {
        return Err("not a binary PPM (P6)".into());
    }
    let number = |f: &[u8]| -> Result<usize, String> {
        std::str::from_utf8(f)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "not a PPM: a bad number in its header".to_string())
    };
    let (width, height, max) = (number(fields[1])?, number(fields[2])?, number(fields[3])?);
    if max != 255 || width == 0 || height == 0 {
        return Err(format!("a PPM of {width}x{height}, max {max}"));
    }
    let len = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(3))
        .ok_or("PPM size overflow")?;
    let pixels = ppm
        .get(at..)
        .and_then(|data| data.get(..len))
        .ok_or_else(|| format!("a PPM of {width}x{height} with too few pixels"))?;

    Ok((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_worktree_prefers_local_then_shared_qemu_with_matching_firmware() {
        let dir = std::env::temp_dir().join(format!("sumi-qemu-selection-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let local = dir.join("linked");
        let shared = dir.join("primary");
        let select = |guest| installation(&local, Some(&shared), guest);
        let arm = "qemu-system-aarch64";
        assert_eq!(select(Guest::Arm).0, Path::new(arm));
        for root in [&shared, &local] {
            let prefix = root.join("third_party-fetched/qemu");
            std::fs::create_dir_all(prefix.join("bin")).unwrap();
            let binary = prefix.join("bin").join(arm);
            std::fs::write(&binary, []).unwrap();
            assert_eq!(select(Guest::Arm), (binary, prefix.join("share/qemu")));
            assert_eq!(select(Guest::X86).0, Path::new("qemu-system-x86_64"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pixel_wait_compares_every_rgb_byte_at_the_requested_offsets() {
        let check = PixelMatch {
            reference: PixelSource::Screenshot(Path::new("original.ppm")),
            alternate: None,
            from: (0, 0),
            to: (1, 0),
            size: (2, 2),
        };
        let reference = b"P6\n3 2\n255\nabcdef...ghijkl...";
        let capture = b"P6\n3 2\n255\n---abcdef---ghijkl";
        assert_eq!(check.matches(reference, reference), Ok(false));
        assert_eq!(check.matches(reference, capture), Ok(true));
        let either = PixelMatch {
            alternate: Some((0, 0)),
            ..check
        };
        assert_eq!(either.matches(reference, reference), Ok(true));
        assert_eq!(either.matches(reference, capture), Ok(true));
        for (one, two) in [(reference, capture), (capture, reference)] {
            assert_eq!(either.complements(reference, one, one), Ok(false));
            assert_eq!(either.complements(reference, one, two), Ok(true));
        }
        let mut wrong = *capture;
        *wrong.last_mut().unwrap() ^= 1;
        assert_eq!(check.matches(reference, &wrong), Ok(false));
    }

    #[test]
    fn pixel_wait_rejects_bad_images_and_rectangles() {
        let check = PixelMatch {
            reference: PixelSource::Screenshot(Path::new("original.ppm")),
            alternate: None,
            from: (0, 0),
            to: (0, 0),
            size: (1, 1),
        };
        let image = b"P6\n1 1\n255\nabc";
        let solid = PixelMatch {
            reference: PixelSource::Solid(*b"abc"),
            ..check
        };
        assert_eq!(solid.matches(&[], image), Ok(true));
        assert_eq!(solid.matches(&[], b"P6\n1 1\n255\nxyz"), Ok(false));
        assert!(
            PixelMatch {
                to: (0, 1),
                ..solid
            }
            .matches(&[], image)
            .is_err()
        );
        assert!(check.matches(image, b"P6\n2 1\n255\nabcdef").is_err());
        assert!(check.matches(image, b"P6\n1 1\n255\nab").is_err());
        assert!(check.matches(b"", image).is_err());
        for invalid in [
            PixelMatch {
                size: (0, 1),
                ..check
            },
            PixelMatch {
                size: (1, 2),
                ..check
            },
            PixelMatch {
                from: (1, 0),
                ..check
            },
            PixelMatch {
                to: (0, usize::MAX),
                ..check
            },
        ] {
            assert!(invalid.matches(image, image).is_err());
        }
    }

    /// Phase 11: every machine has one virtio-net card behind one user-mode backend, and no
    /// other card (no `-nic`, no q35 default e1000e); checks are `restrict=on`, `run` is not.
    #[test]
    fn every_machine_has_one_virtio_nic() {
        let files = |guest| {
            let mut files = Files::in_dir(Path::new("target/sumi/boots/a"));
            files.guest = guest;
            files
        };
        let (x86, arm) = (files(Guest::X86), files(Guest::Arm));
        let args = |cmd: Command| -> Vec<String> {
            cmd.get_args()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        };
        let mut cmds = vec![(
            run_command(Path::new("/"), Some(Path::new("disk.img")), None).unwrap(),
            false,
        )];
        for files in [&x86, &arm] {
            cmds.extend([
                (headless_command(Path::new("/"), files, 4), true),
                (command_allowing_reset(Path::new("/"), files, 4), true),
                (
                    machine_command(Path::new("/"), files, 4, true, NetProfile::Run),
                    false,
                ),
            ]);
        }
        for (cmd, restricted) in cmds {
            let a = args(cmd);
            let count = |needle: &str| a.iter().filter(|x| x.contains(needle)).count();
            assert_eq!(count("virtio-net-pci"), 1, "{a:?}");
            assert_eq!(a.iter().filter(|x| *x == "-netdev").count(), 1);
            assert!(!a.iter().any(|x| x == "-nic"));
            assert_eq!(count("e1000"), 0);
            assert_eq!(count("restrict=on"), usize::from(restricted), "{a:?}");
        }
        // The ARM boot check asks for none, and gets none.
        let (vars, esp) = (Path::new("vars.fd"), Path::new("esp"));
        let a = args(crate::arm_boot::command(
            Path::new("/"),
            "max",
            1,
            vars,
            esp,
            None,
        ));
        assert!(a.windows(2).any(|w| w == ["-nic", "none"]), "{a:?}");
        assert!(
            !a.iter()
                .any(|x| x.contains("virtio-net-pci") || x == "-netdev")
        );
    }

    #[test]
    fn startup_disk_is_optional_and_independent_of_the_esp() {
        let root = Path::new("/test");
        let data = root.join("run/disk.img");
        for disk in [None, Some(data.as_path())] {
            let mut arm = crate::arm_boot::command(
                root,
                "max",
                CORES,
                Path::new("vars.fd"),
                Path::new("esp"),
                None,
            );
            attach_disk(&mut arm, Guest::Arm, disk);
            for (cmd, slot) in [(arm, 2), (run_command(root, disk, None).unwrap(), 3)] {
                let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
                assert!(args.iter().any(|arg| arg.starts_with("if=none,id=esp,")));
                assert!(!args.iter().any(|arg| arg.contains(DISK_IMAGE)));
                let drives: Vec<_> = args
                    .iter()
                    .copied()
                    .filter(|arg| {
                        arg.starts_with("if=none,") && !arg.starts_with("if=none,id=esp,")
                    })
                    .collect();
                let devices: Vec<_> = args
                    .iter()
                    .copied()
                    .filter(|arg| arg.starts_with("virtio-blk-pci,") && !arg.contains("drive=esp,"))
                    .collect();
                if disk.is_some() {
                    assert_eq!(
                        drives,
                        ["if=none,id=disk0,format=raw,file=/test/run/disk.img"]
                    );
                    assert_eq!(
                        devices,
                        [format!(
                            "virtio-blk-pci,drive=disk0,disable-legacy=on,addr=0x{slot}"
                        )]
                    );
                } else {
                    assert!(drives.is_empty() && devices.is_empty());
                }
            }
        }
    }

    /// A test directory, removed however the test ends.
    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A monitor that answers each command with a prompt, after `answer` did what it asks for.
    /// What it says about the cores: registers can hold a password that somebody typed.
    const REGISTERS: &str = "RAX=typed-password";

    fn fake_monitor(path: &Path, answer: impl Fn(&str) + Send + 'static) {
        use std::io::Write;
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(MONITOR_PROMPT.as_bytes()).unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines();
            for line in lines.map_while(Result::ok) {
                answer(&line);
                let said = match line.strip_prefix("info ") {
                    Some(_) => format!("{REGISTERS}\r\n"),
                    None => String::new(),
                };
                let _ = stream.write_all(format!("{line}\r\n{said}{MONITOR_PROMPT}").as_bytes());
            }
        });
    }

    #[test]
    fn a_failed_boot_names_a_picture_and_the_load() {
        let dir = std::env::temp_dir().join(format!("sumi-failed-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("monitor");
        let picture = dir.join("failed.png");
        std::fs::write(&picture, "of an earlier boot").unwrap();
        let cores = dir.join("failed-cores.txt");
        std::fs::write(&cores, "of an earlier boot").unwrap();
        let ready = dir.join("ready");
        // The run removes an old socket before it starts the machine.
        let (at, start) = (socket.clone(), ready.clone());
        let monitor = std::thread::spawn(move || {
            while !start.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            fake_monitor(&at, |line| {
                // The other questions are about the cores.
                if let Some(path) = line.strip_prefix("screendump ") {
                    let path = path.strip_suffix(" -f png").unwrap();
                    std::fs::write(path, b"pixels IEND\xae\x42\x60\x82").unwrap();
                }
            });
        });
        let run = |script: &str| {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).arg(&ready);
            run_until(
                cmd,
                &[
                    Step::Within(1),
                    Step::Expect {
                        tag: "",
                        text: "never",
                    },
                ],
                &[],
                false,
                Duration::from_secs(20),
                Some(&socket),
                &Console::kept(),
            )
            .unwrap_err()
        };
        let why = run("touch \"$0\"; echo a line; exec sleep 60");
        monitor.join().unwrap();
        let named = format!(
            "; the screen then: {}; its cores then: {}; this computer had",
            picture.display(),
            cores.display()
        );
        assert!(why.contains(&named), "{why}");
        assert!(why.starts_with("step 2 not within 1s"), "{why}");
        assert!(std::fs::read(&picture).unwrap().starts_with(b"pixels"));
        let states = std::fs::read_to_string(&cores).unwrap();
        assert_eq!(states.matches("== info registers -a (").count(), 2);

        // A machine that has ended has no screen, and nobody waits for one. The old picture is not
        // its own.
        let start = Instant::now();
        let why = run("echo a line");
        assert!(start.elapsed() < LAST_PICTURE / 2);
        assert!(!why.contains("the screen then"), "{why}");
        assert!(!why.contains("its cores then"), "{why}");
        assert!(!picture.exists() && !cores.exists());
    }

    /// A boot whose clock runs far too slow: said when it fails, and a warning when it passes.
    #[test]
    fn a_boot_tells_how_its_clock_ran() {
        let shell = "echo '  0.010  time     TSC 8631 MHz (PIT calibration)   ok'; sleep 5.5; \
                     echo '  0.700  init     up'; exec sleep 60";
        let boot = |wanted: &'static str| {
            let console = Console::kept();
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(shell);
            let steps = [
                Step::Within(7),
                Step::Expect {
                    tag: "init",
                    text: wanted,
                },
            ];
            let timeout = Duration::from_secs(20);
            let result = run_until(cmd, &steps, &[], false, timeout, None, &console);
            (result, console.take())
        };
        let ((good, passed), (bad, failed)) = std::thread::scope(|scope| {
            let good = scope.spawn(|| boot("up"));
            let bad = boot("never");
            (good.join().unwrap(), bad)
        });
        let told = "the guest's clock: TSC 8631 MHz (PIT calibration), ran 0.1";
        assert_eq!(good, Ok(()));
        for text in [passed, failed] {
            assert_eq!(text.matches("xtask: warning: ").count(), 1, "{text}");
            assert!(text.contains(&format!("xtask: warning: {told}")), "{text}");
        }
        let why = bad.unwrap_err();
        assert!(why.contains(&format!("; {told}")), "{why}");
        assert!(why.starts_with("step 2 not within 7s"), "{why}");
    }

    /// The limits of a run: for its line (`None`: no `Within` step), for all of it, and for a
    /// silence between two lines, in seconds.
    type Limits = (Option<u64>, u64, u64);

    /// A run of `shell` to a line `wanted`, with a monitor that answers everything: what came of
    /// it, and what was kept about the cores. The console and the error never hold any of that.
    fn asked_for_cores(
        name: &str,
        shell: &str,
        (within, timeout, between): Limits,
        wanted: &str,
    ) -> (Result<(), String>, Option<String>) {
        let dir = std::env::temp_dir().join(format!("sumi-{name}-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let (socket, ready) = (dir.join("monitor"), dir.join("ready"));
        let (at, start) = (socket.clone(), ready.clone());
        let monitor = std::thread::spawn(move || {
            while !start.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            fake_monitor(&at, |line| {
                if let Some(path) = line.strip_prefix("screendump ") {
                    let path = path.strip_suffix(" -f png").unwrap();
                    std::fs::write(path, b"IEND\xae\x42\x60\x82").unwrap();
                }
            });
        });
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(shell).arg(&ready);
        let mut steps: Vec<Step> = within.map(Step::Within).into_iter().collect();
        steps.push(Step::Expect {
            tag: "init",
            text: wanted,
        });
        let console = Console::kept();
        let result = run_watched(
            cmd,
            &steps,
            &[("init", "crashed")],
            false,
            Duration::from_secs(timeout),
            Some(&socket),
            &console,
            Quiet {
                first: Duration::from_secs(20),
                between: Duration::from_secs(between),
            },
        );
        let kept = std::fs::read_to_string(cores_path(&socket)).ok();
        monitor.join().unwrap();
        let printed = console.take();
        assert!(!printed.contains(REGISTERS), "{printed}");
        if let Err(why) = &result {
            assert!(!why.contains(REGISTERS), "{why}");
        }
        (result, kept)
    }

    #[test]
    fn only_silence_asks_for_the_cores() {
        let shell = "echo '  1.000  init     up'; touch \"$0\"; exec sleep 60";
        for (name, limits, reason) in [
            ("silent", (Some(1), 20, 20), "step 2 not within 1s"),
            ("deadline", (None, 1, 20), "timed out after 1s"),
            ("quiet", (None, 20, 1), "no serial line for 1s"),
        ] {
            let (result, kept) = asked_for_cores(name, shell, limits, "never");
            let why = result.unwrap_err();
            assert!(why.starts_with(reason), "{why}");
            assert!(why.contains("its cores then"), "{why}");
            assert!(kept.unwrap().contains(REGISTERS));
        }
        let limits = (Some(15), 20, 20);
        let shell = "touch \"$0\"; sleep 0.3; echo '  1.000  init     up'; exec sleep 60";
        let good = asked_for_cores("good", shell, limits, "up");
        assert_eq!(good, (Ok(()), None));
        // A line that says what is wrong is no silence.
        let shell = "touch \"$0\"; sleep 0.3; echo '  1.000  init     nsd crashed'; exec sleep 60";
        let (result, kept) = asked_for_cores("crashed", shell, limits, "never");
        let why = result.unwrap_err();
        assert!(why.contains("the screen then") && !why.contains("its cores then"));
        assert_eq!(kept, None);
    }

    #[test]
    fn the_questions_about_the_cores_fit_the_machine() {
        let files = Files::shared();
        let x86 = headless_command(Path::new("/test"), &files, 2);
        assert_eq!(
            core_questions(&x86),
            [
                "info cpus",
                "info registers -a",
                "info lapic 0",
                "info lapic 1"
            ]
        );
        let arm = Files {
            guest: Guest::Arm,
            ..files
        };
        let arm = headless_command(Path::new("/test"), &arm, 2);
        assert_eq!(core_questions(&arm), ["info cpus", "info registers -a"]);
    }

    /// Two looks with their answers, but without the echoes. The time between them does not shrink if
    /// QEMU is slow to answer.
    #[test]
    fn the_cores_are_looked_at_twice() {
        let dir = std::env::temp_dir().join(format!("sumi-cores-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("monitor");
        let slow = Duration::from_millis(250);
        fake_monitor(&socket, move |_| std::thread::sleep(slow));
        let apart = Duration::from_millis(300);
        let questions = ["info cpus".to_owned(), "info lapic 0".to_owned()];
        let path = last_cores(&mut None, &socket, &questions, apart, LAST_CORES).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<_> = text.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines.len(), 8, "{text}");
        let mut asked = Vec::new();
        for (pair, question) in lines.chunks(2).zip(questions.iter().cycle()) {
            let at = pair[0].strip_prefix(&format!("== {question} (after "));
            let at = at.and_then(|at| at.strip_suffix(" ms)")).expect(&text);
            asked.push(Duration::from_millis(at.parse().unwrap()));
            assert_eq!(pair[1], REGISTERS, "{text}");
        }
        // The answer to the last question of the first look, then the pause. Both ends are cut to
        // whole milliseconds.
        let between = asked[2] - asked[1] + Duration::from_millis(1);
        assert!(between >= slow + apart, "{text}");
    }

    /// A QEMU that stops to answer costs no more than the wait, and the file says so.
    #[test]
    fn a_monitor_that_hangs_ends_the_look_at_the_cores() {
        let dir = std::env::temp_dir().join(format!("sumi-stuck-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("monitor");
        fake_monitor(&socket, |line| {
            if line != "info cpus" {
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        let start = Instant::now();
        let questions = ["info cpus".to_owned(), "info registers -a".to_owned()];
        let wait = Duration::from_millis(500);
        let path = last_cores(&mut None, &socket, &questions, CORES_APART, wait).unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.ends_with("no answer from QEMU\n"), "{text}");
        assert_eq!(text.matches("== ").count(), 2, "{text}");
        // One that is not there at all gives no file.
        let gone = dir.join("no-monitor");
        assert_eq!(
            last_cores(&mut None, &gone, &questions, Duration::ZERO, wait),
            None
        );
    }

    #[test]
    fn no_picture_from_a_machine_that_gives_none() {
        let dir = std::env::temp_dir().join(format!("sumi-blind-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("monitor");
        fake_monitor(&socket, |line| {
            let half = line.split(' ').nth(1).unwrap();
            std::fs::write(half, "half of a pict").unwrap();
        });
        assert_eq!(
            last_picture(&mut None, &socket, Duration::from_millis(300)),
            None
        );
    }

    #[test]
    fn the_load_is_read_on_macos_and_linux() {
        let macos = "19:04  up 22 days,  1:49, 2 users, load averages: 38.08 35.23 31.38";
        let linux = " 19:04:01 up 1 day,  2 users,  load average: 0.52, 0.58, 0.59";
        assert_eq!(load_in(macos), Some(38.08));
        assert_eq!(load_in(linux), Some(0.52));
        assert_eq!(load_in("up 22 days"), None);
    }

    /// The bytes of `path` at the start and at the end, `n` of each.
    fn ends(path: &Path, n: usize) -> (Vec<u8>, Vec<u8>) {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(path).unwrap();
        let mut head = vec![1u8; n];
        f.read_exact(&mut head).unwrap();
        f.seek(SeekFrom::End(-(n as i64))).unwrap();
        let mut tail = vec![1u8; n];
        f.read_exact(&mut tail).unwrap();
        (head, tail)
    }

    /// KuraFS 6K-1: the export disk is a fresh file of zeros each time, attached as `disk1`
    /// at slot 8 beside the system disk, on a slot no other device of either guest takes; the
    /// slots match drivers.conf and drivers-arm.conf. 6K-1b: a link left at its name is
    /// replaced, its target untouched; the check reads the ends only, and the directory goes
    /// however the test ends.
    #[test]
    fn the_export_disk_is_fresh_and_has_its_own_slot() {
        let dir = std::env::temp_dir().join(format!("sumi-export-{}", std::process::id()));
        let _gone = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("export.img"), b"left over").unwrap();
        let image = fresh_export_image(&dir).unwrap();
        let img = dir.join("export.img");
        assert_eq!(std::fs::metadata(&img).unwrap().len(), EXPORT_DISK_BYTES);
        let (head, tail) = ends(&img, 4096);
        assert!(head.iter().chain(&tail).all(|&b| b == 0));
        std::fs::write(dir.join("target"), b"keep me").unwrap();
        std::fs::remove_file(&img).unwrap();
        std::os::unix::fs::symlink(dir.join("target"), &img).unwrap();
        fresh_export_image(&dir).unwrap();
        assert_eq!(std::fs::read(dir.join("target")).unwrap(), b"keep me");
        assert!(
            !std::fs::symlink_metadata(&img)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::metadata(&img).unwrap().len(), EXPORT_DISK_BYTES);
        for (guest, mut cmd, others) in [
            (Guest::X86, Command::new("qemu"), &[2u8, 3, 6, 7][..]),
            (Guest::Arm, Command::new("qemu"), &[1, 2, 3, 4, 5, 6, 7]),
        ] {
            attach_disk(&mut cmd, guest, Some(Path::new("/d/disk.img")));
            attach_export_disk(&mut cmd, &image);
            let args: Vec<String> = cmd
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                args[4..],
                [
                    "-drive".to_string(),
                    format!(
                        "if=none,id=disk1,format=raw,file={}",
                        dir.join("export.img").display()
                    ),
                    "-device".to_string(),
                    "virtio-blk-pci,drive=disk1,disable-legacy=on,addr=0x8".to_string(),
                ]
            );
            assert!(!others.contains(&EXPORT_SLOT), "{guest:?}");
        }
        for conf in [
            include_str!("../../user/conf/drivers.conf"),
            include_str!("../../user/conf/drivers-arm.conf"),
        ] {
            assert!(conf.contains("match = pci:1af4:1042@00:08.0\n"));
        }
        assert!(include_str!("../../user/conf/drivers.conf").contains("pci:1af4:1042@00:03.0\n"));
        // The network card's slot, which `net::args` gives it on both guests.
        assert!(
            include_str!("../../user/conf/drivers-arm.conf").contains("pci:1af4:1041@00:07.0\n")
        );
    }

    #[test]
    fn each_boot_directory_has_its_own_files() {
        let shared = Files::shared();
        assert_eq!(shared.esp, Path::new("target/sumi/esp"));
        assert_eq!(shared.vars, Path::new("target/sumi/ovmf-vars.fd"));
        assert_eq!(shared.disk, Path::new(DISK_IMAGE));
        let a = Files::in_dir(Path::new("target/sumi/boots/a"));
        let b = Files::in_dir(Path::new("target/sumi/boots/b"));
        assert_eq!(a.esp, Path::new("target/sumi/boots/a/esp"));
        assert_eq!(a.vars, Path::new("target/sumi/boots/a/ovmf-vars.fd"));
        assert_eq!(a.disk, Path::new("target/sumi/boots/a/disk.img"));
        for (x, y) in [(&a.esp, &b.esp), (&a.vars, &b.vars), (&a.disk, &b.disk)] {
            assert_ne!(x, y);
        }
        let args: Vec<String> = base_command(Path::new("/"), &a, 4)
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.contains(&"if=pflash,format=raw,file=target/sumi/boots/a/ovmf-vars.fd".into())
        );
        assert!(
            args.contains(&"if=none,id=esp,format=raw,file=fat:rw:target/sumi/boots/a/esp".into())
        );
        assert!(
            args.contains(&"if=none,id=disk0,format=raw,file=target/sumi/boots/a/disk.img".into())
        );
    }

    #[test]
    fn a_child_is_killed_when_its_owner_panics() {
        // A long-running child, owned by code that panics (as a boot task's `on_line` may):
        // the guard kills it on the way out, so nothing is left running.
        let pid = std::sync::Mutex::new(None);
        let unwound = std::panic::catch_unwind(|| {
            let child = KillOnDrop::spawn(Command::new("sleep").arg("30")).expect("sleep runs");
            *pid.lock().unwrap() = Some(child.id());
            panic!("a boot task panicked");
        });
        assert!(unwound.is_err());
        let pid = pid.into_inner().unwrap().expect("the child started");
        // `kill -0` succeeds only for a process that still exists (it was also reaped).
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .expect("kill runs")
            .success();
        assert!(!alive, "the child {pid} outlived its owner");
    }

    #[test]
    fn a_kept_console_keeps_lines_in_order() {
        let console = Console::kept();
        let other = console.clone();
        console.line("one");
        other.line("two");
        assert_eq!(console.take(), "one\ntwo\n");
        assert_eq!(other.take(), "", "taken");
        assert_eq!(Console::live().take(), "");
    }

    /// Phase 7.5b Task 3: a boot's lines can be searched before they are taken, whether they
    /// were echoed or kept, by tag and text as a step matches them, ANSI codes stripped.
    #[test]
    fn a_console_finds_a_line_by_tag_and_text() {
        for console in [Console::kept(), Console::live()] {
            console.line("  1.000  init     started checker");
            console
                .line("  1.200  checker  \x1b[2mloaded at 0x1000 stack 0x2000 heap 0x3000\x1b[0m");
            assert_eq!(
                console.find("checker", "loaded at 0x").as_deref(),
                Some("loaded at 0x1000 stack 0x2000 heap 0x3000")
            );
            assert_eq!(console.find("init", "loaded at"), None);
            assert_eq!(console.find("checker", "nothing"), None);
            let _ = console.take();
            assert_eq!(console.find("checker", "loaded at 0x"), None, "taken");
        }
    }

    #[test]
    fn ansi_codes_are_stripped() {
        assert_eq!(
            strip_ansi("\x1b[90m  0.003\x1b[0m  heap     16 MiB  \x1b[32mok\x1b[0m"),
            "  0.003  heap     16 MiB  ok"
        );
        assert_eq!(
            strip_ansi("\x1b[38;2;200;30;40m\u{25A0}\x1b[0m Sumi"),
            "\u{25A0} Sumi"
        );
        assert_eq!(strip_ansi("plain"), "plain");
        assert_eq!(strip_ansi("cut \x1b["), "cut ");
    }

    #[test]
    fn log_lines_split_into_tag_and_message() {
        assert_eq!(
            split_line("  0.003  heap     16 MiB at 0xffffe00000000000          ok"),
            Some(("heap", "16 MiB at 0xffffe00000000000          ok"))
        );
        assert_eq!(
            split_line("123.456  init     hello from userspace"),
            Some(("init", "hello from userspace"))
        );
        assert_eq!(split_line("  1.000  kmain"), Some(("kmain", "")));
        assert_eq!(
            split_line("\u{25A0} Sumi 0.1.0  x86_64"),
            None,
            "the banner"
        );
        assert_eq!(split_line(""), None);
        assert_eq!(split_line("PANIC: boom"), None);
        assert_eq!(split_line("test a::b ... ok"), None);
        assert_eq!(split_line("1.2.3  tag  x"), None);
    }

    const SCRIPT: &[Step] = &[
        Step::Expect {
            tag: "initrd",
            text: "files",
        },
        Step::Expect {
            tag: "init",
            text: "hello",
        },
    ];

    #[test]
    fn final_step_requires_successful_exit() {
        for (command, ok) in [("exit 0", true), ("exit 1", false), ("exec sleep 3", false)] {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", command]);
            let result = run_until(
                cmd,
                &[Step::Ends { within_s: 1 }],
                &[],
                false,
                Duration::from_secs(2),
                None,
                &Console::kept(),
            );
            assert_eq!(result.is_ok(), ok, "{command}: {result:?}");
        }
    }
    /// KuraFS 6M-2 (review round 2, T5): a run through [`run_until_tolerating`] passes the
    /// tolerated ending's lines on the real run path (a `sh` printing them), and fails as
    /// [`run_until`] does on the same service crashing another way.
    #[test]
    fn run_until_tolerating_passes_only_the_tolerated_ending() {
        let tolerated = [Tolerated {
            parent: "init",
            name: "accountd",
            cause: "exited with 6",
        }];
        let fail_on: &[(&str, &str)] = &[("", " crashed ("), ("", "gave up on ")];
        let run = |middle: &str| {
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                &format!(
                    "echo '1.000 initrd 3 files'; echo '{middle}'; \
                     echo '1.200 init gave up on accountd'; echo '1.300 init hello'"
                ),
            ]);
            run_until_tolerating(
                cmd,
                SCRIPT,
                fail_on,
                &tolerated,
                Duration::from_secs(5),
                &Console::kept(),
            )
        };
        let ok = "1.100 init accountd crashed (exited with 6); restart 1 of 5 in 100 ms";
        assert_eq!(run(ok), Ok(()));
        let bad = "1.100 init accountd crashed (killed by 14); restart 1 of 5 in 100 ms";
        let e = run(bad).unwrap_err();
        assert!(e.contains("accountd crashed (killed by 14)"), "{e}");
    }

    #[test]
    fn script_walks_in_order() {
        let mut s = Script::new(SCRIPT, &[], false);
        assert_eq!(
            s.feed("  0.100  init     hello"),
            Progress::Waiting,
            "not yet"
        );
        assert_eq!(
            s.feed("  0.200  echo     initrd files"),
            Progress::Waiting,
            "wrong tag"
        );
        assert_eq!(
            s.feed("  0.300  initrd   3 files, 9 KiB  ok"),
            Progress::Waiting
        );
        assert!(s.waiting_for().starts_with("step 2"));
        assert_eq!(
            s.feed("  0.400  init     hello from userspace"),
            Progress::Done
        );
    }

    #[test]
    fn expected_failure_is_exact_ordered_and_consumed_once() {
        let fail = [("", "cannot start ")];
        let diagnostic = Step::ExpectFailure {
            tag: "init",
            text: "cannot start disk",
        };
        let begin = Step::Expect {
            tag: "init",
            text: "starting",
        };
        let steps = [begin, diagnostic];
        let start = "  0.001  init     starting";
        let line = "  5.001  init     cannot start disk";
        assert_eq!(replay(&steps, &fail, &[start, line]), Ok(true));
        assert_eq!(replay(&steps, &fail, &[start]), Ok(false));
        assert!(replay(&steps, &fail, &[line, start]).is_err());
        assert!(replay(&steps, &fail, &[start, line, line]).is_err());
        for wrong in [
            "  5.001  init     cannot start disk1",
            "  5.001  devd     cannot start disk",
            "  5.001  init     cannot start disk: IO",
            "PANIC cannot start disk",
        ] {
            assert!(replay(&steps, &fail, &[start, wrong]).is_err());
        }
        let forbid = Step::Forbid {
            tag: "init",
            text: "cannot start",
        };
        assert!(replay(&[forbid, diagnostic], &fail, &[line]).is_err());
    }

    #[test]
    fn script_fails_on_panic_and_fail_on() {
        let mut s = Script::new(SCRIPT, &[], false);
        assert!(matches!(
            s.feed("PANIC: oops at x.rs:1"),
            Progress::Failed(_)
        ));
        let fail_on: &[(&str, &str)] = &[("kmain", "ended with"), ("", "still holds")];
        let mut s = Script::new(SCRIPT, fail_on, false);
        assert_eq!(
            s.feed("  1.000  kmain    init: exited with 0"),
            Progress::Waiting
        );
        assert!(matches!(
            s.feed("  1.000  kmain    init: ended with Killed"),
            Progress::Failed(_)
        ));
        let mut s = Script::new(SCRIPT, fail_on, false);
        assert!(matches!(
            s.feed("  1.000  supervisor  job still holds 3 pages"),
            Progress::Failed(_)
        ));
    }

    #[test]
    fn allow_panic_lets_a_panic_line_pass() {
        // Ruling F11: only a script that opts out goes on past the kernel's `PANIC` line.
        let mut s = Script::new(SCRIPT, &[], true);
        assert_eq!(s.feed("PANIC: deliberate at x.rs:1"), Progress::Waiting);
        assert_eq!(s.feed("  0.300  initrd   3 files"), Progress::Waiting);
        assert_eq!(s.feed("  0.400  init     hello"), Progress::Done);
        // Only the one expected panic: a second (the next boot's, say) fails the run at once.
        let mut s = Script::new(SCRIPT, &[], true);
        assert_eq!(s.feed("PANIC: deliberate at x.rs:1"), Progress::Waiting);
        assert!(matches!(
            s.feed("PANIC: assertion failed at y.rs:2"),
            Progress::Failed(_)
        ));
        let mut s = Script::new(SCRIPT, &[], true);
        assert_eq!(s.feed("PANIC: deliberate at x.rs:1"), Progress::Waiting);
        assert!(matches!(s.feed("PANIC (nested)"), Progress::Failed(_)));
        let fail_on: &[(&str, &str)] = &[("", "still holds")];
        let mut s = Script::new(SCRIPT, fail_on, true);
        assert!(matches!(
            s.feed("  1.000  x  still holds 3 pages"),
            Progress::Failed(_)
        ));
    }

    #[test]
    fn within_steps_bound_the_next_step() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "panic",
                text: "page drawn",
            },
            Step::Within(10),
            Step::Expect {
                tag: "panic",
                text: "restarting through",
            },
        ];
        let mut s = Script::new(steps, &[], true);
        assert_eq!(s.take_within(), None, "not reached yet");
        assert_eq!(
            s.feed("  1.000  panic    page drawn, restarting"),
            Progress::Waiting
        );
        assert_eq!(s.take_within(), Some((10, 2)));
        assert!(!s.is_met(2));
        assert_eq!(
            s.feed("  3.000  panic    restarting through 0xcf9"),
            Progress::Done
        );
        assert!(s.is_met(2));
    }

    /// Ruling K9: an ordered step that also bounds the number after its text
    /// (`accountd  verify took 612 ms`).
    #[test]
    fn expect_at_most_bounds_the_number() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "up",
            },
            Step::ExpectAtMost {
                tag: "accountd",
                text: "verify took",
                max: 1000,
                warn: None,
            },
        ];
        let mut s = Script::new(steps, &[], false);
        // Not before the step before it.
        assert_eq!(
            s.feed("  0.100  accountd verify took 5000 ms"),
            Progress::Waiting
        );
        assert_eq!(s.feed("  0.200  a  up"), Progress::Waiting);
        assert_eq!(s.feed("  0.300  other verify took 5 ms"), Progress::Waiting);
        assert_eq!(
            s.feed("  0.400  accountd verify took 1000 ms"),
            Progress::Done
        );
        let mut s = Script::new(&steps[1..], &[], false);
        assert!(matches!(
            s.feed("  0.400  accountd verify took 1001 ms"),
            Progress::Failed(why) if why.contains("1001") && why.contains("1000")
        ));
        let mut s = Script::new(&steps[1..], &[], false);
        assert!(matches!(
            s.feed("  0.400  accountd verify took no time"),
            Progress::Failed(_)
        ));
        assert_eq!(number_after("verify took  42 ms", "verify took"), Some(42));
        assert_eq!(number_after("verify took x", "verify took"), None);
        assert_eq!(number_after("nothing", "verify took"), None);
    }

    /// Ruling T2-I2: past its `warn` number an `ExpectAtMost` step is still met, and leaves a
    /// warning for the run to print; past `max` it fails.
    #[test]
    fn expect_at_most_warns_past_its_warn_number() {
        let steps: &[Step] = &[Step::ExpectAtMost {
            tag: "accountd",
            text: "verify took",
            max: 2000,
            warn: Some(800),
        }];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(
            s.feed("  0.400  accountd verify took 800 ms"),
            Progress::Done
        );
        assert!(s.take_warnings().is_empty());
        let mut s = Script::new(steps, &[], false);
        assert_eq!(
            s.feed("  0.400  accountd verify took 1500 ms"),
            Progress::Done
        );
        let warnings = s.take_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("1500") && warnings[0].contains("800"));
        assert!(s.take_warnings().is_empty(), "taken once");
        let mut s = Script::new(steps, &[], false);
        assert!(matches!(
            s.feed("  0.400  accountd verify took 2001 ms"),
            Progress::Failed(why) if why.contains("2001") && why.contains("2000")
        ));
    }

    /// Ruling T6-NC1: `ExpectAtLeast` is `ExpectAtMost` turned round: under its `warn` number
    /// it is met with a warning; under `min` it fails.
    #[test]
    fn expect_at_least_warns_under_its_warn_number() {
        let steps: &[Step] = &[Step::ExpectAtLeast {
            tag: "ramfsd",
            text: "the heap can grow",
            min: 1024,
            warn: Some(2048),
        }];
        let line = |kib: u64| {
            format!("  9.000  ramfsd   uid 1001 is out of room; the heap can grow {kib} KiB more")
        };
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed(&line(2048)), Progress::Done);
        assert!(s.take_warnings().is_empty());
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed(&line(1500)), Progress::Done);
        let warnings = s.take_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("1500") && warnings[0].contains("2048"));
        let mut s = Script::new(steps, &[], false);
        assert!(matches!(
            s.feed(&line(768)),
            Progress::Failed(why) if why.contains("768") && why.contains("1024")
        ));
    }

    /// Phase 7.6 Task 9 (pre-flight A21): the room line reads both forms, the old `4096 KiB or
    /// more more` and the new `at least 4096 KiB more`, and `number_after` gives 4096 for both.
    #[test]
    fn room_line_parses_both_forms() {
        let text = "the heap can grow";
        for line in [
            "  9.000  ramfsd   uid 1001 is out of room; the heap can grow 4096 KiB or more more",
            "  9.000  ramfsd   uid 1001 is out of room; the heap can grow at least 4096 KiB more",
        ] {
            assert_eq!(number_after(line, text), Some(4096), "{line}");
        }
        assert_eq!(
            number_after("the heap can grow 768 KiB more", text),
            Some(768)
        );
        let steps: &[Step] = &[Step::ExpectAtLeast {
            tag: "ramfsd",
            text,
            min: 1024,
            warn: Some(2048),
        }];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(
            s.feed("  9.000  ramfsd   uid 1001 is out of room; the heap can grow at least 4096 KiB more"),
            Progress::Done
        );
    }

    /// Task 11: a script done on its last monitor command (a `Pause`, then the command: the
    /// no-pool boot's quiet window) still fails on a failing line that queued meanwhile, and
    /// passes on harmless ones; every line fed is kept for the quote.
    #[test]
    fn a_done_script_still_fails_on_a_queued_line() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "up",
            },
            Step::Pause(5000),
            Step::Monitor("info status"),
        ];
        let fail: &[(&str, &str)] = &[("console1", "attached 1")];
        let run = |queued: &[&str]| {
            let mut s = Script::new(steps, fail, false);
            assert_eq!(s.feed("  1.000  a  up"), Progress::Waiting);
            assert!(s.take_pause().is_some());
            assert!(s.monitor_commands().is_some());
            s.sent();
            assert_eq!(s.progress(), Progress::Done);
            let (tx, rx) = mpsc::channel();
            for line in queued {
                tx.send((*line).to_string()).unwrap();
            }
            let mut last = VecDeque::new();
            (feed_queued(&mut s, &rx, &mut last, Instant::now() + Duration::from_secs(2)), last.len())
        };
        assert_eq!(run(&["  2.000  logscreen  unseen 1"]), (Ok(()), 1));
        let (failed, kept) = run(&["  2.000  b  x", "  3.000  console1  attached 1"]);
        assert!(failed.unwrap_err().contains("attached 1"));
        assert_eq!(kept, 2);
    }

    /// Ruling K9: `NotWithin` is a lower bound on the time to the next ordered step.
    #[test]
    fn not_within_steps_bound_the_next_step_from_below() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "asked",
            },
            Step::NotWithin(2),
            Step::Expect {
                tag: "a",
                text: "answered",
            },
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.take_not_within(), None, "not reached yet");
        assert_eq!(s.feed("  1.000  a  asked"), Progress::Waiting);
        assert_eq!(s.take_within(), None);
        assert_eq!(s.take_not_within(), Some((2, 2)));
        assert!(!s.is_met(2));
        assert_eq!(s.feed("  3.000  a  answered"), Progress::Done);
        assert!(s.is_met(2));
    }

    /// Ruling K9: a line matching a `Forbid` fails the run only between it and its `Allow`.
    #[test]
    fn forbid_fails_only_inside_its_window() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "start",
            },
            Step::Forbid {
                tag: "dispd",
                text: "mark login",
            },
            Step::Expect {
                tag: "a",
                text: "stop",
            },
            Step::Allow {
                tag: "dispd",
                text: "mark login",
            },
            Step::Expect {
                tag: "a",
                text: "end",
            },
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(
            s.feed("  0.100  dispd screen 2 mark login"),
            Progress::Waiting,
            "before the window"
        );
        assert_eq!(s.feed("  0.200  a  start"), Progress::Waiting);
        assert!(matches!(
            s.feed("  0.300  dispd screen 2 mark login"),
            Progress::Failed(_)
        ));
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.200  a  start"), Progress::Waiting);
        assert_eq!(
            s.feed("  0.300  dispd screen 2 mark none"),
            Progress::Waiting
        );
        assert_eq!(s.feed("  0.400  a  stop"), Progress::Waiting);
        assert_eq!(
            s.feed("  0.500  dispd screen 2 mark login"),
            Progress::Waiting,
            "after the window"
        );
        assert_eq!(s.feed("  0.600  a  end"), Progress::Done);
    }

    #[test]
    fn only_the_reset_command_lets_the_machine_restart() {
        let files = Files::in_dir(Path::new("target/sumi/boots/a"));
        let args = |cmd: Command| -> Vec<String> {
            cmd.get_args()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        };
        assert!(args(headless_command(Path::new("/"), &files, 4)).contains(&"-no-reboot".into()));
        let reset = args(command_allowing_reset(Path::new("/"), &files, 4));
        assert!(!reset.contains(&"-no-reboot".into()));
        assert!(reset.windows(2).any(|w| w == ["-display", "none"]));
    }

    #[test]
    fn seen_steps_are_met_in_any_order() {
        let steps: &[Step] = &[
            Step::Seen {
                tag: "init",
                text: "gave up on flaky",
            },
            Step::Expect {
                tag: "selftest",
                text: "all checks passed",
            },
            Step::Seen {
                tag: "init",
                text: "gave up on crashy",
            },
        ];
        // The later `Seen` before everything, the `Expect` next, the first `Seen` last.
        let mut s = Script::new(steps, &[], false);
        assert_eq!(
            s.feed("  1.000  init     gave up on crashy"),
            Progress::Waiting
        );
        assert_eq!(
            s.feed("  2.000  selftest all checks passed"),
            Progress::Waiting
        );
        assert_eq!(
            s.waiting_for(),
            "step 1 Seen { tag: \"init\", text: \"gave up on flaky\" }"
        );
        assert_eq!(
            s.feed("  3.000  supervisor  gave up on flaky"),
            Progress::Waiting,
            "wrong tag"
        );
        assert_eq!(s.feed("  4.000  init     gave up on flaky"), Progress::Done);
        // `Expect` steps stay ordered among themselves.
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "1",
            },
            Step::Seen {
                tag: "b",
                text: "x",
            },
            Step::Expect {
                tag: "a",
                text: "2",
            },
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.100  a  2"), Progress::Waiting);
        assert_eq!(s.feed("  0.200  a  1"), Progress::Waiting);
        assert_eq!(s.feed("  0.300  b  x"), Progress::Waiting);
        assert!(s.waiting_for().starts_with("step 3"));
        assert_eq!(s.feed("  0.400  a  2"), Progress::Done);
    }

    /// An `InOrder` step holds no order up, as a `Seen`, and is met once its lines came in its
    /// order, other lines between them (shutdown Task 5: a supervisor's stops, last first).
    #[test]
    fn in_order_steps_need_their_order() {
        let steps: &[Step] = &[
            Step::InOrder(&[("s", "stop b"), ("s", "stopped b"), ("s", "stopped a")]),
            Step::Expect {
                tag: "x",
                text: "done",
            },
        ];
        let mut s = Script::new(steps, &[], false);
        // Out of order: `stopped a` before `stop b` counts for nothing.
        assert_eq!(s.feed("  0.100  s  stopped a"), Progress::Waiting);
        assert_eq!(s.feed("  0.200  s  stop b"), Progress::Waiting);
        // It does not hold the `Expect` up.
        assert_eq!(s.feed("  0.300  x  done"), Progress::Waiting);
        assert_eq!(
            s.feed("  0.400  t  stopped b"),
            Progress::Waiting,
            "wrong tag"
        );
        assert_eq!(s.feed("  0.500  s  stopped b in 3 ms"), Progress::Waiting);
        assert!(
            s.waiting_for().starts_with("step 1 InOrder"),
            "{}",
            s.waiting_for()
        );
        assert_eq!(s.feed("  0.600  s  stopped a in 1 ms"), Progress::Done);
        // A wrong order never meets it.
        let steps: &[Step] = &[Step::InOrder(&[("s", "1"), ("s", "2")])];
        assert_eq!(
            replay(steps, &[], &["  0.1  s  2", "  0.2  s  1"]),
            Ok(false)
        );
        assert_eq!(
            replay(steps, &[], &["  0.1  s  1", "  0.2  s  2"]),
            Ok(true)
        );
    }

    #[test]
    fn monitor_steps_come_in_order() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "up",
            },
            Step::Monitor("sendkey a"),
            Step::Seen {
                tag: "b",
                text: "x",
            },
            Step::Monitor("sendkey b"),
            Step::Expect {
                tag: "a",
                text: "got",
            },
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.monitor_commands(), None);
        assert_eq!(s.feed("  0.100  a  got"), Progress::Waiting, "not yet");
        assert_eq!(s.feed("  0.200  a  up"), Progress::Waiting);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey a".to_string()]))
        );
        s.sent();
        // The `Seen` step does not hold the next command up.
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey b".to_string()]))
        );
        s.sent();
        assert_eq!(s.monitor_commands(), None);
        assert_eq!(s.feed("  0.300  a  got"), Progress::Waiting, "b x unseen");
        assert_eq!(s.feed("  0.400  b  x"), Progress::Done);
    }

    #[test]
    fn a_batch_goes_in_one_write_and_a_part_only_has_a_name() {
        let steps: &[Step] = &[
            Step::Part("a paste"),
            Step::Batch(&["meta_l-v", "ret"]),
            Step::Type("a"),
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.monitor_commands(), None, "the part comes first");
        assert_eq!(s.take_part(), Some("a paste"));
        assert_eq!(s.take_part(), None);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey meta_l-v 1\nsendkey ret 1".to_string()])),
            "in one write"
        );
        s.sent();
        s.sent();
        assert_eq!(s.progress(), Progress::Done);
    }

    #[test]
    fn a_batch_ends_with_a_key_that_is_there_once() {
        let first = |keys| {
            Script::new(&[Step::Batch(keys)], &[], false)
                .monitor_commands()
                .unwrap()
                .is_ok()
        };
        assert!(first(&["a"]) && first(&["a", "a", "b"]));
        assert!(!first(&[]) && !first(&["a", "a"]) && !first(&["a", "b", "a"]));
    }

    #[test]
    fn seen_after_steps_count_only_later_lines() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "crashed",
            },
            Step::SeenAfter {
                tag: "b",
                text: "mark",
            },
            Step::Expect {
                tag: "a",
                text: "back",
            },
        ];
        // A line before it is reached does not meet it.
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.100  b  mark"), Progress::Waiting);
        assert_eq!(s.feed("  0.200  a  crashed"), Progress::Waiting);
        assert_eq!(s.feed("  0.300  a  back"), Progress::Waiting);
        assert!(s.waiting_for().contains("SeenAfter"), "{}", s.waiting_for());
        assert_eq!(s.feed("  0.400  b  mark"), Progress::Done);
        // After it is reached, in any order with the steps after it.
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.100  a  crashed"), Progress::Waiting);
        assert_eq!(s.feed("  0.200  b  mark"), Progress::Waiting);
        assert_eq!(s.feed("  0.300  a  back"), Progress::Done);
    }

    #[test]
    fn await_steps_hold_the_order_up() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "up",
            },
            Step::Await {
                tag: "b",
                text: "x",
            },
            Step::Monitor("sendkey k"),
            Step::Expect {
                tag: "a",
                text: "done",
            },
        ];
        // Met before it is reached: it holds nothing up.
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.100  b  x"), Progress::Waiting);
        assert_eq!(s.monitor_commands(), None);
        assert_eq!(s.feed("  0.200  a  up"), Progress::Waiting);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey k".to_string()]))
        );
        // Met after: the command waits for it.
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.feed("  0.100  a  up"), Progress::Waiting);
        assert_eq!(s.monitor_commands(), None);
        assert!(s.waiting_for().contains("Await"), "{}", s.waiting_for());
        assert_eq!(s.feed("  0.200  b  x"), Progress::Waiting);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey k".to_string()]))
        );
        s.sent();
        assert_eq!(s.feed("  0.300  a  done"), Progress::Done);
    }

    /// Ruling L26: every printable ASCII character (and Return) is one `sendkey` on the `us`
    /// layout, held [`TYPE_HOLD_MS`]; the shifted ones with `shift-`.
    #[test]
    fn type_keys_covers_printable_ascii() {
        let printable = (' '..='~').chain(['\n']);
        for c in printable {
            let keys =
                type_keys(&c.to_string()).unwrap_or_else(|e| panic!("{c:?}: no key for {e:?}"));
            assert_eq!(keys.len(), 1, "{c:?}");
            let key = keys[0]
                .strip_prefix("sendkey ")
                .and_then(|k| k.strip_suffix(&format!(" {TYPE_HOLD_MS}")))
                .unwrap_or_else(|| panic!("{c:?}: {:?}", keys[0]));
            assert!(!key.is_empty() && !key.contains(' '), "{c:?}: {key:?}");
            let shifted = c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c);
            assert_eq!(key.starts_with("shift-"), shifted, "{c:?}: {key:?}");
        }
        let one = |c: &str| type_keys(c).unwrap().remove(0);
        assert_eq!(one("|"), format!("sendkey shift-backslash {TYPE_HOLD_MS}"));
        assert_eq!(one(">"), format!("sendkey shift-dot {TYPE_HOLD_MS}"));
        assert_eq!(one("A"), format!("sendkey shift-a {TYPE_HOLD_MS}"));
        assert_eq!(one("'"), format!("sendkey apostrophe {TYPE_HOLD_MS}"));
        assert_eq!(one("`"), format!("sendkey grave_accent {TYPE_HOLD_MS}"));
        assert_eq!(
            one("~"),
            format!("sendkey shift-grave_accent {TYPE_HOLD_MS}")
        );
        assert_eq!(one("$"), format!("sendkey shift-4 {TYPE_HOLD_MS}"));
        assert_eq!(one("_"), format!("sendkey shift-minus {TYPE_HOLD_MS}"));
        assert_eq!(one("/"), format!("sendkey slash {TYPE_HOLD_MS}"));
        assert_eq!(type_keys("\t"), Err('\t'));
        assert_eq!(type_keys("é"), Err('é'));
    }

    #[test]
    fn type_steps_send_one_key_a_character() {
        assert_eq!(
            type_keys("ab-c 1\n"),
            Ok(vec![
                "sendkey a 20".to_string(),
                "sendkey b 20".into(),
                "sendkey minus 20".into(),
                "sendkey c 20".into(),
                "sendkey spc 20".into(),
                "sendkey 1 20".into(),
                "sendkey ret 20".into(),
            ])
        );
        assert_eq!(type_keys("\u{7f}"), Err('\u{7f}'));
        let steps: &[Step] = &[
            Step::Expect {
                tag: "a",
                text: "up",
            },
            Step::Type("hi\n"),
            Step::Monitor("sendkey ctrl-c"),
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.monitor_commands(), None);
        assert_eq!(s.feed("  0.100  a  up"), Progress::Waiting);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec![
                "sendkey h 20".to_string(),
                "sendkey i 20".into(),
                "sendkey ret 20".into()
            ]))
        );
        assert_eq!(s.monitor_gap(), TYPE_GAP);
        s.sent();
        assert_eq!(s.monitor_gap(), MONITOR_GAP);
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey ctrl-c".to_string()]))
        );
        s.sent();
        assert_eq!(s.monitor_commands(), None);
        assert_eq!(s.progress(), Progress::Done);
    }

    /// A person reads first too, and `dispd` hears nothing before.
    #[test]
    fn no_key_goes_while_dispd_hears_none() {
        let now = Instant::now();
        let later = now + Duration::from_secs(9);
        for shown in [
            "  9.120  dispd     prompt on 2",
            "  9.120  dispd     protected form Entry",
            "  9.120  dispd     protected review shown",
            "  9.120  dispd     GPU recovery verified",
            "  9.120  dispd     keyboard open again",
            "  9.120  dispd     mouse open again",
            "  9.120  dispd     box on 2 withdrawn",
            "  9.120  dispd     desktop retired",
        ] {
            assert!(after_line(shown, now, now) >= now + Duration::from_millis(600));
            assert_eq!(after_line(shown, later, now), later);
        }
        for other in [
            "  9.120  appd      protected review Deny",
            "  9.120  dispd     box still shown on 2",
            "  9.120  dispd     front 2 matches its buffer",
            "  9.120  dispd     screen 2 input lost",
            "  9.120  privd     run-as-root devctl for test: withdrawn (the requester left)",
        ] {
            assert_eq!(after_line(other, now, now), now);
        }
        // The words are `dispd`'s own.
        let program = include_str!("../../user-std/dispd/src/program.rs");
        let devices = include_str!("../../user-std/dispd/src/program/devices.rs");
        let desktop = include_str!("../../user-std/dispd/src/program/desktop.rs");
        let prompt = include_str!("../../user-std/dispd/src/state/prompt.rs");
        for (source, said) in [
            (program, "format_args!(\"prompt on {}\""),
            (program, "format_args!(\"protected form {phase:?}\""),
            (program, "format_args!(\"protected review shown\""),
            (program, "debug_write(self.log, \"GPU recovery verified\""),
            (program, "\"keyboard\""),
            (program, "\"mouse\""),
            (devices, "format_args!(\"{name} open again\""),
            (prompt, "format!(\"box on {n} withdrawn\""),
            (desktop, "format_args!(\"desktop retired\""),
        ] {
            assert!(source.contains(said), "{said}");
        }
    }

    /// Phase 7.6 (kibi): a `Pause` step is met when it is reached and gives its time, which
    /// holds back the next monitor command or typed key (a program started by a typed line
    /// has its job in front before the keys meant for it go).
    #[test]
    fn pause_holds_back_the_next_command() {
        let steps: &[Step] = &[
            Step::Expect {
                tag: "checker",
                text: "ready",
            },
            Step::Pause(1500),
            Step::Monitor("sendkey ctrl-s"),
        ];
        let mut s = Script::new(steps, &[], false);
        assert_eq!(s.take_pause(), None, "not reached yet");
        assert_eq!(s.feed("  1.000  checker  ready"), Progress::Waiting);
        assert_eq!(s.monitor_commands(), None, "the pause comes first");
        assert_eq!(s.take_pause(), Some(Duration::from_millis(1500)));
        assert!(s.is_met(1));
        assert_eq!(
            s.monitor_commands(),
            Some(Ok(vec!["sendkey ctrl-s".to_string()]))
        );
    }

    #[test]
    fn monitor_speaks_hmp_over_the_socket() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("sumi-xtask-mon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mon.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        // A fake QEMU: a greeting and a prompt (with the escapes QEMU sends), then for each
        // line an echo, an answer and a prompt; the answer arrives in pieces.
        let qemu = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"QEMU 10.0.0 monitor - type 'help' for more information\r\n\x1b[K(qemu) ")
                .unwrap();
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            let mut commands = Vec::new();
            while s.read(&mut byte).unwrap_or(0) == 1 {
                if byte[0] != b'\n' {
                    line.push(byte[0]);
                    continue;
                }
                let command = String::from_utf8(std::mem::take(&mut line)).unwrap();
                s.write_all(format!("{command}\r\n").as_bytes()).unwrap();
                s.write_all(b"VM status: ").unwrap();
                std::thread::sleep(Duration::from_millis(20));
                s.write_all(b"running\r\n(qemu) ").unwrap();
                commands.push(command);
            }
            commands
        });
        let mut m = Monitor::connect_within(&path, MONITOR_WAIT).unwrap();
        let mut command = |text| m.command_until(text, Instant::now() + MONITOR_WAIT);
        let answer = command("info status").unwrap();
        assert!(answer.contains("VM status: running"), "{answer:?}");
        assert!(command("info status").unwrap().contains("running"));
        assert!(command("two\nlines").is_err());
        let both = m.lines_until("one\nother", Instant::now() + MONITOR_WAIT);
        assert_eq!(both.unwrap().matches("running").count(), 2, "both answers");
        drop(m);
        assert_eq!(
            qemu.join().unwrap(),
            ["info status", "info status", "one", "other"]
        );
        let _ = std::fs::remove_dir_all(&dir);
        // No socket: refused within the bounded wait.
        let missing = std::env::temp_dir().join("sumi-xtask-no-such-monitor.sock");
        let started = Instant::now();
        assert!(Monitor::connect_within(&missing, Duration::from_millis(200)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// Ruling 76-T2c-hang: a fake QEMU (`sh -c`, `exec` so that no grandchild holds its output
    /// open) run by [`run_watched`] on a thread, to a script that waits for a line that never
    /// comes: its error and how long it took, or `None` if it did not return within `bound`.
    fn watched(
        shell: &str,
        timeout: Duration,
        quiet: Quiet,
        bound: Duration,
    ) -> Option<(String, Duration)> {
        let shell = shell.to_owned();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &shell]);
            let started = Instant::now();
            let result = run_watched(
                cmd,
                &[Step::Expect {
                    tag: "",
                    text: "a line that never comes",
                }],
                &[],
                false,
                timeout,
                None,
                &Console::kept(),
                quiet,
            );
            let _ = tx.send((result.expect_err("the line never comes"), started.elapsed()));
        });
        rx.recv_timeout(bound).ok()
    }

    /// Runs `steps` against a fake monitor. The result, and when each line came to it.
    fn sent_by(steps: &[Step], name: &str) -> (Result<(), String>, Vec<(Instant, String)>) {
        use std::io::Write;
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("sumi-xtask-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mon.sock");
        // What an earlier boot left goes first, and QEMU opens its own then.
        std::fs::write(&path, "").unwrap();
        let (tx, rx) = mpsc::channel();
        let own = path.clone();
        std::thread::spawn(move || {
            while own.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let Ok(listener) = UnixListener::bind(&own) else {
                return;
            };
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"(qemu) ").unwrap();
            for line in BufReader::new(s.try_clone().unwrap()).lines() {
                let Ok(line) = line else { return };
                let answered = s.write_all(format!("{line}\r\n(qemu) ").as_bytes());
                if tx.send((Instant::now(), line)).is_err() || answered.is_err() {
                    return;
                }
            }
        });
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec sleep 30"]);
        let quiet = Quiet {
            first: Duration::from_secs(20),
            between: Duration::from_secs(20),
        };
        let wait = Duration::from_secs(20);
        let console = Console::kept();
        let ran = run_watched(cmd, steps, &[], false, wait, Some(&path), &console, quiet);
        let _ = std::fs::remove_dir_all(&dir);
        (ran, rx.try_iter().collect())
    }

    #[test]
    fn a_key_waits_for_room_in_the_keyboard() {
        let steps = [
            Step::Batch(&["meta_l-v", "meta_l-v", "z"]),
            Step::Type("a"),
            Step::Monitor("mouse_move 1 1"),
        ];
        let (ran, lines) = sent_by(&steps, "room");
        assert_eq!(ran, Ok(()));
        let texts: Vec<_> = lines.iter().map(|(_, line)| line.as_str()).collect();
        let batch = ["sendkey meta_l-v 1", "sendkey meta_l-v 1", "sendkey z 1"];
        assert_eq!(texts[..3], batch);
        assert_eq!(texts[3..], ["sendkey a 20", "mouse_move 1 1"]);
        let after = lines[3].0 - lines[2].0;
        assert!(after >= key_room::STILL, "{after:?}");
    }

    #[test]
    fn keys_that_fill_the_keyboard_start_nothing() {
        let keys = ["meta_l-v", "meta_l-v", "ctrl-s"];
        let (ran, lines) = sent_by(&[Step::Batch(&keys)], "full");
        let why = ran.unwrap_err();
        assert!(why.contains("16 bytes"), "{why}");
        assert!(lines.is_empty());
    }

    #[test]
    fn a_boot_that_prints_nothing_fails_early() {
        let quiet = Quiet {
            first: Duration::from_secs(1),
            between: Duration::from_secs(30),
        };
        let (why, took) = watched(
            "exec sleep 30",
            Duration::from_secs(20),
            quiet,
            Duration::from_secs(25),
        )
        .expect("run_watched returns");
        assert!(
            why.starts_with("QEMU printed nothing within 1s of its start"),
            "{why}"
        );
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_boot_that_falls_silent_fails_early() {
        let quiet = Quiet {
            first: Duration::from_secs(30),
            between: Duration::from_secs(1),
        };
        let (why, took) = watched(
            "echo one line; exec sleep 30",
            Duration::from_secs(20),
            quiet,
            Duration::from_secs(25),
        )
        .expect("run_watched returns");
        assert!(why.starts_with("no serial line for 1s"), "{why}");
        assert!(why.contains("one line"), "the last lines are quoted: {why}");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_boot_that_never_stops_printing_still_times_out() {
        // A line every 10 ms: never silent, so only the deadline ends it.
        let quiet = Quiet {
            first: Duration::from_secs(1),
            between: Duration::from_secs(1),
        };
        let (why, took) = watched(
            "while :; do echo again; sleep 0.01; done",
            Duration::from_secs(2),
            quiet,
            Duration::from_secs(15),
        )
        .expect("run_watched returns within 15 s of a 2 s deadline");
        assert!(why.starts_with("timed out after 2s"), "{why}");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
}
