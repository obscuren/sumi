//! Channel system calls.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, MSG_MAX_BYTES, MSG_MAX_HANDLES, MsgInfo, SPAWN_MAX_HANDLES, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::channel::{self, END_RIGHTS, End, Message, OwnerChain};
use crate::object::handle::HandleTable;
use crate::object::wait;
use crate::sched;
use crate::user::usercopy::{check_user_writable, copy_from_user, copy_to_user};

/// The channel end `h` names, if `h` holds `required`.
fn channel_end(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<End>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Channel(end) => Some(end),
        _ => None,
    })
}

/// `channel_create(out)`: creates a channel charged to the caller's job, puts both ends in its
/// table and writes their handles to `out` (two `u32`s). Returns 0. All or nothing: on error
/// no handle is left in the table and nothing stays charged.
pub(super) fn channel_create(out: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Fault)?;
    let mut values = [0u8; 8];
    check_user_writable(&process.space(), out, values.len() as u64)?;
    let (a, b) = channel::create(&process.job)?;
    let mut table = process.handles.lock();
    // The table gets clones, so if an insert fails, dropping what it held tears nothing
    // down under the lock; `a` and `b` are dropped after it.
    let pair = table
        .insert(Object::Channel(a.clone()), END_RIGHTS)
        .and_then(
            |ha| match table.insert(Object::Channel(b.clone()), END_RIGHTS) {
                Ok(hb) => Ok((ha, hb)),
                Err(e) => {
                    let _ = table.remove(ha);
                    Err(e)
                }
            },
        );
    drop(table);
    let (ha, hb) = pair?;
    values[..4].copy_from_slice(&ha.0.to_ne_bytes());
    values[4..].copy_from_slice(&hb.0.to_ne_bytes());
    if let Err(e) = copy_to_user(out, &values) {
        // Checked above, so not expected; undo rather than leave handles the caller never saw.
        let mut table = process.handles.lock();
        let removed = [table.remove(ha), table.remove(hb)];
        drop(table);
        drop(removed);
        return Err(e);
    }
    Ok(0)
}

/// `channel_write(h, bytes, len, handles, nhandles)`: sends a message through the channel end
/// `h` (see [`End::write`] for the all-or-nothing rules). Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied`); the limits (`Invalid`);
/// the handle list and the payload (`Fault`); the job's room for the message (`NoMemory`);
/// then, under the handle-table lock, `h` again and everything [`End::write`] checks.
pub(super) fn channel_write(
    h: u64,
    bytes: u64,
    len: u64,
    handles: u64,
    nhandles: u64,
) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Early, so a misused handle is reported before anything else.
    channel_end(&process.handles.lock(), h, rights::WRITE)?;
    if len > MSG_MAX_BYTES as u64 || nhandles > MSG_MAX_HANDLES as u64 {
        return Err(Error::Invalid);
    }
    let (len, nhandles) = (len as usize, nhandles as usize);
    let mut raw = [0u8; 4 * MSG_MAX_HANDLES];
    copy_from_user(&mut raw[..4 * nhandles], handles)?;
    let mut list = [Handle(0); MSG_MAX_HANDLES];
    for (h, value) in list.iter_mut().zip(raw.as_chunks::<4>().0) {
        *h = Handle(u32::from_ne_bytes(*value));
    }
    let stamp = process.identity.stamp(process.pid);
    let mut message = Message::new(&process.job, stamp, len, nhandles)?;
    copy_from_user(message.bytes_mut(), bytes)?;
    // Declared before the lock, so dropped after it is released: the channel states the
    // cycle check walked, and clones of the listed objects (to wake their waiters once their
    // handles have moved out). Any of them may be the last reference by then.
    let mut chain = OwnerChain::new();
    let mut moving: [Option<Object>; MSG_MAX_HANDLES] = [const { None }; MSG_MAX_HANDLES];
    let mut table = process.handles.lock();
    for (object, &h) in moving.iter_mut().zip(&list[..nhandles]) {
        *object = table.get(h, 0).ok().map(|(object, _)| object);
    }
    // On error the message, which holds no handles yet, is dropped under the lock: that only
    // frees its memory and releases its charge.
    let result = channel_end(&table, h, rights::WRITE)
        .and_then(|end| end.write_keeping(message, &mut table, &list[..nhandles], &mut chain));
    drop(table);
    if result.is_ok() {
        // The handles left the table: a wait through one of them ends (`BadHandle`).
        for object in moving.iter().flatten() {
            wait::wake_waiters_of(object);
        }
    }
    drop(moving);
    drop(chain);
    result.map(|()| 0)
}

/// `channel_read(h, buf, buf_len, handles_out, handles_cap, info_out)`: takes the oldest
/// message queued for the channel end `h` (see [`End::read`]). Returns 0.
///
/// The ranges the message will be copied to are checked (`Fault`) before it leaves the queue,
/// so the copies after cannot fail (only the process's own threads unmap, and it has one; see
/// `usercopy`).
/// `info_out` receives a zero-padded image of the [`MsgInfo`], also when the result is
/// `Invalid` for a buffer that is too small.
///
/// The ranges are checked with no lock held: an address-space lock is never taken with
/// interrupts off (see the `space` field of `Process`), and the handle-table and channel
/// locks turn them off. So the read is tried with what has been checked so far; if the
/// message at the head needs more, the locks are dropped, its ranges are checked, and the read
/// is tried again. The message stays queued meanwhile. Checked sizes only grow, up to the most
/// a message can carry, so the retries end.
pub(super) fn channel_read(args: [u64; 6]) -> Result<u64, Error> {
    let [h, buf, buf_len, handles_out, handles_cap, info_out] = args;
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // The sizes (bytes, handles) whose ranges, and `info_out`, are known to be writable.
    let mut checked: Option<(u32, u32)> = None;
    let result = loop {
        let mut unchecked = None;
        let mut table = process.handles.lock();
        let end = channel_end(&table, h, rights::READ)?;
        let result = end.read(&mut table, buf_len as usize, handles_cap as usize, |info| {
            match checked {
                Some((bytes, handles)) if info.bytes <= bytes && info.handles <= handles => Ok(()),
                _ => {
                    // Not an answer: the read is tried again once the ranges are checked.
                    unchecked = Some((info.bytes, info.handles));
                    Err(Error::Fault)
                }
            }
        });
        drop(table);
        drop(end);
        let Some((bytes, handles)) = unchecked else {
            break result;
        };
        // No lock held: interrupts are on.
        let space = process.space();
        check_user_writable(&space, buf, u64::from(bytes))?;
        check_user_writable(&space, handles_out, 4 * u64::from(handles))?;
        check_user_writable(&space, info_out, size_of::<MsgInfo>() as u64)?;
        drop(space);
        let (old_bytes, old_handles) = checked.unwrap_or((0, 0));
        checked = Some((bytes.max(old_bytes), handles.max(old_handles)));
    };
    match result {
        Ok(received) => {
            // A bootstrap message may carry up to `SPAWN_MAX_HANDLES`.
            let mut raw = [0u8; 4 * SPAWN_MAX_HANDLES];
            for (dst, h) in raw
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(received.handles())
            {
                *dst = h.0.to_ne_bytes();
            }
            copy_to_user(buf, received.bytes())?;
            copy_to_user(handles_out, &raw[..4 * received.handles().len()])?;
            copy_to_user(info_out, &received.info.to_bytes())?;
            // Dropping `received` releases the message's charge: it has been read.
            Ok(0)
        }
        Err((e, Some(info))) => {
            copy_to_user(info_out, &info.to_bytes())?;
            Err(e)
        }
        Err((e, None)) => Err(e),
    }
}
