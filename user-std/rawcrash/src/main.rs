//! The consoles boot's raw-mode program (plan 7c Task 5; ruling H8). `termtest` starts it as
//! console 2's job in front, with its job connection as `tty`, the job's streams as `fd:0`–
//! `fd:2` and a duplicate of its own `debug_log`.
//!
//! 1. Sets raw mode (`SetModes` on `tty`; while the job is not in front yet, `UNAVAILABLE`,
//!    it tries again for up to 5 s), switches to the alternate screen and hides the cursor,
//!    prints `rawcrash  ready` and logs `ready`.
//! 2. Reads one byte from stdin and logs `read 0x03` (Ctrl+C, which raw mode delivers as a
//!    byte, not as an event), or `FAILED: …` for anything else.
//! 3. Crashes: a write through a null pointer, so the kernel kills it with the terminal still
//!    raw, on the alternate screen, its cursor hidden. Its console restores the terminal
//!    (invariant D10).
//!
//! Exit codes: 1 no `tty`; 2 raw mode could not be set; 3 stdin could not be read.

#![feature(sumi_ext)]

use std::io::{Read, Write};
use std::os::sumi::log;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sumi_abi::LOG_INFO;
use sumi_proto::UNAVAILABLE;
use sumi_proto::header::Header;
use sumi_proto::term::{Modes, SetModes};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, bootstrap, call, deadline_after};

const SECOND: u64 = 1_000_000_000;
/// How long raw mode is tried while the job is not in front.
const FRONT_WAIT: Duration = Duration::from_secs(5);

fn say(text: &str) {
    let _ = log::write(LOG_INFO, text);
}

/// `SetModes` raw on `tty`: `Err` says why not.
fn raw(tty: Handle) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let mut request = [0u8; 32];
        let len = SetModes { modes: Modes::RAW }
            .encode(&mut request)
            .map_err(|s| format!("SetModes: {}", StatusName(s)))?;
        let mut reply = [0u8; 32];
        let info = call(
            tty,
            &mut request[..len],
            &[],
            &mut reply,
            &mut [],
            deadline_after(5 * SECOND),
        )
        .map_err(|e| format!("SetModes: {e:?}"))?;
        let status = Header::decode(&reply[..(info.bytes as usize).min(reply.len())])
            .map_or_else(|s| s, |h| h.status);
        match status {
            sumi_proto::OK => return Ok(()),
            s if s == UNAVAILABLE && start.elapsed() < FRONT_WAIT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            s => return Err(format!("SetModes: {}", StatusName(s))),
        }
    }
}

fn main() -> ExitCode {
    let Some(tty) = bootstrap().take("tty") else {
        say("FAILED: no tty");
        return ExitCode::from(1);
    };
    if let Err(why) = raw(tty) {
        say(&format!("FAILED: {why}"));
        return ExitCode::from(2);
    }
    // Raw mode maps no newlines: the line ends with CR LF.
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x1b[?1049h\x1b[?25lrawcrash  ready\r\n");
    let _ = out.flush();
    say("ready");
    let mut byte = [0u8; 1];
    match std::io::stdin().read(&mut byte) {
        Ok(1) if byte[0] == 0x03 => say("read 0x03"),
        Ok(1) => say(&format!("FAILED: read {:#04x}, not 0x03", byte[0])),
        Ok(_) => say("FAILED: end of input"),
        Err(e) => {
            say(&format!("FAILED: stdin: {e}"));
            return ExitCode::from(3);
        }
    }
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("str wzr, [{p}]", p = in(reg) 0usize, options(nostack));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
}
