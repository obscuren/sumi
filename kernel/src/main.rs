#![no_std]
#![no_main]

mod arch;
mod boot;
#[cfg(feature = "ktest")]
mod ktest;
mod panic;
mod qemu;

use arch::x86_64::serial;

/// Kernel entry point, called by Limine on the bootstrap CPU.
#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    serial::init();
    assert!(boot::BASE_REVISION.is_supported());
    serial::write_bytes(b"Sumi: hello from the kernel\n");
    #[cfg(feature = "ktest")]
    ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    halt_forever()
}

#[cfg(not(feature = "ktest"))]
fn halt_forever() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}
