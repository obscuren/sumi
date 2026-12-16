//! EL1 interrupt masking. Restoring a nested mask must never unmask the
//! caller's outer critical section.
use core::arch::asm;

#[inline]
pub fn are_enabled() -> bool {
    let mask: u64;
    unsafe {
        asm!("mrs {},daif",out(reg) mask,options(nostack,nomem));
    }
    mask & (1 << 7) == 0 && !priority_masked()
}

// DAIF stays set during early boot until the GIC system registers are ready.
// Once enabled, the priority mask lets the stop SGI interrupt a lock holder
// without admitting device, scheduling or timer interrupts.
fn priority_masked() -> bool {
    let pmr: u64;
    unsafe { asm!("mrs {},ICC_PMR_EL1",out(reg)pmr,options(nostack,nomem)) };
    pmr <= 0x40
}

pub fn mask_for_lock() {
    unsafe { asm!("msr ICC_PMR_EL1,{}", "isb",in(reg)0x40u64,options(nostack)) };
}

pub fn restore_after_lock() {
    unsafe { asm!("msr ICC_PMR_EL1,{}", "isb",in(reg)255u64,options(nostack)) };
}

#[inline]
pub fn disable() {
    unsafe {
        asm!("msr daifset,#2", options(nostack));
    }
}

#[inline]
pub fn enable() {
    unsafe {
        asm!("msr daifclr,#2", options(nostack));
    }
}

pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let enabled = are_enabled();
    if enabled {
        disable();
    }
    let result = f();
    if enabled {
        enable();
    }
    result
}

/// Enter WFI while IRQs are still masked. A pending physical IRQ wakes
/// WFI even when masked, so no work can be lost before the unmask.
pub fn enable_and_hlt() {
    unsafe { asm!("dsb sy", "wfi", "msr daifclr,#2", options(nostack)) };
}
