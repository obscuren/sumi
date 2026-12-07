//! Hardware system calls: interrupt and I/O port objects, made through the hardware authority
//! (spec §6).

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, IOPORT_RIGHTS, IRQ_ISA, IRQ_MSI, IRQ_RIGHTS, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::authority::HardwareAuthority;
use crate::object::handle::HandleTable;
use crate::object::ioport::IoPorts;
use crate::object::irq::Irq;
use crate::sched;
use crate::user::process::Process;
use crate::user::usercopy::copy_to_user;

/// The hardware authority `h` names, if `h` holds `HARDWARE`.
fn authority_of(table: &HandleTable, h: Handle) -> Result<&'static HardwareAuthority, Error> {
    lookup(table, h, rights::HARDWARE, |object| match object {
        Object::HardwareAuthority(authority) => Some(authority),
        _ => None,
    })
}

/// `irq_create(hw, kind, number, out_msi)`: an interrupt object for ISA line `number`
/// ([`IRQ_ISA`], `out_msi` 0) or a message-signalled interrupt ([`IRQ_MSI`], `number` 0, its
/// message written to `out_msi`); returns its handle, with [`IRQ_RIGHTS`].
pub(super) fn irq_create(hw: u64, kind: u64, number: u64, out_msi: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    irq_create_in(&process, hw, kind, number, out_msi)
}

/// [`irq_create`] for a thread of `process`. The commit point is the handle's insertion: if
/// writing `out_msi` faults before it, the new object is dropped (its vector freed) and the
/// call is `Fault`.
pub(crate) fn irq_create_in(
    process: &Process,
    hw: u64,
    kind: u64,
    number: u64,
    out_msi: u64,
) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    let irq = match kind {
        IRQ_ISA => {
            if out_msi != 0 {
                return Err(Error::Invalid);
            }
            let line = u8::try_from(number).map_err(|_| Error::Invalid)?;
            authority.irq_isa(&process.job, line)?
        }
        IRQ_MSI => {
            if number != 0 {
                return Err(Error::Invalid);
            }
            let irq = authority.irq_msi(&process.job)?;
            if let Err(e) = copy_to_user(out_msi, &irq.msi_info().to_bytes()) {
                // No lock is held: its `Drop` frees the vector.
                drop(irq);
                return Err(e);
            }
            irq
        }
        _ => return Err(Error::Invalid),
    };
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::Irq(irq.clone()), IRQ_RIGHTS);
    drop(irq);
    Ok(u64::from(h?.0))
}

/// The interrupt `h` names, if `h` holds `required`.
fn irq_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Irq>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Irq(irq) => Some(irq),
        _ => None,
    })
}

/// `irq_ack(irq)`: clears the interrupt's signal, unmasks a level-triggered line, and returns
/// how many interrupts arrived since the last acknowledgement ([`Irq::ack`]).
pub(super) fn irq_ack(irq: u64) -> Result<u64, Error> {
    let h = handle_arg(irq)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let irq = irq_of(&process.handles.lock(), h, rights::WRITE)?;
    let count = irq.ack();
    // With no lock held: another thread may have closed `irq` meanwhile.
    drop(irq);
    Ok(u64::from(count))
}

/// `ioport_create(hw, base, count)`: an object for the I/O ports `base .. base + count`
/// ([`IoPorts::new`]); returns its handle, with [`IOPORT_RIGHTS`].
pub(super) fn ioport_create(hw: u64, base: u64, count: u64) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    let io = authority.ioports(&process.job, base, count)?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::IoPorts(io.clone()), IOPORT_RIGHTS);
    drop(io);
    Ok(u64::from(h?.0))
}

/// The I/O ports `h` names, if `h` holds `required`.
fn ioports_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<IoPorts>, Error> {
    lookup(table, h, required, |object| match object {
        Object::IoPorts(io) => Some(io),
        _ => None,
    })
}

/// `ioport_read(io, port, width)`: reads `width` bytes from `port` ([`IoPorts::read`]).
pub(super) fn ioport_read(io: u64, port: u64, width: u64) -> Result<u64, Error> {
    let h = handle_arg(io)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let io = ioports_of(&process.handles.lock(), h, rights::READ)?;
    let value = io.read(port, width);
    drop(io);
    value.map(u64::from)
}

/// `ioport_write(io, port, width, value)`: writes `width` bytes of `value` to `port`
/// ([`IoPorts::write`]). Returns 0.
pub(super) fn ioport_write(io: u64, port: u64, width: u64, value: u64) -> Result<u64, Error> {
    let h = handle_arg(io)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let io = ioports_of(&process.handles.lock(), h, rights::WRITE)?;
    let result = io.write(port, width, value);
    drop(io);
    result.map(|()| 0)
}
