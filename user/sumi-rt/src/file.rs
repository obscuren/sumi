//! The file protocol's client (spec §10.5), on a connection [`ns::open`](crate::ns::open)
//! returned for a file: [`stat`] and [`stat_full`], [`read`], [`read_all`], [`get_vmo`],
//! [`get_slice`] and [`get_snapshot`]. Each
//! request waits for its reply until a deadline (absolute; `WAIT_FOREVER` for none). Errors
//! are protocol statuses, as in [`ns`](crate::ns).
//!
//! As for `call`, **one thread at a time** may make requests on a connection.
//!
//! And two things every file server needs (phase 7.7 Task 3): [`answer_get_vmo`], the reply
//! to a `GetVmo` (a copy charged to the client's quota, frozen by a server with the code
//! authority), and [`service_id`], the number its `Stat` replies name it by. And one thing
//! every starter of a program copy needs (phase 7.8 Task 4): [`run_copied`].

use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{MSG_MAX_HANDLES, VMO_FROZEN_RIGHTS, rights};
use sumi_proto::file::{
    GetSlice, GetSliceReply, GetSnapshot, GetSnapshotReply, GetVmo, GetVmoReply, READ_MAX, Read,
    ReadReply, Stat, StatReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error};

use crate::call::{send, wait_reply_with};
use crate::serve::Reply;
use crate::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, freeze_image, handle_close, handle_duplicate,
    random_u64, vmo_create_charged, vmo_write, wait_one,
};

/// How a request waits for its reply ([`crate::call`]'s `wait_reply_with`): until the channel
/// end is readable or its peer closed, or until the deadline. The plain functions wait with
/// `wait_one` ([`plain_wait`]); a supervisor that serves something itself while it waits
/// (`supervise::Ctx::wait`) passes its own to the `_with` forms.
pub(crate) type Wait<'a> = &'a dyn Fn(Handle, u64) -> Result<(), Error>;

/// The plain functions' [`Wait`].
fn plain_wait(h: Handle, deadline_ns: u64) -> Result<(), Error> {
    wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns).map(drop)
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Makes the request `encode` writes (with `handles`, given away whatever happens) and returns
/// the reply's bytes and handles, or the reply's status if it is not OK.
fn request(
    conn: Handle,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    handles: &[Handle],
    reply_len: usize,
    deadline_ns: u64,
) -> Result<(Vec<u8>, Vec<Handle>), Status> {
    request_with(conn, encode, handles, reply_len, deadline_ns, &plain_wait)
}

/// [`request`], each wait for the reply `wait`'s.
fn request_with(
    conn: Handle,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    handles: &[Handle],
    reply_len: usize,
    deadline_ns: u64,
    wait: Wait<'_>,
) -> Result<(Vec<u8>, Vec<Handle>), Status> {
    let mut msg = [0u8; HEADER_LEN + 16];
    let n = match encode(&mut msg) {
        Ok(n) => n,
        Err(status) => {
            close(handles);
            return Err(status);
        }
    };
    // Sent with `call`'s two halves: the handles are closed only if the request never left.
    let txid = match send(conn, &mut msg[..n], handles) {
        Ok(txid) => txid,
        Err(e) => {
            close(handles);
            return Err(from_error(e));
        }
    };
    let mut reply = vec![0u8; reply_len];
    let mut reply_handles = [Handle(0); MSG_MAX_HANDLES];
    let info = wait_reply_with(
        conn,
        txid,
        &mut reply,
        &mut reply_handles,
        deadline_ns,
        wait,
    )
    .map_err(from_error)?;
    let got = &reply_handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
    reply.truncate((info.bytes as usize).min(reply_len));
    let header = match Header::decode(&reply) {
        Ok(h) => h,
        Err(status) => {
            close(got);
            return Err(status);
        }
    };
    if header.status != OK {
        close(got);
        return Err(header.status);
    }
    Ok((reply, got.to_vec()))
}

/// The file's size in bytes.
pub fn stat(conn: Handle, deadline_ns: u64) -> Result<u64, Status> {
    Ok(stat_full(conn, deadline_ns)?.size)
}

/// Everything a `Stat` answers of the node (a directory's server may answer it too): its
/// size, kind, owner, mode and time, and which file it is (`file_id` and `service_id`: two
/// connections reach one file exactly when both are the same; zeros from a server that
/// names no files).
pub fn stat_full(conn: Handle, deadline_ns: u64) -> Result<StatReply, Status> {
    stat_full_with(conn, deadline_ns, &plain_wait)
}

/// [`stat_full`], each wait `wait`'s.
fn stat_full_with(conn: Handle, deadline_ns: u64, wait: Wait<'_>) -> Result<StatReply, Status> {
    let (reply, handles) = request_with(
        conn,
        |b| Stat.encode(b),
        &[],
        StatReply::LEN,
        deadline_ns,
        wait,
    )?;
    close(&handles);
    StatReply::decode(&reply)
}

/// Up to `buf.len()` bytes (at most 32 KiB) at `offset` into the start of `buf`; how many
/// there were (fewer at the end of the file, 0 past it).
pub fn read(conn: Handle, offset: u64, buf: &mut [u8], deadline_ns: u64) -> Result<usize, Status> {
    read_with(conn, offset, buf, deadline_ns, &plain_wait)
}

/// [`read`], each wait `wait`'s.
fn read_with(
    conn: Handle,
    offset: u64,
    buf: &mut [u8],
    deadline_ns: u64,
    wait: Wait<'_>,
) -> Result<usize, Status> {
    let len = buf.len().min(READ_MAX);
    let request_read = Read {
        offset,
        len: len as u32,
    };
    let (reply, handles) = request_with(
        conn,
        |b| request_read.encode(b),
        &[],
        HEADER_LEN + 4 + READ_MAX,
        deadline_ns,
        wait,
    )?;
    close(&handles);
    let bytes = ReadReply::decode(&reply)?.bytes;
    if bytes.len() > len {
        return Err(BAD_MESSAGE);
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    Ok(bytes.len())
}

/// The whole file, read with [`read`]; `NoMemory`'s status if it is larger than `max` bytes.
pub fn read_all(conn: Handle, max: usize, deadline_ns: u64) -> Result<Vec<u8>, Status> {
    read_all_with(conn, max, deadline_ns, &plain_wait)
}

/// [`read_all`], each wait `wait`'s.
pub(crate) fn read_all_with(
    conn: Handle,
    max: usize,
    deadline_ns: u64,
    wait: Wait<'_>,
) -> Result<Vec<u8>, Status> {
    let size = stat_full_with(conn, deadline_ns, wait)?.size;
    let size = usize::try_from(size)
        .ok()
        .filter(|&s| s <= max)
        .ok_or(from_error(Error::NoMemory))?;
    let mut out = vec![0u8; size];
    let mut at = 0;
    // Each round reads at least one byte or stops.
    while at < size {
        let n = read_with(conn, at as u64, &mut out[at..], deadline_ns, wait)?;
        if n == 0 {
            // Shorter than it said.
            out.truncate(at);
            break;
        }
        at += n;
    }
    Ok(out)
}

/// A new memory object holding a copy of the file, created against `quota` (given away
/// whatever happens; too small a quota is `NoMemory`'s status), and the file's size.
pub fn get_vmo(conn: Handle, quota: Handle, deadline_ns: u64) -> Result<(Handle, u64), Status> {
    let (reply, handles) = request(
        conn,
        |b| GetVmo.encode(b),
        &[quota],
        HEADER_LEN + 8,
        deadline_ns,
    )?;
    let size = match GetVmoReply::decode(&reply) {
        Ok(r) => r.size,
        Err(status) => {
            close(&handles);
            return Err(status);
        }
    };
    match handles.as_slice() {
        [vmo] => Ok((*vmo, size)),
        _ => {
            close(&handles);
            Err(BAD_MESSAGE)
        }
    }
}

/// The object behind the file and the file's size in bytes, from a server that shares its
/// files (`kurafsd` on `sys`: a frozen version of the file, a whole number of pages, with
/// read, map, execute, duplicate and transfer and never write). Nothing is copied and no quota is
/// needed. An empty file has no object: `(None, 0)`. A server that does not share (`/boot`,
/// `ramfsd`) answers `UNSUPPORTED`: take a copy with [`get_vmo`] then.
pub fn get_slice(conn: Handle, deadline_ns: u64) -> Result<(Option<Handle>, u64), Status> {
    get_slice_with(conn, deadline_ns, &plain_wait)
}

/// [`get_slice`], each wait `wait`'s.
pub(crate) fn get_slice_with(
    conn: Handle,
    deadline_ns: u64,
    wait: Wait<'_>,
) -> Result<(Option<Handle>, u64), Status> {
    let (reply, handles) = request_with(
        conn,
        |b| GetSlice.encode(b),
        &[],
        HEADER_LEN + 8,
        deadline_ns,
        wait,
    )?;
    let size = match GetSliceReply::decode(&reply) {
        Ok(r) => r.size,
        Err(status) => {
            close(&handles);
            return Err(status);
        }
    };
    match (handles.as_slice(), size) {
        ([], 0) => Ok((None, 0)),
        ([slice], 1..) => Ok((Some(*slice), size)),
        _ => {
            close(&handles);
            Err(BAD_MESSAGE)
        }
    }
}

/// A snapshot of the file (phase 7.8): a new memory object holding the file as it is now,
/// frozen by its server (`ramfsd`, which holds the code authority), created against `quota`
/// (given away whatever happens; too small a quota is `NO_SPACE`), and the file's size. Its
/// handle has `READ | MAP | EXECUTE | DUPLICATE | TRANSFER`, never `WRITE`: it can be run,
/// mapped executable and shared, and nobody writes it again. An empty file has no object:
/// `(None, 0)`. `ACCESS_DENIED` if this connection's identity may not execute the file (its
/// mode's `x` bit) or the connection may not read it; `UNSUPPORTED` from a server that makes
/// no snapshots (`/boot`, or `ramfsd` without the code authority).
pub fn get_snapshot(
    conn: Handle,
    quota: Handle,
    deadline_ns: u64,
) -> Result<(Option<Handle>, u64), Status> {
    let (reply, handles) = request(
        conn,
        |b| GetSnapshot.encode(b),
        &[quota],
        HEADER_LEN + 8,
        deadline_ns,
    )?;
    let size = match GetSnapshotReply::decode(&reply) {
        Ok(r) => r.size,
        Err(status) => {
            close(&handles);
            return Err(status);
        }
    };
    match (handles.as_slice(), size) {
        ([], 0) => Ok((None, 0)),
        ([snapshot], 1..) => Ok((Some(*snapshot), size)),
        _ => {
            close(&handles);
            Err(BAD_MESSAGE)
        }
    }
}

/// The rights of the copy [`answer_get_vmo`] hands out without the code authority: read and
/// map it, pass it on; no write, no execute.
const COPY_RIGHTS: u32 = rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

/// A server's answer to the `GetVmo` with `header` for a file holding `data`: a copy in a new
/// memory object charged to the quota that came with the request (`handles`, which must be
/// exactly it; closed either way), and the file's size. Too small a quota is `NoMemory`'s
/// status.
///
/// With `code`, the code authority (phase 7.8 Task 4: `init`'s `/boot`), the copy is frozen
/// before it is sent (`vmo_freeze`): its handle has `VMO_FROZEN_RIGHTS`, `EXECUTE` among
/// them, so `spawn` takes it as code; nobody writes it again. Without (`None`) it has
/// [`COPY_RIGHTS`], never `EXECUTE`. Either way it has no `WRITE`, and it stays charged to
/// the asker's quota.
pub fn answer_get_vmo(
    header: &Header,
    data: &[u8],
    handles: &[Handle],
    code: Option<Handle>,
) -> Reply {
    answer_get_image(header, data, handles, code, 0)
}

/// As answer_get_vmo, tagging the executable from its immutable boot node.
pub fn answer_get_image(
    header: &Header,
    data: &[u8],
    handles: &[Handle],
    code: Option<Handle>,
    tag: u64,
) -> Reply {
    let &[quota] = handles else {
        close(handles);
        return Reply::status(header, BAD_MESSAGE);
    };
    let vmo = vmo_create_charged(quota, (data.len() as u64).max(1));
    close(&[quota]);
    let copy = vmo.and_then(|vmo| {
        let made = vmo_write(vmo, 0, data).and_then(|()| match code {
            Some(code) => freeze_image(code, vmo, tag),
            None => handle_duplicate(vmo, COPY_RIGHTS),
        });
        close(&[vmo]);
        made
    });
    let copy = match copy {
        Ok(copy) => copy,
        Err(e) => return Reply::status(header, from_error(e)),
    };
    let mut bytes = vec![0u8; HEADER_LEN + 8];
    let size = data.len() as u64;
    match (GetVmoReply { size }).encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            // The encoding holds at least a header.
            let _ = set_txid(&mut bytes, header.txid);
            Reply {
                bytes,
                handles: vec![copy],
            }
        }
        Err(status) => {
            close(&[copy]);
            Reply::status(header, status)
        }
    }
}

/// The rights of a program's copy handed to `spawn` (phase 7.8 Task 4): a frozen copy's
/// ([`VMO_FROZEN_RIGHTS`]) but `MAP`. `spawn` takes it as code (it has `EXECUTE`), and the
/// loader copies every page into the child's job, as before 7.8, rather than map the copy's
/// own pages: so a start costs the starter's job what it always did, and none of the program
/// stays charged to whoever paid for the copy.
pub const RUN_COPIED_RIGHTS: u32 = VMO_FROZEN_RIGHTS & !rights::MAP;

/// The program copy `vmo` (a `/boot` file from `GetVmo`, or a copy its maker froze) as a
/// starter hands it to `spawn`: a duplicate with [`RUN_COPIED_RIGHTS`]; `vmo` is closed. A
/// copy that has not all of them (`AccessDenied`: one never frozen, no `EXECUTE`) comes back
/// as it is, for `spawn` to refuse and say why in the kernel log. Any other failure to
/// narrow it (a full handle table) is that error, `vmo` closed: never the copy with `MAP`,
/// which `spawn` would share and leave charged to whoever paid for it (as `std`'s
/// `run_copied`; Task 4's review, m3).
pub fn run_copied(vmo: Handle) -> Result<Handle, Error> {
    match handle_duplicate(vmo, RUN_COPIED_RIGHTS) {
        Ok(narrowed) => {
            close(&[vmo]);
            Ok(narrowed)
        }
        Err(Error::AccessDenied) => Ok(vmo),
        Err(e) => {
            close(&[vmo]);
            Err(e)
        }
    }
}

/// A file server's id for its `Stat` replies (`StatReply::service_id`): a random number,
/// never 0, to draw once at start. Reason: with no registry of servers to keep, two servers'
/// ids differ by chance alone (one in 2^64), and a restarted server is a new one. Without
/// randomness the program ends, as for this crate's zones.
pub fn service_id() -> u64 {
    match random_u64() {
        0 => 1,
        id => id,
    }
}
