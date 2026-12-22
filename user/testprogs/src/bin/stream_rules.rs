//! Exercises streams through the system calls (plan 7a Task 7, invariant C6): 100 000 bytes
//! written in a loop reach the other end in order; a write into a full ring is partial, then
//! `ShouldWait`; reading lets exactly as many bytes in; an empty stream reads `ShouldWait`;
//! once the writer's only handle closes the reader reads what was left, then `PeerClosed`;
//! writing to a stream whose reader is gone is `PeerClosed`; an end narrowed to one direction
//! cannot use the other; `flags` is 0 or `STREAM_ONE_WAY`; a fault copying in publishes
//! nothing and a fault copying out loses nothing; `wait_async` posts after a write; a one-way
//! stream's ends have one direction each and `stream_info` tells what an end is (phase 11 M2,
//! invariant C7); `handle_info` tells each end of a channel or stream its own id and its
//! peer's (phase 11 M2, invariant H9); `stream_peek` copies what a read would and leaves it,
//! with a read's errors, and makes no room for the writer (phase 11 M5).
//! Exits with 0 if every rule held, otherwise with the number of the first check that failed
//! (one number per check, never shared: 1 to 84 and 100 to 135; 61 to 65: the reader thread
//! of the first checks; 99: no debug log).
//!
//! Its bootstrap passes the debug log as `debug_log`.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, PACKET_SIGNAL, ProcessStatus, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE,
    STATUS_EXITED, STREAM_CAPACITY, bootstrap, channel_create, deadline_after, debug_write,
    handle_close, handle_duplicate, port_create, port_wait, rights, spawn_thread, stream_create,
    stream_create_one_way, stream_create_raw, stream_info, stream_info_raw, stream_peek,
    stream_peek_raw, stream_read, stream_read_raw, stream_write, stream_write_raw, thread_exit,
    wait_async, wait_one,
};
use sumi_rt::{
    HANDLE_KIND_CHANNEL, HANDLE_KIND_DEBUG_LOG, HANDLE_KIND_PORT, HANDLE_KIND_STREAM, MsgInfo,
    channel_read, channel_write, handle_info, handle_info_raw,
};
use sumi_rt::{STREAM_ONE_WAY, STREAM_READ_END_RIGHTS, STREAM_RIGHTS, STREAM_WRITE_END_RIGHTS};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// How long a part of the test may wait for signals that must come: long, for TCG. Each loop
/// that waits takes one deadline before it starts, so a signal asserted while a read or write
/// keeps returning `ShouldWait` ends it instead of spinning.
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
    let deadline = deadline_after(WAIT_NS);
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
                    thread_exit(61);
                }
                got += n;
            }
            Err(Error::ShouldWait) => {
                if wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline).is_err() {
                    thread_exit(62);
                }
            }
            Err(_) => thread_exit(63),
        }
    }
    // Everything arrived; the writer closes its end next: end of input, and nothing more.
    loop {
        match stream_read(h, &mut buf) {
            Err(Error::PeerClosed) => thread_exit(0),
            Err(Error::ShouldWait) => {
                if wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline).is_err() {
                    thread_exit(64);
                }
            }
            _ => thread_exit(65),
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
        return 99;
    };
    let mut code = rules();
    if code == 0 {
        code = handle_ids(log);
    }
    if code == 0 {
        code = peeks();
    }
    if code == 0 {
        let _ = debug_write(log, "rules held");
    }
    code
}

fn rules() -> i64 {
    // 1–8: 100 000 bytes in order, the writer waiting for `SIG_WRITABLE` when the ring is
    // full, a reader thread checking every byte.
    let Ok((w, r)) = stream_create() else {
        return 1;
    };
    READ_END.store(r.0, Ordering::Relaxed);
    let Ok(thread) = spawn_thread(32 << 10, reader, 0) else {
        return 2;
    };
    let deadline = deadline_after(WAIT_NS);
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
                    wait_one(w, SIG_WRITABLE | SIG_PEER_CLOSED, deadline)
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
        _ => return 7,
    }
    check!(8, handle_close(r).is_ok());

    // 9–13: an empty stream reads `ShouldWait`; 70 000 bytes into an empty direction is a
    // partial write of exactly the ring's capacity, then `ShouldWait`.
    let Ok((w, r)) = stream_create() else {
        return 9;
    };
    let mut buf = [0u8; 16];
    check!(10, stream_read(r, &mut buf) == Err(Error::ShouldWait));
    check!(11, stream_write(w, &BIG) == Ok(STREAM_CAPACITY));
    check!(12, stream_write(w, &BIG) == Err(Error::ShouldWait));
    check!(
        13,
        wait_one(w, SIG_WRITABLE, deadline_after(0)) == Err(Error::TimedOut)
    );

    // 14–17: reading 10 bytes lets exactly 10 more in.
    check!(14, stream_read(r, &mut buf[..10]) == Ok(10));
    check!(15, buf[..10] == BIG[..10]);
    check!(16, stream_write(w, &BIG) == Ok(10));
    check!(17, stream_write(w, &BIG) == Err(Error::ShouldWait));

    // 18–22: the writer's only handle closes: the reader reads what was left, then
    // `PeerClosed`.
    check!(18, handle_close(w).is_ok());
    check!(
        19,
        wait_one(r, SIG_PEER_CLOSED, deadline_after(0)).is_ok_and(|s| s & SIG_READABLE != 0)
    );
    check!(20, drain(r) == Ok(STREAM_CAPACITY));
    check!(21, stream_read(r, &mut buf) == Err(Error::PeerClosed));
    check!(22, handle_close(r).is_ok());

    // 23–27: writing to a stream whose reader is gone is `PeerClosed`.
    let Ok((w, r)) = stream_create() else {
        return 23;
    };
    check!(24, handle_close(r).is_ok());
    check!(25, stream_write(w, b"x") == Err(Error::PeerClosed));
    check!(
        26,
        wait_one(w, SIG_PEER_CLOSED, deadline_after(0)).is_ok_and(|s| s & SIG_WRITABLE == 0)
    );
    check!(27, handle_close(w).is_ok());

    // 28–44: rights. A read end narrowed to `READ` cannot write, a write end narrowed to
    // `WRITE` cannot read; the pipe's ends (each with `WAIT`, `DUPLICATE` and `TRANSFER`) work
    // in their own direction; the wrong kind of handle is `WrongType`.
    let Ok((a, b)) = stream_create() else {
        return 28;
    };
    let (Ok(read_only), Ok(write_only)) = (
        handle_duplicate(b, rights::READ),
        handle_duplicate(a, rights::WRITE),
    ) else {
        return 29;
    };
    check!(
        30,
        stream_write(read_only, b"x") == Err(Error::AccessDenied)
    );
    check!(
        31,
        stream_read(write_only, &mut buf) == Err(Error::AccessDenied)
    );
    let pipe = rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
    let (Ok(pipe_w), Ok(pipe_r)) = (
        handle_duplicate(a, rights::WRITE | pipe),
        handle_duplicate(b, rights::READ | pipe),
    ) else {
        return 32;
    };
    check!(33, stream_write(pipe_w, b"pipe") == Ok(4));
    check!(
        34,
        stream_read(pipe_w, &mut buf) == Err(Error::AccessDenied)
    );
    check!(35, stream_write(pipe_r, b"no") == Err(Error::AccessDenied));
    check!(
        36,
        wait_one(pipe_r, SIG_READABLE, deadline_after(WAIT_NS)).is_ok()
    );
    check!(
        37,
        stream_read(pipe_r, &mut buf) == Ok(4) && buf[..4] == *b"pipe"
    );
    let Ok((c, d)) = channel_create() else {
        return 38;
    };
    check!(39, stream_write(c, b"x") == Err(Error::WrongType));
    check!(40, stream_read(d, &mut buf) == Err(Error::WrongType));
    check!(
        41,
        stream_write(Handle(0x7777), b"x") == Err(Error::BadHandle)
    );
    // The end lives while any duplicate does: closing `a` leaves `write_only` and `pipe_w`.
    check!(42, handle_close(a).is_ok());
    check!(43, stream_write(pipe_w, b"!") == Ok(1));
    for h in [read_only, write_only, pipe_w, pipe_r, b, c, d] {
        check!(44, handle_close(h).is_ok());
    }

    // 45–54: `flags` must be 0; a bad `out` is `Fault`; a write that faults copying in
    // publishes nothing; a read that faults copying out loses nothing; a range that leaves
    // user space is `Fault` before anything.
    let mut out = [0u64; 2];
    check!(
        45,
        stream_create_raw(2, out.as_mut_ptr() as u64) == Error::Invalid as i64
    );
    check!(46, stream_create_raw(0, 0) == Error::Fault as i64);
    let Ok((w, r)) = stream_create() else {
        return 47;
    };
    // Page 0 is never mapped.
    check!(48, stream_write_raw(w, 0x10, 5) == Error::Fault as i64);
    check!(49, stream_read(r, &mut buf) == Err(Error::ShouldWait));
    check!(
        50,
        stream_write_raw(w, 0xFFFF_8000_0000_0000, 5) == Error::Fault as i64
    );
    check!(51, stream_write(w, b"kept!") == Ok(5));
    check!(52, stream_read_raw(r, 0x10, 5) == Error::Fault as i64);
    check!(
        53,
        stream_read_raw(r, 0xFFFF_8000_0000_0000, 5) == Error::Fault as i64
    );
    check!(
        54,
        stream_read(r, &mut buf) == Ok(5) && buf[..5] == *b"kept!"
    );

    // 55–60: `wait_async` on `SIG_READABLE` posts after a write, not before.
    let Ok(port) = port_create() else {
        return 55;
    };
    check!(56, wait_async(r, SIG_READABLE, port, 77).is_ok());
    check!(
        57,
        port_wait(port, deadline_after(0)) == Err(Error::TimedOut)
    );
    check!(58, stream_write(w, b"hi") == Ok(2));
    let Ok(p) = port_wait(port, deadline_after(WAIT_NS)) else {
        return 59;
    };
    check!(
        60,
        p.key == 77
            && p.kind == PACKET_SIGNAL
            && p.data[0] == u64::from(SIG_READABLE)
            && p.data[1] & u64::from(SIG_READABLE) != 0
    );
    for h in [w, r, port] {
        check!(66, handle_close(h).is_ok());
    }
    one_way()
}

/// 67–84 (phase 11 M2): a one-way stream's ends carry one direction each, fixed at creation,
/// and `stream_info` tells what an end is, with no right needed.
fn one_way() -> i64 {
    let Ok((w, r)) = stream_create_one_way() else {
        return 67;
    };
    let (Ok(wi), Ok(ri)) = (stream_info(w), stream_info(r)) else {
        return 68;
    };
    check!(
        69,
        wi.rights == STREAM_WRITE_END_RIGHTS && ri.rights == STREAM_READ_END_RIGHTS
    );
    check!(70, wi.id == ri.id && (wi.end, ri.end) == (0, 1));
    check!(
        71,
        wi.flags == STREAM_ONE_WAY as u32 && ri.flags == wi.flags
    );
    check!(72, wi.reserved == 0 && ri.reserved == 0);
    check!(73, stream_write(r, b"x") == Err(Error::AccessDenied));
    let mut buf = [0u8; 4];
    check!(74, stream_read(w, &mut buf) == Err(Error::AccessDenied));
    check!(
        75,
        stream_write(w, b"ab") == Ok(2) && stream_read(r, &mut buf) == Ok(2)
    );
    // A two-way stream has another id; a narrowed handle shows its own rights, and needs none
    // to be asked.
    let Ok((a, b)) = stream_create() else {
        return 76;
    };
    let Ok(bare) = handle_duplicate(a, 0) else {
        return 77;
    };
    let (Ok(ai), Ok(bi), Ok(ni)) = (stream_info(a), stream_info(b), stream_info(bare)) else {
        return 78;
    };
    check!(
        79,
        ai.id == bi.id
            && ai.id != wi.id
            && ai.flags == 0
            && ai.rights == STREAM_RIGHTS
            && ni.rights == 0
            && ni.id == ai.id
    );
    // Not a stream end: `WrongType`; a closed handle: `BadHandle`; a bad pointer: `Fault`.
    let Ok((c0, c1)) = channel_create() else {
        return 80;
    };
    check!(81, stream_info(c0).map(|_| ()) == Err(Error::WrongType));
    check!(82, stream_info_raw(a, 0) == Error::Fault as i64);
    for h in [w, r, a, b, bare, c0, c1] {
        check!(83, handle_close(h).is_ok());
    }
    check!(84, stream_info(w).map(|_| ()) == Err(Error::BadHandle));
    0
}

/// 100–119 (phase 11 M2, invariant H9): `handle_info` gives each end of a channel or stream an
/// id of its own, non-zero and never another's, and the other end's id as its peer, kept once
/// that end is gone and when an end moves through a message; it tells other kinds (a port,
/// the debug log `log`) with no id, needs no right, and refuses a bad handle and a bad
/// pointer.
fn handle_ids(log: Handle) -> i64 {
    let (Ok((c0, c1)), Ok((d0, d1))) = (channel_create(), channel_create()) else {
        return 100;
    };
    let (Ok(i0), Ok(i1), Ok(j0), Ok(j1)) = (
        handle_info(c0),
        handle_info(c1),
        handle_info(d0),
        handle_info(d1),
    ) else {
        return 101;
    };
    check!(
        102,
        i0.kind == HANDLE_KIND_CHANNEL
            && i1.kind == HANDLE_KIND_CHANNEL
            && i0.rights == rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER
            && i1.rights == i0.rights
    );
    check!(103, i0.id != 0 && i1.id != 0 && i0.id != i1.id);
    check!(104, i0.peer == i1.id && i1.peer == i0.id);
    // The second pair: ids of their own, each end's peer the other's.
    check!(
        105,
        [j0.id, j1.id]
            .iter()
            .all(|&id| id != 0 && id != i0.id && id != i1.id)
            && j0.id != j1.id
            && j0.peer == j1.id
            && j1.peer == j0.id
    );
    // An end handed over in a message is the same end: a server tells by its id that it is
    // the peer of an end it holds.
    check!(106, channel_write(d0, b"", &[c1]).is_ok());
    let mut got = [Handle(0); 1];
    let mut info = MsgInfo::default();
    check!(107, channel_read(d1, &mut [], &mut got, &mut info).is_ok());
    let moved = got[0];
    check!(
        108,
        handle_info(moved).is_ok_and(|m| m.id == i1.id && m.id == i0.peer && m.peer == i0.id)
    );
    // The peer stays the other end's id once that end has closed.
    check!(109, handle_close(moved).is_ok());
    check!(
        110,
        handle_info(c0).is_ok_and(|m| (m.id, m.peer) == (i0.id, i1.id))
    );
    // A stream end's id is its own, not the stream's; a duplicate (channel ends have no
    // `DUPLICATE`) is the same end, and needs no right to be asked.
    let Ok((s0, s1)) = stream_create() else {
        return 111;
    };
    let Ok(bare) = handle_duplicate(s0, 0) else {
        return 112;
    };
    let (Ok(t0), Ok(t1), Ok(tb)) = (handle_info(s0), handle_info(s1), handle_info(bare)) else {
        return 113;
    };
    check!(
        114,
        t0.kind == HANDLE_KIND_STREAM
            && t0.id != 0
            && t0.id != t1.id
            && (t0.peer, t1.peer) == (t1.id, t0.id)
            && [i0.id, i1.id, j0.id, j1.id]
                .iter()
                .all(|&id| id != t0.id && id != t1.id)
            && (tb.kind, tb.rights, tb.id, tb.peer) == (HANDLE_KIND_STREAM, 0, t0.id, t0.peer)
    );
    // Kinds with no id; then `BadHandle`, and `Fault` for a bad pointer.
    let Ok(port) = port_create() else {
        return 115;
    };
    check!(
        116,
        handle_info(port).is_ok_and(|p| (p.kind, p.id, p.peer) == (HANDLE_KIND_PORT, 0, 0))
            && handle_info(log)
                .is_ok_and(|p| (p.kind, p.id, p.peer) == (HANDLE_KIND_DEBUG_LOG, 0, 0))
    );
    check!(117, handle_info_raw(c0, 0) == Error::Fault as i64);
    for h in [c0, d0, d1, s0, s1, bare, port] {
        check!(118, handle_close(h).is_ok());
    }
    check!(119, handle_info(c0).map(|_| ()) == Err(Error::BadHandle));
    0
}

/// 120–135 (phase 11 M5, invariant C6): `stream_peek` copies what a read would and leaves it in
/// the ring, a whole ring's worth too, across the ring's end; its errors are a read's; it makes
/// no room for the writer.
fn peeks() -> i64 {
    let Ok((w, r)) = stream_create_one_way() else {
        return 120;
    };
    // Nothing waits; then three bytes, peeked at twice and read once.
    let mut buf = [0u8; 16];
    check!(121, stream_peek(r, &mut buf) == Err(Error::ShouldWait));
    check!(122, stream_write(w, b"abc") == Ok(3));
    for _ in 0..2 {
        check!(
            123,
            stream_peek(r, &mut buf[..2]) == Ok(2) && buf[..2] == *b"ab"
        );
    }
    // The end without the direction, the wrong kind of handle, no handle, no bytes; a copy out
    // that faults, and a range that leaves user space.
    let Ok((c, d)) = channel_create() else {
        return 124;
    };
    check!(
        125,
        stream_peek(w, &mut buf) == Err(Error::AccessDenied)
            && stream_peek(c, &mut buf) == Err(Error::WrongType)
            && stream_peek(Handle(0x7777), &mut buf) == Err(Error::BadHandle)
            && stream_peek(r, &mut []) == Ok(0)
    );
    check!(
        126,
        stream_peek_raw(r, 0x10, 3) == Error::Fault as i64
            && stream_peek_raw(r, 0xFFFF_8000_0000_0000, 3) == Error::Fault as i64
    );
    check!(
        127,
        stream_read(r, &mut buf) == Ok(3) && buf[..3] == *b"abc"
    );

    // A full ring that wraps (the three bytes above moved its start): peeked at whole, still
    // full, and then read, the same bytes both times.
    let mut ring = [0u8; STREAM_CAPACITY];
    for (i, b) in ring.iter_mut().enumerate() {
        *b = byte(i);
    }
    check!(128, stream_write(w, &ring) == Ok(STREAM_CAPACITY));
    ring.fill(0xff);
    check!(129, stream_peek(r, &mut ring) == Ok(STREAM_CAPACITY));
    check!(130, ring.iter().enumerate().all(|(i, &b)| b == byte(i)));
    check!(
        131,
        wait_one(w, SIG_WRITABLE, deadline_after(0)) == Err(Error::TimedOut)
            && stream_write(w, b"x") == Err(Error::ShouldWait)
    );

    // The writer goes: what it wrote is still peeked at and read; then end of input for both.
    check!(132, handle_close(w).is_ok());
    ring.fill(0xff);
    check!(
        133,
        stream_peek(r, &mut buf) == Ok(16)
            && buf.iter().enumerate().all(|(i, &b)| b == byte(i))
            && stream_read(r, &mut ring) == Ok(STREAM_CAPACITY)
            && ring.iter().enumerate().all(|(i, &b)| b == byte(i))
    );
    check!(134, stream_peek(r, &mut buf) == Err(Error::PeerClosed));
    for h in [r, c, d] {
        check!(135, handle_close(h).is_ok());
    }
    0
}
