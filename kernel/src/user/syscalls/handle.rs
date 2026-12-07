//! System calls on handles of any kind, and waits on the objects they name.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, WaitResult, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::wait::{self, WAITSET_RIGHTS, WaitSet, Waitable};
use crate::sched;
use crate::user::usercopy::{check_user_writable, copy_to_user};

/// `handle_close(h)`: removes `h` from the caller's table and wakes the threads waiting on its
/// object (a wait through `h`, by another thread, ends with `BadHandle`; see
/// `Process::close_handle`). Returns 0.
pub(super) fn handle_close(h: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    process.close_handle(h)?;
    Ok(0)
}

/// `handle_duplicate(h, rights)`: returns a new handle to the object of `h` with `rights`.
pub(super) fn handle_duplicate(h: u64, new_rights: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    // Rights are 32 bits; a value with bits above them asks for rights `h` cannot have.
    let new_rights = u32::try_from(new_rights).map_err(|_| Error::AccessDenied)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let new = process.handles.lock().duplicate(h, new_rights)?;
    Ok(u64::from(new.0))
}

/// The object `h` names if it has signals, and `h` holds `required`.
fn waitable(table: &HandleTable, h: Handle, required: u32) -> Result<Waitable, Error> {
    lookup(table, h, required, Waitable::from_object)
}

/// The wait set `h` names, if `h` holds `required`.
fn wait_set(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<WaitSet>, Error> {
    lookup(table, h, required, |object| match object {
        Object::WaitSet(set) => Some(set),
        _ => None,
    })
}

/// A signal set from a register: `Invalid` if it does not fit 32 bits.
fn signals_arg(value: u64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Invalid)
}

/// `wait_one(h, signals, deadline_ns)`: blocks until the object of `h` asserts any of
/// `signals`; returns the signals it asserts. `deadline_ns` is absolute, on the `clock_get`
/// clock (see [`wait::deadline_arg`]). No lock is held while blocked, and the wait does not
/// keep the object open: it waits through `h`, and ends with `BadHandle` once `h` no longer
/// names the object (closed or moved out by another thread; see [`wait::wait_handle`]).
pub(super) fn wait_one(h: u64, signals: u64, deadline_ns: u64) -> Result<u64, Error> {
    let deadline = wait::deadline_arg(deadline_ns);
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Only the checks of the handle's type and rights; dropped with no lock held (another
    // thread may have closed `h` meanwhile, making this the last reference).
    let object = waitable(&process.handles.lock(), h, rights::WAIT)?;
    drop(object);
    let signals = signals_arg(signals)?;
    wait::wait_handle(&process, h, signals, deadline).map(u64::from)
}

/// `waitset_create()`: creates a wait set charged to the caller's job and returns its handle
/// (with [`WAITSET_RIGHTS`]).
pub(super) fn waitset_create() -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = WaitSet::new(&process.job)?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::WaitSet(set.clone()), WAITSET_RIGHTS);
    drop(set);
    Ok(u64::from(h?.0))
}

/// `waitset_add(ws, h, signals, key)`: adds an entry for the object of `h` to the wait set
/// `ws` (see [`WaitSet::add`]), reported only while `h` names that object in the caller's
/// table. Both need `WAIT`; `ws` is checked first. Returns 0.
pub(super) fn waitset_add(ws: u64, h: u64, signals: u64, key: u64) -> Result<u64, Error> {
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let h = handle_arg(h)?;
    let set = {
        let table = process.handles.lock();
        // Clones; the table keeps both objects, so dropping them here tears nothing down.
        let set = wait_set(&table, ws, rights::WAIT)?;
        waitable(&table, h, rights::WAIT)?;
        set
    };
    // The entry names the object through `h` in this process's table (ruling R17).
    set.add(&process, h, signals_arg(signals)?, key)?;
    Ok(0)
}

/// `waitset_remove(ws, key)`: removes the entry with `key` from the wait set `ws`, which
/// needs `WAIT`. Returns 0.
pub(super) fn waitset_remove(ws: u64, key: u64) -> Result<u64, Error> {
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = wait_set(&process.handles.lock(), ws, rights::WAIT)?;
    set.remove(key)?;
    Ok(0)
}

/// `waitset_wait(ws, out, deadline_ns)`: blocks until an entry of the wait set `ws` is ready,
/// then writes a zero-padded image of its [`WaitResult`] to `out`. Returns 0. `out` is checked
/// before blocking (`Fault`); `deadline_ns` is as for `wait_one`. Like `wait_one`, it waits
/// through `ws`: once `ws` no longer names the set (closed or moved out by another thread), it
/// ends with `BadHandle` ([`WaitSet::wait_through`]).
pub(super) fn waitset_wait(ws: u64, out: u64, deadline_ns: u64) -> Result<u64, Error> {
    let deadline = wait::deadline_arg(deadline_ns);
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = wait_set(&process.handles.lock(), ws, rights::WAIT)?;
    check_user_writable(&process.space(), out, size_of::<WaitResult>() as u64)?;
    let (key, signals) = set.wait_through(&process, ws, deadline)?;
    copy_to_user(out, &WaitResult { key, signals }.to_bytes())?;
    Ok(0)
}
