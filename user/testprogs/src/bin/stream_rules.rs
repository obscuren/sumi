//! Exercises streams through the system calls (plan 7a Task 7, invariant C6): 100 000 bytes
//! written in a loop reach the other end in order; a write into a full ring is partial, then
//! `ShouldWait`; reading lets exactly as many bytes in; an empty stream reads `ShouldWait`;
//! once the writer's only handle closes the reader reads what was left, then `PeerClosed`;
//! writing to a stream whose reader is gone is `PeerClosed`; an end narrowed to one direction
//! cannot use the other; `flags` must be 0; a fault copying out loses nothing; `wait_async`
//! posts after a write. Exits with 0 if every rule held, otherwise with the number of the
//! first check that failed (31 to 35: the reader thread of the first check).
//!
//! Its bootstrap passes the debug log as `debug_log`.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, PACKET_SIGNAL, ProcessStatus, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE,
    STATUS_EXITED, STREAM_CAPACITY, bootstrap, channel_create, deadline_after, debug_write,
    handle_close, handle_duplicate, port_create, port_wait, rights, spawn_thread, stream_create,
    stream_create_raw, stream_read, stream_read_raw, stream_write, thread_exit, wait_async,
    wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// How long a check waits for a signal that must come: long, for TCG.
const WAIT_NS: u64 = 60_000_000_000;

/// The bytes the first check sends through the stream.
const TOTAL: usize = 100_000;

/// Byte `i` of what the first check sends: a pattern that does not repeat every power of two.
fn byte(i: usize) -> u8 {
    (i % 251) as u8
}

/// The read end the reader thread of the first check reads.
static READ_END: AtomicU64 = AtomicU64::new(0);

/// More than a ring holds, for the partial write.
static BIG: [u8; 70_000] = [0x5a; 70_000];

/// The reader thread of the first check: reads [`TOTAL`] bytes, checking each, waiting for
/// `SIG_READABLE` when there is nothing, then expects end of input.
extern "C" fn reader(_: usize) -> ! {
    // Relaxed: the handle value was stored before this thread was created.
    let h = Handle(READ_END.load(Ordering::Relaxed));
    let mut buf = [0u8; 3000];
    let mut got = 0;
    while got < TOTAL {
        match stream_read(h, &mut buf) {
            Ok(n) => {
                if buf[..n]
                    .iter()
                    .enumerate()
                    .any(|(k, &b)| b != byte(got + k))
                {
                    thread_exit(31);
                }
                got += n;
            }
            Err(Error::ShouldWait) => {
                if wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS)).is_err() {
                    thread_exit(32);
                }
            }
            Err(_) => thread_exit(33),
        }
    }
    // Everything arrived; the writer closes its end next: end of input, and nothing more.
    loop {
        match stream_read(h, &mut buf) {
            Err(Error::PeerClosed) => thread_exit(0),
            Err(Error::ShouldWait) => {
                if wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS)).is_err() {
                    thread_exit(34);
                }
            }
            _ => thread_exit(35),
        }
    }
}

/// Reads everything `r` holds, in reads of at most 4096 bytes; returns how much.
fn drain(r: Handle) -> Result<usize, Error> {
    let mut buf = [0u8; 4096];
    let mut total = 0;
    loop {
        match stream_read(r, &mut buf) {
            Ok(n) => total += n,
            Err(Error::ShouldWait | Error::PeerClosed) => return Ok(total),
            Err(e) => return Err(e),
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 100;
    };
    let code = rules();
    if code == 0 {
        let _ = debug_write(log, "rules held");
    }
    code
}

fn rules() -> i64 {
    // 1–6: 100 000 bytes in order, the writer waiting for `SIG_WRITABLE` when the ring is
    // full, a reader thread checking every byte.
    let Ok((w, r)) = stream_create() else {
        return 1;
    };
    READ_END.store(r.0, Ordering::Relaxed);
    let Ok(thread) = spawn_thread(32 << 10, reader, 0) else {
        return 2;
    };
    let mut chunk = [0u8; 7000];
    let mut sent = 0;
    while sent < TOTAL {
        let n = (TOTAL - sent).min(chunk.len());
        for (k, b) in chunk[..n].iter_mut().enumerate() {
            *b = byte(sent + k);
        }
        match stream_write(w, &chunk[..n]) {
            Ok(wrote) => {
                check!(3, wrote > 0 && wrote <= n);
                sent += wrote;
            }
            Err(Error::ShouldWait) => {
                check!(
                    4,
                    wait_one(w, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS))
                        .is_ok_and(|s| s & SIG_WRITABLE != 0)
                );
            }
            Err(_) => return 5,
        }
    }
    check!(6, handle_close(w).is_ok());
    match thread.join() {
        Ok(ProcessStatus {
            state: STATUS_EXITED,
            code: 0,
            ..
        }) => {}
        Ok(ProcessStatus {
            state: STATUS_EXITED,
            code,
            ..
        }) => return code,
        _ => return 6,
    }
    check!(6, handle_close(r).is_ok());

    // 7–9: an empty stream reads `ShouldWait`; 70 000 bytes into an empty direction is a
    // partial write of exactly the ring's capacity, then `ShouldWait`.
    let Ok((w, r)) = stream_create() else {
        return 7;
    };
    let mut buf = [0u8; 16];
    check!(7, stream_read(r, &mut buf) == Err(Error::ShouldWait));
    check!(8, stream_write(w, &BIG) == Ok(STREAM_CAPACITY));
    check!(9, stream_write(w, &BIG) == Err(Error::ShouldWait));
    check!(
        9,
        wait_one(w, SIG_WRITABLE, deadline_after(0)) == Err(Error::TimedOut)
    );

    // 10–11: reading 10 bytes lets exactly 10 more in.
    check!(10, stream_read(r, &mut buf[..10]) == Ok(10));
    check!(10, buf[..10] == BIG[..10]);
    check!(11, stream_write(w, &BIG) == Ok(10));
    check!(11, stream_write(w, &BIG) == Err(Error::ShouldWait));

    // 12–13: the writer's only handle closes: the reader reads what was left, then
    // `PeerClosed`.
    check!(12, handle_close(w).is_ok());
    check!(
        12,
        wait_one(r, SIG_PEER_CLOSED, deadline_after(0)).is_ok_and(|s| s & SIG_READABLE != 0)
    );
    check!(12, drain(r) == Ok(STREAM_CAPACITY));
    check!(13, stream_read(r, &mut buf) == Err(Error::PeerClosed));
    check!(13, handle_close(r).is_ok());

    // 14: writing to a stream whose reader is gone is `PeerClosed`.
    let Ok((w, r)) = stream_create() else {
        return 14;
    };
    check!(14, handle_close(r).is_ok());
    check!(14, stream_write(w, b"x") == Err(Error::PeerClosed));
    check!(
        14,
        wait_one(w, SIG_PEER_CLOSED, deadline_after(0)).is_ok_and(|s| s & SIG_WRITABLE == 0)
    );
    check!(14, handle_close(w).is_ok());

    // 15–19: rights. A read end narrowed to `READ` cannot write, a write end narrowed to
    // `WRITE` cannot read; the pipe's ends (each with `WAIT`, `DUPLICATE` and `TRANSFER`) work
    // in their own direction; the wrong kind of handle is `WrongType`.
    let Ok((a, b)) = stream_create() else {
        return 15;
    };
    let (Ok(read_only), Ok(write_only)) = (
        handle_duplicate(b, rights::READ),
        handle_duplicate(a, rights::WRITE),
    ) else {
        return 15;
    };
    check!(
        16,
        stream_write(read_only, b"x") == Err(Error::AccessDenied)
    );
    check!(
        16,
        stream_read(write_only, &mut buf) == Err(Error::AccessDenied)
    );
    let pipe = rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
    let (Ok(pipe_w), Ok(pipe_r)) = (
        handle_duplicate(a, rights::WRITE | pipe),
        handle_duplicate(b, rights::READ | pipe),
    ) else {
        return 17;
    };
    check!(17, stream_write(pipe_w, b"pipe") == Ok(4));
    check!(
        17,
        stream_read(pipe_w, &mut buf) == Err(Error::AccessDenied)
    );
    check!(17, stream_write(pipe_r, b"no") == Err(Error::AccessDenied));
    check!(
        18,
        wait_one(pipe_r, SIG_READABLE, deadline_after(WAIT_NS)).is_ok()
    );
    check!(
        18,
        stream_read(pipe_r, &mut buf) == Ok(4) && buf[..4] == *b"pipe"
    );
    let Ok((c, d)) = channel_create() else {
        return 19;
    };
    check!(19, stream_write(c, b"x") == Err(Error::WrongType));
    check!(19, stream_read(d, &mut buf) == Err(Error::WrongType));
    check!(
        19,
        stream_write(Handle(0x7777), b"x") == Err(Error::BadHandle)
    );
    // The end lives while any duplicate does: closing `a` leaves `write_only` and `pipe_w`.
    check!(19, handle_close(a).is_ok());
    check!(19, stream_write(pipe_w, b"!") == Ok(1));
    for h in [read_only, write_only, pipe_w, pipe_r, b, c, d] {
        check!(19, handle_close(h).is_ok());
    }

    // 20–22: `flags` must be 0; a bad `out` is `Fault`; a read that faults copying out loses
    // nothing, and a range that leaves user space is `Fault` before anything.
    let mut out = [0u64; 2];
    check!(
        20,
        stream_create_raw(1, out.as_mut_ptr() as u64) == Error::Invalid as i64
    );
    check!(21, stream_create_raw(0, 0) == Error::Fault as i64);
    let Ok((w, r)) = stream_create() else {
        return 22;
    };
    check!(22, stream_write(w, b"kept!") == Ok(5));
    // Page 0 is never mapped.
    check!(22, stream_read_raw(r, 0x10, 5) == Error::Fault as i64);
    check!(
        22,
        stream_read_raw(r, 0xFFFF_8000_0000_0000, 5) == Error::Fault as i64
    );
    check!(
        22,
        stream_read(r, &mut buf) == Ok(5) && buf[..5] == *b"kept!"
    );

    // 23–25: `wait_async` on `SIG_READABLE` posts after a write, not before.
    let Ok(port) = port_create() else {
        return 23;
    };
    check!(23, wait_async(r, SIG_READABLE, port, 77).is_ok());
    check!(
        24,
        port_wait(port, deadline_after(0)) == Err(Error::TimedOut)
    );
    check!(25, stream_write(w, b"hi") == Ok(2));
    match port_wait(port, deadline_after(WAIT_NS)) {
        Ok(p) => {
            check!(25, p.key == 77 && p.kind == PACKET_SIGNAL);
            check!(25, p.data[0] == u64::from(SIG_READABLE));
            check!(25, p.data[1] & u64::from(SIG_READABLE) != 0);
        }
        Err(_) => return 25,
    }
    for h in [w, r, port] {
        check!(25, handle_close(h).is_ok());
    }
    0
}
