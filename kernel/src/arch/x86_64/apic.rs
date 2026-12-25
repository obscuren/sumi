//! Local APIC (xAPIC MMIO mode): its periodic timer and inter-processor interrupts; also
//! silences the legacy 8259 PICs.
//!
//! Every core's local APIC answers at the same physical (and so virtual) address: an access
//! always reaches the running core's own APIC.

use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use sumi_calibrate::{Counter, Measured, Sample};
use x86_64::PhysAddr;
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

use super::clock::fenced_tsc;
use super::idt;
use super::trap::TrapFrame;
use crate::klog::{kok, kwarn};
use crate::mm::vmm;
use crate::sync::IrqOff;
use crate::time;

/// Timer interrupt rate.
pub use crate::time::TIMER_HZ;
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
const REG_ICR_LOW: usize = 0x300;
const REG_ICR_HIGH: usize = 0x310;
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
/// A count for a tick if the timer cannot be measured: right for a timer that runs on a crystal of
/// 19.2 MHz, the slowest we know of. On any faster one, as on a bus of 100 MHz, the tick comes too
/// often. That costs time, but nothing waits longer than it should.
const GUESSED_COUNT: u32 = 19_200_000 / 16 / TIMER_HZ;
/// A tick of fewer counts is an error: it would mean a bus below 4 MHz. Of 0 the timer would stop,
/// and with very few the core would do nothing but take ticks.
const LEAST_COUNT: u32 = 1_000;

/// ICR: delivery mode NMI (the vector is ignored).
const ICR_NMI: u32 = 0b100 << 8;
/// ICR: the previous IPI has not been accepted yet (read-only).
const ICR_PENDING: u32 = 1 << 12;
/// ICR: level assert (required for every delivery mode but INIT de-assert).
const ICR_ASSERT: u32 = 1 << 14;
/// ICR destination shorthand: the sender itself.
#[cfg(feature = "ktest")]
const ICR_SELF: u32 = 0b01 << 18;
/// ICR destination shorthand: every core but the sender.
const ICR_ALL_BUT_SELF: u32 = 0b11 << 18;
/// How many times [`send`] polls for the previous IPI to be accepted before sending anyway.
const ICR_POLLS: u32 = 1_000_000;

/// Virtual address of the mapped register page (null before `init`).
static BASE: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());

/// Physical address of the register page, as the bootstrap core found it (0 before `init`).
/// Relaxed: written once, before any other core is started.
static BASE_PHYS: AtomicU64 = AtomicU64::new(0);

/// The timer's initial count for [`TIMER_HZ`] at divide-by-16, as measured on the bootstrap core
/// (0 before `init`). Relaxed: written once, before any other core is started, and starting a core
/// orders it after that write.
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

/// The physical address of the local APIC's register page (the same on every core), as the
/// bootstrap core found it; 0 before [`init`]. Kernel-owned memory: refused to MMIO objects.
pub fn registers_phys() -> u64 {
    BASE_PHYS.load(Ordering::Relaxed)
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
pub fn timer_initial_count() -> u32 {
    INITIAL_COUNT.load(Ordering::Relaxed)
}

/// The physical address of the running core's local APIC registers, after checking that the
/// APIC is enabled and in xAPIC mode (Sumi drives it through the MMIO page).
fn base_phys() -> PhysAddr {
    // SAFETY: IA32_APIC_BASE exists on every CPU with a Local APIC (x86_64 always has one).
    let msr = unsafe { Msr::new(IA32_APIC_BASE).read() };
    assert!(
        msr & APIC_BASE_ENABLE != 0,
        "apic: the local APIC is disabled (IA32_APIC_BASE {msr:#x})"
    );
    assert!(
        msr & APIC_BASE_X2APIC == 0,
        "apic: the local APIC is in x2APIC mode (IA32_APIC_BASE {msr:#x})"
    );
    PhysAddr::new(msr & APIC_BASE_MASK)
}

/// Software-enables the running core's local APIC, with the spurious vector.
fn enable() {
    write(REG_SPURIOUS, SPURIOUS_ENABLE | u32::from(SPURIOUS_VECTOR));
}

/// Starts the running core's timer, periodic at [`TIMER_HZ`] with the calibrated count.
fn start_timer(initial: u32) {
    write(REG_TIMER_DIVIDE, DIVIDE_BY_16);
    write(REG_LVT_TIMER, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    write(REG_TIMER_INITIAL, initial);
}

/// The running core's timer, masked, as the counter of a measurement: it counts down once from the
/// maximum, which takes seconds.
struct Countdown;

impl Counter for Countdown {
    fn restart(&mut self) {
        write(REG_TIMER_INITIAL, u32::MAX);
    }

    fn sample(&mut self) -> Option<Sample> {
        let before = fenced_tsc();
        let left = read(REG_TIMER_CURRENT);
        let after = fenced_tsc();
        // At 0 it has stopped.
        (left > 0).then_some(Sample {
            before,
            after,
            count: u64::from(u32::MAX - left),
        })
    }

    /// 5 ms, if the round gets that far: on a fast processor it runs out of samples before.
    fn enough(&self, tsc: u64, _count: u64) -> bool {
        tsc >= time::counter_hz() / 200
    }
}

/// Initialises the Local APIC and starts the periodic timer at [`TIMER_HZ`]. Call after
/// `vmm::init` and `cpu::init_core`, with interrupts disabled; the caller enables interrupts.
pub fn init() {
    mask_legacy_pics();

    let phys = base_phys();
    let virt = vmm::map_mmio(phys, 0x1000);
    BASE_PHYS.store(phys.as_u64(), Ordering::Relaxed);
    BASE.store(virt.as_mut_ptr(), Ordering::Relaxed);

    idt::register(TIMER_VECTOR, timer_interrupt);
    idt::register(SPURIOUS_VECTOR, spurious_interrupt);
    enable();

    // The timer is measured against the TSC, whose rate the clock has by now.
    write(REG_TIMER_DIVIDE, DIVIDE_BY_16);
    write(REG_LVT_TIMER, LVT_MASKED | u32::from(TIMER_VECTOR));
    let measured = sumi_calibrate::measure(&mut Countdown);
    write(REG_TIMER_INITIAL, 0); // stop
    let tick = time::counter_hz() / u64::from(TIMER_HZ);
    let count = match measured {
        Measured::Agreed(rate) | Measured::Unsure(rate) => {
            u32::try_from(rate.counter_ticks(tick)).ok()
        }
        Measured::Nothing => None,
    };
    let initial = match count.filter(|&count| count >= LEAST_COUNT) {
        Some(count) => {
            if matches!(measured, Measured::Unsure(_)) {
                kwarn!(
                    tag: "apic",
                    "the measurements of the timer do not agree: the tick may not be {TIMER_HZ} Hz"
                );
            }
            count
        }
        None => {
            kwarn!(
                tag: "apic",
                "no usable measurement of the timer: the tick is a guess, faster than {TIMER_HZ} Hz"
            );
            GUESSED_COUNT
        }
    };
    INITIAL_COUNT.store(initial, Ordering::Relaxed);
    start_timer(initial);
    kok!(tag: "apic", "base {:#x}, timer count {} per tick (div 16)", phys.as_u64(), initial);
}

/// Initialises the local APIC of a core other than the bootstrap core, after [`init`] ran on
/// that one, and starts its timer with the bootstrap core's calibration. Call with interrupts
/// disabled, once the core's scheduler is ready for a tick (`sched::init_ap`).
pub fn init_ap() {
    let phys = base_phys();
    assert_eq!(
        phys.as_u64(),
        BASE_PHYS.load(Ordering::Relaxed),
        "apic: this core's registers are not where the bootstrap core's are"
    );
    enable();
    start_timer(timer_initial_count());
}

/// Writes the ICR: `low` (vector, delivery mode, shorthand) for destination APIC id `dest`.
/// Waits (bounded) until the previous IPI was accepted first. Interrupts are off meanwhile, so
/// an interrupt handler sending an IPI cannot slip in between the two halves.
fn send(dest: u32, low: u32) {
    let _irq = IrqOff::new();
    for _ in 0..ICR_POLLS {
        if read(REG_ICR_LOW) & ICR_PENDING == 0 {
            break;
        }
        core::hint::spin_loop();
    }
    write(REG_ICR_HIGH, dest << 24);
    // Writing the low half sends the IPI.
    write(REG_ICR_LOW, low);
}

/// Sends interrupt `vector` (fixed delivery) to the core with local APIC id `apic_id`.
pub fn send_ipi(apic_id: u32, vector: u8) {
    send(apic_id, ICR_ASSERT | u32::from(vector));
}

/// Sends interrupt `vector` (fixed delivery) to every core but the running one, including
/// cores the kernel does not run on (they keep it pending: their interrupts are off).
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later by shootdowns)
pub fn send_ipi_all_but_self(vector: u8) {
    send(0, ICR_ASSERT | ICR_ALL_BUT_SELF | u32::from(vector));
}

/// Sends interrupt `vector` (fixed delivery) to the running core (ktest builds: the interrupt
/// objects' tests raise device vectors with it).
#[cfg(feature = "ktest")]
pub fn send_self_ipi(vector: u8) {
    send(0, ICR_ASSERT | ICR_SELF | u32::from(vector));
}

/// Sends a non-maskable interrupt to the core with local APIC id `apic_id`: it arrives even
/// while that core has interrupts disabled.
pub fn send_nmi(apic_id: u32) {
    send(apic_id, ICR_ASSERT | ICR_NMI);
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
