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

pub fn run(
    root: &Path,
    mode: Mode,
    headless: bool,
    timeout: Option<u64>,
) -> Result<Status, String> {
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
            "4",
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
        .args(["-drive", "format=raw,file=fat:rw:target/sumi/esp"]);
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
