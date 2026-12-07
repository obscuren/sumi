//! Blocks in `wait_one` for a kernel test, on a channel end its bootstrap passes:
//! - as `chan`: with no deadline, for the test to kill it there. Exits with 1 if the wait ever
//!   returns.
//! - as `timed`: first reads one message there (the go-ahead, after the test has set its
//!   priority), then waits for it with deadline D, 50 ms ahead, on an end nothing else is
//!   written to. Once the wait times out it writes D and the clock as it woke (two `u64`s,
//!   little-endian) to the same end and exits with 0; with 3 if the go-ahead never came, 4 if
//!   the wait did not time out, 5 if the write failed.
//!
//! Exits with 2 with neither.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MsgInfo, SIG_READABLE, WAIT_FOREVER, bootstrap, channel_read_blocking,
    channel_write, clock_get, wait_one,
};

/// How far ahead the timed wait's deadline is.
const TIMED_WAIT_NS: u64 = 50_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if let Some(timed) = boot.take("timed") {
        return timed_wait(timed);
    }
    let Some(chan) = boot.take("chan") else {
        return 2;
    };
    let _ = wait_one(chan, SIG_READABLE, WAIT_FOREVER);
    1
}

/// The `timed` case (see the module docs).
fn timed_wait(timed: Handle) -> i64 {
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();
    if channel_read_blocking(timed, &mut buf, &mut [], &mut info).is_err() {
        return 3;
    }
    let deadline = clock_get() + TIMED_WAIT_NS;
    if wait_one(timed, SIG_READABLE, deadline) != Err(Error::TimedOut) {
        return 4;
    }
    let woke = clock_get();
    buf[..8].copy_from_slice(&deadline.to_le_bytes());
    buf[8..].copy_from_slice(&woke.to_le_bytes());
    if channel_write(timed, &buf, &[]).is_err() {
        return 5;
    }
    0
}
