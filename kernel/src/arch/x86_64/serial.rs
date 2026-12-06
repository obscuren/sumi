//! Minimal 16550 UART driver for COM1 (115200 8N1, polled).

use x86_64::instructions::port::Port;

const COM1: u16 = 0x3F8;

/// Programs COM1 for 115200 baud, 8 data bits, no parity, 1 stop bit.
pub fn init() {
    // SAFETY: COM1 is the standard legacy UART; these accesses follow the 16550 programming model.
    unsafe {
        Port::<u8>::new(COM1 + 1).write(0x00); // disable interrupts
        Port::<u8>::new(COM1 + 3).write(0x80); // DLAB on
        Port::<u8>::new(COM1).write(0x01); // divisor low: 115200 baud
        Port::<u8>::new(COM1 + 1).write(0x00); // divisor high
        Port::<u8>::new(COM1 + 3).write(0x03); // 8N1, DLAB off
        Port::<u8>::new(COM1 + 2).write(0xC7); // enable and clear FIFOs, 14-byte threshold
        Port::<u8>::new(COM1 + 4).write(0x0B); // DTR, RTS, OUT2
    }
}

fn write_byte(byte: u8) {
    // SAFETY: reads the line status register and writes the transmit register of COM1.
    unsafe {
        let mut status = Port::<u8>::new(COM1 + 5);
        while status.read() & 0x20 == 0 {
            core::hint::spin_loop();
        }
        Port::<u8>::new(COM1).write(byte);
    }
}

/// Writes raw bytes to COM1, blocking until each is accepted.
pub fn write_bytes(bytes: &[u8]) {
    for &b in bytes {
        write_byte(b);
    }
}

/// Zero-sized `fmt::Write` sink over COM1.
pub struct Writer;

impl core::fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write_bytes(s.as_bytes());
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: core::fmt::Arguments) {
    use core::fmt::Write;
    let _ = Writer.write_fmt(args);
}

/// Prints formatted text to the serial port.
macro_rules! serial_println {
    ($($arg:tt)*) => {{
        $crate::arch::x86_64::serial::_print(format_args!($($arg)*));
        $crate::arch::x86_64::serial::write_bytes(b"\n");
    }};
}
pub(crate) use serial_println;
