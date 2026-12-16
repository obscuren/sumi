//! QEMU `isa-debug-exit` device: lets the kernel end the VM with a status code.

// Only the ktest harness exits QEMU for now; later phases use it for shutdown.
#![cfg_attr(not(feature = "ktest"), allow(dead_code))]

#[cfg(target_arch = "x86_64")]
use x86_64::instructions::port::Port;

#[cfg(target_arch = "x86_64")]
const DEBUG_EXIT_PORT: u16 = 0xF4;

/// Value written to the debug-exit port; QEMU exits with `(code << 1) | 1`, i.e. 33 or 35.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum QemuExit {
    Success = 0x10,
    Failure = 0x11,
}

/// Terminates the VM with the given status.
#[cfg(target_arch = "x86_64")]
pub fn exit(code: QemuExit) -> ! {
    // SAFETY: port 0xF4 is the isa-debug-exit device configured by xtask; writing it ends the VM.
    unsafe { Port::<u32>::new(DEBUG_EXIT_PORT).write(code as u32) };
    // Without the device (or on real hardware) fall back to halting.
    loop {
        x86_64::instructions::hlt();
    }
}

// PSCI system-off has no exit-code argument. The runner requires the
// terminal marker and a normal QEMU exit, including for expected panics.
#[cfg(target_arch = "aarch64")]
pub fn exit(code: QemuExit) -> ! {
    crate::arch::serial::serial_println!("ktest: ARM exit {}", code as u32);
    crate::arch::power::shutdown(false)
}
