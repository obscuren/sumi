//! The `app_allowance` check's child (the services boot, `selftest`): started by `selftest` in
//! a job inside its own app, with a view that keeps `/svc/echo`. It opens `/svc/echo` until an
//! open fails (the echo service's per-app allowance, `NoMemory`) or it holds [`OPENS_MAX`],
//! keeps every connection, and writes how many it got on `report` as a little-endian `u32`.
//! Then it waits for `PEER_CLOSED` on `report` and exits, closing everything it held.
//!
//! Bootstrap: `debug_log`, `ns`, `report`.
//!
//! Exit codes: 0 it reported; 1 a bootstrap handle is missing; 2 the report could not be
//! sent.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use sumi_rt::{SIG_PEER_CLOSED, bootstrap, channel_write, deadline_after, ns, wait_one};

const ANSWER_NS: u64 = 20_000_000_000;
/// How long it keeps its connections at most while `selftest` looks (bounded, in case
/// `selftest` never closes `report`; it kills this job when it is done anyway).
const HOLD_NS: u64 = 120_000_000_000;
/// The most opens it tries: more than the echo service's 64 per app.
const OPENS_MAX: usize = 100;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(_log), Some(view), Some(report)) =
        (boot.take("debug_log"), boot.take("ns"), boot.take("report"))
    else {
        return 1;
    };
    let mut held = Vec::with_capacity(OPENS_MAX);
    while held.len() < OPENS_MAX {
        match ns::open(view, "/svc/echo", 0, deadline_after(ANSWER_NS)) {
            Ok((conn, _)) => held.push(conn),
            Err(_) => break,
        }
    }
    let count = held.len() as u32;
    if channel_write(report, &count.to_le_bytes(), &[]).is_err() {
        return 2;
    }
    // Held until `selftest` closes `report`; exiting closes them all.
    let _ = wait_one(report, SIG_PEER_CLOSED, deadline_after(HOLD_NS));
    0
}
