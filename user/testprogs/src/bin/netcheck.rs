//! `netcheck`: the guest check of `netd` (phase 11 networking plan, milestone 2, Task 10, and
//! milestone 3, Task 9: the driver restart mid-transfer and the grant still standing). The
//! login boot runs it (`user/testconf/login-system.conf`): that boot has `netd`, so NET1 keeps
//! the raw device from any other view and the check speaks only the socket protocol through
//! `sumi-net`. xtask gives that boot's QEMU two forwards (`xtask/src/net.rs`): `guestfwd` makes
//! 10.0.2.100:7 a host echo server, and `hostfwd` brings a host port to the guest's 7070.
//! Every boot of the login image starts it (login-admin, login-persist, the fude and shutdown
//! boots, Doom), but only the login boot has the forwards and checks its lines: on x86 the
//! others log `netcheck: FAIL echo through 10.0.2.100:7: …` and `netcheck crashed (exited
//! with 1)` by design, which is not a failure of theirs.
//!
//! The steps, each logged as one line when it passes, in this order:
//!
//! 0. Waits (up to [`LEASE_NS`]) until `net0` has its lease, 10.0.2.15/24 (`netd` logs
//!    `netd: net0 lease 10.0.2.15/24 …`).
//! 1. `netcheck: ping 10.0.2.2 ok`: an echo request to QEMU's router, answered with the same
//!    label, sequence number and payload (tried up to [`PING_TRIES`] times).
//! 2. `netcheck: loopback tcp ok`: a listener on 127.0.0.1 (no grant needed there), a
//!    connection to it, and bytes both ways.
//! 3. `netcheck: echo through 10.0.2.100:7 ok`: a connection to the host echo server and a
//!    line back. (QEMU's `guestfwd` to a `tcp:` device joins guest connections to the one
//!    host connection it made when it started, so the check makes only this one, and keeps
//!    it for step 6.)
//! 4. `netcheck: bind 0.0.0.0:7071 refused`: a listener on every address with no grant is
//!    `ACCESS_DENIED` (NET4).
//! 5. `netcheck: listen 0.0.0.0:7070 with grant ok`: the same with the start handle
//!    `net_listen` (from `net_listen = tcp:7070`), its grant still standing once it listens
//!    (`!sumi_net::grant_gone`, ruling R6), then up to [`HOST_NS`] for the host's
//!    connection through `hostfwd`: what it sends is echoed until it shuts its side
//!    (`netcheck: echoed <n> bytes for the host`). A connection that ends with no bytes (one
//!    the host gave up on before the listener was there) is skipped.
//! 6. `netcheck: transfer started`, then `netcheck: driver restart mid-transfer ok` (ruling R1,
//!    NET7's first half; milestone 3 plan, decision 2): on step 3's connection, which it kept
//!    open, it sends [`CHUNK`] bytes at a time and checks every byte that comes back, until
//!    `netd`'s status shows `net0`'s `driver_restarts` grown past what it was at the start
//!    (asked every [`POLL_NS`], at most [`RESTART_NS`]), then [`AFTER_NS`] more. The restart
//!    is not its own: no view here but `privd`'s keeps `/admin/devices` (invariant D6), so the
//!    login boot's steps, as `test` logged in on console 2, type `devctl restart virtio-net`
//!    and the password in `dispd`'s admin box, as an administrator would.
//! 7. `netcheck: done`.
//!
//! On a machine without a network card (`net0` is not among `netd`'s interfaces within
//! [`CARD_NS`]), it runs steps 2 and 4, logs `netcheck: no network card` and `netcheck: done`,
//! and exits 0. The machines xtask starts have a card, so the login boot fails on that line.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc/net`), `net_listen`.
//!
//! Exit codes: 0 every step passed; 1 one failed (logged `netcheck: FAIL <step>: <reason>`);
//! 2 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;

use sumi_net::{Echo, Net, NetError, Sys, TcpListener, TcpStream, grant_gone};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, SIG_SIGNALED, bootstrap, clock_get, deadline_after, debug_format, handle_close,
    timer_create, timer_set, wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long `netd`'s node may take to answer the open.
const OPEN_NS: u64 = 10 * SECOND;
/// How long one request to `netd` may take.
const ANSWER_NS: u64 = 10 * SECOND;
/// How long the lease may take (DHCP under TCG, `netd` started late in the boot).
const LEASE_NS: u64 = 90 * SECOND;
/// How long `net0` may take to be among `netd`'s interfaces before the machine is taken to
/// have no card.
const CARD_NS: u64 = 30 * SECOND;
/// How often the status is asked while waiting for the lease, and for the driver restart.
const POLL_NS: u64 = 500 * MS;
const PING_TRIES: u16 = 5;
/// How long one echo reply may take.
const PING_NS: u64 = 2 * SECOND;
/// How long a connection's handshake, or one round trip of a few bytes, may take.
const TCP_NS: u64 = 15 * SECOND;
/// How long the host may take to connect through `hostfwd` and finish.
const HOST_NS: u64 = 120 * SECOND;
/// How long step 6 waits for `net0`'s driver to restart (the login boot types the restart
/// after the first login).
const RESTART_NS: u64 = 240 * SECOND;
/// How long step 6 goes on once the restart is seen.
const AFTER_NS: u64 = 2 * SECOND;
/// How long one round of step 6 (a chunk out and back) may take: long enough for TCP to
/// send again what was lost while the driver was away.
const ROUND_NS: u64 = 60 * SECOND;
/// How long step 6 pauses between rounds.
const ROUND_GAP_NS: u64 = 20 * MS;
/// The bytes one round of step 6 sends.
const CHUNK: usize = 1024;

const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
const ANY: [u8; 4] = [0, 0, 0, 0];
const ROUTER: [u8; 4] = [10, 0, 2, 2];
const OWN: ([u8; 4], u8) = ([10, 0, 2, 15], 24);
const HOST_ECHO: [u8; 4] = [10, 0, 2, 100];
const HOST_ECHO_PORT: u16 = 7;
const GRANTED_PORT: u16 = 7070;
const UNGRANTED_PORT: u16 = 7071;
const PING_ID: u16 = 0x6e63;

/// A failed step: its name and why.
struct Fail {
    step: &'static str,
    why: String,
}

fn fail(step: &'static str, why: impl Into<String>) -> Fail {
    Fail {
        step,
        why: why.into(),
    }
}

/// `map_err` for a [`NetError`] in `step`, with what was being done.
fn net(step: &'static str, doing: &'static str) -> impl FnOnce(NetError) -> Fail {
    move |e| fail(step, format!("{doing}: {e:?}"))
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sleeps `ns` (bounded: at most a second more if the timer misbehaves).
fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + SECOND));
        }
        close(&[t]);
    }
}

fn log(h: Handle, line: &str) {
    let _ = debug_format(h, format_args!("{line}"));
}

/// Reads exactly `buf.len()` bytes from `s` by `end`.
fn read_exact(
    s: &mut TcpStream<Sys>,
    buf: &mut [u8],
    end: u64,
    step: &'static str,
) -> Result<(), Fail> {
    let mut got = 0;
    while got < buf.len() {
        match s.read(&mut buf[got..], end) {
            Ok(0) => return Err(fail(step, format!("end of input after {got} bytes"))),
            Ok(n) => got += n,
            Err(e) => return Err(fail(step, format!("read after {got} bytes: {e:?}"))),
        }
    }
    Ok(())
}

/// Writes all of `bytes` to `s` by `end`.
fn write_all(
    s: &mut TcpStream<Sys>,
    bytes: &[u8],
    end: u64,
    step: &'static str,
) -> Result<(), Fail> {
    let mut put = 0;
    while put < bytes.len() {
        put += s
            .write(&bytes[put..], end)
            .map_err(|e| fail(step, format!("write after {put} bytes: {e:?}")))?;
    }
    Ok(())
}

/// Whether the machine has a card: waits until `net0` holds [`OWN`] (`true`), or until
/// [`CARD_NS`] pass with no `net0` at all (`false`). A `net0` without its lease by
/// [`LEASE_NS`] fails.
fn wait_for_lease(n: &Net<Sys>) -> Result<bool, Fail> {
    const STEP: &str = "lease";
    let start = clock_get();
    loop {
        let now = clock_get();
        let last = match n.status(deadline_after(ANSWER_NS)) {
            Ok(status) => match status.interfaces.iter().find(|i| i.name == "net0") {
                Some(i) if i.addr == Some(OWN) => return Ok(true),
                Some(i) => format!("net0 up {} addr {:?}", i.up, i.addr),
                None if now.saturating_sub(start) >= CARD_NS => return Ok(false),
                None => "no net0".to_string(),
            },
            Err(e) => format!("status: {e:?}"),
        };
        if now.saturating_sub(start) >= LEASE_NS {
            return Err(fail(
                STEP,
                format!("no lease 10.0.2.15/24 in time ({last})"),
            ));
        }
        sleep(POLL_NS);
    }
}

fn ping(n: &Net<Sys>) -> Result<(), Fail> {
    const STEP: &str = "ping";
    let mut echo = Echo::open(n, deadline_after(ANSWER_NS)).map_err(net(STEP, "open"))?;
    let payload = b"netcheck ping";
    let mut last = String::new();
    for seq in 1..=PING_TRIES {
        echo.send(ROUTER, PING_ID, seq, payload, deadline_after(ANSWER_NS))
            .map_err(net(STEP, "send"))?;
        let end = deadline_after(PING_NS);
        loop {
            match echo.recv(end) {
                Ok(r) if r.addr == ROUTER && r.id == PING_ID && r.seq == seq => {
                    if r.payload != payload {
                        return Err(fail(STEP, "the reply's payload differs"));
                    }
                    return Ok(());
                }
                // A late reply to an earlier try.
                Ok(_) => {}
                Err(NetError::Deadline) => {
                    last = format!("no reply to seq {seq}");
                    break;
                }
                Err(e) => return Err(fail(STEP, format!("recv: {e:?}"))),
            }
        }
    }
    Err(fail(STEP, last))
}

fn loopback(n: &Net<Sys>) -> Result<(), Fail> {
    const STEP: &str = "loopback tcp";
    let mut no_grant = None;
    let mut listener = TcpListener::bind(n, LOOPBACK, 0, &mut no_grant, deadline_after(ANSWER_NS))
        .map_err(net(STEP, "bind 127.0.0.1:0"))?;
    listener
        .listen(1, deadline_after(ANSWER_NS))
        .map_err(net(STEP, "listen"))?;
    let (addr, port) = listener
        .local_addr(deadline_after(ANSWER_NS))
        .map_err(net(STEP, "local address"))?;
    if addr != LOOPBACK || port == 0 {
        return Err(fail(STEP, format!("bound to {addr:?}:{port}")));
    }
    let mut client = TcpStream::connect(n, LOOPBACK, port, deadline_after(TCP_NS))
        .map_err(net(STEP, "connect"))?;
    let (mut server, (peer, _)) = listener
        .accept(deadline_after(TCP_NS))
        .map_err(net(STEP, "accept"))?;
    if peer != LOOPBACK {
        return Err(fail(STEP, format!("accepted from {peer:?}")));
    }
    let end = deadline_after(TCP_NS);
    let ask = b"netcheck loopback ask";
    let answer = b"netcheck loopback answer";
    write_all(&mut client, ask, end, STEP)?;
    let mut got = [0u8; 21];
    read_exact(&mut server, &mut got, end, STEP)?;
    if &got != ask {
        return Err(fail(STEP, "the server read other bytes"));
    }
    write_all(&mut server, answer, end, STEP)?;
    let mut got = [0u8; 24];
    read_exact(&mut client, &mut got, end, STEP)?;
    if &got != answer {
        return Err(fail(STEP, "the client read other bytes"));
    }
    Ok(())
}

/// Step 3: a line through the host echo. The connection is kept for step 6.
fn host_echo(n: &Net<Sys>) -> Result<TcpStream<Sys>, Fail> {
    const STEP: &str = "echo through 10.0.2.100:7";
    let mut s = TcpStream::connect(n, HOST_ECHO, HOST_ECHO_PORT, deadline_after(TCP_NS))
        .map_err(net(STEP, "connect"))?;
    let end = deadline_after(TCP_NS);
    let line = b"netcheck echo\n";
    write_all(&mut s, line, end, STEP)?;
    let mut got = [0u8; 14];
    read_exact(&mut s, &mut got, end, STEP)?;
    if &got != line {
        return Err(fail(STEP, "other bytes came back"));
    }
    Ok(s)
}

/// `net0`'s `driver_restarts` in `netd`'s status, or why it could not be read.
fn driver_restarts(n: &Net<Sys>) -> Result<u32, String> {
    let status = n
        .status(deadline_after(ANSWER_NS))
        .map_err(|e| format!("status: {e:?}"))?;
    status
        .interfaces
        .iter()
        .find(|i| i.name == "net0")
        .map(|i| i.driver_restarts)
        .ok_or_else(|| "no net0".to_string())
}

/// Step 6 (ruling R1): data through the host echo on `s` until `net0`'s driver restarted,
/// then [`AFTER_NS`] more, every byte checked. Logs `netcheck: transfer started` once the
/// starting count is read.
fn restart_mid_transfer(n: &Net<Sys>, s: &mut TcpStream<Sys>, out: Handle) -> Result<(), Fail> {
    const STEP: &str = "driver restart mid-transfer";
    let before = driver_restarts(n).map_err(|e| fail(STEP, e))?;
    log(out, "netcheck: transfer started");
    let start = clock_get();
    let mut next_poll = start;
    let mut restarted_at: Option<u64> = None;
    let mut last = String::from("not asked");
    let mut chunk = vec![0u8; CHUNK];
    let mut got = vec![0u8; CHUNK];
    let mut round: u32 = 0;
    loop {
        let now = clock_get();
        match restarted_at {
            Some(at) if now.saturating_sub(at) >= AFTER_NS => return Ok(()),
            Some(_) => {}
            None if now >= next_poll => {
                match driver_restarts(n) {
                    Ok(c) if c > before => restarted_at = Some(now),
                    Ok(c) => last = format!("driver_restarts still {c}"),
                    Err(e) => last = e,
                }
                if restarted_at.is_none() && now.saturating_sub(start) >= RESTART_NS {
                    return Err(fail(
                        STEP,
                        format!("no driver restart in time ({last}; {round} rounds)"),
                    ));
                }
                next_poll = now + POLL_NS;
            }
            None => {}
        }
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = (round as usize).wrapping_mul(31).wrapping_add(i) as u8;
        }
        let end = deadline_after(ROUND_NS);
        write_all(s, &chunk, end, STEP)?;
        read_exact(s, &mut got, end, STEP)?;
        if got != chunk {
            return Err(fail(
                STEP,
                format!("other bytes came back in round {round}"),
            ));
        }
        round = round.wrapping_add(1);
        sleep(ROUND_GAP_NS);
    }
}

fn bind_refused(n: &Net<Sys>) -> Result<(), Fail> {
    const STEP: &str = "bind 0.0.0.0:7071";
    let mut no_grant = None;
    match TcpListener::bind(
        n,
        ANY,
        UNGRANTED_PORT,
        &mut no_grant,
        deadline_after(ANSWER_NS),
    ) {
        Err(NetError::AccessDenied) => Ok(()),
        Err(e) => Err(fail(STEP, format!("refused, but as {e:?}"))),
        Ok(_) => Err(fail(STEP, "bound without a grant")),
    }
}

/// Step 5's listener, bound and listening with `grant`.
fn listen_granted(n: &Net<Sys>, grant: &mut Option<Handle>) -> Result<TcpListener<Sys>, Fail> {
    const STEP: &str = "listen 0.0.0.0:7070";
    if grant.is_none() {
        return Err(fail(STEP, "no net_listen start handle"));
    }
    let mut listener = TcpListener::bind(n, ANY, GRANTED_PORT, grant, deadline_after(ANSWER_NS))
        .map_err(net(STEP, "bind"))?;
    if grant.is_none() {
        return Err(fail(STEP, "the grant was not handed back"));
    }
    listener
        .listen(4, deadline_after(ANSWER_NS))
        .map_err(net(STEP, "listen"))?;
    // Ruling R6: `netd` serves the grant's other end while it stands.
    if grant.is_some_and(|g| grant_gone(&Sys, g)) {
        return Err(fail(STEP, "the grant's other end is closed"));
    }
    Ok(listener)
}

/// Step 5's echo for the host: the bytes echoed on the first connection that brought any.
fn serve_host(listener: &mut TcpListener<Sys>) -> Result<usize, Fail> {
    const STEP: &str = "host echo";
    let end = deadline_after(HOST_NS);
    let mut buf = vec![0u8; 4096];
    let mut last = String::from("no connection");
    while clock_get() < end {
        let (mut s, _) = match listener.accept(end) {
            Ok(c) => c,
            Err(NetError::Deadline) => break,
            Err(e) => return Err(fail(STEP, format!("accept: {e:?}"))),
        };
        let mut echoed = 0;
        loop {
            match s.read(&mut buf, end) {
                Ok(0) if echoed > 0 => return Ok(echoed),
                Ok(0) => {
                    last = "a connection ended with no bytes".to_string();
                    break;
                }
                Ok(n) => {
                    write_all(&mut s, &buf[..n], end, STEP)?;
                    echoed += n;
                }
                Err(e) => {
                    last = format!("a connection failed after {echoed} bytes: {e:?}");
                    break;
                }
            }
        }
    }
    Err(fail(STEP, format!("nothing echoed in time ({last})")))
}

fn run(out: Handle, view: Handle, mut grant: Option<Handle>) -> Result<(), Fail> {
    let n = Net::open(Sys, view, deadline_after(OPEN_NS))
        .map_err(|s| fail("open /svc/net", StatusName(s).to_string()))?;
    if !wait_for_lease(&n)? {
        loopback(&n)?;
        log(out, "netcheck: loopback tcp ok");
        bind_refused(&n)?;
        log(out, "netcheck: bind 0.0.0.0:7071 refused");
        log(out, "netcheck: no network card");
        log(out, "netcheck: done");
        return Ok(());
    }
    ping(&n)?;
    log(out, "netcheck: ping 10.0.2.2 ok");
    loopback(&n)?;
    log(out, "netcheck: loopback tcp ok");
    let mut echo = host_echo(&n)?;
    log(out, "netcheck: echo through 10.0.2.100:7 ok");
    bind_refused(&n)?;
    log(out, "netcheck: bind 0.0.0.0:7071 refused");
    let mut listener = listen_granted(&n, &mut grant)?;
    log(out, "netcheck: listen 0.0.0.0:7070 with grant ok");
    let echoed = serve_host(&mut listener)?;
    log(
        out,
        &format!("netcheck: echoed {echoed} bytes for the host"),
    );
    drop(listener);
    if let Some(g) = grant.take() {
        close(&[g]);
    }
    restart_mid_transfer(&n, &mut echo, out)?;
    log(out, "netcheck: driver restart mid-transfer ok");
    log(out, "netcheck: done");
    Ok(())
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(out) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        log(out, "netcheck: FAIL bootstrap: missing ns");
        return 2;
    };
    let grant = boot.take("net_listen");
    match run(out, view, grant) {
        Ok(()) => 0,
        Err(Fail { step, why }) => {
            let _ = debug_format(out, format_args!("netcheck: FAIL {step}: {why}"));
            1
        }
    }
}
