//! Stream system calls: `stream_create`, `stream_write`, `stream_read`, `stream_peek`
//! (invariant C6) and `stream_info` (invariant C7).

use alloc::sync::Arc;

use sumi_abi::{
    Error, Handle, STREAM_CAPACITY, STREAM_ONE_WAY, STREAM_READ_END_RIGHTS, STREAM_RIGHTS,
    STREAM_WRITE_END_RIGHTS, StreamInfo, rights,
};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::stream::{self, End};
use crate::sched;
use crate::user::usercopy::{
    check_user_bounds, copy_from_user, copy_to_user, fill_user, fill_user_before_copy,
};

/// The stream end `h` names in the caller's table, if `h` holds `required`. Takes the table's
/// lock only for the look-up: the read or write runs with no spinning lock held.
fn stream_end(h: Handle, required: u32) -> Result<Arc<End>, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    lookup(
        &process.handles.lock(),
        h,
        required,
        |object| match object {
            Object::Stream(end) => Some(end),
            _ => None,
        },
    )
}

/// `stream_create(flags, out)`: creates a stream charged to the caller's job, puts both ends
/// in its table (each with `STREAM_RIGHTS`; with `STREAM_ONE_WAY` a one-way stream, end 0
/// with `STREAM_WRITE_END_RIGHTS` and end 1 with `STREAM_READ_END_RIGHTS`) and writes their
/// handles to `out` (two `u64`s). Returns 0. All or nothing: on error no handle is left in the
/// table and nothing stays charged.
///
/// Order of checks: `flags` (`Invalid` unless 0 or `STREAM_ONE_WAY`); `out` (`Fault`; or
/// `NoMemory` if it lies in pages that are filled when touched and the job has no room for
/// them: `usercopy::fill_user`), so a bad pointer costs no stream; the room in the job
/// (`NoMemory`); the room in the table (`NoMemory`). The handle values are written under the
/// table lock that put them in (the commit-point rule, see `usercopy`): if another thread
/// unmapped `out` meanwhile, they come out again under the same lock before any other thread
/// of the process can use them.
pub(super) fn stream_create(flags: u64, out: u64) -> Result<u64, Error> {
    let one_way = match flags {
        0 => false,
        STREAM_ONE_WAY => true,
        _ => return Err(Error::Invalid),
    };
    let process = sched::current_process().ok_or(Error::Fault)?;
    fill_user(out, 16, true)?;
    let (a, b) = if one_way {
        stream::create_one_way(&process.job)?
    } else {
        stream::create(&process.job)?
    };
    let (rights_a, rights_b) = if one_way {
        (STREAM_WRITE_END_RIGHTS, STREAM_READ_END_RIGHTS)
    } else {
        (STREAM_RIGHTS, STREAM_RIGHTS)
    };
    let mut table = process.handles.lock();
    // The table gets clones, so whatever it drops tears nothing down under the lock; `a`, `b`
    // and anything taken back out are dropped after it (an end's last reference closes it,
    // which wakes and notifies: never under a spinning lock).
    let mut removed = [None, None];
    let result = table
        .insert(Object::Stream(a.clone()), rights_a)
        .and_then(
            |ha| match table.insert(Object::Stream(b.clone()), rights_b) {
                Ok(hb) => Ok((ha, hb)),
                Err(e) => {
                    removed[0] = table.remove(ha).ok();
                    Err(e)
                }
            },
        )
        .and_then(|(ha, hb)| {
            let mut values = [0u8; 16];
            values[..8].copy_from_slice(&ha.0.to_ne_bytes());
            values[8..].copy_from_slice(&hb.0.to_ne_bytes());
            copy_to_user(out, &values).inspect_err(|_| {
                removed = [table.remove(ha).ok(), table.remove(hb).ok()];
            })
        });
    drop(table);
    drop(removed);
    drop((a, b));
    result.map(|()| 0)
}

/// Before a stream call's turn: checks that `ptr..ptr + len` lies in user space, and makes
/// sure the pages of the part of it one call can use are there, its first
/// [`STREAM_CAPACITY`] bytes (a call moves at most a ring's worth: `ROUNDS_MAX` rounds of
/// `BOUNCE_BYTES`), for a read of them or, if `write`, a write. The copies run under the
/// end's turn, a sleeping lock under which the address-space lock is never taken (L6), so
/// they cannot fill a page that is filled when touched: `usercopy::fill_user` does it here,
/// with no lock held, for at most 17 pages. `Fault` if the range leaves user space (what is
/// not user memory inside it is the copies' to report: `usercopy::fill_user_before_copy`);
/// `NoMemory` if the job has no room for a page of that part. Nothing has been read from or
/// written to the stream then.
fn fill_first(ptr: u64, len: u64, write: bool) -> Result<(), Error> {
    check_user_bounds(ptr, len)?;
    fill_user_before_copy(ptr, len.min(STREAM_CAPACITY as u64), write)
}

/// `stream_write(h, ptr, len)`: writes as many of the `len` bytes at `ptr` as fit through the
/// stream end `h` ([`End::write_with`]: rounds of at most 4 KiB, copied from user memory with
/// no lock but the end's writer turn held); returns how many it wrote.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`); the range
/// (`Fault` if it leaves user space; `NoMemory` if pages of the part of it one call can use,
/// its first [`STREAM_CAPACITY`] bytes, are filled when touched and the job has no room for
/// them: see [`fill_first`]); then, from the stream, `PeerClosed`, `ShouldWait`, or `Fault`
/// if nothing could be copied in.
pub(super) fn stream_write(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let end = stream_end(handle_arg(h)?, rights::WRITE)?;
    let result = fill_first(ptr, len, false).and_then(|()| {
        // Within user space, so it fits a `usize`.
        end.write_with(len as usize, |at, buf| copy_from_user(buf, ptr + at as u64))
    });
    // With no lock held: another thread may have closed `h` meanwhile, making this the end's
    // last reference.
    drop(end);
    result.map(|n| n as u64)
}

/// `stream_read(h, ptr, len)`: reads up to `len` bytes from the stream end `h` into `ptr`
/// ([`End::read_with`]: rounds of at most 4 KiB, each taken off the ring only once its copy to
/// user memory succeeded); returns how many it read.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `READ`); the range
/// (as for [`stream_write`], with the part one call can use writable: [`fill_first`]); then,
/// from the stream, `ShouldWait`, `PeerClosed` (empty and the writer gone), or `Fault` if
/// nothing could be copied out (nothing is lost).
pub(super) fn stream_read(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let end = stream_end(handle_arg(h)?, rights::READ)?;
    let result = fill_first(ptr, len, true).and_then(|()| {
        // Within user space, so it fits a `usize`.
        end.read_with(len as usize, |at, bytes| {
            copy_to_user(ptr + at as u64, bytes)
        })
    });
    // With no lock held, as in `stream_write`.
    drop(end);
    result.map(|n| n as u64)
}

/// `stream_peek(h, ptr, len)`: copies up to `len` bytes from the stream end `h` into `ptr` and
/// leaves them in the ring ([`End::peek_with`]); returns how many it copied. Order of checks
/// and errors: [`stream_read`]'s.
pub(super) fn stream_peek(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let end = stream_end(handle_arg(h)?, rights::READ)?;
    let result = fill_first(ptr, len, true).and_then(|()| {
        // Within user space, so it fits a `usize`.
        end.peek_with(len as usize, |at, bytes| {
            copy_to_user(ptr + at as u64, bytes)
        })
    });
    // With no lock held, as in `stream_write`.
    drop(end);
    result.map(|n| n as u64)
}

/// `stream_info(h, out)`: writes what the stream end `h` is ([`StreamInfo`]: the stream's id,
/// the end, the creation flags and this handle's rights) to `out`. Returns 0. Needs no right:
/// it reveals only what the handle itself is (invariant C7).
///
/// Order of checks: `h` (`BadHandle`, `WrongType`); `out` (`Fault` if it is not writable user
/// memory; `NoMemory` if it lies in a page that is filled when touched and the job has no room
/// for it: `copy_to_user` fills it, having changed nothing else). The table's lock is held
/// only for the look-up; the copy runs with no lock held.
pub(super) fn stream_info(h: u64, out: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (end, have) = {
        let table = process.handles.lock();
        let (object, have) = table.get(handle_arg(h)?, 0)?;
        match object {
            Object::Stream(end) => (end, have),
            // Dropped after the table's lock (the table still holds the object).
            other => {
                drop(table);
                drop(other);
                return Err(Error::WrongType);
            }
        }
    };
    let info = StreamInfo {
        id: end.id(),
        end: end.side() as u32,
        flags: end.flags(),
        rights: have,
        reserved: 0,
    };
    // With no lock held: this may be the end's last reference.
    drop(end);
    copy_to_user(out, &info.to_bytes())?;
    Ok(0)
}
