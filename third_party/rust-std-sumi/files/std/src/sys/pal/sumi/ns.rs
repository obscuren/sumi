//! `std`'s namespace and file protocol client (services spec §10.4–§10.5; consoles spec
//! §11.4): what `std::fs`, `set_current_dir`, `std::process` and `std::os::sumi::ns` open paths
//! with.
//!
//! - **Paths.** A program's path is resolved first ([`resolve`]): lexically against the working
//!   directory with `sumi_proto::path::join_normalised`, so what goes on the wire is absolute
//!   and never holds `.` or `..` (plan 7b Review Focus 4). It is opened from the root of the
//!   process's view: the start-up `ns` connection, which a leading `/` is allowed on.
//! - **Opens** (ruling G13). Each `Open` carries the server end of a fresh channel and is
//!   written on the start-up `ns` connection without a lock: one `channel_write` is atomic, and
//!   `Open` has no reply there. A full queue there (64 messages) is waited out
//!   ([`write_waiting`]), never an error. Its answer (`OnOpen`) comes on the new channel, which
//!   only the opener holds. So two threads opening at once each get their own answer (Review
//!   Focus 5: `std-rules`' `parallel_opens`, and `opens_outrun_the_queue` for more opens than
//!   the queue holds), and nothing `std` writes on the start-up connection waits for a reply on
//!   it.
//! - **Requests** on an opened connection ([`call`]: `Stat`, `Read`, `ReadDir`, and the write
//!   side: `Write`, `SetSize`, `SetTimes`, `Sync`, `Mkdir`, `Unlink`, `Rename`, `SetMode`; and a program's
//!   object: `GetSlice`, `GetSnapshot`, `GetVmo`) carry a fresh
//!   `txid`, and the reply is the first message with that `txid` (anything else read meanwhile,
//!   a late reply, is dropped). One thread at a time makes requests on a connection: its
//!   owner (`File`, `ReadDir`, stdin) holds a lock or a `&mut` while it does.
//! - **Waits** have no deadline, as a read of a file does not on Unix; a server that is gone
//!   ends them (`PeerClosed`, `BrokenPipe`). The exceptions are the PAL's own read of the
//!   wall clock (`time.rs`, ruling H20), which uses [`open_until`] and [`call_until`], and
//!   `TcpStream::connect_timeout` (`net.rs`), whose open of `/svc/net` uses [`open_until`].
//! - **Statuses** map to `io::ErrorKind`s ([`status_error`]).

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::dir::{OnOpen, Open, READ_DIR_MAX, ReadDir, ReadDirReply};
use sumi_proto::file::{
    GetSlice, GetSliceReply, GetSnapshot, GetSnapshotReply, GetVmo, GetVmoReply, READ_MAX, Read,
    ReadReply, SetSize, SetTimes, Stat, StatReply, Sync, WRITE_MAX, Write, WriteReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{OK, Status, from_error, path};
use sumi_sys::{Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAIT_FOREVER};

use crate::io;
use crate::sync::atomic::{AtomicU32, Ordering};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::{error, startup};

/// The bytes a reply to `Read` takes at most: a header, the length and [`READ_MAX`] bytes.
pub const READ_REPLY_MAX: usize = HEADER_LEN + 4 + READ_MAX;
/// A page of memory, the unit a quota counts.
const PAGE: u64 = 4096;
/// The most `ReadDir` pages [`read_dir`] asks for (a server that never says "the end" is an
/// error after them).
const READ_DIR_ROUNDS: usize = 4096;

/// `path` (bytes of the program's) resolved against the working directory: absolute, without
/// `.` or `..`, as `sumi_proto::path::check` accepts it. Not UTF-8, or breaking the path rules
/// (a name longer than 255 bytes, a NUL, longer than 1024 bytes in all), is `InvalidInput`.
pub fn resolve(path: &[u8]) -> io::Result<String> {
    let path = crate::str::from_utf8(path)
        .map_err(|_| io::const_error!(io::ErrorKind::InvalidInput, "a path that is not UTF-8"))?;
    let cwd = startup::cwd();
    // The working directory passed `path::check` when it was set; `/` if it somehow did not.
    let cwd = crate::str::from_utf8(&cwd).unwrap_or("/");
    path::join_normalised(cwd, path).map_err(status_error)
}

/// Opens the program's `path` ([`resolve`]d first); the connection and the node's kind.
pub fn open(path: &[u8]) -> io::Result<(OwnedHandle, u32)> {
    open_resolved(&resolve(path)?)
}

/// A new connection to the root of the process's view: `Open("", 0)` on the start-up `ns`
/// connection, never a duplicate of it.
pub fn fresh_root() -> io::Result<OwnedHandle> {
    open_resolved("").map(|(conn, _)| conn)
}

/// Opens `path`, already resolved (or `""`: the root itself), from the root of the process's
/// view: the connection and the node's kind. `NotFound` if the process has no namespace.
pub fn open_resolved(path: &str) -> io::Result<(OwnedHandle, u32)> {
    open_flags(path, 0)
}

/// [`open_resolved`] with the `Open` flags `flags` (`std::os::sumi::ns::open`'s).
pub fn open_flags(path: &str, flags: u32) -> io::Result<(OwnedHandle, u32)> {
    open_until(path, flags, WAIT_FOREVER)
}

/// [`open_flags`] with the `mode` a `CREATE` gives the file (`std::fs::OpenOptions`'s).
pub fn open_flags_mode(path: &str, flags: u32, mode: u16) -> io::Result<(OwnedHandle, u32)> {
    open_mode_until(path, flags, mode, WAIT_FOREVER)
}

/// [`open_flags`] giving up (`TimedOut`) once the monotonic clock reaches `deadline`
/// ([`WAIT_FOREVER`]: never). For the PAL's own clock read (ruling H20) and
/// `TcpStream::connect_timeout`.
pub(crate) fn open_until(path: &str, flags: u32, deadline: u64) -> io::Result<(OwnedHandle, u32)> {
    open_mode_until(path, flags, CREATE_MODE, deadline)
}

/// The mode of a file an open makes unless `OpenOptionsExt::mode` says otherwise: what every
/// program has seen from the servers (Sumi's `std` has no umask).
pub(crate) const CREATE_MODE: u16 = 0o644;

fn open_mode_until(
    path: &str,
    flags: u32,
    mode: u16,
    deadline: u64,
) -> io::Result<(OwnedHandle, u32)> {
    let Some(root) = startup::std_handle(startup::NS) else {
        return Err(io::const_error!(
            io::ErrorKind::NotFound,
            "the process has no namespace (no `ns` handle)",
        ));
    };
    let open = Open {
        flags,
        mode,
        path,
        on_behalf_of: None,
    };
    let mut msg = vec![0u8; open.encoded_len()];
    let n = open.encode(&mut msg).map_err(status_error)?;
    let (client, server) = sumi_sys::channel_create().map_err(error)?;
    let (client, server) = (
        OwnedHandle::from_raw(client.0),
        OwnedHandle::from_raw(server.0),
    );
    // On success the server end has left this process (a failed write leaves it here, and
    // dropping it closes it).
    write_waiting(root, &msg[..n], &[server.sys()], deadline)?;
    let _ = server.into_raw();
    let kind = await_on_open(client.sys(), deadline)?;
    Ok((client, kind))
}

/// Writes a message on the shared start-up connection `root`. Its queue holds at most
/// `CHANNEL_QUEUE_MAX` (64) messages, and every thread writes its `Open` there without a lock
/// (ruling G13), so many threads opening while the namespace service lags can find it full
/// (`ShouldWait`): the write then waits for room (`SIG_WRITABLE`, raised as the queue drains)
/// and is tried again, until `deadline` ([`WAIT_FOREVER`] for all but [`open_until`]'s callers
/// with a deadline). A gone service ends it (`PeerClosed`). The handles stay here until a write
/// succeeds.
fn write_waiting(root: Handle, bytes: &[u8], handles: &[Handle], deadline: u64) -> io::Result<()> {
    loop {
        match sumi_sys::channel_write(root, bytes, handles) {
            Err(Error::ShouldWait) => {
                sumi_sys::wait_one(root, SIG_WRITABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(error)?;
            }
            result => return result.map_err(error),
        }
    }
}

/// Waits for the `OnOpen` on a new connection: the node's kind, or the open's status.
fn await_on_open(client: Handle, deadline: u64) -> io::Result<u32> {
    let mut buf = [0u8; 64];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    loop {
        let mut info = MsgInfo::default();
        match sumi_sys::channel_read(client, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                let len = (info.bytes as usize).min(buf.len());
                let on_open = OnOpen::decode(&buf[..len]).map_err(status_error)?;
                return if on_open.status == OK {
                    Ok(on_open.kind)
                } else {
                    Err(status_error(on_open.status))
                };
            }
            Err(Error::ShouldWait) => {
                sumi_sys::wait_one(client, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(error)?;
            }
            // Larger than any `OnOpen`: the connection is dropped with it.
            Err(Error::Invalid) => return Err(status_error(sumi_proto::BAD_MESSAGE)),
            Err(e) => return Err(error(e)),
        }
    }
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = sumi_sys::handle_close(h);
    }
}

/// The next `txid` [`call`] hands out (0 is skipped: it marks events).
static NEXT_TXID: AtomicU32 = AtomicU32::new(1);

/// Sends `request` (a whole message, `txid` set here) on `conn` and waits for its reply into
/// `reply`; the reply's length. A reply whose status is not `OK` is that status's error. Any
/// handles that come with the reply are closed.
pub(crate) fn call(conn: Handle, request: &mut [u8], reply: &mut [u8]) -> io::Result<usize> {
    call_until(conn, request, reply, WAIT_FOREVER)
}

/// [`call`], giving up (`TimedOut`) once the monotonic clock reaches `deadline`.
pub(crate) fn call_until(
    conn: Handle,
    request: &mut [u8],
    reply: &mut [u8],
    deadline: u64,
) -> io::Result<usize> {
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let (len, count) = call_with(conn, request, None, reply, &mut handles, deadline)?;
    close(&handles[..count]);
    Ok(len)
}

/// [`call`], giving `give` with the request (it leaves this process once the request is
/// written, and is closed if it cannot be) and keeping the reply's handles: they go to the
/// start of `keep`, the caller's to close. The reply's length and its handle count.
fn call_with(
    conn: Handle,
    request: &mut [u8],
    give: Option<OwnedHandle>,
    reply: &mut [u8],
    keep: &mut [Handle; MSG_MAX_HANDLES],
    deadline: u64,
) -> io::Result<(usize, usize)> {
    let txid = loop {
        // Relaxed: only uniqueness matters, which the atomic increment gives on any core.
        let txid = NEXT_TXID.fetch_add(1, Ordering::Relaxed);
        if txid != 0 {
            break txid;
        }
    };
    set_txid(request, txid).map_err(status_error)?;
    let one;
    let given: &[Handle] = match &give {
        Some(h) => {
            one = [h.sys()];
            &one
        }
        None => &[],
    };
    sumi_sys::channel_write(conn, request, given).map_err(error)?;
    // Written: the handle has left this process.
    if let Some(h) = give {
        let _ = h.into_raw();
    }
    loop {
        let mut info = MsgInfo::default();
        let read = sumi_sys::channel_read(conn, reply, keep, &mut info);
        let (len, count) = match read {
            Ok(()) => (
                (info.bytes as usize).min(reply.len()),
                (info.handles as usize).min(MSG_MAX_HANDLES),
            ),
            Err(Error::ShouldWait) => {
                sumi_sys::wait_one(conn, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(error)?;
                continue;
            }
            Err(Error::Invalid) if info.bytes as usize > reply.len() => {
                if discard_oversized(conn, &info, txid)? {
                    return Err(status_error(sumi_proto::BAD_MESSAGE));
                }
                continue;
            }
            Err(e) => return Err(error(e)),
        };
        // A message without a header, or with another `txid`, is not the reply: dropped.
        match Header::decode(&reply[..len]) {
            Ok(header) if header.txid == txid => {
                if header.status != OK {
                    close(&keep[..count]);
                    return Err(status_error(header.status));
                }
                return Ok((len, count));
            }
            _ => close(&keep[..count]),
        }
    }
}

/// A new memory object holding a copy of the file `conn` connects to (`GetVmo`), paid for
/// from a quota of the file's size in pages; the object and the file's size.
pub(crate) fn get_vmo(conn: Handle) -> io::Result<(OwnedHandle, u64)> {
    let size = stat(conn)?.size;
    let pages = size.div_ceil(PAGE).max(1);
    let quota = OwnedHandle::from_raw(sumi_sys::quota_create(pages).map_err(error)?.0);
    let mut request = [0u8; HEADER_LEN];
    let n = GetVmo.encode(&mut request).map_err(status_error)?;
    let mut reply = [0u8; HEADER_LEN + 8];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let (len, count) = call_with(
        conn,
        &mut request[..n],
        Some(quota),
        &mut reply,
        &mut handles,
        WAIT_FOREVER,
    )?;
    let got: Vec<OwnedHandle> = handles[..count]
        .iter()
        .map(|h| OwnedHandle::from_raw(h.0))
        .collect();
    let size = GetVmoReply::decode(&reply[..len])
        .map_err(status_error)?
        .size;
    match <[OwnedHandle; 1]>::try_from(got) {
        Ok([vmo]) => Ok((vmo, size)),
        Err(_) => Err(status_error(sumi_proto::BAD_MESSAGE)),
    }
}

/// The memory object behind the file `conn` connects to, nothing copied, and the file's size
/// (`GetSlice`, phase 7.7): from a server whose files are ranges of one read-only object
/// (`sysfsd`, the system image). The handle can be read, mapped and mapped executable, and
/// never written; a program started from it shares the file's pages. `(None, 0)` for an
/// empty file, which has no object. A server that does not share its files answers
/// `Unsupported`: `ramfsd` makes a snapshot then ([`get_snapshot`]), and from `/boot`
/// [`get_vmo`] takes a copy (`ramfsd` refuses that).
pub(crate) fn get_slice(conn: Handle) -> io::Result<(Option<OwnedHandle>, u64)> {
    let mut request = [0u8; HEADER_LEN];
    let n = GetSlice.encode(&mut request).map_err(status_error)?;
    let mut reply = [0u8; HEADER_LEN + 8];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let (len, count) = call_with(
        conn,
        &mut request[..n],
        None,
        &mut reply,
        &mut handles,
        WAIT_FOREVER,
    )?;
    let mut got: Vec<OwnedHandle> = handles[..count]
        .iter()
        .map(|h| OwnedHandle::from_raw(h.0))
        .collect();
    let size = GetSliceReply::decode(&reply[..len])
        .map_err(status_error)?
        .size;
    match (got.len(), size) {
        (0, 0) => Ok((None, 0)),
        (1, 1..) => Ok((got.pop(), size)),
        _ => Err(status_error(sumi_proto::BAD_MESSAGE)),
    }
}

/// A snapshot of the file `conn` connects to (`GetSnapshot`, phase 7.8): a new memory object
/// holding the file as it is now, frozen by its server, so that it can be run and mapped
/// executable and is never written again, paid for from a quota of the file's size in pages
/// made from this process's own job (as [`get_vmo`]'s); the object and the file's size. The
/// handle has `READ | MAP | EXECUTE | DUPLICATE | TRANSFER`. `(None, 0)` for an empty file,
/// which has no object. Only `ramfsd` answers it, and only for a file this process may
/// execute (its mode's `x` bit): `PermissionDenied` otherwise; every other server answers
/// `Unsupported`. A file that grew past the quota between the `Stat` and the request is
/// `StorageFull`.
pub(crate) fn get_snapshot(conn: Handle) -> io::Result<(Option<OwnedHandle>, u64)> {
    let size = stat(conn)?.size;
    let pages = size.div_ceil(PAGE).max(1);
    let quota = OwnedHandle::from_raw(sumi_sys::quota_create(pages).map_err(error)?.0);
    let mut request = [0u8; HEADER_LEN];
    let n = GetSnapshot.encode(&mut request).map_err(status_error)?;
    let mut reply = [0u8; HEADER_LEN + 8];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let (len, count) = call_with(
        conn,
        &mut request[..n],
        Some(quota),
        &mut reply,
        &mut handles,
        WAIT_FOREVER,
    )?;
    let mut got: Vec<OwnedHandle> = handles[..count]
        .iter()
        .map(|h| OwnedHandle::from_raw(h.0))
        .collect();
    let size = GetSnapshotReply::decode(&reply[..len])
        .map_err(status_error)?
        .size;
    match (got.len(), size) {
        (0, 0) => Ok((None, 0)),
        (1, 1..) => Ok((got.pop(), size)),
        _ => Err(status_error(sumi_proto::BAD_MESSAGE)),
    }
}

/// Reads and drops the message at the head of `conn`'s queue, too large for the caller's
/// buffer (`info`); whether it was the reply to `txid`.
fn discard_oversized(conn: Handle, info: &MsgInfo, txid: u32) -> io::Result<bool> {
    let mut bytes = vec![0u8; (info.bytes as usize).min(MSG_MAX_BYTES)];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut read = MsgInfo::default();
    sumi_sys::channel_read(conn, &mut bytes, &mut handles, &mut read).map_err(error)?;
    close(&handles[..(read.handles as usize).min(MSG_MAX_HANDLES)]);
    let len = (read.bytes as usize).min(bytes.len());
    Ok(Header::decode(&bytes[..len]).is_ok_and(|h| h.txid == txid))
}

/// The size, kind, owner, mode and time of the node `conn` connects to (`Stat`; a server with
/// no owners or times gives zeros for them).
pub(crate) fn stat(conn: Handle) -> io::Result<StatReply> {
    let mut request = [0u8; HEADER_LEN];
    let n = Stat.encode(&mut request).map_err(status_error)?;
    let mut reply = [0u8; StatReply::LEN];
    let len = call(conn, &mut request[..n], &mut reply)?;
    StatReply::decode(&reply[..len]).map_err(status_error)
}

/// Writes up to [`WRITE_MAX`] bytes of `bytes` at `offset` of the file `conn` connects to
/// (`Write`): how many the server wrote. `scratch` holds the request: at least
/// `HEADER_LEN + 12 + WRITE_MAX` bytes.
pub(crate) fn write_at(
    conn: Handle,
    offset: u64,
    bytes: &[u8],
    scratch: &mut [u8],
) -> io::Result<usize> {
    let bytes = &bytes[..bytes.len().min(WRITE_MAX)];
    let n = Write { offset, bytes }
        .encode(scratch)
        .map_err(status_error)?;
    let mut reply = [0u8; HEADER_LEN + 4];
    let len = call(conn, &mut scratch[..n], &mut reply)?;
    let written = WriteReply::decode(&reply[..len])
        .map_err(status_error)?
        .written as usize;
    if written > bytes.len() {
        return Err(status_error(sumi_proto::BAD_MESSAGE));
    }
    Ok(written)
}

/// The bytes a [`write_at`] request takes at most.
pub const WRITE_REQUEST_MAX: usize = HEADER_LEN + 12 + WRITE_MAX;

/// Makes the file `conn` connects to `size` bytes long (`SetSize`).
pub(crate) fn set_size(conn: Handle, size: u64) -> io::Result<()> {
    let mut request = [0u8; HEADER_LEN + 8];
    let n = SetSize { size }
        .encode(&mut request)
        .map_err(status_error)?;
    status_call(conn, &mut request[..n])
}

/// Sets the time of the last change of the file `conn` connects to (`SetTimes`, phase 7.6):
/// `mtime_ns` nanoseconds since 1970, or `sumi_proto::file::SET_TIMES_NOW` for the server's
/// own time now. The server decides who may (a server that keeps no times: `Unsupported`).
pub(crate) fn set_times(conn: Handle, mtime_ns: u64) -> io::Result<()> {
    let mut request = [0u8; HEADER_LEN + 8];
    let n = SetTimes { mtime_ns }
        .encode(&mut request)
        .map_err(status_error)?;
    status_call(conn, &mut request[..n])
}

/// Asks the server to keep what was written (`Sync`).
pub(crate) fn sync(conn: Handle) -> io::Result<()> {
    let mut request = [0u8; HEADER_LEN];
    let n = Sync.encode(&mut request).map_err(status_error)?;
    status_call(conn, &mut request[..n])
}

/// Sends a request answered by a bare status header (`encode` writes it), on `conn`.
pub(crate) fn status_request(
    conn: Handle,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> io::Result<()> {
    // Two paths and a mode at most.
    let mut request = vec![0u8; HEADER_LEN + 2 * (2 + sumi_proto::PATH_MAX) + 2];
    let n = encode(&mut request).map_err(status_error)?;
    status_call(conn, &mut request[..n])
}

fn status_call(conn: Handle, request: &mut [u8]) -> io::Result<()> {
    let mut reply = [0u8; HEADER_LEN];
    call(conn, request, &mut reply).map(drop)
}

/// Reads up to `buf.len()` bytes (at most [`READ_MAX`]) at `offset` of the file `conn`
/// connects to into the start of `buf` (`Read`): how many there were, 0 at the end. `scratch`
/// holds the reply: at least [`READ_REPLY_MAX`] bytes.
pub(crate) fn read_at(
    conn: Handle,
    offset: u64,
    buf: &mut [u8],
    scratch: &mut [u8],
) -> io::Result<usize> {
    let len = buf.len().min(READ_MAX);
    let mut request = [0u8; HEADER_LEN + 12];
    let n = Read {
        offset,
        // At most READ_MAX (32 KiB): fits.
        len: len as u32,
    }
    .encode(&mut request)
    .map_err(status_error)?;
    let got = call(conn, &mut request[..n], scratch)?;
    let bytes = ReadReply::decode(&scratch[..got])
        .map_err(status_error)?
        .bytes;
    if bytes.len() > len {
        return Err(status_error(sumi_proto::BAD_MESSAGE));
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    Ok(bytes.len())
}

/// Every entry of the directory `conn` connects to, page by page (`ReadDir`): `(name, kind)`
/// in the server's order.
pub(crate) fn read_dir(conn: Handle) -> io::Result<Vec<(Vec<u8>, u32)>> {
    let mut entries = Vec::new();
    let mut reply = vec![0u8; HEADER_LEN + 10 + READ_DIR_MAX];
    let mut cursor = 0;
    for _ in 0..READ_DIR_ROUNDS {
        let mut request = [0u8; HEADER_LEN + 8];
        let n = ReadDir { cursor }
            .encode(&mut request)
            .map_err(status_error)?;
        let len = call(conn, &mut request[..n], &mut reply)?;
        let page = ReadDirReply::decode(&reply[..len]).map_err(status_error)?;
        entries.extend(
            page.entries
                .iter()
                .map(|e| (e.name.as_bytes().to_vec(), e.kind)),
        );
        if page.next_cursor == 0 {
            return Ok(entries);
        }
        if page.entries.is_empty() {
            // No progress: it would never end.
            break;
        }
        cursor = page.next_cursor;
    }
    Err(status_error(sumi_proto::BAD_MESSAGE))
}

const ACCESS_DENIED: Status = from_error(Error::AccessDenied);
const INVALID: Status = from_error(Error::Invalid);
const TIMED_OUT: Status = from_error(Error::TimedOut);
const PEER_CLOSED: Status = from_error(Error::PeerClosed);
const NO_MEMORY: Status = from_error(Error::NoMemory);

/// The `io::Error` of a protocol status (plan 7b Task 6 with ruling G12; plan 7d Task 3 with
/// ruling K5): `NOT_FOUND` → `NotFound`, `NOT_DIR` → `NotADirectory`, `BAD_PATH` →
/// `InvalidInput`, access denied (the kernel's `AccessDenied` passed through) →
/// `PermissionDenied`, `UNSUPPORTED` → `Unsupported`, `BUSY` → `ResourceBusy`, `NO_SPACE` →
/// `StorageFull`, `EXISTS` → `AlreadyExists`, `CROSS_DEVICE` → `CrossesDevices`, `NOT_EMPTY` → `DirectoryNotEmpty`, the
/// kernel's `Invalid` → `InvalidInput`, `TimedOut` → `TimedOut`, `PeerClosed` → `BrokenPipe`,
/// `NoMemory` → `OutOfMemory`, `not enough memory` (phase 7.6: the words a kernel `NoMemory`
/// reads as too, `error.rs`); every other status (`UNAVAILABLE`, `IO`, `BAD_MESSAGE`,
/// `CANCELLED` (plan 7d Task 5: the user pressed Esc in the admin box), other kernel errors)
/// → `Other`.
pub fn status_error(status: Status) -> io::Error {
    use io::ErrorKind::*;
    match status {
        sumi_proto::NOT_FOUND => io::const_error!(NotFound, "no such file or directory"),
        sumi_proto::NOT_DIR => io::const_error!(NotADirectory, "not a directory"),
        sumi_proto::BAD_PATH => io::const_error!(InvalidInput, "a path Sumi's rules refuse"),
        sumi_proto::UNSUPPORTED => {
            io::const_error!(Unsupported, "the node does not support the request")
        }
        sumi_proto::BUSY => io::const_error!(ResourceBusy, "the resource has its one user already"),
        sumi_proto::NO_SPACE => io::const_error!(StorageFull, "no room left (for this user)"),
        sumi_proto::EXISTS => io::const_error!(AlreadyExists, "something is there already"),
        sumi_proto::CROSS_DEVICE => {
            io::const_error!(CrossesDevices, "the paths are on different volumes")
        }
        sumi_proto::NOT_EMPTY => io::const_error!(DirectoryNotEmpty, "the directory is not empty"),
        ACCESS_DENIED => io::const_error!(PermissionDenied, "access denied"),
        INVALID => io::const_error!(InvalidInput, "a request the server refuses as invalid"),
        TIMED_OUT => io::const_error!(TimedOut, "timed out"),
        PEER_CLOSED => io::const_error!(BrokenPipe, "the server closed the connection"),
        NO_MEMORY => io::const_error!(OutOfMemory, "not enough memory"),
        sumi_proto::UNAVAILABLE => io::const_error!(Other, "a mounted server is gone or full"),
        sumi_proto::IO => io::const_error!(Other, "a device error"),
        sumi_proto::BAD_MESSAGE => io::const_error!(Other, "a message that does not decode"),
        sumi_proto::CANCELLED => io::const_error!(Other, "the user cancelled"),
        _ => io::const_error!(Other, "an unknown protocol status"),
    }
}
