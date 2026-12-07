//! The narrowing check's child (the services boot, `selftest`'s `narrowing`): started by
//! `selftest` with a view that keeps only `/svc/echo`. It opens `/boot`, `/dev` and
//! `/svc/../boot`, and makes an `Echo` round trip through `/svc/echo`, and reports what it saw
//! over `report` as one message: the three open statuses (`i32`, little-endian) and a byte, 1
//! if the echo came back intact.
//!
//! Bootstrap: `debug_log`, `ns`, `report`.
//!
//! Exit codes: 0 it reported; 1 a bootstrap handle is missing; 2 the report could not be
//! sent.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use sumi_proto::echo::Echo;
use sumi_proto::header::HEADER_LEN;
use sumi_proto::{OK, Status};
use sumi_rt::{Handle, bootstrap, call, channel_write, deadline_after, handle_close, ns};

const ANSWER_NS: u64 = 20_000_000_000;
const PAYLOAD: &[u8] = b"narrowed but reachable";

/// The status of opening `path` (`OK` if it opened; the connection is closed).
fn open_status(view: Handle, path: &str) -> Status {
    match ns::open(view, path, 0, deadline_after(ANSWER_NS)) {
        Ok((conn, _)) => {
            let _ = handle_close(conn);
            OK
        }
        Err(status) => status,
    }
}

/// Whether an `Echo` through `/svc/echo` comes back intact.
fn echo(view: Handle) -> bool {
    let Ok((conn, _)) = ns::open(view, "/svc/echo", 0, deadline_after(ANSWER_NS)) else {
        return false;
    };
    let mut request = vec![0u8; HEADER_LEN + 4 + PAYLOAD.len()];
    let mut reply = vec![0u8; HEADER_LEN + 4 + PAYLOAD.len()];
    let ok = Echo { bytes: PAYLOAD }.encode(&mut request).is_ok_and(|n| {
        call(
            conn,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline_after(ANSWER_NS),
        )
        .is_ok_and(|info| {
            Echo::decode(&reply[..info.bytes as usize]).is_ok_and(|e| e.bytes == PAYLOAD)
        })
    });
    let _ = handle_close(conn);
    ok
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(_log), Some(view), Some(report)) =
        (boot.take("debug_log"), boot.take("ns"), boot.take("report"))
    else {
        return 1;
    };
    let mut out: Vec<u8> = Vec::new();
    for path in ["/boot", "/dev", "/svc/../boot"] {
        out.extend_from_slice(&open_status(view, path).to_le_bytes());
    }
    out.push(u8::from(echo(view)));
    if channel_write(report, &out, &[]).is_err() {
        return 2;
    }
    0
}
