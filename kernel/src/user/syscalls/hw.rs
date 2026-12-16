//! Hardware system calls: interrupt, I/O port, MMIO and DMA objects, made through the hardware
//! authority, and PCI configuration access (spec §6).

use alloc::sync::Arc;

use sumi_abi::{
    DMA_RIGHTS, Error, Handle, IOPORT_RIGHTS, IRQ_ISA, IRQ_MSI, IRQ_RIGHTS, MMIO_RIGHTS, rights,
};

use super::memory::{memory_object, stop_if_killed};
use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::authority::HardwareAuthority;
use crate::object::dma::Dma;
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
        #[cfg(target_arch = "aarch64")]
        sumi_abi::IRQ_PCI_MSI => {
            let bdf = u16::try_from(number).map_err(|_| Error::Invalid)?;
            let irq = authority.irq_pci(&process.job, bdf)?;
            copy_to_user(out_msi, &irq.msi_info().to_bytes())?;
            irq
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
    Ok(h?.0)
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
    Ok(h?.0)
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

/// `mmio_create(hw, phys, size)`: a physical memory object for the device memory
/// `phys .. phys + size` ([`MemoryObject::create_physical`]); returns its handle, with
/// [`MMIO_RIGHTS`].
///
/// [`MemoryObject::create_physical`]: crate::object::memory::MemoryObject::create_physical
pub(super) fn mmio_create(hw: u64, phys: u64, size: u64) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    let vmo = authority.mmio(&process.job, phys, size)?;
    let permissions = MMIO_RIGHTS;
    #[cfg(target_arch = "aarch64")]
    let permissions = if crate::arch::clock::rtc_page(phys, size) {
        permissions & !rights::WRITE
    } else {
        permissions
    };
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::Memory(vmo.clone()), permissions);
    drop(vmo);
    Ok(h?.0)
}

/// `pci_config_read(hw, bdf, offset, width)`: reads PCI configuration space
/// ([`pci::config_read`](crate::arch::pci::config_read)).
pub(super) fn pci_config_read(hw: u64, bdf: u64, offset: u64, width: u64) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    authority.pci_config_read(bdf, offset, width).map(u64::from)
}

/// `pci_config_write(hw, bdf, offset, width, value)`: writes PCI configuration space
/// ([`pci::config_write`](crate::arch::pci::config_write)). Returns 0.
pub(super) fn pci_config_write(
    hw: u64,
    bdf: u64,
    offset: u64,
    width: u64,
    value: u64,
) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    authority
        .pci_config_write(bdf, offset, width, value)
        .map(|()| 0)
}

/// `dma_create(hw, bdf)`: the DMA object of PCI function `bdf` ([`Dma::create`]); returns its
/// handle, with [`DMA_RIGHTS`].
pub(super) fn dma_create(hw: u64, bdf: u64) -> Result<u64, Error> {
    let h = handle_arg(hw)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = authority_of(&process.handles.lock(), h)?;
    let dma = authority.dma(&process.job, bdf)?;
    // The table gets a clone, so a failed insert tears nothing down under the lock (a DMA
    // object's teardown is a PCI access and releasing its pins).
    let h = process
        .handles
        .lock()
        .insert(Object::Dma(dma.clone()), DMA_RIGHTS);
    drop(dma);
    Ok(h?.0)
}

/// The DMA object `h` names, if `h` holds `required`.
fn dma_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Dma>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Dma(dma) => Some(dma),
        _ => None,
    })
}

/// Bytes of page addresses `dma_pin` writes per step: 512 addresses, through a buffer on the
/// kernel stack.
const DMA_COPY_CHUNK: usize = 4096;

/// `dma_pin(dma, vmo, out, max)`: pins the memory object `vmo` to the DMA object `dma` and
/// writes its pages' physical addresses to `out`; returns the number of pages (see
/// [`dma_pin_in`]).
pub(super) fn dma_pin(dma: u64, vmo: u64, out: u64, max: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    dma_pin_in(&process, dma, vmo, max, |offset, bytes| {
        copy_to_user(out.checked_add(offset).ok_or(Error::Fault)?, bytes)
    })
}

/// [`dma_pin`] for a thread of `process`, writing the addresses through `write(offset, bytes)`
/// (`offset` in bytes from the start of `out`): for the system call, `copy_to_user`.
///
/// Order of checks: `dma` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`), then
/// `vmo` (the same, without `READ` and `WRITE`); `Invalid` if `vmo` is physical or filled on
/// touch (its pages are not all there, and a device is given frames that are: invariant M8)
/// or a slice (never pinned: invariant M12) or frozen (the boot modules' objects, which are
/// never written: B2; no frame's address is written for either), has more pages than `max`,
/// or is pinned to `dma` already; then the addresses are written, a step of
/// [`DMA_COPY_CHUNK`] bytes at a time (`Fault`, or the kill error if the caller is killed
/// meanwhile: nothing is pinned then); then the pin, the commit point ([`Dma::pin`]:
/// `NoMemory`, or `Invalid` if the object was pinned here or mapped executable meanwhile).
/// The addresses are all written before the commit, as the commit-point rule asks (an
/// object's frames never change), so a fault undoes nothing (pre-flight F26).
pub(crate) fn dma_pin_in(
    process: &Process,
    dma: u64,
    vmo: u64,
    max: u64,
    mut write: impl FnMut(u64, &[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let (dma_h, vmo_h) = (handle_arg(dma)?, handle_arg(vmo)?);
    let (dma, vmo) = {
        let table = process.handles.lock();
        let dma = dma_of(&table, dma_h, rights::WRITE)?;
        let vmo = memory_object(&table, vmo_h, rights::READ | rights::WRITE)?;
        (dma, vmo)
    };
    let pages = vmo.page_count();
    if vmo.is_physical()
        || vmo.is_on_touch()
        || vmo.is_slice()
        || vmo.is_frozen()
        || pages > max
        || dma.is_pinned(&vmo)
    {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DMA_COPY_CHUNK];
    let per_step = (DMA_COPY_CHUNK / 8) as u64;
    let mut done = 0;
    while done < pages {
        stop_if_killed()?;
        let n = (pages - done).min(per_step);
        for (i, slot) in buf
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .take(n as usize)
            .enumerate()
        {
            *slot = vmo.frame(done + i as u64).as_u64().to_le_bytes();
        }
        write(done * 8, &buf[..n as usize * 8])?;
        done += n;
    }
    dma.pin(&vmo, &process.job)?;
    // With no lock held: another thread may have closed both handles meanwhile.
    drop((dma, vmo));
    Ok(pages)
}

/// `dma_unpin(dma, vmo)`: releases the pin of `vmo` on `dma` ([`Dma::unpin`]). `dma` needs
/// `WRITE`; `vmo` only has to name a memory object. Returns 0.
pub(super) fn dma_unpin(dma: u64, vmo: u64) -> Result<u64, Error> {
    let (dma_h, vmo_h) = (handle_arg(dma)?, handle_arg(vmo)?);
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (dma, vmo) = {
        let table = process.handles.lock();
        let dma = dma_of(&table, dma_h, rights::WRITE)?;
        let vmo = memory_object(&table, vmo_h, 0)?;
        (dma, vmo)
    };
    let result = dma.unpin(&vmo);
    // With no lock held: the unpin may have left these the last references.
    drop((dma, vmo));
    result.map(|()| 0)
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::{JobLimits, SIG_EXITED};

    use crate::ktest::ktest;
    use crate::object::wait::tests::job;
    use crate::object::wait::{self, Waitable, deadline_after};
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::user::identity::Identity;
    use crate::user::process as user_process;
    use crate::user::{TEST_HW_RULES_ELF, test_hooks};

    ktest!(hw_rules_hold, {
        let job = job();
        let (_, program) = user_process::spawn(
            &job,
            TEST_HW_RULES_ELF,
            "hw_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                test_hooks::hardware_authority()
            ],
            b"debug_log\0hardware_authority\0",
        )
        .expect("hw_rules loads");
        let ended = wait::wait_one(
            &Waitable::Process(program.clone()),
            SIG_EXITED,
            deadline_after(120_000_000_000),
        );
        assert_eq!(ended, Ok(SIG_EXITED), "hw_rules did not end in time");
        assert_eq!(
            program.status(),
            Some(ExitStatus::Exited(0)),
            "number of the first hw rule that failed"
        );
        drop(program);
        assert_eq!(job.usage(), JobLimits::default());
    });
}
