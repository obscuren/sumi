//! A stand-in for init's `/boot` server, run by the kernel test `ns_end_to_end` as `nsd`'s
//! `boot` node: serves the file `hello` (`Stat`: 5 bytes, a file) and its own directory
//! (`""`) on `outgoing` through `sumi_rt::serve::Server`. Never exits on its own.
//!
//! It records the `on_behalf_of` the server handed it with each open, and answers [`WHO`]
//! (a test-only request) on a connection with it: the header, then a byte (1: there was
//! one) and its pid (8 bytes, little-endian). `ns_rules` uses it to check the server's trust
//! gate (review fix round 1).
//!
//! Bootstrap: `debug_log`, `outgoing` (the server end of `nsd`'s `boot` connection).
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;

use sumi_proto::file::{Stat, StatReply};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNSUPPORTED, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{Handle, MsgInfo, bootstrap, debug_format, handle_close, port_create};

/// The size `hello`'s `Stat` reports.
const HELLO_SIZE: u64 = 5;
/// A test-only request: who did the server say this connection was opened for?
const WHO: u32 = 0x7f01;

struct Boot {
    /// The pid of the `on_behalf_of` each open connection came with, if any.
    opened_for: BTreeMap<u64, Option<u64>>,
}

impl Handler for Boot {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let kind = match open.path {
            "hello" => kind::FILE,
            "" => kind::DIR,
            _ => return Err(NOT_FOUND),
        };
        self.opened_for
            .insert(open.conn, open.on_behalf_of.map(|s| s.pid));
        Ok(kind)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for &h in handles {
            let _ = handle_close(h);
        }
        let Ok(header) = Header::decode(msg) else {
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        if header.ordinal == WHO {
            let who = self.opened_for.get(&conn).copied().flatten();
            let Reply { mut bytes, .. } = Reply::status(&header, OK);
            bytes.push(u8::from(who.is_some()));
            bytes.extend_from_slice(&who.unwrap_or(0).to_le_bytes());
            return Some(Reply {
                bytes,
                handles: vec![],
            });
        }
        if Stat::decode(msg).is_err() {
            return Some(Reply::status(&header, UNSUPPORTED));
        }
        let mut bytes = vec![0u8; StatReply::LEN];
        let reply = StatReply {
            size: HELLO_SIZE,
            kind: kind::FILE,
            ..StatReply::default()
        };
        let n = reply.encode(&mut bytes).ok()?;
        bytes.truncate(n);
        set_txid(&mut bytes, header.txid).ok()?;
        Some(Reply {
            bytes,
            handles: vec![],
        })
    }

    fn closed(&mut self, conn: u64) {
        self.opened_for.remove(&conn);
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(outgoing)) = (boot.take("debug_log"), boot.take("outgoing")) else {
        return 1;
    };
    let Ok(port) = port_create() else {
        return 2;
    };
    let Ok(server) = Server::new(port, outgoing) else {
        return 2;
    };
    let mut handler = Boot {
        opened_for: BTreeMap::new(),
    };
    let error = server.run(&mut handler);
    let _ = debug_format(log, format_args!("port failed: {error:?}"));
    3
}
