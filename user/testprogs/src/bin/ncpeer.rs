//! `ncpeer`: the other side of `nc` in its guest checks (phase 11 milestone 4, Task 12; plan
//! decision 11). A person's shell can start one `nc` and read what it prints; this has the
//! peers, and looks at every byte they get (`pattern.rs`). All of it is on loopback, which needs
//! no listen grant (invariant NET4) and no network card. A thread each:
//!
//! - **The caller** ([`call`]): tries 127.0.0.1:[`CALLED`] every [`RETRY_NS`]. Whenever
//!   something listens there (`nc -l 127.0.0.1 7000`), it sends [`HELLO`] and ends the
//!   connection.
//! - **The sink** ([`sink`]), 127.0.0.1:[`SINK`]: ends its own side at once, then takes all that
//!   comes: `nc HOST PORT <file` must send the whole file though the other side has ended.
//! - **Both ways** ([`both`]), 127.0.0.1:[`BOTH`]: sends [`BOTH_BYTES`] before it reads one
//!   byte, which is more than the connection's buffers hold either way: an `nc` that sent all
//!   its input before it read would be stuck, and so would this, which fails after [`PEER_NS`].
//!   An `nc` that read to the end before it sent is not caught: this ends its side once it has
//!   sent all.
//! - **The echo** ([`echo`]), UDP 127.0.0.1:[`ECHO`]: each datagram goes back to its sender.
//!
//! The sink and both ways log what they got once it ended: `ncpeer: sink: N bytes, all right`
//! (`ncpeer: both ways: …`). How many it had to be is for the boot's steps to say.
//!
//! It logs `ncpeer: ready` once the three servers are there, and goes on until stopped.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc/net`).
//!
//! Exit codes: 1 a failure (logged `ncpeer: FAIL <what>: <reason>`), of a connection too: only
//! the checks connect here, and they end theirs in order; 2 a bootstrap handle is missing. It
//! never exits 0: it serves until stopped.
#![no_std]
#![no_main]

extern crate alloc;

#[path = "../pattern.rs"]
mod pattern;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::convert::Infallible;

use sumi_net::{Net, NetError, Sys, TcpListener, TcpStream, UdpSocket};
use sumi_proto::net::SHUT_WRITE;
use sumi_rt::supervise::{StatusName, sleep};
use sumi_rt::{Handle, WAIT_FOREVER, bootstrap, deadline_after, debug_format, exit, spawn_thread};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long `netd`'s node may take to answer the open, and one request to it.
const ANSWER_NS: u64 = 10 * SECOND;
/// How long a connection may go without its next bytes.
const PEER_NS: u64 = 30 * SECOND;
/// How often the caller tries.
const RETRY_NS: u64 = 500 * MS;

const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
const CALLED: u16 = 7000;
const SINK: u16 = 7010;
const BOTH: u16 = 7011;
const ECHO: u16 = 7012;

const HELLO: &[u8] = b"hello from ncpeer\n";
/// `netd` keeps 32 KiB each way for a connection, and a stream between it and a program some
/// more.
const BOTH_BYTES: usize = 160 << 10;

const STACK: u64 = 64 << 10;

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

/// Logs `f` and ends the program, whichever thread it is in.
fn give_up(out: Handle, f: &Fail) -> ! {
    let _ = debug_format(out, format_args!("ncpeer: FAIL {}: {}", f.what, f.why));
    exit(1)
}

/// Sends all of `bytes`.
fn send(to: &mut TcpStream<Sys>, mut bytes: &[u8]) -> Result<(), NetError> {
    while !bytes.is_empty() {
        bytes = &bytes[to.write(bytes, deadline_after(PEER_NS))?..];
    }
    Ok(())
}

/// Tells the other side that no more comes.
fn end(of: &mut TcpStream<Sys>) -> Result<(), NetError> {
    of.shutdown(SHUT_WRITE, deadline_after(ANSWER_NS))
}

/// Reads the pattern from `from` until its end, and logs how much it was, as `name`.
fn take_all(from: &mut TcpStream<Sys>, name: &'static str, out: Handle) -> Result<(), Fail> {
    let mut buf = vec![0u8; 16 << 10];
    let mut at = 0;
    loop {
        match from.read(&mut buf, deadline_after(PEER_NS)) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(wrong) = pattern::differs(at, &buf[..n]) {
                    return Err(Fail {
                        what: name,
                        why: format!("byte {wrong} is another"),
                    });
                }
                at += n;
            }
            Err(e) => {
                return Err(Fail {
                    what: name,
                    why: format!("after {at} bytes: {e:?}"),
                });
            }
        }
    }
    let _ = debug_format(out, format_args!("ncpeer: {name}: {at} bytes, all right"));
    Ok(())
}

/// Serves the sink's connections, one after the other.
fn sink(mut listener: TcpListener<Sys>, out: Handle) -> Result<(), Fail> {
    loop {
        let (mut peer, _) = listener.accept(WAIT_FOREVER).map_err(fail("sink"))?;
        end(&mut peer).map_err(fail("sink"))?;
        take_all(&mut peer, "sink", out)?;
    }
}

/// Serves both ways' connections, one after the other.
fn both(mut listener: TcpListener<Sys>, out: Handle) -> Result<(), Fail> {
    loop {
        let (mut peer, _) = listener.accept(WAIT_FOREVER).map_err(fail("both ways"))?;
        // Made for each: the login boot measures the memory left while this waits.
        let bytes: Vec<u8> = pattern::first(BOTH_BYTES).collect();
        send(&mut peer, &bytes).map_err(fail("both ways, sending"))?;
        end(&mut peer).map_err(fail("both ways"))?;
        take_all(&mut peer, "both ways", out)?;
    }
}

/// Sends each datagram back.
fn echo(mut socket: UdpSocket<Sys>, _: Handle) -> Result<(), Fail> {
    loop {
        let d = socket.recv_from(WAIT_FOREVER).map_err(fail("echo"))?;
        socket
            .send_to(d.addr, d.port, &d.bytes, deadline_after(ANSWER_NS))
            .map_err(fail("echo"))?;
    }
}

/// The caller. That nothing listens yet is what it waits out; and what became of a connection
/// is for the `nc` on the other side to show.
fn call(net: &Net<Sys>) -> ! {
    loop {
        if let Ok(mut peer) = TcpStream::connect(net, LOOPBACK, CALLED, deadline_after(ANSWER_NS))
            && send(&mut peer, HELLO).is_ok()
            && end(&mut peer).is_ok()
        {
            // Closed only once the other side has all of it.
            while peer
                .read(&mut [0; 64], deadline_after(PEER_NS))
                .is_ok_and(|n| n > 0)
            {}
        }
        sleep(RETRY_NS);
    }
}

/// A server and what it serves, for a thread of its own.
struct Job<T> {
    serve: fn(T, Handle) -> Result<(), Fail>,
    on: T,
    out: Handle,
}

/// Runs `serve` on `on` in a thread.
fn start<T: Send>(
    serve: fn(T, Handle) -> Result<(), Fail>,
    on: T,
    out: Handle,
) -> Result<(), Fail> {
    extern "C" fn run<T>(job: usize) -> ! {
        // SAFETY: `start` made `job` with `Box::into_raw` from a `Job<T>` of this same `T`, for
        // this thread alone, which takes it back once.
        let Job { serve, on, out } = *unsafe { Box::from_raw(job as *mut Job<T>) };
        match serve(on, out) {
            Ok(()) => exit(0),
            Err(f) => give_up(out, &f),
        }
    }
    let job = Box::into_raw(Box::new(Job { serve, on, out }));
    spawn_thread(STACK, run::<T>, job as usize)
        .map(|_| ())
        .map_err(|e| Fail {
            what: "thread",
            why: format!("{e:?}"),
        })
}

fn listen(net: &Net<Sys>, port: u16) -> Result<TcpListener<Sys>, Fail> {
    let end = deadline_after(ANSWER_NS);
    let mut listener =
        TcpListener::bind(net, LOOPBACK, port, &mut None, end).map_err(fail("bind"))?;
    listener.listen(1, end).map_err(fail("listen"))?;
    Ok(listener)
}

fn run(out: Handle, view: Handle) -> Result<Infallible, Fail> {
    let net = Net::open(Sys, view, deadline_after(ANSWER_NS)).map_err(|s| Fail {
        what: "open /svc/net",
        why: StatusName(s).to_string(),
    })?;
    start(sink, listen(&net, SINK)?, out)?;
    start(both, listen(&net, BOTH)?, out)?;
    let socket = UdpSocket::bind(&net, LOOPBACK, ECHO, &mut None, deadline_after(ANSWER_NS))
        .map_err(fail("bind"))?;
    start(echo, socket, out)?;
    let _ = debug_format(out, format_args!("ncpeer: ready"));
    call(&net)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(out) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_format(out, format_args!("ncpeer: FAIL bootstrap: missing ns"));
        return 2;
    };
    let Err(f) = run(out, view);
    give_up(out, &f)
}
