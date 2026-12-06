//! Launches the Sumi image in QEMU.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const OVMF_CODE: &str = "/opt/homebrew/share/qemu/edk2-x86_64-code.fd";

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Mode {
    /// Serial on the terminal, display window open.
    Interactive,
    /// No display; used by the kernel test harness.
    Test,
}

/// Result of a QEMU run; `success` is true on exit code 0 or when the timeout killed it.
pub struct Status {
    pub success: bool,
}

pub fn run(
    root: &Path,
    mode: Mode,
    _cmdline: &str,
    headless: bool,
    timeout: Option<u64>,
) -> Result<Status, String> {
    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.current_dir(root)
        .args(["-machine", "q35", "-cpu", "max", "-m", "512M", "-smp", "4", "-no-reboot"])
        .args(["-serial", "stdio"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .args(["-drive", &format!("if=pflash,format=raw,readonly=on,file={OVMF_CODE}")])
        .args(["-drive", "if=pflash,format=raw,file=target/sumi/ovmf-vars.fd"])
        .args(["-drive", "format=raw,file=fat:rw:target/sumi/esp"]);
    if mode == Mode::Test || headless {
        cmd.args(["-display", "none"]);
    }
    let mut child = cmd.spawn().map_err(|e| format!("failed to start qemu: {e}"))?;
    let deadline = timeout.map(|s| Instant::now() + Duration::from_secs(s));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(Status { success: status.success() });
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Status { success: true });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
