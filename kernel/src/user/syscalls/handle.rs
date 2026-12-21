//! System calls on handles of any kind, and waits on the objects they name.

use sumi_abi::{Error, HANDLE_KIND_JOB, Handle, HandleInfo, rights};

use super::{handle_arg, lookup};
use crate::object::handle::HandleTable;
use crate::object::wait::{self, Waitable};
use crate::sched;
use crate::user::usercopy::copy_to_user;

/// `handle_close(h)`: removes `h` from the caller's table, cancels the observations made
/// through it and wakes the threads waiting on its object (a wait through `h`, by another
/// thread, ends with `BadHandle`; see `Process::close_handle`). Returns 0.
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
    Ok(new.0)
}

/// The object `h` names if it has signals, and `h` holds `required`.
fn waitable(table: &HandleTable, h: Handle, required: u32) -> Result<Waitable, Error> {
    lookup(table, h, required, Waitable::from_object)
}

/// A signal set from a register: `Invalid` if it does not fit 32 bits.
pub(super) fn signals_arg(value: u64) -> Result<u32, Error> {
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

/// `handle_info(h, out)`: writes what the handle `h` is ([`HandleInfo`]: the kind of object,
/// this handle's rights, the object's id and, for one end of a pair, the other end's id) to
/// `out`. Returns 0. Any kind of handle, and needs no right: it reveals only what the handle
/// itself is (invariant H9). A job's id is told only when `h` holds `READ`, as `job_info`
/// asks (ruling R9, phase 11 M3); without it the id reads 0, and kind, rights and peer are as
/// for any handle.
///
/// Order of checks: `h` (`BadHandle`); `out` (`Fault` if it is not writable user memory;
/// `NoMemory` if it lies in a page that is filled when touched and the job has no room for
/// it: `copy_to_user` fills it, having changed nothing else). The table's lock is held only
/// for the look-up; the copy runs with no lock held.
pub(super) fn handle_info(h: u64, out: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (object, have) = process.handles.lock().get(h, 0)?;
    let (kind, id, peer) = object.describe();
    let id = if kind == HANDLE_KIND_JOB && have & rights::READ == 0 {
        0
    } else {
        id
    };
    // With no lock held: another thread may have closed `h` meanwhile, making this the last
    // reference.
    drop(object);
    let info = HandleInfo {
        kind,
        rights: have,
        id,
        peer,
    };
    copy_to_user(out, &info.to_bytes())?;
    Ok(0)
}
