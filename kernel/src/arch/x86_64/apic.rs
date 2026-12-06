//! Local APIC (xAPIC MMIO mode) and its periodic timer; also silences the legacy 8259 PICs.

use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use x86_64::PhysAddr;
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

use super::idt;
use super::trap::TrapFrame;
use crate::klog::kok;
use crate::mm::vmm;
use crate::time;

/// Timer interrupt rate.
pub const TIMER_HZ: u32 = 250;
pub const TIMER_VECTOR: u8 = 0x20;
pub const SPURIOUS_VECTOR: u8 = 0xFF;

const IA32_APIC_BASE: u32 = 0x1B;
/// Bits 12..51 of `IA32_APIC_BASE` hold the register page's physical address.
const APIC_BASE_MASK: u64 = 0x000F_FFFF_FFFF_F000;
/// `IA32_APIC_BASE` bit 11: the local APIC is enabled.
const APIC_BASE_ENABLE: u64 = 1 << 11;
/// `IA32_APIC_BASE` bit 10: x2APIC mode (registers in MSRs, not MMIO).
const APIC_BASE_X2APIC: u64 = 1 << 10;

const REG_EOI: usize = 0xB0;
const REG_SPURIOUS: usize = 0xF0;
const REG_LVT_TIMER: usize = 0x320;
const REG_TIMER_INITIAL: usize = 0x380;
const REG_TIMER_CURRENT: usize = 0x390;
const REG_TIMER_DIVIDE: usize = 0x3E0;

/// Spurious-vector register: APIC software enable.
const SPURIOUS_ENABLE: u32 = 1 << 8;
const LVT_MASKED: u32 = 1 << 16;
const LVT_PERIODIC: u32 = 1 << 17;
/// Divide configuration value for divide-by-16.
const DIVIDE_BY_16: u32 = 0b0011;
const CALIBRATION_NANOS: u64 = 10_000_000;

/// Virtual address of the mapped register page (null before `init`).
static BASE: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());

/// The timer's initial count for [`TIMER_HZ`] at divide-by-16, from the bootstrap core's
/// calibration (0 before `init`). Relaxed: written once, before any other core is started, and
/// starting a core orders it after that write.
static INITIAL_COUNT: AtomicU32 = AtomicU32::new(0);

fn read(reg: usize) -> u32 {
    let base = BASE.load(Ordering::Relaxed);
    assert!(!base.is_null(), "apic: used before init");
    // SAFETY: `base` is the uncached mapping of the APIC register page and `reg` is a
    // 16-byte-aligned register offset below 0x1000.
    unsafe { base.add(reg).cast::<u32>().read_volatile() }
}

fn write(reg: usize, value: u32) {
    let base = BASE.load(Ordering::Relaxed);
    assert!(!base.is_null(), "apic: used before init");
    // SAFETY: as in `read`.
    unsafe { base.add(reg).cast::<u32>().write_volatile(value) }
}

/// Signals end-of-interrupt for the interrupt being serviced.
pub fn eoi() {
    write(REG_EOI, 0);
}

/// Masks both legacy 8259 PICs. They are never remapped: with every line masked they raise no
/// interrupts, so their default vectors (which overlap CPU exceptions) are never delivered.
fn mask_legacy_pics() {
    // SAFETY: ports 0x21/0xA1 are the 8259 interrupt mask registers; writing 0xFF masks all lines.
    unsafe {
        Port::<u8>::new(0x21).write(0xFF);
        Port::<u8>::new(0xA1).write(0xFF);
    }
}

fn timer_interrupt(_frame: &mut TrapFrame) {
    time::count_tick();
    // EOI before the hook: the hook (the scheduler, Task 10) may context-switch away and not
    // return here for a long time, and the APIC must be able to deliver the next tick meanwhile.
    eoi();
    time::run_tick_hook();
}

/// The spurious vector must NOT be acknowledged with an EOI (it never sets an ISR bit).
fn spurious_interrupt(_frame: &mut TrapFrame) {}

/// The timer's initial count for [`TIMER_HZ`] (divide-by-16), as calibrated by [`init`] on the
/// bootstrap core. The other cores reuse it.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later by SMP)
pub fn timer_initial_count() -> u32 {
    INITIAL_COUNT.load(Ordering::Relaxed)
}

/// Initialises the Local APIC and starts the periodic timer at [`TIMER_HZ`]. Call after
/// `vmm::init` and `cpu::init_core`, with interrupts disabled; the caller enables interrupts.
pub fn init() {
    mask_legacy_pics();

    // SAFETY: IA32_APIC_BASE exists on every CPU with a Local APIC (x86_64 always has one).
    let msr = unsafe { Msr::new(IA32_APIC_BASE).read() };
    // Sumi drives the local APIC in xAPIC mode, through the MMIO page.
    assert!(
        msr & APIC_BASE_ENABLE != 0,
        "apic: the local APIC is disabled (IA32_APIC_BASE {msr:#x})"
    );
    assert!(
        msr & APIC_BASE_X2APIC == 0,
        "apic: the local APIC is in x2APIC mode (IA32_APIC_BASE {msr:#x})"
    );
    let phys = PhysAddr::new(msr & APIC_BASE_MASK);
    let virt = vmm::map_mmio(phys, 0x1000);
    BASE.store(virt.as_mut_ptr(), Ordering::Relaxed);

    idt::register(TIMER_VECTOR, timer_interrupt);
    idt::register(SPURIOUS_VECTOR, spurious_interrupt);
    write(REG_SPURIOUS, SPURIOUS_ENABLE | u32::from(SPURIOUS_VECTOR));

    // Calibrate: one-shot countdown from the maximum over 10 ms of TSC-measured time.
    write(REG_TIMER_DIVIDE, DIVIDE_BY_16);
    write(REG_LVT_TIMER, LVT_MASKED | u32::from(TIMER_VECTOR));
    let elapsed_ticks = x86_64::instructions::interrupts::without_interrupts(|| {
        write(REG_TIMER_INITIAL, 0xFFFF_FFFF);
        let start = time::nanos_since_boot();
        while time::nanos_since_boot() - start < CALIBRATION_NANOS {
            core::hint::spin_loop();
        }
        let remaining = read(REG_TIMER_CURRENT);
        write(REG_TIMER_INITIAL, 0); // stop
        0xFFFF_FFFFu32 - remaining
    });
    // elapsed_ticks per 10 ms -> per 4 ms (250 Hz) is * 2 / 5; at most 0xFFFF_FFFF * 2 / 5, so
    // it fits a u32. A zero count would stop the timer.
    let initial = (u64::from(elapsed_ticks) * 2 / 5) as u32;
    assert!(
        initial > 0,
        "apic: timer calibration counted {elapsed_ticks} in 10 ms"
    );
    INITIAL_COUNT.store(initial, Ordering::Relaxed);
    write(REG_LVT_TIMER, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    write(REG_TIMER_INITIAL, initial);
    kok!(tag: "apic", "base {:#x}, timer count {} per tick (div 16)", phys.as_u64(), initial);
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(timer_initial_count_is_the_calibration, {
        let count = timer_initial_count();
        assert!(count > 0);
        // The initial-count register reads back what was written (Intel SDM Vol. 3A, 11.5.4).
        assert_eq!(read(REG_TIMER_INITIAL), count);
    });
}
