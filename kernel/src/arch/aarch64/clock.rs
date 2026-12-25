//! The virtual counter and the GIC virtual timer use the same timebase.
use core::arch::asm;

pub fn counter() -> u64 {
    let ticks: u64;
    unsafe {
        asm!("isb","mrs {},cntvct_el0",out(reg)ticks,options(nostack));
    }
    ticks
}

/// Where the rate comes from: always the register that the firmware sets, so nothing is measured.
pub struct Basis;

pub fn frequency() -> (u64, Basis) {
    let hz: u64;
    unsafe {
        asm!("mrs {},cntfrq_el0",out(reg)hz,options(nostack));
    }
    assert_ne!(hz, 0);
    (hz, Basis)
}

// Firmware may reserve the PL031 for its own runtime services. The driver
// must only see a complete, enabled page described by the device tree.
use core::sync::atomic::{AtomicU64, Ordering};
static PL031: AtomicU64 = AtomicU64::new(0);
pub(super) fn set_rtc(base: u64) {
    assert_eq!(base, 0x0901_0000);
    PL031.store(base, Ordering::Release);
}

pub fn rtc_page(base: u64, size: u64) -> bool {
    base != 0 && size == 4096 && PL031.load(Ordering::Acquire) == base
}
