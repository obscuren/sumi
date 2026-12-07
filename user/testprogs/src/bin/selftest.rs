//! The services boot's checks (spec §15.3), run as a service below the `tests` supervisor. It
//! runs them in order and logs `selftest  <check> passed` or `selftest  <check> failed:
//! <reason>` for each, then `selftest  all checks passed` or `selftest  FAILED: <list>`.
//!
//! 1. `boot_listing`: `/boot` lists `bin` and `etc`; `etc/services.conf` read with `Read`
//!    equals its `GetVmo` copy; `GetVmo` of `bin/selftest` with a one-page quota is
//!    `NoMemory`.
//! 2. `narrowing`: a view derived keeping only `/svc/echo`, given to `nschild` (spawned from
//!    `/boot/bin/nschild` into a job below this one's): it sees `NOT_FOUND` for `/boot` and
//!    `/dev`, `BAD_PATH` for `/svc/../boot`, and an `Echo` through `/svc/echo` comes back.
//! 3. `echo_call`: `call` on `/svc/echo` returns the bytes.
//! 4. `crashy_backoff_and_give_up` (Review Focus 5): `/svc/crashy`, reopened after each
//!    `PEER_CLOSED`, answers with exactly 4 distinct pids; from the request that arms each
//!    instance's crash to the next instance's first answer is at least 150, 250 and 450 ms
//!    (the 50 ms crash delay plus the backoff; a lower bound only, see `CRASHY_GAPS_MS`);
//!    then opens answer `UNAVAILABLE` for 2 s. (xtask checks `mizu  gave up on crashy`, and
//!    that no `still holds` line appears.)
//! 5. `quota_keeper`: `/svc/keeper` keeps 10 000 bytes against a 4-page quota: its use is at
//!    least 3 pages, and back at 0 within 1 s of closing the connection (polled every 10 ms;
//!    ruling F37).
//!
//! 6. `devices_list`: `/svc/devices` `List` shows `i8042` running (`isa i8042`) with 0
//!    restarts.
//! 7. `input` (driven by xtask through QEMU's monitor): opens `/dev/kbd0` and `/dev/mouse0`,
//!    logs `selftest  ready for input`, and within 30 s receives xtask's `sendkey a`,
//!    `sendkey shift-b`, `mouse_move 10 -5`, `mouse_button 1` and `mouse_button 0`: KEY 0x04
//!    down and up; KEY 0xE1 (left shift) down, 0x05 down, then 0x05 up and 0xE1 up in either
//!    order; REL x events summing to 10 and REL y to −5 (QEMU may split a move over several
//!    packets); BUTTON 1 down then up. Nothing else.
//! 8. `kbd_busy`: while `input`'s reader of `/dev/kbd0` is open, a second open is `BUSY`.
//! 9. `node_refused` (review fix round 1: a node connection is the supervisor's, asked for
//!    on `outgoing` only): a `NODE` open of `/dev/kbd0` or `/boot/etc` through the namespace
//!    is `ACCESS_DENIED` (`ma` does not forward it), and so is one sent straight to a service
//!    on a connection it accepted: the reader of `/dev/kbd0` (the driver), `/svc/echo` and
//!    `/boot/etc` (`mizu`).
//! 10. `driver_restart` (carried item 1: a restart re-creates the interrupts, which may be
//!     `Busy` for a moment): `Restart { name: "i8042" }` on `/svc/devices`; `List` shows it
//!     running again (a new pid) with 1 restart within 10 s; `/dev/kbd0` opens again, and
//!     (fix round 1: the new interrupts deliver) after `selftest  ready for input after
//!     restart` xtask's `sendkey c` arrives as KEY 0x06 down and up within 30 s.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc /dev`), `job` (its own).
//!
//! Exit codes: 0 every check passed; 1 one failed; 2 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::devices::{self, List, ListReply, Restart};
use sumi_proto::dir;
use sumi_proto::echo::Echo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::input::{self, Events, InputEvent};
use sumi_proto::keeper::Keep;
use sumi_proto::{BAD_PATH, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, from_error, kind};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, JobLimits, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED,
    STATUS_EXITED, bootstrap, call, channel_create, channel_read, clock_get, deadline_after,
    debug_format, debug_write, file, handle_close, handle_duplicate, job_create, job_kill, ns,
    port_create, port_wait, process_status, quota_create, quota_used, rights, spawn, timer_create,
    timer_set, vmo_read, wait_async, wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long any one answer may take (TCG is slow, and the Mac may be busy).
const ANSWER_NS: u64 = 20 * SECOND;
const PAGE: usize = 4096;
/// How long `crashy_backoff_and_give_up` may take to see every instance.
const CRASHY_NS: u64 = 20 * SECOND;
/// `crashy`'s instances: the first start and three restarts.
const CRASHY_INSTANCES: usize = 4;
/// The least time from the request that arms an instance's crash to the next instance's first
/// answer: the crash delay (50 ms, counted from when `crashy` read the request) plus the
/// backoff (100, 200, 400 ms, counted by the supervisor from after the exit). Every part of it
/// happens in order after the request was sent, so this lower bound holds however the cores
/// are scheduled, with no slack. There is no upper bound: a busy host may delay anything, and
/// the exact backoff values are pinned by `sumi-supervise`'s host tests; the property checked
/// here is that restarts back off.
const CRASHY_GAPS_MS: [u64; 3] = [150, 250, 450];
/// How long opens must answer `UNAVAILABLE` once `crashy` is given up on.
const GIVEN_UP_NS: u64 = 2 * SECOND;
/// The bytes the keeper keeps, and the quota they are kept against.
const KEEP_BYTES: usize = 10_000;
const KEEP_QUOTA_PAGES: u64 = 4;
/// How long `input` waits for xtask's keys and mouse events (and for the devices to open).
const INPUT_NS: u64 = 30 * SECOND;
/// How long `driver_restart` waits for the driver to run again.
const RESTART_NS: u64 = 10 * SECOND;
/// HID usages (page 7) `input` expects.
const USAGE_A: u16 = 0x04;
const USAGE_B: u16 = 0x05;
const USAGE_LEFT_SHIFT: u16 = 0xE1;
const USAGE_C: u16 = 0x06;

/// What a check needs.
struct Env {
    log: Handle,
    view: Handle,
    job: Handle,
    /// `input`'s reader of `/dev/kbd0`, kept open for `kbd_busy` (which closes it).
    kbd: Cell<Option<Handle>>,
}

type Check = fn(&Env) -> Result<(), String>;

fn deadline() -> u64 {
    deadline_after(ANSWER_NS)
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sleeps `ns` (bounded: at most a second more if the timer misbehaves).
fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + SECOND));
        }
        close(&[t]);
    }
}

/// A status, by name, for a reason.
fn st(status: Status) -> String {
    StatusName(status).to_string()
}

/// Fails with `why` unless `ok`.
fn ensure(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

/// Opens `path`, retrying while it is not there yet or unavailable.
fn open(env: &Env, path: &str) -> Result<Handle, String> {
    ns::open_wait(env.view, path, 0, deadline())
        .map(|(conn, _)| conn)
        .map_err(|s| format!("open {path}: {}", st(s)))
}

/// A memory object holding the `/boot` file `path`, through `GetVmo` with a quota of
/// `pages` (none: sized to the file).
fn get_vmo(env: &Env, path: &str, pages: Option<u64>) -> Result<(Handle, u64), Status> {
    let (conn, _) = ns::open(env.view, path, 0, deadline())?;
    let result = (|| {
        let pages = match pages {
            Some(p) => p,
            None => file::stat(conn, deadline())?.div_ceil(PAGE as u64).max(1),
        };
        let quota = quota_create(pages).map_err(from_error)?;
        file::get_vmo(conn, quota, deadline())
    })();
    close(&[conn]);
    result
}

fn boot_listing(env: &Env) -> Result<(), String> {
    let (dir, k) =
        ns::open(env.view, "/boot", 0, deadline()).map_err(|s| format!("open /boot: {}", st(s)))?;
    let entries = ns::read_dir(dir, deadline());
    close(&[dir]);
    ensure(k == kind::DIR, || format!("/boot is kind {k}"))?;
    let entries = entries.map_err(|s| format!("read_dir /boot: {}", st(s)))?;
    for want in ["bin", "etc"] {
        ensure(
            entries.iter().any(|(n, k)| n == want && *k == kind::DIR),
            || format!("/boot lacks {want}: {entries:?}"),
        )?;
    }
    let conf = open(env, "/boot/etc/services.conf")?;
    let text = file::read_all(conf, 64 << 10, deadline());
    close(&[conf]);
    let text = text.map_err(|s| format!("read services.conf: {}", st(s)))?;
    let (vmo, size) = get_vmo(env, "/boot/etc/services.conf", None)
        .map_err(|s| format!("GetVmo services.conf: {}", st(s)))?;
    let mut copy = vec![0u8; text.len()];
    let read = vmo_read(vmo, 0, &mut copy);
    close(&[vmo]);
    ensure(size == text.len() as u64, || {
        format!("GetVmo says {size} bytes, Read gave {}", text.len())
    })?;
    ensure(read.is_ok() && copy == text, || {
        "the GetVmo copy differs from Read".to_string()
    })?;
    let big = get_vmo(env, "/boot/bin/selftest", Some(1));
    if let Ok((vmo, _)) = big {
        close(&[vmo]);
    }
    ensure(big.err() == Some(from_error(Error::NoMemory)), || {
        format!(
            "GetVmo of bin/selftest with one page: {:?}",
            big.map(|(_, s)| s)
        )
    })
}

fn narrowing(env: &Env) -> Result<(), String> {
    let quota = quota_create(16).map_err(|e| format!("quota: {e:?}"))?;
    let narrowed = ns::derive(env.view, &["/svc/echo"], &[], quota, deadline())
        .map_err(|s| format!("derive: {}", st(s)))?;
    let (elf, _) = match get_vmo(env, "/boot/bin/nschild", None) {
        Ok(e) => e,
        Err(s) => {
            close(&[narrowed]);
            return Err(format!("GetVmo nschild: {}", st(s)));
        }
    };
    let limits = JobLimits {
        processes: 1,
        ..JobLimits::UNLIMITED
    };
    let made = (
        job_create(env.job, &limits),
        channel_create(),
        handle_duplicate(env.log, rights::WRITE | rights::TRANSFER),
    );
    let (Ok(job), Ok((ours, theirs)), Ok(log)) = made else {
        close(&[elf, narrowed]);
        return Err("no job, channel or log for nschild".to_string());
    };
    let spawned = spawn(
        job,
        elf,
        &[log, narrowed, theirs],
        b"debug_log\0ns\0report\0",
        "nschild",
        None,
    );
    close(&[elf]);
    let process = match spawned {
        Ok((_, p)) => p,
        Err(e) => {
            close(&[log, narrowed, theirs, ours, job]);
            return Err(format!("spawn nschild: {e:?}"));
        }
    };
    let mut report = [0u8; 13];
    let mut info = MsgInfo::default();
    let got = wait_one(ours, SIG_READABLE | SIG_PEER_CLOSED, deadline())
        .and_then(|_| channel_read(ours, &mut report, &mut [], &mut info));
    let exited = wait_one(process, SIG_EXITED, deadline()).and_then(|_| process_status(process));
    let _ = job_kill(job);
    close(&[ours, process, job]);
    got.map_err(|e| format!("no report from nschild: {e:?}"))?;
    ensure(info.bytes == 13, || {
        format!("a report of {} bytes", info.bytes)
    })?;
    let status = |i: usize| {
        let mut b = [0u8; 4];
        b.copy_from_slice(&report[4 * i..4 * i + 4]);
        i32::from_le_bytes(b)
    };
    let want = [
        ("/boot", NOT_FOUND),
        ("/dev", NOT_FOUND),
        ("/svc/../boot", BAD_PATH),
    ];
    for (i, (path, expected)) in want.iter().enumerate() {
        ensure(status(i) == *expected, || {
            format!(
                "nschild: {path} gave {}, not {}",
                st(status(i)),
                st(*expected)
            )
        })?;
    }
    ensure(report[12] == 1, || {
        "nschild: no Echo round trip through /svc/echo".to_string()
    })?;
    ensure(
        exited.is_ok_and(|s| s.state == STATUS_EXITED && s.code == 0),
        || format!("nschild ended {exited:?}"),
    )
}

/// Sends an `Echo` of `bytes` on `conn` until `deadline_ns`; the bytes that came back.
fn echo(conn: Handle, bytes: &[u8], deadline_ns: u64) -> Result<Vec<u8>, Error> {
    let mut request = vec![0u8; HEADER_LEN + 4 + bytes.len()];
    let n = Echo { bytes }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)?;
    let mut reply = vec![0u8; HEADER_LEN + 4 + 64.max(bytes.len())];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline_ns,
    )?;
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    match Echo::decode(reply) {
        Ok(e) => Ok(e.bytes.to_vec()),
        Err(_) => Err(Error::Invalid),
    }
}

fn echo_call(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/echo")?;
    let payload = b"selftest says hello";
    let back = echo(conn, payload, deadline());
    close(&[conn]);
    let back = back.map_err(|e| format!("Echo: {e:?}"))?;
    ensure(back == payload, || format!("Echo gave {back:?}"))
}

fn crashy_backoff_and_give_up(env: &Env) -> Result<(), String> {
    let end = deadline_after(CRASHY_NS);
    let mut pids: Vec<u64> = Vec::new();
    // When the request that armed the last instance's crash was sent, and whether the last
    // instance seen has crashed (set once its connection closes); the gaps from there to the next instance's first answer.
    let mut armed_at: Option<u64> = None;
    let mut crashed = false;
    let mut gaps: Vec<u64> = Vec::new();
    // Each round opens one instance's connection (or finds the service gone); bounded by
    // `end`, which every wait below is.
    while pids.len() < CRASHY_INSTANCES || !crashed {
        if clock_get() >= end {
            return Err(format!("only {} instances in 20 s: {pids:?}", pids.len()));
        }
        let (conn, _) = ns::open_wait(env.view, "/svc/crashy", 0, end)
            .map_err(|s| format!("open /svc/crashy after {pids:?}: {}", st(s)))?;
        let sent = clock_get();
        match echo(conn, b"pid?", end) {
            Ok(bytes) => {
                let answered = clock_get();
                let pid = <[u8; 8]>::try_from(bytes.as_slice())
                    .map(u64::from_le_bytes)
                    .map_err(|_| format!("an answer of {} bytes", bytes.len()))?;
                if !pids.contains(&pid) {
                    // A new instance's first answer: it arms its crash, 50 ms after it
                    // read this request, so after `sent`.
                    pids.push(pid);
                    if let Some(armed) = armed_at.replace(sent) {
                        gaps.push(answered.saturating_sub(armed));
                    }
                }
                let waited = wait_one(conn, SIG_PEER_CLOSED, end);
                if waited.is_err() {
                    close(&[conn]);
                    return Err(format!("instance {pid} did not crash"));
                }
                crashed = true;
            }
            Err(Error::PeerClosed) => crashed = true,
            Err(e) => {
                close(&[conn]);
                return Err(format!("Echo after {pids:?}: {e:?}"));
            }
        }
        close(&[conn]);
    }
    ensure(pids.len() == CRASHY_INSTANCES, || {
        format!("{} distinct instances: {pids:?}", pids.len())
    })?;
    ensure(gaps.len() == CRASHY_GAPS_MS.len(), || {
        format!("gaps {gaps:?}")
    })?;
    for (i, (&gap, &least)) in gaps.iter().zip(&CRASHY_GAPS_MS).enumerate() {
        ensure(gap >= least * MS, || {
            format!(
                "restart {} answered {} ms after the request that armed the crash, before \
                 {least} ms",
                i + 1,
                gap / MS
            )
        })?;
    }
    let gaps_ms: Vec<u64> = gaps.iter().map(|g| g / MS).collect();
    let _ = debug_format(
        env.log,
        format_args!("crashy instances {pids:?}, restart gaps {gaps_ms:?} ms"),
    );
    // Given up on: no instance answers, the mount stays dead.
    let given_up = deadline_after(GIVEN_UP_NS);
    while clock_get() < given_up {
        match ns::open(env.view, "/svc/crashy", 0, deadline()) {
            Err(UNAVAILABLE) => {}
            Ok((conn, _)) => {
                close(&[conn]);
                return Err("a fifth instance answered".to_string());
            }
            Err(s) => return Err(format!("open after giving up: {}", st(s))),
        }
        sleep(100 * MS);
    }
    Ok(())
}

fn quota_keeper(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/keeper")?;
    let (quota, used) = match quota_create(KEEP_QUOTA_PAGES)
        .and_then(|q| handle_duplicate(q, rights::READ).map(|r| (q, r)))
    {
        Ok(pair) => pair,
        Err(e) => {
            close(&[conn]);
            return Err(format!("quota: {e:?}"));
        }
    };
    let bytes = vec![0x5au8; KEEP_BYTES];
    let mut request = vec![0u8; HEADER_LEN + 4 + KEEP_BYTES];
    let mut reply = [0u8; HEADER_LEN];
    let kept = Keep { bytes: &bytes }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)
        .and_then(|n| {
            call(
                conn,
                &mut request[..n],
                &[quota],
                &mut reply,
                &mut [],
                deadline(),
            )
        });
    let status = kept.map(|info| {
        Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)]).map_or(-1, |h| h.status)
    });
    if status.is_err() {
        // Not sent, or sent and lost: closing what may no longer be ours is harmless.
        close(&[quota]);
    }
    let held = quota_used(used);
    close(&[conn]);
    let result = (|| {
        ensure(status == Ok(OK), || format!("Keep: {status:?}"))?;
        ensure(held.is_ok_and(|p| p >= 3), || {
            format!("quota_used {held:?} while kept")
        })?;
        // The keeper drops it when the connection closes: polled every 10 ms for 1 s.
        let until = deadline_after(SECOND);
        loop {
            match quota_used(used) {
                Ok(0) => return Ok(()),
                Ok(n) if clock_get() >= until => {
                    return Err(format!("quota_used {n} 1 s after closing"));
                }
                Ok(_) => sleep(10 * MS),
                Err(e) => return Err(format!("quota_used: {e:?}")),
            }
        }
    })();
    close(&[used]);
    result
}

/// One driver as `List` shows it: name, device, state, restarts, pid.
type Driver = (String, String, u32, u32, u64);

/// `List` on a connection to `/svc/devices`.
fn list_drivers(conn: Handle) -> Result<Vec<Driver>, String> {
    let mut request = [0u8; HEADER_LEN];
    let n = List
        .encode(&mut request)
        .map_err(|s| format!("encode List: {}", st(s)))?;
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut handles,
        deadline(),
    )
    .map_err(|e| format!("List: {e:?}"))?;
    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    let header = Header::decode(reply).map_err(|s| format!("List reply: {}", st(s)))?;
    if header.status != OK {
        return Err(format!("List: {}", st(header.status)));
    }
    let list = ListReply::decode(reply).map_err(|s| format!("List reply: {}", st(s)))?;
    Ok(list
        .entries
        .iter()
        .map(|e| {
            (
                e.name.to_string(),
                e.device.to_string(),
                e.state,
                e.restarts,
                e.pid,
            )
        })
        .collect())
}

/// The driver `name` in `drivers`.
fn driver<'a>(drivers: &'a [Driver], name: &str) -> Result<&'a Driver, String> {
    drivers
        .iter()
        .find(|d| d.0 == name)
        .ok_or_else(|| format!("no {name} in {drivers:?}"))
}

fn devices_list(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/devices")?;
    let drivers = list_drivers(conn);
    close(&[conn]);
    let drivers = drivers?;
    let d = driver(&drivers, "i8042")?;
    ensure(d.1 == "isa i8042", || {
        format!("i8042's device is {:?}", d.1)
    })?;
    ensure(d.2 == devices::RUNNING && d.3 == 0 && d.4 != 0, || {
        format!("i8042 is not running with 0 restarts: {d:?}")
    })
}

/// Reads every `Events` message queued on `conn` into `into`; `Err` on anything else.
fn read_events(conn: Handle, into: &mut Vec<InputEvent>) -> Result<(), String> {
    let mut buf = vec![0u8; HEADER_LEN + 1 + 16 * input::MAX_EVENTS];
    // Bounded: a reader that never runs dry is a driver gone wrong.
    for _ in 0..1024 {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                let events =
                    Events::decode(msg).map_err(|s| format!("not an Events message: {}", st(s)))?;
                into.extend(events.events);
            }
            Err(Error::ShouldWait) => return Ok(()),
            Err(e) => return Err(format!("read events: {e:?}")),
        }
    }
    Err("more than 1024 messages at once".to_string())
}

/// Whether the key events are xtask's `sendkey a` and `sendkey shift-b`: `Ok(false)` while
/// they may still come, `Err` once they cannot.
fn keys_done(keys: &[(u16, i32)]) -> Result<bool, String> {
    let first = [
        (USAGE_A, 1),
        (USAGE_A, 0),
        (USAGE_LEFT_SHIFT, 1),
        (USAGE_B, 1),
    ];
    let lasts = [
        [(USAGE_B, 0), (USAGE_LEFT_SHIFT, 0)],
        [(USAGE_LEFT_SHIFT, 0), (USAGE_B, 0)],
    ];
    let fits = keys.iter().enumerate().all(|(i, k)| match i {
        0..4 => *k == first[i],
        4 | 5 => lasts.iter().any(|l| l[..=i - 4] == keys[4..=i]),
        _ => false,
    });
    if !fits {
        return Err(format!("unexpected keys {keys:x?}"));
    }
    Ok(keys.len() == 6)
}

fn input(env: &Env) -> Result<(), String> {
    let end = deadline_after(INPUT_NS);
    let (kbd, _) = ns::open_wait(env.view, "/dev/kbd0", 0, end)
        .map_err(|s| format!("open /dev/kbd0: {}", st(s)))?;
    env.kbd.set(Some(kbd));
    let (mouse, _) = ns::open_wait(env.view, "/dev/mouse0", 0, end)
        .map_err(|s| format!("open /dev/mouse0: {}", st(s)))?;
    let port = match port_create() {
        Ok(p) => p,
        Err(e) => {
            close(&[mouse]);
            return Err(format!("port: {e:?}"));
        }
    };
    let result = input_events(env, kbd, mouse, port, end);
    close(&[mouse, port]);
    result
}

/// `input`'s events, read from `kbd` and `mouse` through `port` until `end`.
fn input_events(
    env: &Env,
    kbd: Handle,
    mouse: Handle,
    port: Handle,
    end: u64,
) -> Result<(), String> {
    let watch = |h: Handle, key: u64| {
        wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, key)
            .map_err(|e| format!("watch: {e:?}"))
    };
    watch(kbd, 1)?;
    watch(mouse, 2)?;
    let _ = debug_write(env.log, "ready for input");
    let (mut keys, mut rel, mut buttons) = (Vec::new(), (0i32, 0i32), Vec::new());
    loop {
        let packet = port_wait(port, end).map_err(|e| {
            format!("{e:?} waiting for input: keys {keys:x?}, rel {rel:?}, buttons {buttons:?}")
        })?;
        let (conn, name) = if packet.key == 1 {
            (kbd, "kbd0")
        } else {
            (mouse, "mouse0")
        };
        let mut events = Vec::new();
        read_events(conn, &mut events).map_err(|e| format!("{name}: {e}"))?;
        if packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 && events.is_empty() {
            return Err(format!("{name} closed"));
        }
        for e in events {
            match (e.kind, e.code) {
                (input::KEY, code) if packet.key == 1 => keys.push((code, e.value)),
                (input::REL, 0) => rel.0 += e.value,
                (input::REL, 1) => rel.1 += e.value,
                (input::BUTTON, code) => buttons.push((code, e.value)),
                _ => return Err(format!("{name}: unexpected event {e:?}")),
            }
        }
        let keys_in = keys_done(&keys)?;
        ensure(
            buttons.iter().zip([(1, 1), (1, 0)]).all(|(b, w)| *b == w) && buttons.len() <= 2,
            || format!("unexpected buttons {buttons:?}"),
        )?;
        // The buttons come after the move, on the same connection: once both are in, so is
        // every motion event.
        if keys_in && buttons.len() == 2 {
            ensure(rel == (10, -5), || {
                format!("motion sums to {rel:?}, not (10, -5)")
            })?;
            let _ = debug_format(
                env.log,
                format_args!("input: keys {keys:x?}, motion {rel:?}, buttons {buttons:?}"),
            );
            return Ok(());
        }
        watch(conn, packet.key)?;
    }
}

fn kbd_busy(env: &Env) -> Result<(), String> {
    // `input`'s reader, or one of its own if `input` failed before opening it.
    let first = match env.kbd.take() {
        Some(conn) => conn,
        None => open(env, "/dev/kbd0")?,
    };
    let second = ns::open(env.view, "/dev/kbd0", 0, deadline());
    close(&[first]);
    match second {
        Err(BUSY) => Ok(()),
        Ok((conn, _)) => {
            close(&[conn]);
            Err("a second reader of /dev/kbd0 was let in".to_string())
        }
        Err(s) => Err(format!("a second open of /dev/kbd0: {}", st(s))),
    }
}

fn node_refused(env: &Env) -> Result<(), String> {
    let denied = from_error(Error::AccessDenied);
    let refused =
        |conn: Handle, path: &str, what: &str| match ns::open(conn, path, dir::NODE, deadline()) {
            Err(s) if s == denied => Ok(()),
            Err(s) => Err(format!("NODE open of {what}: {}, not ACCESS_DENIED", st(s))),
            Ok((conn, _)) => {
                close(&[conn]);
                Err(format!("NODE open of {what} was let in"))
            }
        };
    // Through the namespace: `ma` refuses it for a mount.
    refused(env.view, "/dev/kbd0", "/dev/kbd0")?;
    refused(env.view, "/boot/etc", "/boot/etc")?;
    // Straight to the services, on connections they accepted.
    for (path, inner) in [
        ("/dev/kbd0", ""),
        ("/svc/echo", ""),
        ("/boot/etc", "services.conf"),
    ] {
        let conn = open(env, path)?;
        let result = refused(conn, inner, &format!("{inner:?} on {path}"));
        close(&[conn]);
        result?;
    }
    Ok(())
}

/// Reads `/dev/kbd0` (opened as `kbd`) until xtask's `sendkey c` (KEY 0x06 down, then up) or
/// `end`.
fn key_c(env: &Env, kbd: Handle, end: u64) -> Result<(), String> {
    let port = port_create().map_err(|e| format!("port: {e:?}"))?;
    let result = (|| {
        let _ = debug_write(env.log, "ready for input after restart");
        let mut keys = Vec::new();
        while keys.len() < 2 {
            wait_async(kbd, SIG_READABLE | SIG_PEER_CLOSED, port, 1)
                .map_err(|e| format!("watch: {e:?}"))?;
            let packet = port_wait(port, end)
                .map_err(|e| format!("{e:?} waiting for sendkey c: keys {keys:x?}"))?;
            let mut events = Vec::new();
            read_events(kbd, &mut events)?;
            if packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 && events.is_empty() {
                return Err("kbd0 closed".to_string());
            }
            keys.extend(events.iter().map(|e| (e.kind, e.code, e.value)));
        }
        let want = [(input::KEY, USAGE_C, 1), (input::KEY, USAGE_C, 0)];
        ensure(keys == want, || {
            format!("unexpected keys after the restart {keys:x?}")
        })
    })();
    close(&[port]);
    result
}

fn driver_restart(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/devices")?;
    let result = (|| {
        let before = driver(&list_drivers(conn)?, "i8042")?.clone();
        let mut request = vec![0u8; HEADER_LEN + 1 + 5];
        let n = Restart { name: "i8042" }
            .encode(&mut request)
            .map_err(|s| format!("encode Restart: {}", st(s)))?;
        let mut reply = [0u8; HEADER_LEN];
        let info = call(
            conn,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline(),
        )
        .map_err(|e| format!("Restart: {e:?}"))?;
        let status = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])
            .map_or(BAD_PATH, |h| h.status);
        ensure(status == OK, || format!("Restart: {}", st(status)))?;
        // Polled every 50 ms until it runs again as a new instance.
        let end = deadline_after(RESTART_NS);
        let after = loop {
            let now = driver(&list_drivers(conn)?, "i8042")?.clone();
            if now.2 == devices::RUNNING && now.4 != before.4 {
                break now;
            }
            if clock_get() >= end {
                return Err(format!("i8042 not running again after 10 s: {now:?}"));
            }
            sleep(50 * MS);
        };
        ensure(after.3 == 1, || {
            format!("i8042 restarted with {} restarts: {after:?}", after.3)
        })?;
        let (kbd, _) = ns::open_wait(env.view, "/dev/kbd0", 0, deadline_after(RESTART_NS))
            .map_err(|s| format!("open /dev/kbd0 after the restart: {}", st(s)))?;
        let _ = debug_format(
            env.log,
            format_args!("i8042 restarted: pid {} -> {}", before.4, after.4),
        );
        let typed = key_c(env, kbd, deadline_after(INPUT_NS));
        close(&[kbd]);
        typed
    })();
    close(&[conn]);
    result
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let (Some(view), Some(job)) = (boot.take("ns"), boot.take("job")) else {
        let _ = debug_write(log, "FAILED: missing ns or job");
        return 2;
    };
    let env = Env {
        log,
        view,
        job,
        kbd: Cell::new(None),
    };
    let checks: [(&str, Check); 10] = [
        ("boot_listing", boot_listing),
        ("narrowing", narrowing),
        ("echo_call", echo_call),
        ("crashy_backoff_and_give_up", crashy_backoff_and_give_up),
        ("quota_keeper", quota_keeper),
        ("devices_list", devices_list),
        ("input", input),
        ("kbd_busy", kbd_busy),
        ("node_refused", node_refused),
        ("driver_restart", driver_restart),
    ];
    let mut failed: Vec<&str> = Vec::new();
    for (name, check) in checks {
        match check(&env) {
            Ok(()) => {
                let _ = debug_format(log, format_args!("{name} passed"));
            }
            Err(why) => {
                let _ = debug_format(log, format_args!("{name} failed: {why}"));
                failed.push(name);
            }
        }
    }
    if failed.is_empty() {
        let _ = debug_write(log, "all checks passed");
        0
    } else {
        let _ = debug_format(log, format_args!("FAILED: {}", failed.join(" ")));
        1
    }
}
