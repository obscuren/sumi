//! Channel system calls.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, MSG_MAX_BYTES, MSG_MAX_HANDLES, MsgInfo, SPAWN_MAX_HANDLES, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::channel::{self, END_RIGHTS, End, Message, OwnerChain};
use crate::object::handle::HandleTable;
use crate::object::wait::{self, Notify};
use crate::sched;
use crate::user::process::Process;
use crate::user::usercopy::{copy_from_user, copy_to_user, fill_user, fill_user_before_copy};

/// The channel end `h` names, if `h` holds `required`.
fn channel_end(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<End>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Channel(end) => Some(end),
        _ => None,
    })
}

/// `channel_create(out)`: creates a channel charged to the caller's job, puts both ends in its
/// table and writes their handles to `out` (two `u64`s). Returns 0. All or nothing: on error
/// no handle is left in the table and nothing stays charged.
///
/// `out` is checked first, so a bad pointer costs no channel, and filled if it lies in pages
/// that are filled when touched (`usercopy::fill_user`: `NoMemory` if the job has no room for
/// them): the handle values are written under the table lock that put them in (the
/// commit-point rule, see `usercopy`), where a copy cannot fill, so if another thread
/// unmapped `out` meanwhile, they come out again under the same lock before any other thread
/// of the process can use them.
pub(super) fn channel_create(out: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Fault)?;
    fill_user(out, 16, true)?;
    let (a, b) = channel::create(&process.job)?;
    let mut table = process.handles.lock();
    // The table gets clones, so whatever it drops tears nothing down under the lock; `a` and
    // `b` are dropped after it.
    let mut removed = [None, None];
    let result = table
        .insert(Object::Channel(a.clone()), END_RIGHTS)
        .and_then(
            |ha| match table.insert(Object::Channel(b.clone()), END_RIGHTS) {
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
    result.map(|()| 0)
}

/// `channel_write(h, bytes, len, handles, nhandles)`: sends a message through the channel end
/// `h` (see [`End::write`] for the all-or-nothing rules). Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied`); the limits (`Invalid`);
/// the handle list (`Fault`); the room for the message in the job that created the channel,
/// which pays for it whoever writes (`NoMemory`, also if that job has been killed); the
/// payload (`Fault`); then, under the handle-table lock, `h` again and everything
/// [`End::write`] checks.
pub(super) fn channel_write(
    h: u64,
    bytes: u64,
    len: u64,
    handles: u64,
    nhandles: u64,
) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Early, so a misused handle is reported before anything else, and the message is charged
    // to the channel's creator. Dropped with no lock held (another thread may close `h`
    // meanwhile, making it the last reference).
    let end = channel_end(&process.handles.lock(), h, rights::WRITE)?;
    if len > MSG_MAX_BYTES as u64 || nhandles > MSG_MAX_HANDLES as u64 {
        return Err(Error::Invalid);
    }
    let (len, nhandles) = (len as usize, nhandles as usize);
    let mut raw = [0u8; 8 * MSG_MAX_HANDLES];
    copy_from_user(&mut raw[..8 * nhandles], handles)?;
    let mut list = [Handle(0); MSG_MAX_HANDLES];
    for (h, value) in list.iter_mut().zip(raw.as_chunks::<8>().0) {
        *h = Handle(u64::from_ne_bytes(*value));
    }
    let stamp = process.identity.stamp(process.pid, process.job.app());
    let mut message = Message::new(&end, stamp, len, nhandles)?;
    copy_from_user(message.bytes_mut(), bytes)?;
    let result = write_from(&process, h, &end, message, &list[..nhandles]);
    drop(end);
    result.map(|()| 0)
}

/// The part of `channel_write` under `process`'s handle-table lock, and after it: writes
/// `message` (made for `end`) through `h`, which named `end` when the message was made, moving
/// the handles `list` names from the table into it (see [`End::write_keeping`]). Then, with no
/// lock held, cancels the observations made through the moved handles and wakes the threads
/// waiting through them (`wait::handle_left`), and fires the write's wake and notify.
pub(crate) fn write_from(
    process: &Process,
    h: Handle,
    end: &Arc<End>,
    message: Message,
    list: &[Handle],
) -> Result<(), Error> {
    // Declared before the lock, so dropped after it is released: the channel states the
    // cycle check walked, and clones of the listed objects (to wake their waiters once their
    // handles have moved out). Any of them may be the last reference by then.
    let mut chain = OwnerChain::new();
    let mut moving: [Option<Object>; MSG_MAX_HANDLES] = [const { None }; MSG_MAX_HANDLES];
    let mut table = process.handles.lock();
    for (object, &h) in moving.iter_mut().zip(list) {
        *object = table.get(h, 0).ok().map(|(object, _)| object);
    }
    // On error the message, which holds no handles yet, is dropped under the lock: that only
    // frees its memory and releases its charge. `h` must still name the end the message was
    // charged for (its channel's creator pays): a handle value is never reissued, so it does,
    // but a different end would be `BadHandle`, never a message charged to the wrong job. The
    // end found again is a clone of what the table holds, so dropping it here frees nothing.
    let result = channel_end(&table, h, rights::WRITE)
        .and_then(|again| {
            if Arc::ptr_eq(&again, end) {
                Ok(again)
            } else {
                Err(Error::BadHandle)
            }
        })
        .and_then(|end| end.write_keeping(message, &mut table, list, &mut chain));
    drop(table);
    // No lock is held any more. The handles left the table: the observations made through them
    // are cancelled, one handle at a time (not under the table's lock, where 16 cancels would
    // keep interrupts off for 16 walks of observer lists), and a wait through one of them ends
    // (`BadHandle`). Done before the call returns, so no packet for a moved handle is left
    // once it has.
    if result.is_ok() {
        for (object, &moved) in moving.iter().zip(list) {
            if let Some(object) = object {
                wait::handle_left(object, process.pid, moved);
            }
        }
    }
    // The peer's waiters are woken and its observations notified (readable).
    let result = result.map(Notify::fire);
    drop(moving);
    drop(chain);
    result
}

/// `channel_read(h, buf, buf_len, handles_out, handles_cap, info_out)`: takes the oldest
/// message queued for the channel end `h` (see [`End::peek`] and [`End::take`]). Returns 0.
///
/// Follows the commit-point rule (see `usercopy`), so a fault on any of the three ranges,
/// even one another thread unmaps meanwhile, loses nothing:
/// 1. Under the handle-table and channel locks, it looks at the head message and keeps its
///    payload (which never changes), then lets go.
/// 2. With no lock held, it copies the payload to `buf`. A fault returns `Fault` with nothing
///    changed (part of `buf` may have been written). Then it makes sure the pages step 3
///    writes are there (`usercopy::fill_user_before_copy` on `handles_out`, for the message's
///    handles, and on `info_out`): a copy under the locks cannot fill a page that is filled
///    when touched. `NoMemory` here (the job has no room for such a page) leaves the message
///    queued, whole (invariant C2); a range that is no user memory is step 3's `Fault`.
/// 3. Under the locks again, if the head is still that message, its handles go into the table
///    and their values and the [`MsgInfo`] are written to `handles_out` and `info_out` (a few
///    hundred bytes at most, so with interrupts off), and only then does the message leave the
///    queue. If that write faults, the handles come out of the table again (a value written
///    names nothing) and the message stays at the head: `Fault`. If another thread of the
///    process read the message meanwhile, it starts again at 1, so each round is a message
///    read; a thread killed meanwhile stops there instead (it ends at the system call's
///    return).
///
/// `info_out` receives a zero-padded image of the [`MsgInfo`], also when the result is
/// `Invalid` for a buffer that is too small.
///
/// [`MsgInfo`]: sumi_abi::MsgInfo
pub(super) fn channel_read(args: [u64; 6]) -> Result<u64, Error> {
    let [h, buf, buf_len, handles_out, handles_cap, info_out] = args;
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    loop {
        let peeked = {
            let table = process.handles.lock();
            let end = channel_end(&table, h, rights::READ)?;
            let peeked = end.peek(buf_len as usize, handles_cap as usize);
            drop(table);
            drop(end);
            peeked
        };
        let peeked = match peeked {
            Ok(peeked) => peeked,
            Err((e, Some(info))) => {
                copy_to_user(info_out, &info.to_bytes())?;
                return Err(e);
            }
            Err((e, None)) => return Err(e),
        };
        copy_to_user(buf, peeked.bytes())?;
        fill_user_before_copy(handles_out, 8 * peeked.handles() as u64, true)?;
        fill_user_before_copy(info_out, size_of::<MsgInfo>() as u64, true)?;
        let mut table = process.handles.lock();
        let end = channel_end(&table, h, rights::READ)?;
        let taken = end.take(&mut table, &peeked, |info, handles| {
            // A bootstrap message may carry up to `SPAWN_MAX_HANDLES`.
            let mut raw = [0u8; 8 * SPAWN_MAX_HANDLES];
            for (dst, h) in raw.as_chunks_mut::<8>().0.iter_mut().zip(handles) {
                *dst = h.0.to_ne_bytes();
            }
            copy_to_user(handles_out, &raw[..8 * handles.len()])?;
            copy_to_user(info_out, &info.to_bytes())
        });
        drop(table);
        drop(end);
        match taken {
            // Dropping `received` releases the message's charge: it has been read. No lock is
            // held any more: the writer's observations are notified (writable again).
            Ok(Some((received, notify))) => {
                notify.fire();
                drop(received);
                return Ok(0);
            }
            // Another thread of the process took the message first: try again, unless this
            // thread was killed meanwhile. It then ends on its way out (`exit_if_killed`), so a
            // killed thread never goes on looping on its siblings' reads.
            Ok(None) if sched::killed() => return Err(wait::KILLED),
            Ok(None) => continue,
            Err(e) => return Err(e),
        }
    }
}
