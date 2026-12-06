//! The kernel panic handler.

use core::panic::PanicInfo;

use crate::arch::x86_64::serial::serial_println;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("PANIC: {info}");
    crate::klog::panic_print(format_args!("PANIC: {info}"));
    #[cfg(feature = "ktest")]
    crate::ktest::on_panic(info);
    #[cfg(not(feature = "ktest"))]
    loop {
        x86_64::instructions::hlt();
    }
}
