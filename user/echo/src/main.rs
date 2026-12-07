//! The echo service: serves its `outgoing` (published at `/svc/echo`) through
//! `sumi_rt::serve::Server`. `Open("")` gives a connection that answers each `Echo` with the
//! same bytes; any other request is `UNSUPPORTED`, and what does not decode `BAD_MESSAGE`.
//!
//! Bootstrap: `debug_log`, `outgoing`.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use sumi_proto::echo::{ECHO, Echo};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, Status, UNSUPPORTED, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{Handle, MsgInfo, bootstrap, debug_format, handle_close, port_create};

struct EchoService;

impl Handler for EchoService {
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
        let header = Header::decode(msg).unwrap_or(Header::new(0));
        let bytes = match (header.ordinal, Echo::decode(msg)) {
            (ECHO, Ok(echo)) => {
                let mut out = vec![0u8; HEADER_LEN + 4 + echo.bytes.len()];
                match echo.encode(&mut out) {
                    Ok(n) => {
                        out.truncate(n);
                        let _ = set_txid(&mut out, header.txid);
                        out
                    }
                    Err(status) => status_reply(&header, status),
                }
            }
            (ECHO, Err(status)) => status_reply(&header, status),
            _ if msg.len() < HEADER_LEN => status_reply(&header, BAD_MESSAGE),
            _ => status_reply(&header, UNSUPPORTED),
        };
        Some(Reply {
            bytes,
            handles: Vec::new(),
        })
    }
}

fn status_reply(header: &Header, status: Status) -> Vec<u8> {
    Reply::status(header, status).bytes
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
    let error = server.run(&mut EchoService);
    let _ = debug_format(log, format_args!("port failed: {error:?}"));
    3
}
