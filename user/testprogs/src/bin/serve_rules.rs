//! What `serve::Server` does before and after its handler (phase 7.6 Task 7; ktest
//! `serve_rules`), in ring 3 over channels this program holds both ends of: it plays the
//! server and its clients at once, and drives [`Server::dispatch`] by hand.
//!
//! - **Write flags** (checks 1-12): an open that asks for `WRITE`, `CREATE`, `EXCLUSIVE` or
//!   `TRUNCATE` (each alone, and all together, with and without `NODE`) of a handler with the
//!   default flags is answered `ACCESS_DENIED`, and the handler never sees the open. An open
//!   with no write flag, or only `NODE | DIRECTORY`, reaches it. A handler that declares
//!   `open_flags` gets what it declares, and only that.
//! - **Wipe** (checks 20-24): the bytes a handler is given (`request`'s `msg`) read zero once
//!   `dispatch` has returned (the handler keeps the pointer and length and the test reads them
//!   back), though they were not zero while the handler held them.
//!
//! Bootstrap: `debug_log`. Exit codes: the number of the first check that failed, 1 a
//! bootstrap handle is missing, 2 no port, channel or server. On success it logs
//! `serve_rules: all checks passed`.
#![no_std]
#![no_main]

use sumi_abi::Error;
use sumi_proto::dir::{self, ON_OPEN, OnOpen, Open};
use sumi_proto::echo::Echo;
use sumi_proto::header::Header;
use sumi_proto::{OK, Status, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Handle, MsgInfo, bootstrap, channel_create, channel_read, channel_write, deadline_after,
    debug_format, port_create, port_wait,
};

const ANSWER_NS: u64 = 10_000_000_000;
const DENIED: Status = from_error(Error::AccessDenied);

/// A handler that counts the opens it sees, and keeps where its last request's bytes were.
struct Probe {
    /// What `open_flags` says.
    flags: u32,
    opens: u32,
    seen: Option<(usize, usize)>,
    /// The sum of the request's bytes while the handler held them.
    sum: u32,
}

impl Handler for Probe {
    fn open_flags(&self) -> u32 {
        self.flags
    }

    fn open(&mut self, _: &OpenRequest<'_>) -> Result<u32, Status> {
        self.opens += 1;
        Ok(kind::SERVICE)
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, _: &[Handle]) -> Option<Reply> {
        self.seen = Some((msg.as_ptr() as usize, msg.len()));
        self.sum = msg.iter().map(|&b| u32::from(b)).sum();
        None
    }
}

/// The server's `outgoing` client end, its port, and the server.
struct Rig {
    port: Handle,
    client_out: Handle,
    server: Server,
}

impl Rig {
    /// Dispatches the next packet.
    fn pump(&mut self, handler: &mut Probe) -> Option<()> {
        let packet = port_wait(self.port, deadline_after(ANSWER_NS)).ok()?;
        self.server.dispatch(&packet, handler);
        Some(())
    }

    /// Opens `""` with `flags` on `outgoing`; the `OnOpen` status and the client's end of the
    /// connection (`None` if the answer did not come).
    fn open(&mut self, handler: &mut Probe, flags: u32) -> Option<(Status, Handle)> {
        let (client, server_end) = channel_create().ok()?;
        let mut buf = [0u8; 128];
        let n = Open {
            flags,
            mode: 0o644,
            path: "",
            on_behalf_of: None,
        }
        .encode(&mut buf)
        .ok()?;
        channel_write(self.client_out, &buf[..n], &[server_end]).ok()?;
        self.pump(handler)?;
        let mut reply = [0u8; 64];
        let mut info = MsgInfo::default();
        channel_read(client, &mut reply, &mut [], &mut info).ok()?;
        let header = Header::decode(&reply[..info.bytes as usize]).ok()?;
        if header.ordinal != ON_OPEN {
            return None;
        }
        let on_open = OnOpen::decode(&reply[..info.bytes as usize]).ok()?;
        Some((on_open.status, client))
    }
}

fn check(ok: bool, number: i64) -> Result<(), i64> {
    if ok { Ok(()) } else { Err(number) }
}

fn rules(log: Handle) -> Result<(), i64> {
    let port = port_create().map_err(|_| 2)?;
    let (client_out, server_out) = channel_create().map_err(|_| 2)?;
    let server = Server::new(port, server_out).map_err(|_| 2)?;
    let mut rig = Rig {
        port,
        client_out,
        server,
    };
    let mut plain = Probe {
        flags: dir::NODE | dir::DIRECTORY,
        opens: 0,
        seen: None,
        sum: 0,
    };

    // Each write flag alone, then all together, with and without NODE: refused, and the
    // handler never sees the open.
    let mut number = 1;
    for flags in [
        dir::WRITE,
        dir::CREATE,
        dir::EXCLUSIVE,
        dir::TRUNCATE,
        dir::WRITE_FLAGS,
        dir::NODE | dir::WRITE,
        dir::NODE | dir::CREATE | dir::EXCLUSIVE,
        dir::DIRECTORY | dir::TRUNCATE | dir::WRITE,
    ] {
        let answer = rig.open(&mut plain, flags).map(|(status, _)| status);
        check(answer == Some(DENIED), number)?;
        number += 1;
    }
    check(plain.opens == 0, 9)?;
    // No write flag: the handler is asked, and accepts.
    let kept = match rig.open(&mut plain, 0) {
        Some((OK, conn)) => Some(conn),
        _ => None,
    };
    check(kept.is_some() && plain.opens == 1, 10)?;
    let answer = rig.open(&mut plain, dir::NODE).map(|(status, _)| status);
    check(answer == Some(OK) && plain.opens == 2, 11)?;
    let answer = rig
        .open(&mut plain, dir::NODE | dir::DIRECTORY)
        .map(|(status, _)| status);
    check(answer == Some(OK) && plain.opens == 3, 12)?;

    // A handler that honours WRITE and TRUNCATE gets those, and is refused the others.
    let mut writer = Probe {
        flags: dir::NODE | dir::DIRECTORY | dir::WRITE | dir::TRUNCATE,
        opens: 0,
        seen: None,
        sum: 0,
    };
    let answer = rig
        .open(&mut writer, dir::WRITE | dir::TRUNCATE)
        .map(|(status, _)| status);
    check(answer == Some(OK) && writer.opens == 1, 13)?;
    let answer = rig
        .open(&mut writer, dir::WRITE | dir::CREATE)
        .map(|(status, _)| status);
    check(answer == Some(DENIED) && writer.opens == 1, 14)?;
    let answer = rig
        .open(&mut writer, dir::EXCLUSIVE)
        .map(|(status, _)| status);
    check(answer == Some(DENIED) && writer.opens == 1, 15)?;

    // The bytes a handler is given read zero after the dispatch.
    let conn = kept.ok_or(20)?;
    let mut buf = [0u8; 128];
    let secret = [0xA5u8; 48];
    let n = Echo { bytes: &secret }.encode(&mut buf).map_err(|_| 20)?;
    channel_write(conn, &buf[..n], &[]).map_err(|_| 20)?;
    rig.pump(&mut plain).ok_or(21)?;
    let (ptr, len) = plain.seen.ok_or(22)?;
    check(len == n && plain.sum >= 48 * 0xA5, 23)?;
    let mut left = 0u32;
    for at in 0..len {
        // SAFETY: the server's buffer lives as long as the server, and `request`'s `msg` was
        // a prefix of it; the handler kept only its address.
        left += u32::from(unsafe { core::ptr::read_volatile((ptr + at) as *const u8) });
    }
    check(left == 0, 24)?;
    // Every message read before it was wiped too: the start of the buffer holds nothing.
    let mut sum = 0u32;
    for at in 0..256 {
        // SAFETY: as above; the buffer holds `MSG_MAX_BYTES`.
        sum += u32::from(unsafe { core::ptr::read_volatile((ptr + at) as *const u8) });
    }
    check(sum == 0, 25)?;
    let _ = debug_format(log, format_args!("serve_rules: all checks passed"));
    Ok(())
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    match rules(log) {
        Ok(()) => 0,
        Err(number) => {
            let _ = debug_format(log, format_args!("serve_rules: check {number} failed"));
            number
        }
    }
}
