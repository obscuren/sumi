//! A second app for `selftest`'s allowance checks (the services boot), in one of two modes.
//!
//! - **Opener** (`app_allowance`): started by `selftest` in a job inside its own app, with a
//!   view that keeps `/svc/echo`. It opens `/svc/echo` until an open fails (the echo
//!   service's per-app allowance, `NoMemory`) or it holds [`OPENS_MAX`], keeps every
//!   connection, and writes how many it got on `report` as a little-endian `u32`. Then it
//!   waits for `PEER_CLOSED` on `report` and exits, closing everything it held.
//! - **`admin`** (`admin_devices_per_app`; plan 7d Task 1, ruling K3): run by `tests` as the
//!   service `adminprobe` with the argument `admin`, an app of its own whose view keeps
//!   `/admin/devices`. It serves its `outgoing` (`/svc/adminprobe`): each request on a
//!   connection opens `/admin/devices` once, closes that connection again, and is answered
//!   with a bare header whose status is how the open went (`OK`, or the refusal: `NoMemory`
//!   when this app's allowance at `devd` is used up).
//!
//! Bootstrap: `debug_log`, `ns`, and `report` (opener) or `outgoing` (`admin`).
//!
//! Exit codes: 0 it reported; 1 a bootstrap handle is missing; 2 the report could not be
//! sent, or (`admin`) no port or server; 3 (`admin`) the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use sumi_proto::header::Header;
use sumi_proto::{NOT_FOUND, OK, Status, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Handle, MsgInfo, SIG_PEER_CLOSED, bootstrap, channel_write, deadline_after, debug_format,
    handle_close, ns, port_create, wait_one,
};

const ANSWER_NS: u64 = 20_000_000_000;
/// How long it keeps its connections at most while `selftest` looks (bounded, in case
/// `selftest` never closes `report`; it kills this job when it is done anyway).
const HOLD_NS: u64 = 120_000_000_000;
/// The most opens it tries: more than the echo service's 64 per app.
const OPENS_MAX: usize = 100;
/// What `admin` opens for each request.
const ADMIN: &str = "/admin/devices";

/// The `admin` mode's service: one open of [`ADMIN`] per request.
struct Probe {
    view: Handle,
}

impl Handler for Probe {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        if open.path.is_empty() {
            Ok(kind::SERVICE)
        } else {
            Err(NOT_FOUND)
        }
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for &h in handles {
            let _ = handle_close(h);
        }
        let header = Header::decode(msg).ok()?;
        let status = match ns::open(self.view, ADMIN, 0, deadline_after(ANSWER_NS)) {
            Ok((conn, _)) => {
                let _ = handle_close(conn);
                OK
            }
            Err(status) => status,
        };
        Some(Reply::status(&header, status))
    }
}

/// The `admin` mode (see the module docs).
fn probe(log: Handle, view: Handle, outgoing: Handle) -> i64 {
    let Ok(port) = port_create() else {
        return 2;
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        return 2;
    };
    server.set_log(log);
    let error = server.run(&mut Probe { view });
    let _ = debug_format(log, format_args!("port failed: {error:?}"));
    3
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.startup().args.get(1) == Some(&&b"admin"[..]) {
        let (Some(log), Some(view), Some(outgoing)) = (
            boot.take("debug_log"),
            boot.take("ns"),
            boot.take("outgoing"),
        ) else {
            return 1;
        };
        return probe(log, view, outgoing);
    }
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
