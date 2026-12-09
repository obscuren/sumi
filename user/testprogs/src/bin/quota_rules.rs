//! Exercises quotas and charged memory objects through the system calls, as a pair: a client
//! that makes quotas and a server, in a sibling job, that creates memory objects against
//! them. What it does depends on the names its bootstrap passes:
//! - `debug_log`, `hook`, `job` and `server`: the client ([`client`]), started by the kernel
//!   test in a job of 64 frames. It spawns the server into `job` from the image `server` (its
//!   own), and asks the test through `hook` to check the jobs' usage at each step. Exits with
//!   the number of the first check that failed; if all held, it asks the test to kill its job,
//!   and is killed.
//! - `serve`: the server ([`server`]). Exits with 0 if every check held, otherwise with the
//!   number of the first that failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap, channel_create, channel_read,
    channel_write, deadline_after, handle_close, handle_duplicate, quota_create, quota_used,
    rights, spawn, vmo_create_charged, vmo_read, vmo_write, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;

/// How long either side waits for the other: long, for TCG.
const WAIT_NS: u64 = 30_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if let Some(serve) = boot.take("serve") {
        return server(serve);
    }
    match (
        boot.take("debug_log"),
        boot.take("hook"),
        boot.take("job"),
        boot.take("server"),
    ) {
        (Some(_), Some(hook), Some(job), Some(image)) => client(hook, job, image),
        _ => 100,
    }
}

/// Waits (bounded) for a message on `h` and reads it into `buf`, with up to one handle; returns
/// its length and the handle. `PeerClosed` once the peer is closed and nothing is left.
fn receive(h: Handle, buf: &mut [u8]) -> Result<(usize, Option<Handle>), Error> {
    let mut handles = [Handle(0)];
    let mut info = MsgInfo::default();
    loop {
        match channel_read(h, buf, &mut handles, &mut info) {
            Ok(()) => {
                let handle = (info.handles == 1).then_some(handles[0]);
                return Ok((info.bytes as usize, handle));
            }
            Err(Error::ShouldWait) => {
                wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS))?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Sends `request` (with `handles`) to the server on `chan` and waits for its one-byte reply:
/// 0 if every check of its own held, otherwise the number of the first that failed.
fn ask(chan: Handle, request: &[u8], handles: &[Handle]) -> Result<u8, Error> {
    channel_write(chan, request, handles)?;
    let mut reply = [0u8; 1];
    match receive(chan, &mut reply)? {
        (1, None) => Ok(reply[0]),
        _ => Err(Error::Invalid),
    }
}

/// Asks the kernel test, through `hook`, to check the jobs' usage at the step named `step`;
/// true once it answered `go`.
fn hook_step(hook: Handle, step: &[u8]) -> bool {
    if channel_write(hook, step, &[]).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    matches!(receive(hook, &mut reply), Ok((2, None)) if &reply == b"go")
}

/// The client. Each `hook_step` lets the kernel test check what the client's job (64 frames)
/// and the server's job are charged at that point.
fn client(hook: Handle, job: Handle, image: Handle) -> i64 {
    // A quota, and a READ-only duplicate to watch it.
    let Ok(q) = quota_create(4) else {
        return 1;
    };
    let Ok(watch) = handle_duplicate(q, rights::READ) else {
        return 2;
    };
    check!(3, quota_used(q) == Ok(0) && quota_used(watch) == Ok(0));
    // The READ duplicate cannot charge, and other handles are not quotas.
    check!(
        4,
        vmo_create_charged(watch, PAGE) == Err(Error::AccessDenied)
    );
    check!(5, quota_used(hook) == Err(Error::WrongType));
    check!(6, vmo_create_charged(hook, PAGE) == Err(Error::WrongType));
    check!(7, vmo_create_charged(q, 0) == Err(Error::Invalid));
    // A quota of 0 pages is valid, and charges nothing.
    let Ok(none) = quota_create(0) else {
        return 8;
    };
    check!(9, vmo_create_charged(none, PAGE) == Err(Error::NoMemory));
    check!(10, quota_used(none) == Ok(0));
    check!(11, handle_close(none).is_ok());
    // The duplicate can only shrink: no WRITE back.
    check!(
        12,
        handle_duplicate(watch, rights::READ | rights::WRITE) == Err(Error::AccessDenied)
    );

    // The server, in the sibling job.
    let Ok((chan, serve)) = channel_create() else {
        return 13;
    };
    let Ok(_) = spawn(job, image, &[serve], b"serve\0", "quota_server", None, &[]) else {
        return 14;
    };
    // The kernel test counts both jobs' frames from here on, and a main stack is charged a
    // page at a time, as it is first touched (invariant M10): the server answers `ready` once
    // it has started and touched the stack its requests will use, so the counts stand still.
    check!(
        15,
        ask(chan, b"ready", &[]) == Ok(0) && hook_step(hook, b"base")
    );

    // The server charges three pages to this job through the quota; two more do not fit.
    check!(16, ask(chan, b"charge", &[q]) == Ok(0));
    check!(17, quota_used(watch) == Ok(3));
    check!(18, hook_step(hook, b"charged"));
    // It closes the object: the pages leave the quota and the job.
    check!(19, ask(chan, b"close", &[]) == Ok(0));
    check!(20, quota_used(watch) == Ok(0));
    check!(21, hook_step(hook, b"released"));

    // An object stays charged after its quota's last handle is closed, until it dies.
    let Ok(lone) = quota_create(2) else {
        return 22;
    };
    check!(23, ask(chan, b"orphan", &[lone]) == Ok(0));
    check!(24, hook_step(hook, b"orphaned"));
    check!(25, ask(chan, b"drop", &[]) == Ok(0));
    check!(26, hook_step(hook, b"released"));

    // Done: the test kills this job, and the server's next charge to it is `Invalid`.
    check!(27, handle_close(watch).is_ok());
    hook_step(hook, b"kill");
    // Killed before the test answers; an answer means it did not kill.
    28
}

/// The server: serves the client's requests on `chan`, then, once the client is gone (its
/// job killed), checks that the quota it still holds charges nothing any more.
fn server(chan: Handle) -> i64 {
    let mut quota = None;
    let mut charged = None;
    let mut orphan = None;
    let mut request = [0u8; 16];
    loop {
        let (len, handle) = match receive(chan, &mut request) {
            Ok(got) => got,
            Err(Error::PeerClosed) => break,
            Err(_) => return 1,
        };
        let status = match (&request[..len], handle) {
            (b"ready", None) => {
                touch_stack();
                0
            }
            (b"charge", Some(q)) => {
                quota = Some(q);
                charge(q, &mut charged)
            }
            (b"close", None) => match charged.take().map(handle_close) {
                Some(Ok(())) => 0,
                _ => 40,
            },
            (b"orphan", Some(lone)) => orphan_of(lone, &mut orphan),
            (b"drop", None) => match orphan.take().map(handle_close) {
                Some(Ok(())) => 0,
                _ => 50,
            },
            _ => 2,
        };
        if channel_write(chan, &[status], &[]).is_err() {
            return 3;
        }
        if status != 0 {
            return i64::from(status);
        }
    }
    // The client's job has been killed: its quota charges nothing any more.
    let Some(q) = quota else {
        return 4;
    };
    check!(5, vmo_create_charged(q, PAGE) == Err(Error::Invalid));
    check!(6, quota_used(q) == Ok(0));
    0
}

/// `ready`: touches two pages of the main stack below the server's own frame, more than any
/// request's work reaches, so that no later request is the first to touch a stack page (and be
/// charged a frame for it while the kernel test counts).
#[inline(never)]
fn touch_stack() {
    let mut reach = [0u8; 2 * PAGE as usize];
    for at in (0..reach.len()).step_by(PAGE as usize) {
        reach[at] = 1;
    }
    core::hint::black_box(&mut reach);
}

/// `charge`: three pages against `q`, which work like any memory object's; then two more,
/// which the quota (4 pages) refuses.
fn charge(q: Handle, charged: &mut Option<Handle>) -> u8 {
    let Ok(vmo) = vmo_create_charged(q, 3 * PAGE) else {
        return 30;
    };
    *charged = Some(vmo);
    let mut back = [0u8; 5];
    if vmo_write(vmo, 2 * PAGE, b"quota").is_err()
        || vmo_read(vmo, 2 * PAGE, &mut back).is_err()
        || &back != b"quota"
    {
        return 31;
    }
    if vmo_create_charged(q, 2 * PAGE) != Err(Error::NoMemory) {
        return 32;
    }
    if quota_used(q) != Ok(3) {
        return 33;
    }
    0
}

/// `orphan`: one page against `lone`, then closes `lone`, the quota's only handle.
fn orphan_of(lone: Handle, orphan: &mut Option<Handle>) -> u8 {
    let Ok(vmo) = vmo_create_charged(lone, PAGE) else {
        return 60;
    };
    *orphan = Some(vmo);
    if handle_close(lone).is_err() {
        return 61;
    }
    0
}
