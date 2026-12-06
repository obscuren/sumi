//! Local APIC (xAPIC MMIO mode) and its periodic timer; also silences the legacy 8259 PICs.

use core::sync::atomic::{AtomicPtr, Ordering};

use x86_64::PhysAddr;
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

use super::idt;
use super::trap::TrapFrame;
use crate::klog::kinfo;
use crate::mm::vmm;
use crate::time;

/// Timer interrupt rate.
pub const TIMER_HZ: u32 = 250;
pub const TIMER_VECTOR: u8 = 0x20;
pub const SPURIOUS_VECTOR: u8 = 0xFF;

const IA32_APIC_BASE: u32 = 0x1B;
/// Bits 12..51 of `IA32_APIC_BASE` hold the register page's physical address.
const APIC_BASE_MASK: u64 = 0x000F_FFFF_FFFF_F000;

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

/// Initialises the Local APIC and starts the periodic timer at [`TIMER_HZ`]. Call after
/// `vmm::init` and `idt::init`, with interrupts disabled; the caller enables interrupts.
pub fn init() {
    mask_legacy_pics();

    // SAFETY: IA32_APIC_BASE exists on every CPU with a Local APIC (x86_64 always has one).
    let msr = unsafe { Msr::new(IA32_APIC_BASE).read() };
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
    // elapsed_ticks per 10 ms -> per 4 ms (250 Hz) is * 2 / 5.
    let initial = (u64::from(elapsed_ticks) * 2 / 5).max(1) as u32;
    write(REG_LVT_TIMER, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    write(REG_TIMER_INITIAL, initial);
    kinfo!(tag: "apic", "base {:#x}, timer count {} per tick (div 16)", phys.as_u64(), initial);
}
