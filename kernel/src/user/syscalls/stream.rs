//! Stream system calls: `stream_create`, `stream_write` and `stream_read` (invariant C6).

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, STREAM_RIGHTS, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::stream::{self, End};
use crate::sched;
use crate::user::usercopy::{check_user_bounds, check_user_writable, copy_from_user, copy_to_user};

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
/// in its table (each with `STREAM_RIGHTS`) and writes their handles to `out` (two `u64`s).
/// Returns 0. All or nothing: on error no handle is left in the table and nothing stays
/// charged.
///
/// Order of checks: `flags` (`Invalid` unless 0); `out` (`Fault`), so a bad pointer costs no
/// stream; the room in the job (`NoMemory`); the room in the table (`NoMemory`). The handle
/// values are written under the table lock that put them in (the commit-point rule, see
/// `usercopy`): if another thread unmapped `out` meanwhile, they come out again under the
/// same lock before any other thread of the process can use them.
pub(super) fn stream_create(flags: u64, out: u64) -> Result<u64, Error> {
    if flags != 0 {
        return Err(Error::Invalid);
    }
    let process = sched::current_process().ok_or(Error::Fault)?;
    check_user_writable(&process.space(), out, 16)?;
    let (a, b) = stream::create(&process.job)?;
    let mut table = process.handles.lock();
    // The table gets clones, so whatever it drops tears nothing down under the lock; `a`, `b`
    // and anything taken back out are dropped after it (an end's last reference closes it,
    // which wakes and notifies: never under a spinning lock).
    let mut removed = [None, None];
    let result = table
        .insert(Object::Stream(a.clone()), STREAM_RIGHTS)
        .and_then(
            |ha| match table.insert(Object::Stream(b.clone()), STREAM_RIGHTS) {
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

/// `stream_write(h, ptr, len)`: writes as many of the `len` bytes at `ptr` as fit through the
/// stream end `h` ([`End::write_with`]: rounds of at most 4 KiB, copied from user memory with
/// no lock but the end's writer turn held); returns how many it wrote.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`); the range
/// (`Fault` if it leaves user space); then, from the stream, `PeerClosed`, `ShouldWait`, or
/// `Fault` if nothing could be copied in.
pub(super) fn stream_write(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let end = stream_end(handle_arg(h)?, rights::WRITE)?;
    let result = check_user_bounds(ptr, len).and_then(|()| {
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
/// (`Fault` if it leaves user space); then, from the stream, `ShouldWait`, `PeerClosed` (empty
/// and the writer gone), or `Fault` if nothing could be copied out (nothing is lost).
pub(super) fn stream_read(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let end = stream_end(handle_arg(h)?, rights::READ)?;
    let result = check_user_bounds(ptr, len).and_then(|()| {
        // Within user space, so it fits a `usize`.
        end.read_with(len as usize, |at, bytes| {
            copy_to_user(ptr + at as u64, bytes)
        })
    });
    // With no lock held, as in `stream_write`.
    drop(end);
    result.map(|n| n as u64)
}
