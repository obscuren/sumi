//! `stdnet`: the guest check of `std::net` (phase 11 milestone 5 plan, Task 4). The login boot
//! runs it twice (`user/testconf/login-system.conf`), and every boot of the login image starts
//! it, but only the login boot checks its lines.
//!
//! It uses `std` as any program does; only `granted_bind` and `bind_refused` also look at
//! `std::os::sumi::startup::names`. It logs `stdnet: <case> ok` for each case, in the order of
//! [`CASES`], then `stdnet: done`, and exits 0. The first case that does not hold is
//! `stdnet: FAIL <case>: <why>`, and it exits 1.
//!
//! **No case hangs, and none depends on being fast.** Each runs in a thread of its own and has
//! [`CASE_WAIT`] to end; the connections and datagram sockets of most wait at most [`STEP_WAIT`]
//! at a time, so that what went wrong is usually named. A case says why it failed before xtask
//! gives up on a boot that logs nothing (`QUIET` in `xtask/src/qemu.rs`, 60 s). The machine may
//! be emulated and busy: nothing is said to be too slow before those limits.
//!
//! As `stdnet`, with `/boot /svc/net /svc/dns` in its view and `net_listen = tcp:7072`:
//!
//! - `tcp_loopback`: 64 KiB each way between a client and a server in a thread; the addresses
//!   each side sees; the end of input when the client goes.
//! - `try_clone_both_ways`: 256 KiB through an echo server, written to a connection while a
//!   thread reads its clone; the clone goes on once the original is dropped.
//! - `write_vectored`: one call sends every buffer it was given, not only the first; after
//!   `shutdown(Write)` it is `BrokenPipe`.
//! - `shutdown_ends_a_read`: the peer's `shutdown(Write)` is the end of input, and the other
//!   direction goes on. `shutdown` in one thread ends another's `read` (no more input) and
//!   `write` (`BrokenPipe`), also when the peer never reads.
//! - `read_timeout`: a `read` with nothing to read is `TimedOut`, not before its time, and the
//!   connection still works; a timeout of zero is `InvalidInput`.
//! - `peek`: it leaves the bytes to the next `peek` and `read`, and sees the end of input.
//! - `nonblocking_accept`: `WouldBlock` with no connection; a loop that polls gets every one;
//!   the connections themselves block until told not to.
//! - `options`: `nodelay`, `ttl` and the timeouts of a connection, which its clone shares; the
//!   `ttl` of a listener, which the connections it accepts then have. It checks that `netd` takes
//!   each option and what `std` then says of it, not the packets.
//! - `refused`: a port nobody listens on is `ConnectionRefused`.
//! - `bind_refused` (invariant NET4): 0.0.0.0:7073 is `PermissionDenied`, and so is UDP on
//!   0.0.0.0:7072, for which the grant shown is of the wrong protocol. The grant is still there.
//! - `granted_bind` (NET4): a plain `bind` of 0.0.0.0:7072 finds the grant, and a connection to
//!   10.0.2.15 gets through. The grant is put back: the port can be bound again once the
//!   listener is gone. Two threads that bind at once both find it: one gets the port and the
//!   other is told that it is taken, never that it may not.
//! - `udp`: datagrams both ways; `peer_addr` and `send` with no peer are `NotConnected`;
//!   `connect`, after which another's datagrams are not received; `peek_from`; a receive that
//!   cuts its datagram; a non-blocking `send_to`, whose datagram comes once.
//! - `udp_two_threads`: a thread sends and another receives on one socket: 200 datagrams go out
//!   and each comes back once.
//! - `lookup`: `localhost`; `echo.test`, from `/etc/hosts`; `nx.test`, which `dnsfake` says there
//!   is none of, is `NotFound`.
//! - `ipv6_unsupported`: `Unsupported`, and a list of addresses goes on to the IPv4 one.
//! - `page`: `GET /page` from `httpfake` on 127.0.0.1:80, its body read by its length. Not from
//!   the host's server: every connection of the guest to it is one stream, which `fetch` uses.
//!
//! As `stdnet-nonet`, with the argument `nonet` and only `/boot` in its view:
//!
//! - `no_network`: a TCP `connect` and `bind` and a UDP `bind` are `NetworkDown`.
//!
//! Three waits are for others that may still be starting, each at most [`START_WAIT`]:
//! `granted_bind`'s connection for `net0`'s lease, `nx.test` for `dnsd`'s server, and `page` for
//! `httpfake`. A machine without a network card fails at `granted_bind`: those xtask starts
//! have one.

#![feature(sumi_ext)]

use std::io::{self, BufRead, BufReader, ErrorKind, IoSlice, Read, Write};
use std::net::{
    Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket,
};
use std::panic;
use std::process::{self, ExitCode};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Barrier};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long a case may take. Less than xtask lets a boot be silent (60 s): nothing else may be
/// logged while the login boot waits for this program, and the reason must still come.
const CASE_WAIT: Duration = Duration::from_secs(50);
/// How long a connect, or one read or write of a socket, may wait where the case expects it to
/// end. Short enough that a case that waited [`START_WAIT`] first still names the step after it.
const STEP_WAIT: Duration = Duration::from_secs(10);
/// How long another service, or `net0`'s lease, is waited for. Enough: a login boot has been seen
/// to have its lease 1.1 s (aarch64) and 4.5 s (x86) after its start, nine cases run before the
/// first of these waits, and `dnscheck` gives `dnsd` 20 s. The last try begins by then, and may
/// take [`STEP_WAIT`], or for a lookup the 12 s `std` gives it: both end before [`CASE_WAIT`].
const START_WAIT: Duration = Duration::from_secs(25);
/// How long between two tries of something that is not there yet.
const RETRY: Duration = Duration::from_millis(250);
/// How long a thread gets to reach the call that another is to end. The call must end also if
/// the thread was slower and comes to it later.
const HEAD_START: Duration = Duration::from_millis(300);

/// The port of the service's `net_listen` grant.
const GRANTED_PORT: u16 = 7072;
/// A port with no grant, which nobody ever listens on.
const UNGRANTED_PORT: u16 = 7073;
/// The start handle that is the grant.
const GRANT: &str = "net_listen";
/// The address QEMU's DHCP server gives `net0`.
const OWN: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
/// `echo.test` in the login disk's `/etc/hosts`.
const ECHO: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 100);
/// `httpfake`'s port and its page `/page`.
const HTTP_PORT: u16 = 80;
const PAGE: &str = "sumi fetch ok\n";

type Outcome<T = ()> = Result<T, String>;
type Case = fn() -> Outcome;

const CASES: &[(&str, Case)] = &[
    ("tcp_loopback", tcp_loopback),
    ("try_clone_both_ways", try_clone_both_ways),
    ("write_vectored", write_vectored),
    ("shutdown_ends_a_read", shutdown_ends_a_read),
    ("read_timeout", read_timeout),
    ("peek", peek),
    ("nonblocking_accept", nonblocking_accept),
    ("options", options),
    ("refused", refused),
    ("bind_refused", bind_refused),
    ("granted_bind", granted_bind),
    ("udp", udp),
    ("udp_two_threads", udp_two_threads),
    ("lookup", lookup),
    ("ipv6_unsupported", ipv6_unsupported),
    ("page", page),
];

const NONET_CASES: &[(&str, Case)] = &[("no_network", no_network)];

fn main() -> ExitCode {
    let held = match std::env::args().nth(1).as_deref() {
        None => run(CASES),
        Some("nonet") => return exit(run(NONET_CASES)),
        Some(other) => {
            println!("stdnet: FAIL arguments: {other:?} is not nonet");
            false
        }
    };
    if held {
        println!("stdnet: done");
    }
    exit(held)
}

fn exit(held: bool) -> ExitCode {
    if held {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs `cases` in order, each in a thread, until one fails: whether all held. The threads of a
/// failed case may still wait for something; they end with the process.
fn run(cases: &'static [(&'static str, Case)]) -> bool {
    for &(name, case) in cases {
        // A panic, in any thread of the case, ends this program at once (`panic = "abort"`).
        // `std`'s own message would reach the log too, but without the case's name, and not as
        // the line that every other failure is.
        panic::set_hook(Box::new(move |info| {
            let why = info.payload_as_str().unwrap_or("no reason");
            let at = info.location().map_or("?".to_string(), |at| at.to_string());
            println!("stdnet: FAIL {name}: the case panicked at {at}: {why}");
            process::exit(1);
        }));
        let (tell, told) = mpsc::channel();
        let outcome = spawn(move || {
            // Nobody listens any more if the case came too late.
            let _ = tell.send(case());
        })
        .and_then(|_| {
            told.recv_timeout(CASE_WAIT).unwrap_or_else(|e| {
                Err(match e {
                    RecvTimeoutError::Timeout => {
                        format!("not done after {} s", CASE_WAIT.as_secs())
                    }
                    RecvTimeoutError::Disconnected => "the case ended with no outcome".to_string(),
                })
            })
        });
        match outcome {
            Ok(()) => println!("stdnet: {name} ok"),
            Err(why) => {
                println!("stdnet: FAIL {name}: {why}");
                return false;
            }
        }
    }
    true
}

/// Says what was being done when an error came.
trait Doing<T> {
    fn doing(self, what: &str) -> Outcome<T>;
}

impl<T> Doing<T> for io::Result<T> {
    fn doing(self, what: &str) -> Outcome<T> {
        self.map_err(|e| format!("{what}: {:?}: {e}", e.kind()))
    }
}

/// Checks that `got`, the answer to `what`, is an error of the kind `want`.
fn fails_as<T>(what: &str, got: io::Result<T>, want: ErrorKind) -> Outcome {
    match got {
        Err(e) if e.kind() == want => Ok(()),
        Err(e) => Err(format!("{what}: {:?}, not {want:?}: {e}", e.kind())),
        Ok(_) => Err(format!("{what}: no error, not {want:?}")),
    }
}

fn same<T: PartialEq + std::fmt::Debug>(what: &str, got: T, want: T) -> Outcome {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: {got:?}, not {want:?}"))
    }
}

fn spawn<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Outcome<JoinHandle<T>> {
    thread::Builder::new().spawn(f).doing("start a thread")
}

fn join<T>(t: JoinHandle<T>) -> Outcome<T> {
    t.join().map_err(|_| "a thread panicked".to_string())
}

/// The outcome of a case with one side `here` and the other in a thread. After a failure here
/// the thread is asked only if it has ended: it may be waiting for what now never comes.
fn both(here: Outcome, there: JoinHandle<Outcome>) -> Outcome {
    let Err(why) = here else {
        return join(there)?.map_err(|e| format!("the other side: {e}"));
    };
    if there.is_finished()
        && let Err(e) = join(there)?
    {
        return Err(format!("{why}; the other side: {e}"));
    }
    Err(why)
}

/// `len` bytes that differ from those of another `seed`, and from themselves moved.
fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i.wrapping_mul(31) ^ (i >> 8)).wrapping_add(seed) as u8)
        .collect()
}

/// Reads as many bytes as `want` has from `s` and checks that they are those.
fn read_same(mut s: &TcpStream, what: &str, want: &[u8]) -> Outcome {
    let mut got = vec![0; want.len()];
    s.read_exact(&mut got).doing(what)?;
    if got != want {
        let at = got.iter().zip(want).take_while(|(g, w)| g == w).count();
        return Err(format!("{what}: other bytes from {at} on"));
    }
    Ok(())
}

fn read_end(mut s: &TcpStream, what: &str) -> Outcome {
    same(what, s.read(&mut [0; 8]).doing(what)?, 0)
}

/// Connects to `to`, waiting at most [`STEP_WAIT`]; so do the connection's reads and writes.
fn connect(to: SocketAddr) -> Outcome<TcpStream> {
    bounded(TcpStream::connect_timeout(&to, STEP_WAIT).doing("connect")?)
}

/// Gives `s` the timeouts of a connection whose reads and writes should all end.
fn bounded(s: TcpStream) -> Outcome<TcpStream> {
    s.set_read_timeout(Some(STEP_WAIT))
        .doing("set_read_timeout")?;
    s.set_write_timeout(Some(STEP_WAIT))
        .doing("set_write_timeout")?;
    Ok(s)
}

/// A listener on a free port of 127.0.0.1, which needs no grant (invariant NET4).
fn listen() -> Outcome<(TcpListener, SocketAddr)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).doing("bind 127.0.0.1:0")?;
    let at = listener.local_addr().doing("the listener's local_addr")?;
    if at.ip() != Ipv4Addr::LOCALHOST || at.port() == 0 {
        return Err(format!("the listener is on {at}"));
    }
    Ok((listener, at))
}

/// Connects to `listener`, which is at `to`, and accepts that connection: the client's side,
/// then the server's.
fn connect_to(listener: &TcpListener, to: SocketAddr) -> Outcome<(TcpStream, TcpStream)> {
    let client = connect(to)?;
    let (server, peer) = listener.accept().doing("accept")?;
    same(
        "the peer accept gives",
        peer,
        client.local_addr().doing("local_addr")?,
    )?;
    Ok((client, bounded(server)?))
}

/// The two sides of a connection on loopback.
fn pair() -> Outcome<(TcpStream, TcpStream)> {
    let (listener, at) = listen()?;
    connect_to(&listener, at)
}

fn tcp_loopback() -> Outcome {
    const LEN: usize = 64 << 10;
    let (listener, at) = listen()?;
    let server = spawn(move || {
        let (s, peer) = listener.accept().doing("accept")?;
        let s = bounded(s)?;
        same("peer_addr", s.peer_addr().doing("peer_addr")?, peer)?;
        same("local_addr", s.local_addr().doing("local_addr")?, at)?;
        read_same(&s, "read the client's", &pattern(1, LEN))?;
        (&s).write_all(&pattern(2, LEN)).doing("answer")?;
        read_end(&s, "the client's end")
    })?;
    let client = || {
        let s = bounded(TcpStream::connect(at).doing("connect")?)?;
        same("peer_addr", s.peer_addr().doing("peer_addr")?, at)?;
        (&s).write_all(&pattern(1, LEN)).doing("write")?;
        read_same(&s, "read the answer", &pattern(2, LEN))
    };
    both(client(), server)
}

fn try_clone_both_ways() -> Outcome {
    const LEN: usize = 256 << 10;
    let (listener, at) = listen()?;
    let echo = spawn(move || {
        let s = bounded(listener.accept().doing("accept")?.0)?;
        io::copy(&mut &s, &mut &s).doing("echo")?;
        Ok(())
    })?;
    let client = || {
        let s = connect(at)?;
        let mut clone = s.try_clone().doing("try_clone")?;
        let reader = spawn(move || {
            let mut got = Vec::new();
            clone.read_to_end(&mut got).doing("read the clone")?;
            Ok::<_, String>(got)
        })?;
        let sent = pattern(3, LEN);
        (&s).write_all(&sent).doing("write")?;
        s.shutdown(Shutdown::Write).doing("shutdown")?;
        drop(s);
        let got = join(reader)??;
        same("bytes that came back", got.len(), LEN)?;
        if got != sent {
            return Err("other bytes came back".to_string());
        }
        Ok(())
    };
    both(client(), echo)
}

fn write_vectored() -> Outcome {
    let (client, server) = pair()?;
    // Less than a connection holds before anybody reads, so none is written in part.
    let sent = pattern(4, 9000);
    let bufs = [&sent[..0], &sent[..6], &[], &sent[6..5000], &sent[5000..]].map(IoSlice::new);
    let n = (&client).write_vectored(&bufs).doing("write_vectored")?;
    same("bytes written at once", n, sent.len())?;
    let n = (&client).write_vectored(&[]).doing("write nothing")?;
    same("bytes of no buffers", n, 0)?;
    client.shutdown(Shutdown::Write).doing("shutdown(Write)")?;
    read_same(&server, "read the buffers", &sent)?;
    read_end(&server, "the end after them")?;
    let what = "write_vectored after shutdown(Write)";
    fails_as(what, (&client).write_vectored(&bufs), ErrorKind::BrokenPipe)
}

fn shutdown_ends_a_read() -> Outcome {
    // The peer's, of the one direction.
    let (client, server) = pair()?;
    server.shutdown(Shutdown::Write).doing("shutdown(Write)")?;
    read_end(&client, "read after the peer's shutdown")?;
    (&client).write_all(b"still here").doing("write")?;
    read_same(&server, "read after shutdown(Write)", b"still here")?;

    // This side's, under a read with no timeout and no input.
    let (client, _server) = pair()?;
    client.set_read_timeout(None).doing("no read timeout")?;
    let waiting = client.try_clone().doing("try_clone")?;
    let reader = spawn(move || read_end(&waiting, "a read that shutdown ends"))?;
    thread::sleep(HEAD_START);
    client.shutdown(Shutdown::Read).doing("shutdown(Read)")?;
    join(reader)??;

    // And under a write that waits for a peer that never reads.
    const MOST: usize = 4 << 20;
    let (client, _server) = pair()?;
    client.set_write_timeout(None).doing("no write timeout")?;
    let mut waiting = client.try_clone().doing("try_clone")?;
    let writer = spawn(move || {
        let bytes = [0; 4096];
        for _ in 0..MOST / bytes.len() {
            let got = waiting.write_all(&bytes);
            if got.is_err() {
                return fails_as("a write that shutdown ends", got, ErrorKind::BrokenPipe);
            }
        }
        Err(format!("{MOST} bytes were written that nobody read"))
    })?;
    thread::sleep(HEAD_START);
    client.shutdown(Shutdown::Write).doing("shutdown(Write)")?;
    join(writer)?
}

fn read_timeout() -> Outcome {
    const SHORT: Duration = Duration::from_millis(200);
    let (client, server) = pair()?;
    client.set_read_timeout(Some(SHORT)).doing("set 200 ms")?;
    let start = Instant::now();
    fails_as(
        "read with no input",
        (&client).read(&mut [0; 8]),
        ErrorKind::TimedOut,
    )?;
    let took = start.elapsed();
    if took < SHORT {
        return Err(format!("the read ended after {took:?}, not {SHORT:?}"));
    }
    fails_as(
        "a timeout of zero",
        client.set_read_timeout(Some(Duration::ZERO)),
        ErrorKind::InvalidInput,
    )?;
    let kept = client.read_timeout().doing("read_timeout")?;
    same("the timeout after that", kept, Some(SHORT))?;
    client
        .set_read_timeout(Some(STEP_WAIT))
        .doing("set a longer one")?;
    (&server).write_all(b"late").doing("write")?;
    read_same(&client, "read after a timeout", b"late")
}

fn peek() -> Outcome {
    const TEXT: &[u8] = b"look twice";
    let (client, server) = pair()?;
    (&server).write_all(TEXT).doing("write")?;
    let mut buf = [0; 32];
    // The bytes may come in parts.
    let end = Instant::now() + STEP_WAIT;
    loop {
        let n = client.peek(&mut buf).doing("peek")?;
        if n == TEXT.len() {
            break;
        }
        if n == 0 || Instant::now() >= end {
            return Err(format!("peek saw {n} bytes of {}", TEXT.len()));
        }
        thread::sleep(Duration::from_millis(5));
    }
    same("the bytes peeked at", &buf[..TEXT.len()], TEXT)?;
    let n = client.peek(&mut buf[..4]).doing("peek at 4 bytes")?;
    same("the first of them, again", &buf[..n], &TEXT[..4])?;
    read_same(&client, "read what was peeked at", TEXT)?;
    drop(server);
    let n = client.peek(&mut buf).doing("peek at the end")?;
    same("bytes at the end", n, 0)
}

fn nonblocking_accept() -> Outcome {
    let (listener, at) = listen()?;
    listener.set_nonblocking(true).doing("set_nonblocking")?;
    let none = "accept with no connection";
    fails_as(none, listener.accept(), ErrorKind::WouldBlock)?;
    for round in 0..3 {
        let client = connect(at)?;
        let end = Instant::now() + STEP_WAIT;
        let (server, peer) = loop {
            match listener.accept() {
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(5));
                }
                got => break got.doing(&format!("connection {round}, polled for"))?,
            }
        };
        let own = client.local_addr().doing("local_addr")?;
        same("the peer accept gives", peer, own)?;
        fails_as(none, listener.accept(), ErrorKind::WouldBlock)?;

        // The connection blocks though its listener does not: the bytes come while it waits.
        let server = bounded(server)?;
        let reader = spawn(move || {
            read_same(&server, "read an accepted connection", b"polled")?;
            Ok::<_, String>(server)
        })?;
        thread::sleep(Duration::from_millis(20));
        (&client).write_all(b"polled").doing("write")?;
        let server = join(reader)??;
        server.set_nonblocking(true).doing("set_nonblocking")?;
        fails_as(
            "a non-blocking read with no input",
            (&server).read(&mut [0; 8]),
            ErrorKind::WouldBlock,
        )?;
    }
    listener.set_nonblocking(false).doing("set blocking")?;
    connect_to(&listener, at).map(drop)
}

fn options() -> Outcome {
    let (listener, at) = listen()?;
    listener.set_ttl(33).doing("the listener's set_ttl")?;
    same(
        "the listener's ttl",
        listener.ttl().doing("the listener's ttl")?,
        33,
    )?;
    let (client, server) = connect_to(&listener, at)?;
    let ttl = server.ttl().doing("the accepted connection's ttl")?;
    same("the accepted connection's ttl", ttl, 33)?;

    let clone = client.try_clone().doing("try_clone")?;
    same(
        "nodelay at first",
        client.nodelay().doing("nodelay")?,
        false,
    )?;
    client.set_nodelay(true).doing("set_nodelay")?;
    client.set_ttl(42).doing("set_ttl")?;
    let (read, write) = (Duration::from_millis(1500), Duration::from_secs(7));
    client
        .set_read_timeout(Some(read))
        .doing("set_read_timeout")?;
    client
        .set_write_timeout(Some(write))
        .doing("set_write_timeout")?;
    for (whose, s) in [("the connection's", &client), ("its clone's", &clone)] {
        let what = |option: &str| format!("{whose} {option}");
        same(&what("nodelay"), s.nodelay().doing("nodelay")?, true)?;
        same(&what("ttl"), s.ttl().doing("ttl")?, 42)?;
        let got = s.read_timeout().doing("read_timeout")?;
        same(&what("read timeout"), got, Some(read))?;
        let got = s.write_timeout().doing("write_timeout")?;
        same(&what("write timeout"), got, Some(write))?;
    }
    client.set_nodelay(false).doing("set_nodelay(false)")?;
    let got = client.nodelay().doing("nodelay")?;
    same("nodelay, off again", got, false)?;
    client.set_write_timeout(None).doing("no write timeout")?;
    let got = client.write_timeout().doing("write_timeout")?;
    same("the write timeout, off again", got, None)?;

    // They did the connection no harm.
    client
        .set_read_timeout(Some(STEP_WAIT))
        .doing("set_read_timeout")?;
    (&client).write_all(b"ask").doing("write")?;
    read_same(&server, "read", b"ask")?;
    (&server).write_all(b"answer").doing("answer")?;
    read_same(&client, "read the answer", b"answer")
}

fn refused() -> Outcome {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, UNGRANTED_PORT));
    fails_as(
        "connect",
        TcpStream::connect(to),
        ErrorKind::ConnectionRefused,
    )?;
    fails_as(
        "connect_timeout",
        TcpStream::connect_timeout(&to, STEP_WAIT),
        ErrorKind::ConnectionRefused,
    )
}

/// Checks that the listen grant is among the start handles, `when`.
fn grant_is_there(when: &str) -> Outcome {
    let names = std::os::sumi::startup::names();
    if names.iter().any(|n| n == GRANT) {
        Ok(())
    } else {
        Err(format!("no {GRANT} {when}, only {names:?}"))
    }
}

fn bind_refused() -> Outcome {
    grant_is_there("at the start")?;
    fails_as(
        "bind 0.0.0.0:7073",
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, UNGRANTED_PORT)),
        ErrorKind::PermissionDenied,
    )?;
    fails_as(
        "bind 0.0.0.0:7072 for UDP",
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, GRANTED_PORT)),
        ErrorKind::PermissionDenied,
    )?;
    grant_is_there("after it was shown for other ports")
}

fn granted_bind() -> Outcome {
    let any = SocketAddr::from((Ipv4Addr::UNSPECIFIED, GRANTED_PORT));
    let listener = TcpListener::bind("0.0.0.0:7072").doing("bind 0.0.0.0:7072")?;
    let at = listener.local_addr().doing("local_addr")?;
    same("the listener's address", at, any)?;
    grant_is_there("once it was used")?;

    // `net0` has no address, and nothing leads to it, until the lease is there.
    let to = SocketAddr::from((OWN, GRANTED_PORT));
    let client = started(
        "connect to 10.0.2.15:7072",
        &[ErrorKind::HostUnreachable],
        || TcpStream::connect_timeout(&to, STEP_WAIT),
    )?;
    let client = bounded(client)?;
    let (server, peer) = listener.accept().doing("accept")?;
    let own = client.local_addr().doing("the client's local_addr")?;
    same("the peer accept gives", peer, own)?;
    let server = bounded(server)?;
    (&client).write_all(b"by 10.0.2.15").doing("write")?;
    read_same(&server, "read", b"by 10.0.2.15")?;
    (&server).write_all(b"let in").doing("answer")?;
    read_same(&client, "read the answer", b"let in")?;
    drop((client, server));

    // `netd` learns of the listener's end before it is asked again: no try may find the port
    // taken.
    drop(listener);
    let again = TcpListener::bind(any).doing("bind 0.0.0.0:7072 again")?;
    grant_is_there("once it was used again")?;
    drop(again);

    // Two at once, over and over. Each holds what it got until the other has its answer too, and
    // neither leaves the rounds early, or the other would wait for ever.
    const ROUNDS: usize = 8;
    let meet = Arc::new(Barrier::new(2));
    let bind_in_step = move |meet: Arc<Barrier>| -> Vec<Result<(), ErrorKind>> {
        (0..ROUNDS)
            .map(|_| {
                meet.wait();
                let got = TcpListener::bind(any);
                meet.wait();
                got.map(drop).map_err(|e| e.kind())
            })
            .collect()
    };
    let other = {
        let meet = Arc::clone(&meet);
        spawn(move || bind_in_step(meet))?
    };
    let here = bind_in_step(meet);
    for (round, got) in here.into_iter().zip(join(other)?).enumerate() {
        match got {
            (Ok(()), Err(ErrorKind::AddrInUse)) | (Err(ErrorKind::AddrInUse), Ok(())) => {}
            _ => return Err(format!("two threads bound at once, time {round}: {got:?}")),
        }
    }
    grant_is_there("after two threads used it")
}

/// Does `ask` until it gives something else than an error of the kinds `not_yet`, for at most
/// [`START_WAIT`] in all.
fn started<T>(
    what: &str,
    not_yet: &[ErrorKind],
    mut ask: impl FnMut() -> io::Result<T>,
) -> Outcome<T> {
    let end = Instant::now() + START_WAIT;
    loop {
        match ask() {
            Err(e) if not_yet.contains(&e.kind()) && Instant::now() < end => thread::sleep(RETRY),
            got => return got.doing(what),
        }
    }
}

/// A UDP socket on a free port of 127.0.0.1, whose receives wait at most [`STEP_WAIT`]: a
/// datagram that is lost fails its case there.
fn udp_socket() -> Outcome<(UdpSocket, SocketAddr)> {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).doing("bind")?;
    s.set_read_timeout(Some(STEP_WAIT))
        .doing("set_read_timeout")?;
    let at = s.local_addr().doing("local_addr")?;
    Ok((s, at))
}

/// Checks that the next datagram of `s` is `want`, from `from`.
fn receives(s: &UdpSocket, what: &str, want: &[u8], from: SocketAddr) -> Outcome {
    let mut buf = [0; 64];
    let (n, sender) = s.recv_from(&mut buf).doing(what)?;
    same(what, &buf[..n], want)?;
    same("its sender", sender, from)
}

fn udp() -> Outcome {
    let (a, a_at) = udp_socket()?;
    let (b, b_at) = udp_socket()?;
    fails_as("peer_addr", a.peer_addr(), ErrorKind::NotConnected)?;
    fails_as("send", a.send(b"to nobody"), ErrorKind::NotConnected)?;

    same("send_to", a.send_to(b"one", b_at).doing("send_to")?, 3)?;
    let mut buf = [0; 64];
    for _ in 0..2 {
        let (n, from) = b.peek_from(&mut buf).doing("peek_from")?;
        same("peek_from", (&buf[..n], from), (&b"one"[..], a_at))?;
    }
    receives(&b, "what was peeked at", b"one", a_at)?;

    a.send_to(&pattern(4, 100), b_at).doing("send 100 bytes")?;
    a.send_to(b"next", b_at).doing("send_to")?;
    let (n, _) = b.recv_from(&mut buf[..10]).doing("receive 10 of 100")?;
    same("10 of 100 bytes", &buf[..n], &pattern(4, 10)[..])?;
    receives(&b, "after a datagram that was cut", b"next", a_at)?;

    // The second shows that nothing came between: the first once, and not twice.
    a.set_nonblocking(true).doing("set_nonblocking")?;
    fails_as(
        "a non-blocking receive",
        a.recv_from(&mut buf),
        ErrorKind::WouldBlock,
    )?;
    a.send_to(b"at once", b_at)
        .doing("a non-blocking send_to")?;
    a.send_to(b"after it", b_at).doing("the one after it")?;
    a.set_nonblocking(false).doing("set blocking")?;
    receives(&b, "the non-blocking one", b"at once", a_at)?;
    receives(&b, "the one after it", b"after it", a_at)?;

    a.connect(b_at).doing("connect")?;
    same("peer_addr", a.peer_addr().doing("peer_addr")?, b_at)?;
    a.send(b"to my peer").doing("send")?;
    receives(&b, "from a connected socket", b"to my peer", a_at)?;
    let (stranger, _) = udp_socket()?;
    stranger
        .send_to(b"not your peer", a_at)
        .doing("a stranger's send_to")?;
    b.send_to(b"from your peer", a_at).doing("the peer's")?;
    let n = a.recv(&mut buf).doing("recv")?;
    same("recv", &buf[..n], b"from your peer")
}

fn udp_two_threads() -> Outcome {
    const COUNT: u32 = 200;
    /// The most on their way at once: fewer than any buffer between the sockets holds (32), so
    /// that none is lost to a full one.
    const AHEAD: usize = 8;
    let (socket, _) = udp_socket()?;
    let (peer, peer_at) = udp_socket()?;
    let echo = spawn(move || {
        let mut buf = [0; 64];
        for i in 0..COUNT {
            let (n, from) = peer.recv_from(&mut buf).doing(&format!("receive {i}"))?;
            peer.send_to(&buf[..n], from)
                .doing(&format!("return {i}"))?;
        }
        Ok(())
    })?;
    let (sent, came) = mpsc::sync_channel(AHEAD);
    let receiving = socket.try_clone().doing("try_clone")?;
    let receiver = spawn(move || {
        let mut seen = vec![false; COUNT as usize];
        let mut buf = [0; 64];
        for i in 0..COUNT {
            let (n, _) = receiving
                .recv_from(&mut buf)
                .doing(&format!("receive {i} on the shared socket"))?;
            let number = <[u8; 4]>::try_from(&buf[..n])
                .map(u32::from_be_bytes)
                .map_err(|_| format!("{n} bytes came back, not 4"))?;
            match seen.get_mut(number as usize) {
                Some(seen) if !*seen => *seen = true,
                _ => return Err(format!("{number} came back, but not for the first time")),
            }
            // Room for another; the sender may be done.
            let _ = came.recv();
        }
        Ok(())
    })?;
    let send = || {
        for i in 0..COUNT {
            sent.send(())
                .map_err(|_| format!("the receiver ended before {i}"))?;
            socket
                .send_to(&i.to_be_bytes(), peer_at)
                .doing(&format!("send {i} on the shared socket"))?;
        }
        Ok(())
    };
    let outcome = both(send(), receiver);
    both(outcome, echo)
}

/// The addresses `std` finds for `name`.
fn addresses(name: &str) -> io::Result<Vec<SocketAddr>> {
    Ok((name, HTTP_PORT).to_socket_addrs()?.collect())
}

fn lookup() -> Outcome {
    for (name, ip) in [("localhost", Ipv4Addr::LOCALHOST), ("echo.test", ECHO)] {
        let want = vec![SocketAddr::from((ip, HTTP_PORT))];
        same(name, addresses(name).doing(name)?, want)?;
    }
    // `dnsd` has no server until `net0` is set up, and none answers until `dnsfake` is.
    let not_yet = [ErrorKind::HostUnreachable, ErrorKind::TimedOut];
    started("nx.test", &not_yet, || match addresses("nx.test") {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Ok(())),
        Err(e) => Err(e),
        Ok(found) => Ok(Err(format!("nx.test: found at {found:?}"))),
    })?
}

fn ipv6_unsupported() -> Outcome {
    let v6 = |port| SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    let want = ErrorKind::Unsupported;
    fails_as("connect to ::1", TcpStream::connect(v6(HTTP_PORT)), want)?;
    fails_as("bind [::1]:0", TcpListener::bind(v6(0)), want)?;
    fails_as("bind [::1]:0 for UDP", UdpSocket::bind(v6(0)), want)?;
    let (listener, at) = listen()?;
    let client = TcpStream::connect(&[v6(at.port()), at][..]).doing("connect to ::1 or IPv4")?;
    same("the peer", client.peer_addr().doing("peer_addr")?, at)?;
    listener.accept().doing("accept").map(drop)
}

fn page() -> Outcome {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, HTTP_PORT));
    let s = started(
        "connect to httpfake",
        &[ErrorKind::ConnectionRefused],
        || TcpStream::connect_timeout(&to, STEP_WAIT),
    )?;
    let s = bounded(s)?;
    (&s).write_all(b"GET /page HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .doing("ask")?;
    let mut answer = BufReader::new(&s);
    let mut line = String::new();
    answer.read_line(&mut line).doing("read the status")?;
    same("the status", line.as_str(), "HTTP/1.1 200 OK\r\n")?;
    let mut length = None;
    loop {
        line.clear();
        if answer.read_line(&mut line).doing("read a header")? == 0 {
            return Err("the answer ended in its headers".to_string());
        }
        match line.trim_end().split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("content-length") => {
                length = value.trim().parse().ok();
            }
            None if line.trim_end().is_empty() => break,
            _ => {}
        }
    }
    same("Content-Length", length, Some(PAGE.len()))?;
    let mut body = [0; PAGE.len()];
    answer.read_exact(&mut body).doing("read the body")?;
    same("the body", &body[..], PAGE.as_bytes())
}

fn no_network() -> Outcome {
    let want = ErrorKind::NetworkDown;
    let at = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    fails_as("connect", TcpStream::connect(at(HTTP_PORT)), want)?;
    fails_as("bind", TcpListener::bind(at(0)), want)?;
    fails_as("bind for UDP", UdpSocket::bind(at(0)), want)
}
