//! The I/O APICs: where ISA and PCI interrupt lines (global system interrupts, GSIs) become
//! vectors on a core.
//!
//! [`add`] (from `acpi::init`) maps each I/O APIC the MADT lists and masks every one of its
//! redirection entries. An entry is programmed only when an interrupt object for its line is
//! created ([`route`]: fixed delivery, physical destination, the bootstrap core's APIC id, so
//! every device interrupt goes to core 0), and masked again when the object dies ([`mask`]).
//!
//! # Locks
//!
//! One `IrqSpinLock` over every I/O APIC's registers (the index/data register pair must not be
//! interleaved). It is a leaf but for the side chain "irq table → I/O APIC → vector pool"
//! (`object::irq`): taken in interrupt context (masking a level-triggered line on core 0) and
//! under the irq table's lock, never while holding anything else.

use core::sync::atomic::{AtomicU32, Ordering};

use x86_64::PhysAddr;

use crate::mm::vmm;
use crate::sync::IrqSpinLock;

/// The most I/O APICs the kernel drives (machines have one or a few).
pub const MAX_IOAPICS: usize = 8;

/// Register select (index) and window (data) offsets.
const IOREGSEL: usize = 0x00;
const IOWIN: usize = 0x10;
/// Registers.
const REG_VERSION: u32 = 0x01;
const REG_REDIRECTION: u32 = 0x10;

/// Redirection entry, low word: input polarity active low, level-triggered, masked.
const ENTRY_ACTIVE_LOW: u32 = 1 << 13;
const ENTRY_LEVEL: u32 = 1 << 15;
const ENTRY_MASKED: u32 = 1 << 16;

/// One I/O APIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub id: u8,
    /// The physical address of its register page.
    pub address: u64,
    /// The GSI of its first input.
    pub gsi_base: u32,
    /// How many inputs (redirection entries) it has.
    pub lines: u32,
}

struct Controller {
    info: Info,
    /// The virtual address of its (uncached) register page.
    base: u64,
}

impl Controller {
    fn covers(&self, gsi: u32) -> bool {
        gsi.checked_sub(self.info.gsi_base)
            .is_some_and(|i| i < self.info.lines)
    }

    fn read(&self, reg: u32) -> u32 {
        // SAFETY: `base` is the uncached mapping of this I/O APIC's register page; IOREGSEL
        // and IOWIN are 32-bit registers inside it. The caller holds the controllers' lock, so
        // the select-then-access pair is not interleaved.
        unsafe {
            ((self.base + IOREGSEL as u64) as *mut u32).write_volatile(reg);
            ((self.base + IOWIN as u64) as *const u32).read_volatile()
        }
    }

    fn write(&self, reg: u32, value: u32) {
        // SAFETY: as in `read`.
        unsafe {
            ((self.base + IOREGSEL as u64) as *mut u32).write_volatile(reg);
            ((self.base + IOWIN as u64) as *mut u32).write_volatile(value);
        }
    }

    /// The low and high registers of `gsi`'s redirection entry.
    fn entry(&self, gsi: u32) -> (u32, u32) {
        let low = REG_REDIRECTION + 2 * (gsi - self.info.gsi_base);
        (low, low + 1)
    }
}

/// The I/O APICs, under the one lock that serialises their registers.
static CONTROLLERS: IrqSpinLock<[Option<Controller>; MAX_IOAPICS]> =
    IrqSpinLock::new([const { None }; MAX_IOAPICS]);

/// The register pages' addresses of I/O APICs [`add`] rejected: left masked and not driven,
/// but still the kernel's (`memory::kernel_owns` refuses them to physical objects). A leaf
/// lock, never taken with [`CONTROLLERS`] held.
static REJECTED: IrqSpinLock<[Option<u64>; MAX_IOAPICS]> =
    IrqSpinLock::new([const { None }; MAX_IOAPICS]);

/// The APIC id every device interrupt is delivered to: the bootstrap core's (core 0). Relaxed:
/// written once in `acpi::init`, before any entry is programmed.
static DESTINATION: AtomicU32 = AtomicU32::new(0);

/// Maps the I/O APIC `id` at physical `address` serving GSIs from `gsi_base`, masks every
/// entry, and returns what it found. Every interrupt routed through it later goes to the core
/// with APIC id `destination`. `Err` (with what it found) if its GSIs would pass `u32::MAX`:
/// it is left masked and not used. Boot only; panics if there are more than [`MAX_IOAPICS`].
pub fn add(id: u8, address: u64, gsi_base: u32, destination: u32) -> Result<Info, Info> {
    DESTINATION.store(destination, Ordering::Relaxed);
    let base = vmm::map_mmio(PhysAddr::new(address), 0x1000).as_u64();
    let mut controllers = CONTROLLERS.lock();
    let slot = controllers
        .iter_mut()
        .find(|c| c.is_none())
        .expect("ioapic: more I/O APICs than the kernel drives");
    let mut controller = Controller {
        info: Info {
            id,
            address,
            gsi_base,
            lines: 0,
        },
        base,
    };
    // Bits 16..24 of the version register: the highest redirection entry's index.
    controller.info.lines = ((controller.read(REG_VERSION) >> 16) & 0xff) + 1;
    // Masked by index, before the GSIs are known to be sound: a rejected controller raises
    // nothing either.
    for i in 0..controller.info.lines {
        controller.write(REG_REDIRECTION + 2 * i, ENTRY_MASKED);
    }
    let info = controller.info;
    // Its last GSI must fit 32 bits: a firmware table could put the base near `u32::MAX`.
    if gsi_base.checked_add(info.lines - 1).is_none() {
        drop(controllers);
        reject(address);
        return Err(info);
    }
    *slot = Some(controller);
    Ok(info)
}

/// Calls `f` for each I/O APIC.
pub fn each(mut f: impl FnMut(Info)) {
    for c in CONTROLLERS.lock().iter().flatten() {
        f(c.info);
    }
}

/// Records the I/O APIC at `address` as rejected. Boot only (and ktests); panics if more than
/// [`MAX_IOAPICS`] are.
fn reject(address: u64) {
    let mut rejected = REJECTED.lock();
    let slot = rejected
        .iter_mut()
        .find(|a| a.is_none())
        .expect("ioapic: more I/O APICs than the kernel drives");
    *slot = Some(address);
}

/// Calls `f` with the register address of every I/O APIC the firmware listed: those in use
/// and those [`add`] rejected.
pub fn each_address(mut f: impl FnMut(u64)) {
    each(|info| f(info.address));
    for address in REJECTED.lock().iter().flatten() {
        f(*address);
    }
}

/// Records an I/O APIC at `address` as rejected, as [`add`] does (ktest builds): nothing is
/// mapped or masked.
#[cfg(feature = "ktest")]
pub fn reject_for_test(address: u64) {
    reject(address);
}

/// Forgets a rejection [`reject_for_test`] recorded (ktest builds).
#[cfg(feature = "ktest")]
pub fn forget_rejected_for_test(address: u64) {
    for slot in REJECTED.lock().iter_mut() {
        if *slot == Some(address) {
            *slot = None;
        }
    }
}

/// Whether an I/O APIC serves `gsi`.
pub fn covers(gsi: u32) -> bool {
    CONTROLLERS.lock().iter().flatten().any(|c| c.covers(gsi))
}

/// Runs `f` on the controller serving `gsi`, under the lock; false if none does.
fn with(gsi: u32, f: impl FnOnce(&Controller)) -> bool {
    let controllers = CONTROLLERS.lock();
    match controllers.iter().flatten().find(|c| c.covers(gsi)) {
        Some(c) => {
            f(c);
            true
        }
        None => false,
    }
}

/// Programs `gsi` to raise `vector` on core 0 (fixed delivery, physical destination), with the
/// given polarity and trigger mode, unmasked. False if no I/O APIC serves `gsi`.
pub fn route(gsi: u32, vector: u8, active_low: bool, level: bool) -> bool {
    let mut low = u32::from(vector);
    if active_low {
        low |= ENTRY_ACTIVE_LOW;
    }
    if level {
        low |= ENTRY_LEVEL;
    }
    let destination = DESTINATION.load(Ordering::Relaxed);
    with(gsi, |c| {
        let (lo, hi) = c.entry(gsi);
        // Masked while the destination changes, then the low word unmasks it.
        c.write(lo, low | ENTRY_MASKED);
        c.write(hi, destination << 24);
        c.write(lo, low);
    })
}

/// Masks `gsi` (nothing if no I/O APIC serves it).
pub fn mask(gsi: u32) {
    with(gsi, |c| {
        let (lo, _) = c.entry(gsi);
        c.write(lo, c.read(lo) | ENTRY_MASKED);
    });
}

/// Unmasks `gsi` (nothing if no I/O APIC serves it).
pub fn unmask(gsi: u32) {
    with(gsi, |c| {
        let (lo, _) = c.entry(gsi);
        c.write(lo, c.read(lo) & !ENTRY_MASKED);
    });
}

/// Whether `gsi`'s entry is masked (ktest builds); `None` if no I/O APIC serves it.
#[cfg(feature = "ktest")]
pub fn is_masked(gsi: u32) -> Option<bool> {
    let mut masked = None;
    with(gsi, |c| {
        let (lo, _) = c.entry(gsi);
        masked = Some(c.read(lo) & ENTRY_MASKED != 0);
    });
    masked
}
