//! Port system calls, `wait_async`, which turns a signal into a packet in a port, and the
//! timer system calls, whose signal a port usually carries.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, PORT_RIGHTS, Packet, TIMER_RIGHTS, rights};

use super::handle::signals_arg;
use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::port::Port;
use crate::object::timer::Timer;
use crate::object::wait;
use crate::sched;
use crate::user::usercopy::{copy_from_user, copy_to_user, fill_user_before_copy};

/// The port `h` names, if `h` holds `required`.
fn port_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Port>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Port(port) => Some(port),
        _ => None,
    })
}

/// `port_create()`: creates a port charged to the caller's job and returns its handle (with
/// [`PORT_RIGHTS`]).
pub(super) fn port_create() -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let port = Port::new(&process.job)?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::Port(port.clone()), PORT_RIGHTS);
    drop(port);
    Ok(h?.0)
}

/// `port_wait(port, deadline_ns, out)`: takes the oldest packet of the port and writes it to
/// `out`, blocking until one is queued or `deadline_ns` passes (see [`wait::deadline_arg`]).
/// Returns 0. The packet is written under the port's lock before it leaves the queue: if that
/// faults, it stays at the head and the call is `Fault`. A copy under that lock cannot fill a
/// page that is filled when touched, so `out`'s pages are filled first
/// (`usercopy::fill_user_before_copy`): `NoMemory`, before any wait, if the job has no room
/// for them. The wait holds the port but goes
/// through `port`: once `port` no longer names it (closed or moved out by another thread), it
/// ends with `BadHandle` ([`Port::wait_through`]).
pub(super) fn port_wait(port: u64, deadline_ns: u64, out: u64) -> Result<u64, Error> {
    let deadline = wait::deadline_arg(deadline_ns);
    let h = handle_arg(port)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let port = port_of(&process.handles.lock(), h, rights::READ)?;
    let result = fill_user_before_copy(out, size_of::<Packet>() as u64, true).and_then(|()| {
        port.wait_through(&process, h, deadline, |packet| {
            copy_to_user(out, &packet.to_bytes())
        })
    });
    // With no lock held: another thread may have closed `port` meanwhile.
    drop(port);
    result.map(|()| 0)
}

/// `port_queue(port, packet)`: queues a copy of the packet at `packet` as a user packet,
/// charged to the caller's job until it is read or the port dies. Returns 0.
pub(super) fn port_queue(port: u64, packet: u64) -> Result<u64, Error> {
    let h = handle_arg(port)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let port = port_of(&process.handles.lock(), h, rights::WRITE)?;
    let mut image = [0u8; size_of::<Packet>()];
    let result = copy_from_user(&mut image, packet)
        .and_then(|()| port.queue_user(&process.job, Packet::from_bytes(&image)));
    drop(port);
    result.map(|()| 0)
}

/// `wait_async(h, signals, port, key)`: a one-shot observation of the object of `h` (which
/// needs `WAIT`) that queues a signal packet with `key` in `port` (which needs `WRITE`) the
/// first time the object asserts any of `signals` (see [`wait::observe`]). It follows `h` in
/// the caller's table. Returns 0.
pub(super) fn wait_async(h: u64, signals: u64, port: u64, key: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (object, port) = {
        let table = process.handles.lock();
        // Clones; the table keeps both objects, so dropping them here tears nothing down.
        let object = lookup(&table, h, rights::WAIT, |object| {
            wait::observers_of(&object).is_some().then_some(object)
        })?;
        let port = handle_arg(port).and_then(|port| port_of(&table, port, rights::WRITE))?;
        (object, port)
    };
    let result = signals_arg(signals)
        .and_then(|signals| {
            if signals == 0 {
                Err(Error::Invalid)
            } else {
                Ok(signals)
            }
        })
        .and_then(|signals| wait::observe(&object, &process, h, signals, &port, key, &process.job));
    // With no lock held: another thread may have closed `h` or `port` meanwhile.
    drop((object, port));
    result.map(|()| 0)
}

/// The timer `h` names, if `h` holds `required`.
fn timer_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Timer>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Timer(timer) => Some(timer),
        _ => None,
    })
}

/// `timer_create()`: creates a disarmed timer charged to the caller's job and returns its
/// handle (with [`TIMER_RIGHTS`]). It counts for the caller until it dies (`NoMemory` past
/// `TIMERS_PER_PROCESS`; see `timer`'s "How many").
pub(super) fn timer_create() -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let timer = Timer::new(&process.job, &process.timers)?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::Timer(timer.clone()), TIMER_RIGHTS);
    drop(timer);
    Ok(h?.0)
}

/// `timer_set(timer, deadline_ns)`: arms the timer for `deadline_ns` (absolute, on the
/// `clock_get` clock), replacing any deadline it had, and clears its signal; a deadline
/// already past asserts it at once ([`Timer::set`]). Returns 0.
pub(super) fn timer_set(timer: u64, deadline_ns: u64) -> Result<u64, Error> {
    let h = handle_arg(timer)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let timer = timer_of(&process.handles.lock(), h, rights::WRITE)?;
    // With no lock held: it may notify, and another thread may have closed `timer` meanwhile.
    timer.set(deadline_ns);
    drop(timer);
    Ok(0)
}

/// `timer_cancel(timer)`: disarms the timer and clears its signal ([`Timer::cancel`]). Returns
/// 0.
pub(super) fn timer_cancel(timer: u64) -> Result<u64, Error> {
    let h = handle_arg(timer)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let timer = timer_of(&process.handles.lock(), h, rights::WRITE)?;
    timer.cancel();
    // With no lock held: another thread may have closed `timer` meanwhile.
    drop(timer);
    Ok(0)
}
