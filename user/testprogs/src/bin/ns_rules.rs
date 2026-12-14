//! Checks the namespace service `nsd` end to end, run by the kernel test `ns_end_to_end` with
//! `nsd`'s admin connection (the system view, scope `/`); `nsd`'s `/boot` is `ns_bootstub`,
//! serving `/boot/hello`. In order:
//! 1. `read_dir("/")` lists `boot`, `dev` and `svc` (10–11).
//! 2. A channel this program serves is bound at `/svc/x`; an open of `/svc/x` from a second
//!    connection reaches it as `Open("")` with a server end and `on_behalf_of.pid` = this
//!    program's pid (12–17).
//! 3. A view derived keeping `/svc/x` with a 1-page quota: `/boot/hello` is `NOT_FOUND`,
//!    `/svc/x` works, `/svc/../boot` is `BAD_PATH`; the quota is used (≥ 1 page), and back
//!    at 0 within 1 s (polled every 10 ms; ruling F37) of the view's connection closing
//!    (20–27).
//! 4. A derive with a quota of 0 pages is `NoMemory` (30–31).
//! 5. `bind_scope("/svc")`, then binding `/dev/y` through it is `AccessDenied`; binding
//!    `/svc/x` through a second `/svc` scope connection, while the admin connection that
//!    bound it lives, is `AccessDenied` (40–43).
//! 6. The `/svc/x` server writes 10 junk messages (one carrying a handle) into its node
//!    connection; `/svc/x` still opens (50–51).
//! 7. Once the `/svc/x` server closes its end, an open is `UNAVAILABLE`; a fresh channel
//!    bound there through the admin connection works again (60–63).
//! 8. `nsd_survives_garbage` (Review Focus 4): 200 malformed messages on one connection, each
//!    answered with its error (or, for an `Open` without a server end, nothing); that
//!    connection still lists `/`, and `/boot/hello` still opens and answers `Stat`
//!    (70–83).
//! 9. The serving helper's trust gate (review fix round 1), through `ns_bootstub`'s `WHO`:
//!    `/boot/hello`, forwarded by `nsd` into the stub's `outgoing`, was opened for this
//!    program's pid; an `Open` with a forged `on_behalf_of` written straight to that accepted
//!    connection is opened for nobody (84–87).
//!
//! Bootstrap: `debug_log`, `admin`.
//!
//! Exit codes: 0 every check held; 1 a bootstrap handle is missing; 2 no pid or channel;
//! otherwise the number of the check that failed (logged with what was seen).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_proto::dir::{self, BindScope, OnOpen, Open};
use sumi_proto::file::{Stat, StatReply};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{
    BAD_MESSAGE, BAD_PATH, NOT_FOUND, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind,
};
use sumi_rt::Stamp;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER, bootstrap,
    call, channel_create, channel_read, channel_write, deadline_after, debug_format, handle_close,
    handle_duplicate, ns, own_pid, port_create, port_wait, quota_create, quota_used, rights,
    timer_create, timer_set, wait_async, wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long any one answer may take (TCG is slow, and the Mac may be busy).
const ANSWER_NS: u64 = 20 * SECOND;
/// Malformed messages in `nsd_survives_garbage`.
const GARBAGE: usize = 200;
/// `ns_bootstub`'s test-only request: who was this connection opened for?
const WHO: u32 = 0x7f01;
/// A pid no process has, for a forged `on_behalf_of`.
const FORGED: u64 = 0xF0F0;

/// The debug-log handle.
static LOG: AtomicU64 = AtomicU64::new(0);

fn log(args: core::fmt::Arguments) {
    // Relaxed: single-threaded; only the handle value passes through it.
    let _ = debug_format(Handle(LOG.load(Ordering::Relaxed)), args);
}

/// Fails check `n` (logging `what`) unless `ok`.
macro_rules! check {
    ($n:expr, $ok:expr, $($what:tt)*) => {
        if !$ok {
            log(format_args!("check {} failed: {}", $n, format_args!($($what)*)));
            return $n;
        }
    };
}

fn deadline() -> u64 {
    deadline_after(ANSWER_NS)
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        let _ = timer_set(t, deadline_after(ns));
        let _ = wait_one(t, SIG_SIGNALED, WAIT_FOREVER);
        close(&[t]);
    }
}

/// A message read from a channel: its bytes and handles.
struct Msg {
    bytes: Vec<u8>,
    handles: Vec<Handle>,
}

/// Reads the next message on `ch`, waiting until `deadline_ns`.
fn read(ch: Handle, deadline_ns: u64) -> Result<Msg, Error> {
    let mut bytes = vec![0u8; 16 << 10];
    let mut handles = [Handle(0); 16];
    loop {
        let mut info = MsgInfo::default();
        match channel_read(ch, &mut bytes, &mut handles, &mut info) {
            Ok(()) => {
                bytes.truncate(info.bytes as usize);
                return Ok(Msg {
                    bytes,
                    handles: handles[..info.handles as usize].to_vec(),
                });
            }
            Err(Error::ShouldWait) => {
                wait_one(ch, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// The status in the header of the next message on `ch` (its handles closed); `None` if none
/// came in time or it had no header.
fn next_status(ch: Handle) -> Option<Status> {
    let msg = read(ch, deadline()).ok()?;
    close(&msg.handles);
    Header::decode(&msg.bytes).ok().map(|h| h.status)
}

/// A message: a header with `ordinal` and `flags` (`txid` 5), then `body`.
fn raw(ordinal: u32, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    for word in [5, ordinal, 0, flags] {
        m.extend_from_slice(&word.to_le_bytes());
    }
    m.extend_from_slice(body);
    m
}

fn open_msg(flags: u32, path: &str) -> Vec<u8> {
    let mut buf = vec![0u8; HEADER_LEN + 9 + path.len()];
    let n = Open {
        flags,
        mode: 0o644,
        path,
        on_behalf_of: None,
    }
    .encode(&mut buf)
    .unwrap_or(0);
    buf.truncate(n);
    buf
}

/// What a forwarded open looked like on the server's side.
struct Forwarded {
    path: String,
    flags: u32,
    handles: usize,
    on_behalf_of: Option<u64>,
}

/// Opens `path` on `dir` while this program serves the node behind it on `server`: the
/// forwarded `Open` is answered `OnOpen { OK, SERVICE }`, and the client's side must then see
/// that answer. `Err` with `nsd`'s status if `nsd` answered the open itself, or an error's code.
fn open_served(dir: Handle, path: &str, server: Handle) -> Result<Forwarded, Status> {
    let (client, end) = channel_create().map_err(from_error)?;
    if let Err(e) = channel_write(dir, &open_msg(0, path), &[end]) {
        close(&[client, end]);
        return Err(from_error(e));
    }
    let result = served(client, server);
    close(&[client]);
    result
}

fn served(client: Handle, server: Handle) -> Result<Forwarded, Status> {
    // Whichever answers first: `nsd` itself (on the client end), or the forward (on `server`).
    let port = port_create().map_err(from_error)?;
    let watch = SIG_READABLE | SIG_PEER_CLOSED;
    let armed =
        wait_async(client, watch, port, 1).and_then(|()| wait_async(server, watch, port, 2));
    let packet = armed.and_then(|()| port_wait(port, deadline()));
    close(&[port]);
    let packet = packet.map_err(from_error)?;
    if packet.key == 1 {
        let status = next_status(client).unwrap_or(BAD_MESSAGE);
        return Err(status);
    }
    let msg = read(server, deadline()).map_err(from_error)?;
    let open = Open::decode(&msg.bytes)?;
    let forwarded = Forwarded {
        path: open.path.into(),
        flags: open.flags,
        handles: msg.handles.len(),
        on_behalf_of: open.on_behalf_of.map(|s| s.pid),
    };
    if let Some(&end) = msg.handles.first() {
        let _ = sumi_rt::serve::on_open(end, 0, kind::SERVICE);
    }
    close(&msg.handles);
    let answer = read(client, deadline()).map_err(from_error)?;
    let on_open = OnOpen::decode(&answer.bytes)?;
    if on_open.status != 0 || on_open.kind != kind::SERVICE {
        return Err(BAD_MESSAGE);
    }
    Ok(forwarded)
}

/// A fresh channel: the end to bind (a node connection) and the end to serve it on.
fn node_pair() -> Option<(Handle, Handle)> {
    channel_create().ok()
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(debug_log), Some(admin)) = (boot.take("debug_log"), boot.take("admin")) else {
        return 1;
    };
    LOG.store(debug_log.0, Ordering::Relaxed);
    let Ok(me) = own_pid() else {
        return 2;
    };
    let code = run(admin, me);
    if code == 0 {
        log(format_args!("all checks passed"));
    }
    code
}

fn run(admin: Handle, me: u64) -> i64 {
    // 1. Listing.
    let listing = ns::read_dir(admin, deadline());
    check!(10, listing.is_ok(), "read_dir: {listing:?}");
    let names: Vec<String> = listing
        .unwrap_or_default()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    check!(11, names == ["boot", "dev", "svc"], "names {names:?}");

    // 2. Bind and a forwarded open.
    let Some((x_client, x_server)) = node_pair() else {
        return 2;
    };
    let bound = ns::bind(admin, "/svc/x", x_client, deadline());
    check!(12, bound.is_ok(), "bind /svc/x: {bound:?}");
    let second = ns::open(admin, "", 0, deadline());
    check!(
        13,
        matches!(second, Ok((_, k)) if k == kind::DIR),
        "open \"\": {second:?}"
    );
    let Ok((second, _)) = second else { return 13 };
    let fwd = open_served(second, "/svc/x", x_server);
    check!(14, fwd.is_ok(), "open /svc/x: {:?}", fwd.as_ref().err());
    let Ok(fwd) = fwd else { return 14 };
    check!(
        15,
        fwd.path.is_empty() && fwd.flags == 0,
        "forwarded path {:?} flags {}",
        fwd.path,
        fwd.flags
    );
    check!(16, fwd.handles == 1, "forwarded {} handles", fwd.handles);
    check!(
        17,
        fwd.on_behalf_of == Some(me),
        "on_behalf_of {:?}, me {me}",
        fwd.on_behalf_of
    );

    // 3. A derived view and its deposit.
    let Ok(quota) = quota_create(1) else {
        return 20;
    };
    let Ok(watch) = handle_duplicate(quota, rights::READ) else {
        return 20;
    };
    let view = ns::derive(admin, &["/svc/x"], &[], quota, deadline());
    check!(21, view.is_ok(), "derive: {view:?}");
    let Ok(view) = view else { return 21 };
    let hello = ns::open(view, "/boot/hello", 0, deadline());
    check!(
        22,
        hello.err() == Some(NOT_FOUND),
        "/boot/hello in the view: {hello:?}"
    );
    let x = open_served(view, "/svc/x", x_server);
    check!(23, x.is_ok(), "/svc/x in the view: {:?}", x.err());
    let climb = ns::open(view, "/svc/../boot", 0, deadline());
    check!(24, climb.err() == Some(BAD_PATH), "/svc/../boot: {climb:?}");
    let used = quota_used(watch);
    check!(25, matches!(used, Ok(n) if n >= 1), "quota used {used:?}");
    close(&[view]);
    let mut used = quota_used(watch);
    for _ in 0..100 {
        if used == Ok(0) {
            break;
        }
        sleep(10 * MS);
        used = quota_used(watch);
    }
    check!(
        26,
        used == Ok(0),
        "quota used {used:?} 1 s after closing the view"
    );
    close(&[watch]);

    // 4. No room for a deposit.
    let Ok(empty) = quota_create(0) else {
        return 30;
    };
    let none = ns::derive(admin, &["/svc/x"], &[], empty, deadline());
    check!(
        31,
        none.err() == Some(from_error(Error::NoMemory)),
        "derive with 0 pages: {none:?}"
    );

    // 5. Scopes.
    let s1 = ns::bind_scope(admin, "/svc", deadline());
    check!(40, s1.is_ok(), "bind_scope /svc: {s1:?}");
    let Ok(s1) = s1 else { return 40 };
    let Some((y, y_server)) = node_pair() else {
        return 2;
    };
    let outside = ns::bind(s1, "/dev/y", y, deadline());
    check!(
        41,
        outside.err() == Some(from_error(Error::AccessDenied)),
        "bind /dev/y: {outside:?}"
    );
    close(&[y_server]);
    let s2 = ns::bind_scope(admin, "/svc", deadline());
    check!(42, s2.is_ok(), "second bind_scope /svc: {s2:?}");
    let Ok(s2) = s2 else { return 42 };
    let Some((z, z_server)) = node_pair() else {
        return 2;
    };
    let taken = ns::bind(s2, "/svc/x", z, deadline());
    check!(
        43,
        taken.err() == Some(from_error(Error::AccessDenied)),
        "rebind /svc/x: {taken:?}"
    );
    close(&[z_server, s1, s2]);

    // 6. Junk from a server.
    let Some((gift, gift_peer)) = node_pair() else {
        return 2;
    };
    for i in 0..10 {
        let handles: &[Handle] = if i == 3 { &[gift] } else { &[] };
        let sent = channel_write(x_server, b"junk junk", handles);
        check!(50, sent.is_ok(), "junk {i}: {sent:?}");
    }
    close(&[gift_peer]);
    let x = open_served(second, "/svc/x", x_server);
    check!(51, x.is_ok(), "/svc/x after junk: {:?}", x.err());

    // 7. A server that goes away, and comes back.
    close(&[x_server]);
    let gone = ns::open(second, "/svc/x", 0, deadline());
    check!(
        60,
        gone.err() == Some(UNAVAILABLE),
        "/svc/x with its server gone: {gone:?}"
    );
    let Some((x2_client, x2_server)) = node_pair() else {
        return 2;
    };
    let rebound = ns::bind(admin, "/svc/x", x2_client, deadline());
    check!(61, rebound.is_ok(), "rebind /svc/x: {rebound:?}");
    let x = open_served(second, "/svc/x", x2_server);
    check!(62, x.is_ok(), "/svc/x rebound: {:?}", x.err());
    let x = open_served(admin, "/svc/x", x2_server);
    check!(63, x.is_ok(), "/svc/x rebound, from admin: {:?}", x.err());

    // 8. Garbage.
    let code = garbage(second);
    if code != 0 {
        return code;
    }
    let listing = ns::read_dir(second, deadline());
    check!(
        80,
        listing.as_ref().is_ok_and(|l| l.len() == 3),
        "read_dir after garbage: {listing:?}"
    );
    let hello = ns::open(admin, "/boot/hello", 0, deadline());
    check!(
        81,
        matches!(hello, Ok((_, k)) if k == kind::FILE),
        "/boot/hello: {hello:?}"
    );
    let Ok((hello, _)) = hello else { return 81 };
    let mut request = [0u8; HEADER_LEN];
    let Ok(n) = Stat.encode(&mut request) else {
        return 82;
    };
    let mut reply = [0u8; 64];
    let info = call(
        hello,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline(),
    );
    check!(82, info.is_ok(), "Stat: {info:?}");
    let stat = StatReply::decode(&reply[..info.map_or(0, |i| i.bytes as usize)]);
    check!(
        83,
        stat == Ok(StatReply {
            size: 5,
            kind: kind::FILE,
            ..StatReply::default()
        }),
        "Stat reply {stat:?}"
    );

    // 9. The serving helper's trust gate.
    let who = opened_for(hello);
    check!(
        84,
        who == Ok(Some(me)),
        "/boot/hello opened for {who:?}, me {me}"
    );
    let forged = forged_open(hello);
    check!(85, forged.is_ok(), "forged open: {:?}", forged.err());
    let Ok(forged) = forged else { return 85 };
    let who = opened_for(forged);
    check!(86, who == Ok(None), "forged open opened for {who:?}");
    // The stub's own bookkeeping: its first connection is unchanged.
    let who = opened_for(hello);
    check!(
        87,
        who == Ok(Some(me)),
        "/boot/hello now opened for {who:?}"
    );
    close(&[forged, hello, second, x2_server, admin]);
    0
}

/// Asks `ns_bootstub`, on its connection `conn`, whom the server said `conn` was opened for.
fn opened_for(conn: Handle) -> Result<Option<u64>, Status> {
    let mut request = raw(WHO, 0, &[]);
    let mut reply = [0u8; 64];
    let info =
        call(conn, &mut request, &[], &mut reply, &mut [], deadline()).map_err(from_error)?;
    let bytes = &reply[..(info.bytes as usize).min(reply.len())];
    let header = Header::decode(bytes)?;
    if header.status != 0 {
        return Err(header.status);
    }
    match bytes.get(HEADER_LEN..HEADER_LEN + 9) {
        Some([0, ..]) => Ok(None),
        Some([1, pid @ ..]) => Ok(Some(u64::from_le_bytes(
            pid.try_into().map_err(|_| BAD_MESSAGE)?,
        ))),
        _ => Err(BAD_MESSAGE),
    }
}

/// Writes an `Open("hello")` claiming to be on behalf of [`FORGED`] straight to `conn`, one of
/// `ns_bootstub`'s accepted connections (not its `outgoing`): the new connection, once
/// `OnOpen` says it was opened.
fn forged_open(conn: Handle) -> Result<Handle, Status> {
    let stamp = Stamp {
        pid: FORGED,
        app: FORGED,
        uid: 0,
        gid: 0,
        ngroups: 0,
        groups: [0; sumi_rt::MAX_GROUPS],
    };
    let mut msg = vec![0u8; 256];
    let n = Open {
        flags: 0,
        mode: 0o644,
        path: "hello",
        on_behalf_of: Some(stamp),
    }
    .encode(&mut msg)?;
    msg.truncate(n);
    let (client, end) = channel_create().map_err(from_error)?;
    if let Err(e) = channel_write(conn, &msg, &[end]) {
        close(&[client, end]);
        return Err(from_error(e));
    }
    let answer = read(client, deadline()).map_err(from_error).and_then(|m| {
        close(&m.handles);
        OnOpen::decode(&m.bytes)
    });
    match answer {
        Ok(OnOpen { status: 0, kind }) if kind == kind::FILE => Ok(client),
        Ok(OnOpen { status, .. }) => {
            close(&[client]);
            Err(if status == 0 { BAD_MESSAGE } else { status })
        }
        Err(status) => {
            close(&[client]);
            Err(status)
        }
    }
}

/// One malformed message for `nsd_survives_garbage`: its bytes, how many fresh channel ends it
/// carries, and the answer: `Reply(status)` on the connection, `OnOpen(status)` on the
/// server end it carries first, or nothing.
enum Answer {
    Reply(Status),
    OnOpen(Status),
    Nothing,
}

fn garbage_message(i: usize) -> (Vec<u8>, usize, Answer) {
    let denied = from_error(Error::AccessDenied);
    match i % 12 {
        // A truncated header.
        0 => (vec![1, 0, 0, 0, 2, 0, 0], 0, Answer::Reply(BAD_MESSAGE)),
        // An unknown ordinal.
        1 => (raw(9999, 0, &[1, 2, 3]), 0, Answer::Reply(UNSUPPORTED)),
        // A trailing byte.
        2 => {
            let mut m = raw(dir::READ_DIR, 0, &[0; 4]);
            m.push(0);
            (m, 0, Answer::Reply(BAD_MESSAGE))
        }
        // A path length past the end of the buffer.
        3 => {
            let mut body = 300u16.to_le_bytes().to_vec();
            body.extend_from_slice(b"/svc/q");
            (raw(dir::BIND, 0, &body), 1, Answer::Reply(BAD_MESSAGE))
        }
        // `..`.
        4 => (open_msg(0, "/svc/../boot"), 1, Answer::OnOpen(BAD_PATH)),
        // An Open without a server end.
        5 => (open_msg(0, "/svc"), 0, Answer::Nothing),
        // A Bind with two handles.
        6 => {
            let mut body = 6u16.to_le_bytes().to_vec();
            body.extend_from_slice(b"/svc/q");
            (raw(dir::BIND, 0, &body), 2, Answer::Reply(BAD_MESSAGE))
        }
        // A Derive with 70 paths.
        7 => {
            let mut body = vec![70, 0];
            for _ in 0..70 {
                body.extend_from_slice(&4u16.to_le_bytes());
                body.extend_from_slice(b"/svc");
            }
            (raw(dir::DERIVE, 0, &body), 2, Answer::Reply(BAD_MESSAGE))
        }
        // A BindScope on a connection without a scope.
        8 => {
            let mut buf = [0u8; 32];
            let n = BindScope { scope: "/svc" }.encode(&mut buf).unwrap_or(0);
            (buf[..n].to_vec(), 1, Answer::Reply(denied))
        }
        // Flags in the header.
        9 => (
            raw(dir::READ_DIR, 4, &[0; 4]),
            0,
            Answer::Reply(BAD_MESSAGE),
        ),
        // An unknown open flag.
        10 => {
            let mut m = open_msg(0, "/svc");
            m[HEADER_LEN] = 0x80;
            (m, 1, Answer::OnOpen(BAD_MESSAGE))
        }
        // An Open with two handles.
        _ => (open_msg(0, "/svc"), 2, Answer::OnOpen(BAD_MESSAGE)),
    }
}

/// `nsd_survives_garbage`: [`GARBAGE`] malformed messages on `conn`, each answered as
/// [`garbage_message`] says before the next is sent.
fn garbage(conn: Handle) -> i64 {
    for i in 0..GARBAGE {
        let (msg, ends, answer) = garbage_message(i);
        // Fresh channels: the first end is sent, the other kept to read an `OnOpen` from.
        let mut sent = Vec::new();
        let mut kept = Vec::new();
        for _ in 0..ends {
            let Ok((ours, theirs)) = channel_create() else {
                return 2;
            };
            kept.push(ours);
            sent.push(theirs);
        }
        let written = channel_write(conn, &msg, &sent);
        check!(70, written.is_ok(), "garbage {i}: write {written:?}");
        let got = match answer {
            Answer::Reply(want) => next_status(conn).filter(|&s| s == want),
            Answer::OnOpen(want) => next_status(kept[0]).filter(|&s| s == want),
            Answer::Nothing => Some(0),
        };
        check!(
            71,
            got.is_some(),
            "garbage {i} ({:02x?}): no or the wrong answer",
            &msg[..msg.len().min(24)]
        );
        close(&kept);
    }
    0
}
