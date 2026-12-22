//! GICv3 ITS for the virt root bus. One MSI-X queue per managed function.
//! The BSP owns collection zero. Rotate event and LPI together so a late
//! write from a retired driver cannot signal the next vector owner.
mod layout;

use super::{clock, gic, paging, pci};
use crate::sync::IrqSpinLock;
use core::{arch::asm, cell::UnsafeCell};
use layout::{DEVICES, EVENTS, FIRST, ITT_BYTES, ITT_START, PAGE, TABLE_BYTES, fits, requester};
use sumi_abi::{Error, MsiInfo};

const ITS: usize = 0x0808_0000;
const VALID: u64 = 1 << 63;

// Physical alignment to the next 64 KiB boundary can consume up to one
// extra page. The contiguity walk below covers every byte the ITS can use.
#[repr(align(4096))]
struct Tables(UnsafeCell<[u8; TABLE_BYTES + PAGE]>);
// SAFETY: bootstrap initializes these once before secondary startup. Only
// the controller and the serialized command writer access them afterwards.
unsafe impl Sync for Tables {}
static MEMORY: Tables = Tables(UnsafeCell::new([0; TABLE_BYTES + PAGE]));
struct Controller {
    typer: u64,
    queue: usize,
    writer: usize,
    target: u64,
    active: [Option<(u8, u32)>; DEVICES.len()],
    next: [u32; DEVICES.len()],
}
static STATE: IrqSpinLock<Controller> = IrqSpinLock::new(Controller {
    typer: 0,
    queue: 0,
    writer: 0,
    target: 0,
    active: [None; DEVICES.len()],
    next: [0; DEVICES.len()],
});
fn read(reg: usize) -> u64 {
    // SAFETY: callers select aligned registers of the discovered controller.
    unsafe { (paging::device(reg) as *const u64).read_volatile() }
}
fn write(reg: usize, value: u64) {
    // SAFETY: same mapping as read, during bootstrap or under STATE.
    unsafe { (paging::device(reg) as *mut u64).write_volatile(value) }
}
fn barrier() {
    unsafe { asm!("dsb sy") }
}
impl Controller {
    fn command(&mut self, opcode: u64, device: u16, arg: u64, dest: u64) {
        let data = [opcode | (u64::from(device) << 32), arg, dest, 0];
        // SAFETY: only one command is outstanding, and the 4 KiB
        // circular queue has a 32-byte stride.
        unsafe { (self.queue.wrapping_add(self.writer) as *mut [u64; 4]).write_volatile(data) }
        barrier();
        self.writer = (self.writer + 32) % 4096;
        write(ITS + 0x88, self.writer as u64);
        let start = clock::counter();
        let hz = clock::frequency().0;
        loop {
            let at = read(ITS + 0x90);
            assert_eq!(at & 1, 0, "stalled ITS command {opcode}");
            if at == self.writer as u64 {
                break;
            }
            assert!(
                clock::counter().wrapping_sub(start) < hz,
                "ITS command timeout"
            );
            core::hint::spin_loop();
        }
        barrier();
    }
    fn sync(&mut self) {
        self.command(5, 0, 0, self.target);
    }
}

/// Called once on the BSP after validating the DT MSI map and GIC affinity.
pub(super) fn init(redistributor: usize) {
    let typer = read(ITS + 8);
    assert!(typer & 1 != 0 && (typer >> 8) & 31 >= 9 && (typer >> 13) & 31 >= 5);
    let redist = read(redistributor + 8);
    assert_ne!(redist & 1, 0);
    let mut state = STATE.lock();
    assert_eq!(state.queue, 0);
    let start = MEMORY.0.get() as usize;
    let phys = paging::physical(start);
    let base = phys.next_multiple_of(PAGE as u64);
    let va = start + (base - phys) as usize;
    for offset in (0..TABLE_BYTES).step_by(4096) {
        assert_eq!(paging::physical(va + offset), base + offset as u64);
    }
    let page = |n: u64| base + n * PAGE as u64;
    // 14-bit interrupt identifiers. Group 1, priority 0xa0, enabled.
    unsafe { core::ptr::write_bytes(va as *mut u8, 0xa3, 8192) }
    barrier();
    write(redistributor + 0x70, page(0) | 13);
    write(redistributor + 0x78, page(1) | (1 << 62));
    barrier();
    gic::write(redistributor, gic::read(redistributor) | 1);
    // Direct device and collection tables. One 64 KiB page each.
    gic::write(ITS, 0);
    let mut found = 0;
    for i in 0..8 {
        let reg = ITS + 0x100 + i * 8;
        let old = read(reg);
        let (table, count) = match (old >> 56) & 7 {
            1 => (2, 256),
            4 => (3, 1),
            _ => continue,
        };
        assert!((((old >> 48) & 31) + 1) * count <= PAGE as u64);
        write(reg, VALID | page(table) | (2 << 8));
        assert_eq!(read(reg) & (VALID | 0x300), VALID | (2 << 8));
        found |= 1 << table;
    }
    assert_eq!(found, 12);
    state.queue = va + 4 * PAGE;
    write(ITS + 0x80, VALID | page(4));
    write(ITS + 0x88, 0);
    barrier();
    gic::write(ITS, 1);
    let target = if typer & (1 << 19) != 0 {
        redistributor as u64
    } else {
        ((redist >> 8) & 65535) << 16
    };
    state.target = target;
    state.command(9, 0, 0, VALID | target);
    state.typer = typer;
    for (i, (bdf, _)) in DEVICES.into_iter().enumerate() {
        // Six DeviceID bits cover the network card at 00:07.0. The optional
        // disk at 00:08.0 needs seven. Skip MAPD for any requester that
        // cannot fit, and reject it again in `validate` on an IRQ request.
        if !fits(typer, bdf) {
            continue;
        }
        let itt = base + (ITT_START + i * ITT_BYTES) as u64;
        state.command(8, bdf, u64::from(EVENTS.ilog2() - 1), VALID | itt);
    }
    state.sync();
}

pub(crate) fn validate(bdf: u16) -> Result<(), Error> {
    let i = requester(bdf).ok_or(Error::Invalid)?;
    if pci::config_read(bdf.into(), 0, 4)? != DEVICES[i].1 {
        return Err(Error::AccessDenied);
    }
    let state = STATE.lock();
    if state.queue == 0 {
        return Err(Error::AccessDenied);
    }
    if !fits(state.typer, bdf) {
        return Err(Error::Invalid);
    }
    Ok(())
}
fn index(bdf: u16) -> usize {
    requester(bdf).expect("validated BDF")
}

// Route changes and interrupt resolution also hold the IRQ owner table lock.
pub(crate) fn route(bdf: u16, vector: u8) {
    let mut state = STATE.lock();
    let i = index(bdf);
    assert!(state.active[i].is_none());
    let event = state.next[i];
    state.next[i] = (event + 1) % EVENTS as u32;
    let lpi = FIRST + (i * EVENTS) as u32 + event;
    state.command(10, bdf, u64::from(lpi) << 32 | u64::from(event), 0);
    state.command(12, bdf, event.into(), 0);
    state.sync();
    state.active[i] = Some((vector, event));
}
pub(crate) fn message(bdf: u16) -> MsiInfo {
    let (_, data) = STATE.lock().active[index(bdf)].expect("live MSI route");
    MsiInfo {
        address: ITS as u64 + 0x10040,
        data,
        reserved: 0,
    }
}
pub(crate) fn discard(bdf: u16) {
    let mut state = STATE.lock();
    let (_, event) = state.active[index(bdf)].take().expect("live MSI route");
    state.command(4, bdf, event.into(), 0);
    state.command(15, bdf, event.into(), 0);
    state.sync();
}
pub(crate) fn resolve(lpi: u32) -> Option<u8> {
    let offset = lpi.checked_sub(FIRST)? as usize;
    let (vector, event) = (*STATE.lock().active.get(offset / EVENTS)?)?;
    if offset % EVENTS != event as usize {
        return None;
    }
    #[cfg(arm_boot_check)]
    if offset < EVENTS {
        DISK_IRQ.store(true, core::sync::atomic::Ordering::Release);
    }
    Some(vector)
}

#[cfg(arm_boot_check)]
pub(super) static DISK_IRQ: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
