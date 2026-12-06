//! The Sumi userspace runtime: the `_start` entry point, system call wrappers and the panic
//! handler.
//!
//! A program links this crate, is `#![no_std]` + `#![no_main]`, and defines
//! `#[unsafe(no_mangle)] fn main() -> i64`; its return value becomes the exit code. Programs are
//! linked with `user.ld` (xtask passes it), non-PIE.
#![no_std]

use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};

pub use sumi_abi::Error;
use sumi_abi::{SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD};

/// Process entry point. The kernel enters it with a 16-byte-aligned stack and no return address;
/// clearing `rbp` ends frame-pointer walks, and the `call` gives `start` the ABI's alignment.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start() -> ! {
    naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

extern "C" fn start() -> ! {
    unsafe extern "Rust" {
        /// The program's `main`, defined with `#[unsafe(no_mangle)]` by the binary.
        fn main() -> i64;
    }
    // SAFETY: every program linking this crate defines `main` with this exact signature.
    exit(unsafe { main() })
}

/// Logs `s` through the kernel's debug log (tagged with the process name). Text longer than
/// the kernel's limit is truncated.
pub fn debug_write(s: &str) {
    let len = s.len().min(sumi_abi::DEBUG_WRITE_MAX);
    debug_write_raw(s.as_ptr() as u64, len as u64);
}

/// The raw `debug_write(ptr, len)` system call, with any arguments (the kernel checks them):
/// returns `len`, or a negative [`Error`] code.
pub fn debug_write_raw(ptr: u64, len: u64) -> i64 {
    let result;
    // SAFETY: the kernel only reads user memory, and only after checking the range. `syscall`
    // clobbers rcx and r11 and preserves every other register but rax.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") SYS_DEBUG_WRITE => result,
            in("rdi") ptr,
            in("rsi") len,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack, readonly),
        )
    };
    result
}

/// Ends the process with `code`.
pub fn exit(code: i64) -> ! {
    // SAFETY: `exit` never returns to user mode.
    unsafe {
        asm!(
            "syscall",
            in("rax") SYS_EXIT,
            in("rdi") code,
            options(nostack, noreturn),
        )
    }
}

/// Gives up the CPU to the next ready thread.
pub fn yield_now() {
    // SAFETY: as in `debug_write`. Not `nomem`: other threads may change memory meanwhile.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") SYS_YIELD => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        )
    };
}

/// Formats into a fixed buffer (no allocator), dropping whatever does not fit.
struct Truncating {
    buf: [u8; 256],
    len: usize,
}

impl Write for Truncating {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            let Some(dst) = self.buf.get_mut(self.len..self.len + bytes.len()) else {
                break;
            };
            dst.copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut out = Truncating {
        buf: [0; 256],
        len: 0,
    };
    let _ = write!(out, "panic: {}", info.message());
    // Only whole characters were copied, so the prefix is valid UTF-8.
    debug_write(core::str::from_utf8(&out.buf[..out.len]).unwrap_or("panic"));
    exit(101)
}
