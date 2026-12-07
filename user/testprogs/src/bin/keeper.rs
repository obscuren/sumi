//! The test keeper (spec §15.3, `selftest` only): keeps a client's bytes in memory charged to
//! the client's quota. Serves its `outgoing` (`/svc/keeper`); on a connection:
//! - `Keep { bytes }` + a quota: copies the bytes into a memory object created against that
//!   quota (closed once used) and keeps it for the connection; a bare status reply
//!   (`NoMemory`'s if the quota is too small).
//! - `HowMuch`: the pages it keeps for this connection.
//!
//! When a connection closes, everything kept for it is dropped, so the client's quota is
//! used no more.
//!
//! Bootstrap: `debug_log`, `outgoing`.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::keeper::{HOW_MUCH, HowMuch, HowMuchReply, KEEP, Keep};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Handle, MsgInfo, bootstrap, debug_format, handle_close, port_create, vmo_create_charged,
    vmo_write,
};

const PAGE: u64 = 4096;

/// What it keeps for each connection: memory objects and their pages.
struct Keeper {
    kept: BTreeMap<u64, Vec<(Handle, u64)>>,
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

impl Keeper {
    fn keep(&mut self, conn: u64, bytes: &[u8], handles: &[Handle]) -> Status {
        let &[quota] = handles else {
            close(handles);
            return BAD_MESSAGE;
        };
        let size = (bytes.len() as u64).max(1);
        let vmo = vmo_create_charged(quota, size);
        close(&[quota]);
        let vmo = match vmo {
            Ok(v) => v,
            Err(e) => return from_error(e),
        };
        if let Err(e) = vmo_write(vmo, 0, bytes) {
            close(&[vmo]);
            return from_error(e);
        }
        self.kept
            .entry(conn)
            .or_default()
            .push((vmo, size.div_ceil(PAGE)));
        OK
    }
}

impl Handler for Keeper {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        if open.path.is_empty() {
            Ok(kind::SERVICE)
        } else {
            Err(NOT_FOUND)
        }
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        let header = Header::decode(msg).unwrap_or(Header::new(0));
        let reply = match header.ordinal {
            KEEP => match Keep::decode(msg) {
                Ok(keep) => Reply::status(&header, self.keep(conn, keep.bytes, handles)),
                Err(status) => {
                    close(handles);
                    Reply::status(&header, status)
                }
            },
            HOW_MUCH if HowMuch::decode(msg).is_ok() => {
                close(handles);
                let pages = self
                    .kept
                    .get(&conn)
                    .map_or(0, |k| k.iter().map(|&(_, p)| p).sum());
                let mut bytes = vec![0u8; HEADER_LEN + 8];
                let n = HowMuchReply { pages }.encode(&mut bytes).ok()?;
                bytes.truncate(n);
                set_txid(&mut bytes, header.txid).ok()?;
                Reply {
                    bytes,
                    handles: Vec::new(),
                }
            }
            _ => {
                close(handles);
                Reply::status(&header, UNSUPPORTED)
            }
        };
        Some(reply)
    }

    fn closed(&mut self, conn: u64) {
        for (vmo, _) in self.kept.remove(&conn).unwrap_or_default() {
            let _ = handle_close(vmo);
        }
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
    let Ok(mut server) = Server::new(port, outgoing) else {
        return 2;
    };
    server.set_log(log);
    let mut keeper = Keeper {
        kept: BTreeMap::new(),
    };
    let error = server.run(&mut keeper);
    let _ = debug_format(log, format_args!("port failed: {error:?}"));
    3
}
