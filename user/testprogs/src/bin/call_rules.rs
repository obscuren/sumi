//! Exercises `sumi_rt::call`, run by the kernel test `call_rules_hold`: the main thread calls
//! over a channel; a second thread ([`serve`]) answers on its other end.
//! 1. A call gets its reply, with the request's (fresh, nonzero) `txid`.
//! 2. A call the server answers only after the caller's deadline is `TimedOut`.
//! 3. The next call gets its own reply: the late one (carrying a handle) and an oversized
//!    event (carrying another) queued before it are discarded, and their handles closed.
//! 4. Once the server's end is closed, a call is `PeerClosed`.
//! 5. A call whose channel never runs dry (threads, [`flood`], keep queueing events) is
//!    still `TimedOut` soon after its deadline.
//!
//! Bootstrap: `debug_log`.
//!
//! Exit codes, 0 if every check held: 1 no `debug_log`; 2 no channel or a thread did not
//! start; 10–19 the calls (see [`main`]); 20–24 the server's, 25–26 a flooder's, through their
//! threads' exit codes.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sumi_proto::Header;
use sumi_proto::echo::Echo;
use sumi_proto::header::set_txid;
use sumi_rt::{
    Error, Handle, MsgInfo, ProcessStatus, SIG_PEER_CLOSED, STATUS_EXITED, ThreadHandle, bootstrap,
    call, channel_create, channel_read_blocking, channel_write, clock_get, deadline_after,
    futex_wait, futex_wake, handle_close, spawn_thread, thread_exit, wait_one, yield_now,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;

/// The server's channel end.
static SERVER_END: AtomicU64 = AtomicU64::new(0);
/// Set to 1 (and woken) once the main thread's second call has timed out.
static TIMED_OUT: AtomicU32 = AtomicU32::new(0);
/// The flooders' channel end.
static FLOOD_END: AtomicU64 = AtomicU64::new(0);
/// Set to 1 (and woken) once the flooded channel's queue has been full.
static FLOOD_FULL: AtomicU32 = AtomicU32::new(0);
/// Set to 1 once the flooded call has returned: the flooders stop.
static FLOOD_STOP: AtomicU32 = AtomicU32::new(0);
/// The flooders.
const FLOODERS: usize = 3;
/// How long a flooder floods at most, if it is never told to stop.
const FLOOD_NS: u64 = 8 * SECOND;
/// How long after its deadline the flooded call may return.
const FLOOD_SLACK_NS: u64 = 2 * SECOND;

/// Calls `ch` with an `Echo` of `bytes`; returns the reply's info, the request's `txid` and
/// whether the reply echoes `bytes`.
fn echo(ch: Handle, bytes: &[u8], deadline_ns: u64) -> Result<(MsgInfo, u32, bool), Error> {
    let mut request = [0u8; 64];
    let n = Echo { bytes }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)?;
    let mut reply = [0u8; 64];
    let mut handles = [Handle(0); 4];
    let info = call(
        ch,
        &mut request[..n],
        &[],
        &mut reply,
        &mut handles,
        deadline_ns,
    )?;
    let txid = Header::decode(&request).map_or(0, |h| h.txid);
    let reply = &reply[..info.bytes as usize];
    let echoed = Echo::decode(reply).is_ok_and(|e| e.bytes == bytes)
        && Header::decode(reply).is_ok_and(|h| h.txid == txid);
    Ok((info, txid, echoed))
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("debug_log").is_none() {
        return 1;
    }
    let Ok((client, server)) = channel_create() else {
        return 2;
    };
    SERVER_END.store(server.0, Ordering::Relaxed);
    let Ok(thread) = spawn_thread(16 << 10, serve, 0) else {
        return 2;
    };

    // 1. A call gets its reply. 10 it failed, 11 a wrong reply, 12 a txid of 0.
    let first = match echo(client, b"one", deadline_after(10 * SECOND)) {
        Ok((_, txid, true)) if txid != 0 => txid,
        Ok((_, 0, _)) => return 12,
        Ok(_) => return 11,
        Err(_) => return 10,
    };

    // A reply buffer shorter than a header could hold no reply: refused before sending (the
    // server would otherwise read this as its second request). 18 it was not refused.
    let mut short_request = [0u8; 16];
    let refused = call(
        client,
        &mut short_request,
        &[],
        &mut [0u8; 15],
        &mut [],
        deadline_after(SECOND),
    );
    if refused != Err(Error::Invalid) {
        return 18;
    }

    // 2. The server holds its reply until this call has timed out. 13 it did not time out.
    if echo(client, b"late", deadline_after(200 * MS)).map(|_| ()) != Err(Error::TimedOut) {
        return 13;
    }
    // Release: the server reads the flag after its wait.
    TIMED_OUT.store(1, Ordering::Release);
    let _ = futex_wake(&TIMED_OUT, 1);

    // 3. The next call gets its own reply; what came before is discarded. 14 it failed, 15 a
    //    wrong reply or a handle with it, 16 a txid reused.
    match echo(client, b"three", deadline_after(10 * SECOND)) {
        Ok((info, txid, true)) if info.handles == 0 && txid != first && txid != 0 => {}
        Ok(_) => return 15,
        Err(_) => return 14,
    }

    // The server checks that the discarded messages' handles were closed, then closes its
    // end.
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
        _ => return 2,
    }

    // 4. 17 a call on a closed channel was not `PeerClosed`.
    if echo(client, b"gone", deadline_after(10 * SECOND)).map(|_| ()) != Err(Error::PeerClosed) {
        return 17;
    }
    let _ = handle_close(client);

    // 5. Events keep arriving faster than the call can discard them. 19 it was not
    //    `TimedOut`, or not within `FLOOD_SLACK_NS` of its deadline.
    flooded()
}

/// Check 5: starts the flooders, waits until the queue has been full, then calls with a 200 ms
/// deadline; stops the flooders and collects their exit codes.
fn flooded() -> i64 {
    let Ok((client, flood_end)) = channel_create() else {
        return 2;
    };
    FLOOD_END.store(flood_end.0, Ordering::Relaxed);
    let mut flooders: [Option<ThreadHandle>; FLOODERS] = [const { None }; FLOODERS];
    for slot in &mut flooders {
        let Ok(thread) = spawn_thread(16 << 10, flood, 0) else {
            FLOOD_STOP.store(1, Ordering::Relaxed);
            return 2;
        };
        *slot = Some(thread);
    }
    let start = deadline_after(10 * SECOND);
    // Acquire: pairs with the flooder's Release.
    while FLOOD_FULL.load(Ordering::Acquire) == 0 {
        if futex_wait(&FLOOD_FULL, 0, start) == Err(Error::TimedOut) {
            FLOOD_STOP.store(1, Ordering::Relaxed);
            return 2;
        }
    }
    let deadline = deadline_after(200 * MS);
    let result = echo(client, b"flood", deadline).map(|_| ());
    let returned = clock_get();
    FLOOD_STOP.store(1, Ordering::Relaxed);
    let mut code = if result != Err(Error::TimedOut) || returned > deadline + FLOOD_SLACK_NS {
        19
    } else {
        0
    };
    for thread in flooders.into_iter().flatten() {
        match thread.join() {
            Ok(ProcessStatus {
                state: STATUS_EXITED,
                code: 0,
                ..
            }) => {}
            Ok(ProcessStatus {
                state: STATUS_EXITED,
                code: c,
                ..
            }) if code == 0 => code = c,
            _ if code == 0 => code = 2,
            _ => {}
        }
    }
    let _ = handle_close(client);
    let _ = handle_close(flood_end);
    code
}

/// A flooder thread: queues header-only events (`txid` 0) on the flooders' end as fast as it
/// can, retrying while the queue is full, until the main thread says stop (or `FLOOD_NS` has
/// passed). The first to find the queue full says so. Exit codes: 25 a write failed, 26 it
/// was never told to stop.
extern "C" fn flood(_: usize) -> ! {
    let ch = Handle(FLOOD_END.load(Ordering::Relaxed));
    let event = [0u8; 16];
    let give_up = deadline_after(FLOOD_NS);
    let mut spins = 0u32;
    while FLOOD_STOP.load(Ordering::Relaxed) == 0 {
        match channel_write(ch, &event, &[]) {
            Ok(()) => {}
            Err(Error::ShouldWait) => {
                if FLOOD_FULL.swap(1, Ordering::Release) == 0 {
                    let _ = futex_wake(&FLOOD_FULL, 1);
                }
                // Mostly retry at once, to keep the queue full; now and then let others run.
                spins = spins.wrapping_add(1);
                if spins.is_multiple_of(64) {
                    yield_now();
                }
            }
            Err(_) => thread_exit(25),
        }
        if clock_get() >= give_up {
            thread_exit(26);
        }
    }
    thread_exit(0)
}

/// Reads one request, blocking; returns its bytes' length and its header.
fn read_request(ch: Handle, buf: &mut [u8]) -> Option<(usize, Header)> {
    let mut info = MsgInfo::default();
    channel_read_blocking(ch, buf, &mut [], &mut info).ok()?;
    let n = info.bytes as usize;
    Some((n, Header::decode(&buf[..n]).ok()?))
}

/// Answers the request in `buf[..n]` (an `Echo`) with its own bytes, its `txid` and `handles`.
fn answer(ch: Handle, buf: &[u8], n: usize, handles: &[Handle]) -> bool {
    let (Ok(request), Ok(header)) = (Echo::decode(&buf[..n]), Header::decode(&buf[..n])) else {
        return false;
    };
    let mut reply = [0u8; 64];
    let Ok(len) = (Echo {
        bytes: request.bytes,
    })
    .encode(&mut reply) else {
        return false;
    };
    set_txid(&mut reply, header.txid).is_ok() && channel_write(ch, &reply[..len], handles).is_ok()
}

/// The server thread. Answers the first request at once; holds the second until the main
/// thread has timed out, then answers it late with a channel end, and queues an oversized
/// event with another; answers the third; checks that both ends it sent were closed (their
/// peers see `PEER_CLOSED`), closes its end and exits with 0. Exit codes: 20 a request did not
/// arrive or could not be answered, 21 the main thread never timed out, 22 no channel for the
/// gifts, 23 a gift was not closed, 24 its end did not close.
extern "C" fn serve(_: usize) -> ! {
    let ch = Handle(SERVER_END.load(Ordering::Relaxed));
    let mut buf = [0u8; 64];
    let Some((n, _)) = read_request(ch, &mut buf) else {
        thread_exit(20)
    };
    if !answer(ch, &buf, n, &[]) {
        thread_exit(20);
    }

    let Some((n, _)) = read_request(ch, &mut buf) else {
        thread_exit(20)
    };
    let deadline = deadline_after(20 * SECOND);
    // Acquire: pairs with the main thread's Release.
    while TIMED_OUT.load(Ordering::Acquire) == 0 {
        if futex_wait(&TIMED_OUT, 0, deadline) == Err(Error::TimedOut) {
            thread_exit(21);
        }
    }
    let (Ok((keep_late, gift_late)), Ok((keep_big, gift_big))) =
        (channel_create(), channel_create())
    else {
        thread_exit(22)
    };
    if !answer(ch, &buf, n, &[gift_late]) {
        thread_exit(20);
    }
    // An event (txid 0) larger than the caller's reply buffer, with a handle.
    let big = [0u8; 2000];
    if channel_write(ch, &big, &[gift_big]).is_err() {
        thread_exit(20);
    }

    let Some((n, _)) = read_request(ch, &mut buf) else {
        thread_exit(20)
    };
    if !answer(ch, &buf, n, &[]) {
        thread_exit(20);
    }
    for keep in [keep_late, keep_big] {
        if wait_one(keep, SIG_PEER_CLOSED, deadline_after(10 * SECOND)).is_err() {
            thread_exit(23);
        }
        let _ = handle_close(keep);
    }
    if handle_close(ch).is_err() {
        thread_exit(24);
    }
    thread_exit(0)
}
