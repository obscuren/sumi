//! The file protocol's client (spec §10.5), on a connection [`ns::open`](crate::ns::open)
//! returned for a file: [`stat`], [`read`], [`read_all`] and [`get_vmo`]. Each request waits
//! for its reply until a deadline (absolute; `WAIT_FOREVER` for none). Errors are protocol
//! statuses, as in [`ns`](crate::ns).
//!
//! As for `call`, **one thread at a time** may make requests on a connection.

use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::file::{GetVmo, GetVmoReply, READ_MAX, Read, ReadReply, Stat, StatReply};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error};

use crate::call::{send, wait_reply};
use crate::{Error, Handle, handle_close};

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
    let info =
        wait_reply(conn, txid, &mut reply, &mut reply_handles, deadline_ns).map_err(from_error)?;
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
    let (reply, handles) = request(conn, |b| Stat.encode(b), &[], HEADER_LEN + 12, deadline_ns)?;
    close(&handles);
    Ok(StatReply::decode(&reply)?.size)
}

/// Up to `buf.len()` bytes (at most 32 KiB) at `offset` into the start of `buf`; how many
/// there were (fewer at the end of the file, 0 past it).
pub fn read(conn: Handle, offset: u64, buf: &mut [u8], deadline_ns: u64) -> Result<usize, Status> {
    let len = buf.len().min(READ_MAX);
    let request_read = Read {
        offset,
        len: len as u32,
    };
    let (reply, handles) = request(
        conn,
        |b| request_read.encode(b),
        &[],
        HEADER_LEN + 4 + READ_MAX,
        deadline_ns,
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
    let size = stat(conn, deadline_ns)?;
    let size = usize::try_from(size)
        .ok()
        .filter(|&s| s <= max)
        .ok_or(from_error(Error::NoMemory))?;
    let mut out = vec![0u8; size];
    let mut at = 0;
    // Each round reads at least one byte or stops.
    while at < size {
        let n = read(conn, at as u64, &mut out[at..], deadline_ns)?;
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
