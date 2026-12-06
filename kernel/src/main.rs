#![no_std]
#![no_main]

mod arch;
mod boot;

use core::panic::PanicInfo;

use arch::x86_64::serial;

/// Kernel entry point, called by Limine on the bootstrap CPU.
#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    assert!(boot::BASE_REVISION.is_supported());
    serial::init();
    serial::write_bytes(b"Sumi: hello from the kernel\n");
    halt_forever()
}

fn halt_forever() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    halt_forever()
}
