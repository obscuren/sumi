//! A stand-in for init's `/boot` server, run by the kernel test `ns_end_to_end` as `ma`'s
//! `boot` node: serves the file `hello` (`Stat`: 5 bytes, a file) and its own directory
//! (`""`) on `outgoing` through `sumi_rt::serve::Server`. Never exits on its own.
//!
//! Bootstrap: `debug_log`, `outgoing` (the server end of `ma`'s `boot` connection).
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or server.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;

use sumi_proto::file::{Stat, StatReply};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, Status, UNSUPPORTED, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{Handle, MsgInfo, bootstrap, handle_close, port_create};

/// The size `hello`'s `Stat` reports.
const HELLO_SIZE: u64 = 5;

struct Boot;

impl Handler for Boot {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        match open.path {
            "hello" => Ok(kind::FILE),
            "" => Ok(kind::DIR),
            _ => Err(NOT_FOUND),
        }
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for &h in handles {
            let _ = handle_close(h);
        }
        let Ok(header) = Header::decode(msg) else {
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        if Stat::decode(msg).is_err() {
            return Some(Reply::status(&header, UNSUPPORTED));
        }
        let mut bytes = vec![0u8; 32];
        let reply = StatReply {
            size: HELLO_SIZE,
            kind: kind::FILE,
        };
        let n = reply.encode(&mut bytes).ok()?;
        bytes.truncate(n);
        set_txid(&mut bytes, header.txid).ok()?;
        Some(Reply {
            bytes,
            handles: vec![],
        })
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(_log), Some(outgoing)) = (boot.take("debug_log"), boot.take("outgoing")) else {
        return 1;
    };
    let Ok(port) = port_create() else {
        return 2;
    };
    let Ok(server) = Server::new(port, outgoing) else {
        return 2;
    };
    server.run(&mut Boot)
}
