//! Exercises signals, the clock, `wait_one` (with absolute deadlines) and wait sets through the
//! system calls. Exits with 0 if every rule held, otherwise with the number of the first check
//! that failed.
//!
//! Its bootstrap passes the debug log as `debug_log` and a channel end as `partner`, whose
//! peer the kernel test holds. After the checks that need no partner it blocks on that end twice,
//! each time after writing a message, so the test knows when to act:
//! - it writes `ready`, then blocks in `channel_read_blocking` until the test writes `ping`;
//! - it writes `set`, then blocks in `waitset_wait` until the test closes its end.
#![no_std]
#![no_main]

use sumi_abi::{CHANNEL_QUEUE_MAX, WAITSET_MAX};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAIT_FOREVER, WaitResult,
    bootstrap, channel_create, channel_read, channel_read_blocking, channel_write, clock_get,
    deadline_after, handle_close, handle_duplicate, rights, wait_one, wait_one_raw, waitset_add,
    waitset_add_raw, waitset_create, waitset_remove, waitset_wait, waitset_wait_raw,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

/// Reads one message from `h` into `buf`; returns its size.
fn read(h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    let mut info = MsgInfo::default();
    channel_read(h, buf, &mut [], &mut info).map(|()| info.bytes as usize)
}

/// Reads and drops every message queued for `h`.
fn drain(h: Handle) {
    let mut buf = [0u8; 16];
    while read(h, &mut buf).is_ok() {}
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(partner)) = (boot.take("debug_log"), boot.take("partner")) else {
        return 100;
    };
    // Objects without signals.
    check!(1, wait_one(log, SIG_READABLE, 0) == Err(Error::WrongType));
    let Ok((a, b)) = channel_create() else {
        return 2;
    };
    // An empty channel: writable, not readable; polling and a deadline 1 ms ahead time out.
    check!(3, wait_one(a, SIG_WRITABLE, 0) == Ok(SIG_WRITABLE));
    check!(4, wait_one(a, SIG_READABLE, 0) == Err(Error::TimedOut));
    check!(
        5,
        wait_one(a, SIG_READABLE, deadline_after(1_000_000)) == Err(Error::TimedOut)
    );
    check!(6, wait_one_raw(a, 1 << 32, 0) == Error::Invalid as i64);
    check!(
        7,
        wait_one(Handle(0x7ff), SIG_READABLE, 0) == Err(Error::BadHandle)
    );
    // A message makes the other end readable; the result is every asserted signal.
    check!(8, channel_write(b, b"x", &[]).is_ok());
    check!(
        9,
        wait_one(a, SIG_READABLE, WAIT_FOREVER) == Ok(SIG_READABLE | SIG_WRITABLE)
    );
    drain(a);
    // A full queue: the writer is not writable until the reader takes a message.
    for _ in 0..CHANNEL_QUEUE_MAX {
        check!(10, channel_write(a, b"q", &[]).is_ok());
    }
    check!(11, wait_one(a, SIG_WRITABLE, 0) == Err(Error::TimedOut));
    let mut buf = [0u8; 16];
    check!(12, read(b, &mut buf) == Ok(1));
    check!(13, wait_one(a, SIG_WRITABLE, 0) == Ok(SIG_WRITABLE));
    drain(b);

    // The clock: nanoseconds since boot, never going backwards.
    let mut last = clock_get();
    check!(14, last != 0);
    for _ in 0..1000 {
        let now = clock_get();
        check!(15, now >= last);
        last = now;
    }
    // Deadlines are absolute on that clock. A deadline of 0 polls: it times out at once. The
    // bound is loose (a second): under multi-threaded TCG a preemption or a slow host thread
    // may stretch it, and it only guards against a poll that blocks.
    let before = clock_get();
    check!(16, wait_one(a, SIG_READABLE, 0) == Err(Error::TimedOut));
    check!(17, clock_get() - before < 1_000_000_000);
    // A deadline 20 ms ahead times out, and not before it.
    let deadline = deadline_after(20_000_000);
    check!(
        18,
        wait_one(a, SIG_READABLE, deadline) == Err(Error::TimedOut)
    );
    check!(19, clock_get() >= deadline);
    // Any deadline already past polls once, like 0: it reports what is asserted, or times out.
    let past = clock_get();
    check!(56, wait_one(a, SIG_WRITABLE, past) == Ok(SIG_WRITABLE));
    check!(57, wait_one(a, SIG_READABLE, 1) == Err(Error::TimedOut));
    check!(58, wait_one(a, SIG_READABLE, past) == Err(Error::TimedOut));

    // Wait sets.
    let Ok(ws) = waitset_create() else {
        return 20;
    };
    check!(21, waitset_wait(ws, 0) == Err(Error::TimedOut));
    check!(59, waitset_wait(ws, clock_get()) == Err(Error::TimedOut));
    check!(22, waitset_add(ws, a, SIG_READABLE, 7).is_ok());
    check!(23, waitset_add(ws, b, SIG_READABLE, 9).is_ok());
    check!(24, waitset_wait(ws, 0) == Err(Error::TimedOut));
    check!(25, channel_write(a, b"y", &[]).is_ok());
    check!(
        26,
        waitset_wait(ws, WAIT_FOREVER)
            == Ok(WaitResult {
                key: 9,
                signals: SIG_READABLE | SIG_WRITABLE
            })
    );
    // The result's padding is written as zero.
    let mut raw = [0xffu8; 16];
    check!(27, waitset_wait_raw(ws, raw.as_mut_ptr() as u64, 0) == 0);
    check!(28, raw[..8] == 9u64.to_ne_bytes() && raw[12..] == [0; 4]);
    check!(
        29,
        waitset_wait_raw(ws, KERNEL_PTR, 0) == Error::Fault as i64
    );
    check!(30, waitset_wait_raw(ws, 0, 0) == Error::Fault as i64);
    drain(b);
    // What can and cannot be added.
    check!(
        31,
        waitset_add(ws, ws, SIG_READABLE, 1) == Err(Error::WrongType)
    );
    check!(
        32,
        waitset_add(ws, log, SIG_READABLE, 1) == Err(Error::WrongType)
    );
    check!(
        33,
        waitset_add(log, a, SIG_READABLE, 1) == Err(Error::WrongType)
    );
    check!(
        34,
        waitset_add(ws, a, SIG_READABLE, 7) == Err(Error::Invalid)
    );
    check!(
        35,
        waitset_add_raw(ws, a, 1 << 32, 1) == Error::Invalid as i64
    );
    check!(36, waitset_wait(a, 0) == Err(Error::WrongType));
    // Every wait-set call needs WAIT.
    let Ok(no_wait) = handle_duplicate(ws, rights::DUPLICATE) else {
        return 37;
    };
    check!(38, waitset_wait(no_wait, 0) == Err(Error::AccessDenied));
    check!(
        39,
        waitset_add(no_wait, a, SIG_READABLE, 1) == Err(Error::AccessDenied)
    );
    check!(40, waitset_remove(no_wait, 7) == Err(Error::AccessDenied));
    check!(41, handle_close(no_wait).is_ok());
    // Removing an entry.
    check!(42, waitset_remove(ws, 9).is_ok());
    check!(43, waitset_remove(ws, 9) == Err(Error::Invalid));
    check!(44, channel_write(a, b"z", &[]).is_ok());
    check!(45, waitset_wait(ws, 0) == Err(Error::TimedOut));
    drain(b);
    // An entry does not keep its object alive: closing b's only handle closes b (so a sees
    // PEER_CLOSED) and its entry leaves the set (so its key is free again).
    check!(46, waitset_add(ws, b, SIG_READABLE, 9).is_ok());
    check!(47, handle_close(b).is_ok());
    check!(48, wait_one(a, SIG_PEER_CLOSED, 0) == Ok(SIG_PEER_CLOSED));
    check!(49, waitset_add(ws, a, SIG_PEER_CLOSED, 9).is_ok());
    check!(
        50,
        waitset_wait(ws, 0)
            == Ok(WaitResult {
                key: 9,
                signals: SIG_PEER_CLOSED
            })
    );
    // At most WAITSET_MAX entries (two are in already).
    for key in 100..100 + WAITSET_MAX as u64 - 2 {
        check!(51, waitset_add(ws, a, SIG_READABLE, key).is_ok());
    }
    check!(
        52,
        waitset_add(ws, a, SIG_READABLE, 1) == Err(Error::NoMemory)
    );
    check!(53, waitset_remove(ws, 100).is_ok());
    check!(54, waitset_add(ws, a, SIG_READABLE, 1).is_ok());
    check!(55, handle_close(ws).is_ok() && handle_close(a).is_ok());

    // Blocking on the partner: the test writes `ping` once this blocks.
    check!(60, channel_write(partner, b"ready", &[]).is_ok());
    let mut info = MsgInfo::default();
    check!(
        61,
        channel_read_blocking(partner, &mut buf, &mut [], &mut info).is_ok()
    );
    check!(62, &buf[..info.bytes as usize] == b"ping");
    // Blocking in a wait set: the test closes its end once this blocks.
    let Ok(ws) = waitset_create() else {
        return 63;
    };
    check!(
        64,
        waitset_add(ws, partner, SIG_READABLE | SIG_PEER_CLOSED, 42).is_ok()
    );
    check!(65, channel_write(partner, b"set", &[]).is_ok());
    check!(
        66,
        waitset_wait(ws, WAIT_FOREVER)
            == Ok(WaitResult {
                key: 42,
                signals: SIG_PEER_CLOSED
            })
    );
    check!(
        67,
        channel_read_blocking(partner, &mut buf, &mut [], &mut info) == Err(Error::PeerClosed)
    );
    0
}
