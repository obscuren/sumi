//! Gives the log screen something to show (plan 7c Task 6): the consoles boot's warning and its
//! flood.
//!
//! Without arguments it logs `something to see` at `LOG_WARN` once, after 2 s, and exits 0
//! (the kernel tags it with the process's name, `warner`): the log screen counts it as an
//! unseen warning (`dispd  unseen N`). With the argument `flood` it waits 5 s (the consoles
//! boot has switched to F12 by then), then logs `flood N` at `LOG_INFO` for N in 1..=10000
//! in ten bursts of 1000 a second apart (about 9 s; each burst is twice the kernel's ring of
//! 512 records, so a reader sees gaps), then `flood done`, and exits 0. Its bootstrap passes
//! the debug log as `debug_log`. Exits with 99 without it, 98 if a write fails.
#![no_std]
#![no_main]

use core::fmt::Write;

use sumi_rt::supervise::sleep;
use sumi_rt::{LOG_INFO, LOG_WARN, bootstrap, log_write};

/// The flood's lines.
const FLOOD_LINES: u32 = 10_000;

/// A line of text on the stack: the program has no heap.
struct Line {
    buf: [u8; 64],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let room = self.buf.len() - self.len;
        if bytes.len() > room {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

impl Line {
    fn as_str(&self) -> &str {
        // Only `write_str` fills it, with whole `str`s.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

const SECOND: u64 = 1_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 99;
    };
    let flood = boot.startup().args.get(1) == Some(&&b"flood"[..]);
    if !flood {
        sleep(2 * SECOND);
        return match log_write(log, LOG_WARN, "something to see") {
            Ok(()) => 0,
            Err(_) => 98,
        };
    }
    sleep(5 * SECOND);
    // Ten bursts of 1000 lines (twice the ring) a second apart: about 9 s, so the boot's
    // switches to F1 and F12 happen while it runs, with room to spare on a loaded host.
    for n in 1..=FLOOD_LINES {
        let mut line = Line {
            buf: [0; 64],
            len: 0,
        };
        let _ = write!(line, "flood {n}");
        if log_write(log, LOG_INFO, line.as_str()).is_err() {
            return 98;
        }
        if n % 1000 == 0 && n < FLOOD_LINES {
            sleep(SECOND);
        }
    }
    match log_write(log, LOG_INFO, "flood done") {
        Ok(()) => 0,
        Err(_) => 98,
    }
}
