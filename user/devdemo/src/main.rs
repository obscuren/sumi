//! The phase 6 demo (spec §12.3), started by the services boot's `tests` supervisor with
//! `ns = /dev /svc/echo` (the shipped image's `apps` supervisor started it until that image
//! stopped carrying demo programs). It shows the phase's services working together:
//!
//! 1. Opens `/dev/blk0` with `open_wait` for up to 10 s (the driver may still be coming up),
//!    sends `GetInfo`, then reads sector 1 into an attached memory object and logs
//!    `blk0: 262144 sectors, sector 1 "EFI PART"`. Its connection is closed after.
//! 2. Calls `/svc/echo` with `ping` and logs `echo replied "ping"`.
//! 3. Exits with 0.
//!
//! It no longer reads the keyboard and mouse (plan 7c Task 4): `dispd` is their only reader
//! (invariant D7), and the screen in front gets the keys.
//!
//! Every step that fails is logged and skipped. It serves nothing (no `outgoing`).
//!
//! Bootstrap: `debug_log`, `ns`.
//!
//! Exit codes: 0 done (whatever the steps logged); 1 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};

use sumi_proto::block::{self, AttachVmo, Attached, GetInfo, Info, Io};
use sumi_proto::echo::Echo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BUSY, OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, bootstrap, call, deadline_after, debug_format, debug_write, handle_close,
    handle_duplicate, ns, rights, vmo_create, vmo_read,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long the disk (and the echo service) may take to appear.
const OPEN_NS: u64 = 10 * SECOND;
/// How long an open answered `BUSY` is tried again, and how often.
const BUSY_NS: u64 = 5 * SECOND;
const BUSY_RETRY_NS: u64 = 20 * MS;
/// How long any one answer may take.
const ANSWER_NS: u64 = 10 * SECOND;
const PAGE: u64 = 4096;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// A status, by name, for a log line.
fn st(status: Status) -> String {
    StatusName(status).to_string()
}

/// Opens `path` through `view`, waiting up to [`OPEN_NS`] for it to appear; logs a failure.
/// `BUSY` is tried again for up to [`BUSY_NS`]: `/dev/blk0` admits no reader while a writer
/// (`selftest`'s write test, in the same boot) is open or still draining (KuraFS 6J-5).
fn open(log: Handle, view: Handle, path: &str) -> Option<Handle> {
    let busy_until = deadline_after(BUSY_NS);
    loop {
        match ns::open_wait(view, path, 0, deadline_after(OPEN_NS)) {
            Ok((conn, _)) => return Some(conn),
            Err(BUSY) if sumi_rt::clock_get() < busy_until => {
                sumi_rt::supervise::sleep(BUSY_RETRY_NS);
            }
            Err(s) => {
                let _ = debug_format(log, format_args!("cannot open {path}: {}", st(s)));
                return None;
            }
        }
    }
}

/// `call` of `request` with `handles` on `conn`; the reply's bytes, in `reply`.
fn request<'a>(
    conn: Handle,
    request: &mut [u8],
    handles: &[Handle],
    reply: &'a mut [u8],
) -> Result<&'a [u8], String> {
    let info = call(
        conn,
        request,
        handles,
        reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(&reply[..(info.bytes as usize).min(reply.len())])
}

/// The status of a bare-header reply.
fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// The disk on `conn`: its sector count, and the first 8 bytes of sector 1 (read by DMA into
/// a memory object attached for it, which is detached when it is closed).
fn disk(conn: Handle) -> Result<(u64, [u8; 8]), String> {
    let mut msg = [0u8; 64];
    let mut reply = [0u8; 64];
    let n = GetInfo.encode(&mut msg).map_err(st)?;
    let info = request(conn, &mut msg[..n], &[], &mut reply)
        .and_then(|r| Info::decode(r).map_err(|_| format!("GetInfo: {}", st(status_of(r)))))?;
    let vmo = vmo_create(PAGE).map_err(|e| format!("memory object: {e:?}"))?;
    let result = (|| {
        let dup = handle_duplicate(vmo, rights::READ | rights::WRITE | rights::TRANSFER)
            .map_err(|e| format!("duplicate: {e:?}"))?;
        let n = AttachVmo.encode(&mut msg).map_err(st)?;
        let attached = request(conn, &mut msg[..n], &[dup], &mut reply);
        let id = match attached {
            Ok(r) => {
                Attached::decode(r)
                    .map_err(|_| format!("AttachVmo: {}", st(status_of(r))))?
                    .id
            }
            Err(e) => {
                // If `call` failed before its write, the duplicate is still ours. If it failed
                // after (no reply in time, or the driver closed), the duplicate moved with the
                // request: its value names nothing here any more, and the slot's generation
                // makes this close `BadHandle`, never a close of another object.
                close(&[dup]);
                return Err(format!("AttachVmo: {e}"));
            }
        };
        let io = Io {
            id,
            offset: 0,
            sector: 1,
            count: 1,
        };
        let n = io.encode(block::READ, &mut msg).map_err(st)?;
        let status = status_of(request(conn, &mut msg[..n], &[], &mut reply)?);
        if status != OK {
            return Err(format!("read sector 1: {}", st(status)));
        }
        let mut head = [0u8; 8];
        vmo_read(vmo, 0, &mut head).map_err(|e| format!("vmo_read: {e:?}"))?;
        Ok((info.sectors, head))
    })();
    close(&[vmo]);
    result
}

/// Calls `/svc/echo` with `ping`: the bytes that came back.
fn echo(conn: Handle) -> Result<String, String> {
    let mut msg = [0u8; HEADER_LEN + 4 + 4];
    let n = Echo { bytes: b"ping" }.encode(&mut msg).map_err(st)?;
    let mut reply = [0u8; 64];
    let r = request(conn, &mut msg[..n], &[], &mut reply)?;
    let back = Echo::decode(r).map_err(|_| format!("Echo: {}", st(status_of(r))))?;
    core::str::from_utf8(back.bytes)
        .map(String::from)
        .map_err(|_| format!("Echo: not text: {:x?}", back.bytes))
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_write(log, "no ns");
        return 1;
    };
    if let Some(blk) = open(log, view, "/dev/blk0") {
        let _ = match disk(blk) {
            Ok((sectors, head)) => {
                let text: String = head
                    .iter()
                    .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' })
                    .collect();
                debug_format(
                    log,
                    format_args!("blk0: {sectors} sectors, sector 1 \"{text}\""),
                )
            }
            Err(e) => debug_format(log, format_args!("blk0: {e}")),
        };
        close(&[blk]);
    }
    if let Some(conn) = open(log, view, "/svc/echo") {
        let _ = match echo(conn) {
            Ok(back) => debug_format(log, format_args!("echo replied \"{back}\"")),
            Err(e) => debug_format(log, format_args!("echo: {e}")),
        };
        close(&[conn]);
    }
    0
}
