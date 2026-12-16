//! PL011 output on QEMU virt.
pub(super) const UART: usize = 0x0900_0000;
pub fn write_bytes(bytes: &[u8]) {
    for &byte in bytes {
        put(byte);
    }
}
pub fn put(byte: u8) {
    // SAFETY: init maps the PL011 data and flag registers as device memory.
    unsafe {
        while ((super::paging::device(UART) + 0x18) as *const u32).read_volatile() & (1 << 5) != 0 {
            core::hint::spin_loop();
        }
        (super::paging::device(UART) as *mut u32).write_volatile(byte as u32);
    }
}

pub(crate) fn key_pressed() -> bool {
    let base = super::paging::device(UART);
    unsafe {
        if ((base + 0x18) as *const u32).read_volatile() & 0x10 != 0 {
            return false;
        }
        (base as *const u32).read_volatile();
    }
    true
}

#[cfg(feature = "ktest")]
pub fn print(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    let _ = super::Console.write_fmt(args);
}
#[cfg(feature = "ktest")]
macro_rules! serial_println {
    ($($arg:tt)*)=>{ $crate::arch::serial::print(format_args!("{}\n",format_args!($($arg)*))) }
}
#[cfg(feature = "ktest")]
pub(crate) use serial_println;
