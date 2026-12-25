//! The namespace client (spec §10.4, §11): opening paths through a directory connection, and
//! the namespace service's requests on a view connection.
//!
//! - [`open`] pipelines: it writes `Open` with the server end of a fresh channel and waits for
//!   that channel's `OnOpen`, so the connection it returns speaks the opened node's protocol.
//! - [`derive`], [`bind`], [`unbind`] and [`bind_scope`] are requests with a bare status reply,
//!   made with [`call`](crate::call)'s two halves so that the handles they give away are
//!   closed if the request could not be sent. Each waits for its reply until a deadline
//!   (carried item 7): the namespace service answers at once, but a supervisor must not hang
//!   on a service that is gone wrong, and a lost reply (`nsd` logs a reply it could not write
//!   to a scope holder) would otherwise be waited for forever. A late reply is discarded by
//!   the next request on the connection, as `call` discards stale replies.
//! - Errors are protocol statuses: the service's, or a kernel [`Error`]'s code
//!   ([`from_error`]).
//!
//! As for `call`, **one thread at a time** may make requests on a connection.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
#[cfg(not(feature = "std"))]
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::dir::{self, Bind, BindScope, Derive, OnOpen, Open, ReadDir, ReadDirReply, Unbind};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNAVAILABLE, from_error};

use crate::call::{send, wait_reply};
use crate::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER,
    channel_create, channel_read, clock_get, handle_close, timer_create, timer_set, wait_one,
};

/// The bootstrap `ns` handle until it is taken (0: none). [`bootstrap`](crate::bootstrap)
/// puts it here.
#[cfg(not(feature = "std"))]
pub(crate) static ROOT: AtomicU64 = AtomicU64::new(0);

/// How long [`open_wait`] waits between tries.
const RETRY_NS: u64 = 50_000_000;
/// The most `ReadDir` rounds [`read_dir`] makes (a server that never says "the end" is
/// `BAD_MESSAGE` after them).
const READ_DIR_ROUNDS: usize = 4096;

/// The process's namespace handle (bootstrap name `ns`, a connection to its view's root),
/// taken once: `None` after the first call, or if it was started without one. Also what
/// [`Bootstrap::take("ns")`](crate::Bootstrap::take) returns. Call [`bootstrap`](crate::bootstrap)
/// first.
#[cfg(not(feature = "std"))]
pub fn root() -> Option<Handle> {
    // Relaxed: only the handle value passes through it, and the swap gives it to one caller.
    match ROOT.swap(0, Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// Under `std`: a new connection to the root of the process's view
/// (`std::os::sumi::ns::fresh_root`), owned by the caller, each call (plan 7b ruling G13: `std`
/// keeps the start-up `ns`, the one owner of it in the process). `None` if the process has no
/// namespace, or the open failed.
#[cfg(feature = "std")]
pub fn root() -> Option<Handle> {
    use std::os::sumi::handle::IntoRawHandle;
    std::os::sumi::ns::fresh_root()
        .ok()
        .map(|h| Handle(h.into_raw_handle()))
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Writes `Open { flags, mode, path }` with the server end `server` on `dir`. On an error
/// `server` is closed.
fn send_open(dir: Handle, path: &str, flags: u32, mode: u16, server: Handle) -> Result<(), Status> {
    let open = Open {
        flags,
        mode,
        path,
        on_behalf_of: None,
    };
    let mut buf = vec![0u8; open.encoded_len()];
    let sent = open
        .encode(&mut buf)
        .and_then(|n| crate::channel_write(dir, &buf[..n], &[server]).map_err(from_error));
    if sent.is_err() {
        close(&[server]);
    }
    sent
}

/// Waits until `deadline_ns` for the `OnOpen` on `client`: the node's kind, or the open's
/// status. Each wait is `wait(client, deadline_ns)`'s, which may return early (the channel is
/// looked at again).
fn await_on_open(
    client: Handle,
    deadline_ns: u64,
    wait: impl Fn(Handle, u64) -> Result<(), Error>,
) -> Result<u32, Status> {
    let mut buf = [0u8; 64];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    loop {
        let mut info = MsgInfo::default();
        match channel_read(client, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                let len = (info.bytes as usize).min(buf.len());
                let on_open = OnOpen::decode(&buf[..len])?;
                return if on_open.status == OK {
                    Ok(on_open.kind)
                } else {
                    Err(on_open.status)
                };
            }
            Err(Error::ShouldWait) => wait(client, deadline_ns).map_err(from_error)?,
            // Too large to be an `OnOpen`.
            Err(Error::Invalid) => return Err(BAD_MESSAGE),
            Err(e) => return Err(from_error(e)),
        }
    }
}

/// Opens `path` through the directory connection `dir` with `flags` (`dir::NODE` or 0),
/// waiting until `deadline_ns` (absolute; `0` polls, `WAIT_FOREVER`) for the answer. Returns
/// the new connection and the node's kind, or the status: the server's (`NOT_FOUND`,
/// `UNAVAILABLE`, `BAD_PATH`, …), `BAD_MESSAGE` for a path longer than `PATH_MAX` or a
/// garbled answer, or a kernel error's (`TimedOut`, `PeerClosed` if the server closed the
/// connection without answering).
pub fn open(
    dir: Handle,
    path: &str,
    flags: u32,
    deadline_ns: u64,
) -> Result<(Handle, u32), Status> {
    open_mode(dir, path, flags, CREATE_MODE, deadline_ns)
}

/// The mode of a file that an [`open`] with `dir::CREATE` makes: what the servers gave every
/// file before an open carried its own.
pub const CREATE_MODE: u16 = 0o644;

/// [`open`] with the `mode` a `dir::CREATE` gives the file it makes (the server keeps its
/// `dir::CREATE_MODE_BITS`).
pub fn open_mode(
    dir: Handle,
    path: &str,
    flags: u32,
    mode: u16,
    deadline_ns: u64,
) -> Result<(Handle, u32), Status> {
    open_with(dir, path, flags, mode, deadline_ns, wait_readable)
}

/// Waits with `wait_one` for `h` to be readable or its peer closed.
pub(crate) fn wait_readable(h: Handle, deadline_ns: u64) -> Result<(), Error> {
    wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns).map(drop)
}

/// [`open_mode`], each wait for the answer `wait(client, deadline_ns)`'s: for a supervisor that
/// serves something itself while it waits (`supervise::Ctx::wait`), and for a program that ends
/// the wait by closing `client` from another thread. If that happens as the answer comes, this
/// can still return `client`, closed.
pub fn open_with(
    dir: Handle,
    path: &str,
    flags: u32,
    mode: u16,
    deadline_ns: u64,
    wait: impl Fn(Handle, u64) -> Result<(), Error>,
) -> Result<(Handle, u32), Status> {
    let (client, server) = channel_create().map_err(from_error)?;
    let result = send_open(dir, path, flags, mode, server)
        .and_then(|()| await_on_open(client, deadline_ns, wait));
    match result {
        Ok(kind) => Ok((client, kind)),
        Err(status) => {
            close(&[client]);
            Err(status)
        }
    }
}

/// Sleeps until `deadline_ns` (on a timer). `false` if no timer could be made.
pub(crate) fn sleep_until(deadline_ns: u64) -> bool {
    let Ok(timer) = timer_create() else {
        return false;
    };
    let slept = timer_set(timer, deadline_ns).is_ok()
        && wait_one(timer, SIG_SIGNALED, WAIT_FOREVER).is_ok();
    close(&[timer]);
    slept
}

/// [`open`], retrying `NOT_FOUND` and `UNAVAILABLE` every 50 ms until `deadline_ns` (for a
/// service that is not bound yet, or restarting); the last status once the next try would
/// start past it.
pub fn open_wait(
    dir: Handle,
    path: &str,
    flags: u32,
    deadline_ns: u64,
) -> Result<(Handle, u32), Status> {
    loop {
        match open(dir, path, flags, deadline_ns) {
            Err(status) if status == NOT_FOUND || status == UNAVAILABLE => {
                let next = clock_get().saturating_add(RETRY_NS);
                if next >= deadline_ns || !sleep_until(next) {
                    return Err(status);
                }
            }
            result => return result,
        }
    }
}

/// Sends the request `msg` (a whole message) with `handles` on `conn` and waits until
/// `deadline_ns` for its bare status reply (`TimedOut`'s status after it). The handles are given
/// away whatever happens: closed if the request could not be sent.
fn status_call(
    conn: Handle,
    msg: &mut [u8],
    handles: &[Handle],
    deadline_ns: u64,
) -> Result<(), Status> {
    let txid = match send(conn, msg, handles) {
        Ok(txid) => txid,
        Err(e) => {
            close(handles);
            return Err(from_error(e));
        }
    };
    let mut reply = [0u8; HEADER_LEN];
    let mut reply_handles = [Handle(0); MSG_MAX_HANDLES];
    let info =
        wait_reply(conn, txid, &mut reply, &mut reply_handles, deadline_ns).map_err(from_error)?;
    close(&reply_handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
    let header = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])?;
    if header.status == OK {
        Ok(())
    } else {
        Err(header.status)
    }
}

/// Encodes a message into a fresh buffer of `len` bytes. On an error `handles` are closed.
fn encoded(
    len: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    handles: &[Handle],
) -> Result<Vec<u8>, Status> {
    let mut buf = vec![0u8; len];
    match encode(&mut buf) {
        Ok(n) => {
            buf.truncate(n);
            Ok(buf)
        }
        Err(status) => {
            close(handles);
            Err(status)
        }
    }
}

/// The bytes a message holding these paths takes at most: a header, two counts, and each path
/// with its two-byte length.
fn paths_len<'a>(paths: impl Iterator<Item = &'a str>) -> usize {
    HEADER_LEN + 2 + paths.map(|p| 2 + p.len()).sum::<usize>()
}

/// Makes a new view from the one `view` connects to (on a view root connection): `keep`
/// paths linked live, each `add` path mounted to its node connection in the new view only
/// (spec §11.4). The deposit is taken from `quota`. Returns a connection to the new view's
/// root (its `ns` handle for a child). `quota` and the add connections are given away
/// whatever happens. The reply must come by `deadline_ns`.
pub fn derive(
    view: Handle,
    keep: &[&str],
    add: &[(&str, Handle)],
    quota: Handle,
    deadline_ns: u64,
) -> Result<Handle, Status> {
    let given: Vec<Handle> = core::iter::once(quota)
        .chain(add.iter().map(|&(_, h)| h))
        .collect();
    let (client, server) = match channel_create() {
        Ok(pair) => pair,
        Err(e) => {
            close(&given);
            return Err(from_error(e));
        }
    };
    let mut handles = vec![server];
    handles.extend(&given);
    let request = Derive {
        keep: keep.to_vec(),
        add: add.iter().map(|&(p, _)| p).collect(),
    };
    let len = paths_len(keep.iter().chain(&request.add).copied());
    let result = encoded(len, |b| request.encode(b), &handles)
        .and_then(|mut msg| status_call(view, &mut msg, &handles, deadline_ns));
    match result {
        Ok(()) => Ok(client),
        Err(status) => {
            close(&[client]);
            Err(status)
        }
    }
}

/// Mounts the node connection `node` at `path` in the view `conn` connects to, through its
/// bind scope (spec §11.3). `node` is given away whatever happens. The reply must come by
/// `deadline_ns`.
pub fn bind(conn: Handle, path: &str, node: Handle, deadline_ns: u64) -> Result<(), Status> {
    let mut msg = encoded(
        paths_len(core::iter::once(path)),
        |b| Bind { path }.encode(b),
        &[node],
    )?;
    status_call(conn, &mut msg, &[node], deadline_ns)
}

/// Closes the mount at `path` (bound through `conn`), leaving its node dead. The reply must
/// come by `deadline_ns`.
pub fn unbind(conn: Handle, path: &str, deadline_ns: u64) -> Result<(), Status> {
    let mut msg = encoded(
        paths_len(core::iter::once(path)),
        |b| Unbind { path }.encode(b),
        &[],
    )?;
    status_call(conn, &mut msg, &[], deadline_ns)
}

/// A new connection to the same view with the narrower bind scope `scope` (at or below
/// `conn`'s). The reply must come by `deadline_ns`.
pub fn bind_scope(conn: Handle, scope: &str, deadline_ns: u64) -> Result<Handle, Status> {
    let (client, server) = channel_create().map_err(from_error)?;
    let result = encoded(
        paths_len(core::iter::once(scope)),
        |b| BindScope { scope }.encode(b),
        &[server],
    )
    .and_then(|mut msg| status_call(conn, &mut msg, &[server], deadline_ns));
    match result {
        Ok(()) => Ok(client),
        Err(status) => {
            close(&[client]);
            Err(status)
        }
    }
}

/// The names in the directory `dir` of the view `view`: what is bound there now, for a program
/// that makes a view (`sumi_config::session_view`). The directory must be opened and read by
/// `deadline_ns`.
pub fn names_in(view: Handle, dir: &str, deadline_ns: u64) -> Result<Vec<String>, Status> {
    let (conn, _) = open(view, dir, 0, deadline_ns)?;
    let entries = read_dir(conn, deadline_ns);
    close(&[conn]);
    Ok(entries?.into_iter().map(|(name, _)| name).collect())
}

/// Every entry of the directory `dir` connects to: `(name, kind)`, in the server's order.
/// Each page's answer must come by `deadline_ns` (absolute; `WAIT_FOREVER` for none):
/// `dir` may be any server's directory, not only `nsd`'s, so a server that never answers
/// ends in `TimedOut` rather than a hang.
pub fn read_dir(dir: Handle, deadline_ns: u64) -> Result<Vec<(String, u32)>, Status> {
    let mut entries = Vec::new();
    each_entry(dir, deadline_ns, &mut |name, kind| {
        entries.push((String::from(name), kind));
        true
    })?;
    Ok(entries)
}

/// The same as [`read_dir`], but told one by one to `each` and not kept, for a directory that can
/// have very many entries. When `each` says `false`, no further page is asked for, and that is no
/// error.
pub fn each_entry(
    dir: Handle,
    deadline_ns: u64,
    each: &mut dyn FnMut(&str, u32) -> bool,
) -> Result<(), Status> {
    let mut cursor = 0;
    let mut reply = vec![0u8; HEADER_LEN + 10 + dir::READ_DIR_MAX];
    let mut reply_handles = [Handle(0); MSG_MAX_HANDLES];
    for _ in 0..READ_DIR_ROUNDS {
        let mut request = [0u8; HEADER_LEN + 8];
        let n = ReadDir { cursor }.encode(&mut request)?;
        let info = crate::call(
            dir,
            &mut request[..n],
            &[],
            &mut reply,
            &mut reply_handles,
            deadline_ns,
        )
        .map_err(from_error)?;
        close(&reply_handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
        let bytes = &reply[..(info.bytes as usize).min(reply.len())];
        let header = Header::decode(bytes)?;
        if header.status != OK {
            return Err(header.status);
        }
        let page = ReadDirReply::decode(bytes)?;
        if !page.entries.iter().all(|e| each(e.name, e.kind)) || page.next_cursor == 0 {
            return Ok(());
        }
        if page.entries.is_empty() {
            // No progress: it would never end.
            return Err(BAD_MESSAGE);
        }
        cursor = page.next_cursor;
    }
    Err(BAD_MESSAGE)
}
