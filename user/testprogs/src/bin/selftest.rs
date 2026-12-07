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

use sumi_proto::echo::Echo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::keeper::Keep;
use sumi_proto::{BAD_PATH, NOT_FOUND, OK, Status, UNAVAILABLE, from_error, kind};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, JobLimits, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED,
    STATUS_EXITED, bootstrap, call, channel_create, channel_read, clock_get, deadline_after,
    debug_format, debug_write, file, handle_close, handle_duplicate, job_create, job_kill, ns,
    process_status, quota_create, quota_used, rights, spawn, timer_create, timer_set, vmo_read,
    wait_one,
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

/// What a check needs.
struct Env {
    log: Handle,
    view: Handle,
    job: Handle,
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
    let env = Env { log, view, job };
    let checks: [(&str, Check); 5] = [
        ("boot_listing", boot_listing),
        ("narrowing", narrowing),
        ("echo_call", echo_call),
        ("crashy_backoff_and_give_up", crashy_backoff_and_give_up),
        ("quota_keeper", quota_keeper),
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
