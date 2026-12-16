//! Whole-system PSCI calls on QEMU virt.
use core::arch::asm;
pub fn shutdown(restart: bool) -> ! {
    super::interrupts::disable();
    let _ = super::gic::stop_others();
    let function = if restart {
        0x84000009u64
    } else {
        0x84000008u64
    };
    unsafe { asm!("dsb sy","hvc #0",in("x0")function,clobber_abi("C")) }
    halt()
}
pub fn halt() -> ! {
    super::interrupts::disable();
    loop {
        unsafe { asm!("wfe") }
    }
}
