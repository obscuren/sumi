//! `httpfake`: a web server inside the guest, for the guest checks of `fetch` and `nc` (phase 11
//! milestone 4, Task 12; plan decision 11), on TCP 127.0.0.1:80: loopback needs no listen grant
//! (invariant NET4). It needs no network card, so it serves both architectures; on x86 the
//! login boot also reaches the host's server, which has the same pages.
//!
//! What it answers is `pages.rs`. One connection at a time, one request on each: it sends the
//! answer, ends its side, and waits up to [`LEAVE_NS`] until the other side ends too, so that
//! nothing it sent is lost to a connection that closed at once. A connection that ends without
//! a request (`nc -z`) is no failure, and neither is a client that leaves in the middle.
//!
//! It logs `httpfake: ready` once it listens, one line for each request (`httpfake: GET
//! /page`), and serves until `netd` goes.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc/net`).
//!
//! Exit codes: 1 a failure (logged `httpfake: FAIL <what>: <reason>`); 2 a bootstrap handle is
//! missing. It never exits 0: it serves until stopped.
#![no_std]
#![no_main]

extern crate alloc;

#[path = "../pages.rs"]
mod pages;
#[path = "../pattern.rs"]
mod pattern;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pages::{Request, Then, answer, request};
use sumi_net::{Net, NetError, Sys, TcpListener, TcpStream};
use sumi_proto::net::SHUT_WRITE;
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, WAIT_FOREVER, bootstrap, deadline_after, debug_format};

const SECOND: u64 = 1_000_000_000;
/// How long `netd`'s node may take to answer the open, and one request to it.
const ANSWER_NS: u64 = 10 * SECOND;
/// How long a client may take to send its request, or to take the answer.
const CLIENT_NS: u64 = 15 * SECOND;
/// How long a client may stay once it was answered. Longer than any `fetch -T` of the checks:
/// after `/silent`, it is the client that must give up.
const LEAVE_NS: u64 = 30 * SECOND;

const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
const PORT: u16 = 80;

/// A failure: what was being done and why.
struct Fail {
    what: &'static str,
    why: String,
}

fn fail(what: &'static str) -> impl FnOnce(NetError) -> Fail {
    move |e| Fail {
        what,
        why: format!("{e:?}"),
    }
}

/// Reads one request from `client` and answers it. An error is the connection's, or the
/// client's for leaving.
fn serve(client: &mut TcpStream<Sys>, out: Handle) -> Result<(), NetError> {
    let end = deadline_after(CLIENT_NS);
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    let reply = loop {
        match request(&got) {
            Request::Get(path, _) => {
                let _ = debug_format(out, format_args!("httpfake: GET {path}"));
                break answer(path);
            }
            Request::Bad => {
                let _ = debug_format(out, format_args!("httpfake: a bad request"));
                return Ok(());
            }
            Request::Partial => match client.read(&mut buf, end)? {
                0 => return Ok(()),
                n => got.extend_from_slice(&buf[..n]),
            },
        }
    };
    let mut rest = reply.bytes.as_slice();
    while !rest.is_empty() {
        rest = &rest[client.write(rest, end)?..];
    }
    let end = deadline_after(LEAVE_NS);
    if reply.then != Then::Silence {
        client.shutdown(SHUT_WRITE, end)?;
    }
    while client.read(&mut buf, end)? > 0 {}
    Ok(())
}

fn run(out: Handle, view: Handle) -> Result<(), Fail> {
    let net = Net::open(Sys, view, deadline_after(ANSWER_NS)).map_err(|s| Fail {
        what: "open /svc/net",
        why: StatusName(s).to_string(),
    })?;
    let end = deadline_after(ANSWER_NS);
    let mut listener =
        TcpListener::bind(&net, LOOPBACK, PORT, &mut None, end).map_err(fail("bind"))?;
    listener.listen(8, end).map_err(fail("listen"))?;
    let _ = debug_format(out, format_args!("httpfake: ready"));
    loop {
        let (mut client, _) = listener.accept(WAIT_FOREVER).map_err(fail("accept"))?;
        // A client that is gone is served no more; the next one is.
        let _ = serve(&mut client, out);
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(out) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_format(out, format_args!("httpfake: FAIL bootstrap: missing ns"));
        return 2;
    };
    match run(out, view) {
        Ok(()) => 0,
        Err(Fail { what, why }) => {
            let _ = debug_format(out, format_args!("httpfake: FAIL {what}: {why}"));
            1
        }
    }
}
