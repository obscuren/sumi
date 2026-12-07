//! Launches the Sumi image in QEMU.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const OVMF_CODE: &str = "/opt/homebrew/share/qemu/edk2-x86_64-code.fd";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Serial on the terminal, display window open.
    Interactive,
    /// No display; used by the kernel test harness.
    Test,
}

/// Exit code QEMU reports when the kernel wrote `QemuExit::Success` to the debug-exit port.
const EXIT_SUCCESS: i32 = 33;

/// Result of a QEMU run. In `Interactive` mode `success` is true on exit code 0 or when the
/// timeout killed it; in `Test` mode only on exit code 33 (a timeout is a failure).
pub struct Status {
    pub success: bool,
    /// QEMU's real exit code (33/35 from the kernel's debug-exit); `None` if killed by the timeout.
    pub code: Option<i32>,
    /// Everything the kernel printed to the serial port (captured in `Test` mode only).
    pub output: String,
}

/// The number of cores QEMU gives the machine, but for the single-core test boot.
pub const CORES: u32 = 4;

/// The QEMU command shared by every mode (machine, serial, firmware, the ESP and the virtio
/// disk), for a machine with `cores` cores.
fn base_command(root: &Path, cores: u32) -> Command {
    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.current_dir(root)
        .args([
            "-machine",
            "q35",
            "-cpu",
            "max",
            "-m",
            "512M",
            "-smp",
            &cores.to_string(),
            // Multi-threaded TCG: the vCPUs run truly in parallel on host threads, so races
            // between cores can show.
            "-accel",
            "tcg,thread=multi",
            "-no-reboot",
        ])
        .args(["-serial", "stdio"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .args([
            "-drive",
            &format!("if=pflash,format=raw,readonly=on,file={OVMF_CODE}"),
        ])
        .args([
            "-drive",
            "if=pflash,format=raw,file=target/sumi/ovmf-vars.fd",
        ])
        // The ESP as an IDE disk that the firmware boots first, and the virtio disk always at
        // 00:03.0, without the legacy interface (modern virtio only).
        .args([
            "-drive",
            "if=none,id=esp,format=raw,file=fat:rw:target/sumi/esp",
        ])
        .args(["-device", "ide-hd,drive=esp,bootindex=0"])
        .args([
            "-drive",
            &format!("if=none,id=disk0,format=raw,file={DISK_IMAGE}"),
        ])
        .args([
            "-device",
            "virtio-blk-pci,drive=disk0,disable-legacy=on,addr=0x3",
        ]);
    cmd
}

/// The virtio disk's image, relative to the workspace root (see `main::write_disk`).
pub const DISK_IMAGE: &str = "target/sumi/disk.img";

/// Boots headless with a QEMU monitor, waits `after` seconds, saves a PNG screendump of the
/// display to `out` and quits QEMU.
pub fn screenshot(root: &Path, out: &Path, after: u64) -> Result<(), String> {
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
    let sock = root.join("target/sumi/monitor.sock");
    let _ = std::fs::remove_file(&sock);

    let mut cmd = base_command(root, CORES);
    cmd.args(["-display", "none"])
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", sock.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start qemu: {e}"))?;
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
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&sock);
    result
}

pub fn run(
    root: &Path,
    mode: Mode,
    headless: bool,
    timeout: Option<u64>,
    cores: u32,
) -> Result<Status, String> {
    let mut cmd = base_command(root, cores);
    if mode == Mode::Test || headless {
        cmd.args(["-display", "none"]);
    }
    if mode == Mode::Test {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start qemu: {e}"))?;
    // Echo serial output as it arrives while keeping a copy for the caller.
    let reader = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut captured = String::new();
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                println!("{line}");
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        })
    });
    let finish = |reader: Option<std::thread::JoinHandle<String>>| {
        reader
            .map(|r| r.join().unwrap_or_default())
            .unwrap_or_default()
    };
    let deadline = timeout.map(|s| Instant::now() + Duration::from_secs(s));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let code = status.code();
            let success = if mode == Mode::Test {
                code == Some(EXIT_SUCCESS)
            } else {
                status.success()
            };
            return Ok(Status {
                success,
                code,
                output: finish(reader),
            });
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Status {
                success: mode != Mode::Test,
                code: None,
                output: finish(reader),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
