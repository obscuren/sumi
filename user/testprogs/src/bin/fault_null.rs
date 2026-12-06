//! Reads address 0, which is never mapped: the kernel must kill this process (#PF), not panic.
#![no_std]
#![no_main]

use core::arch::asm;

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

#[unsafe(no_mangle)]
fn main() -> i64 {
    // An absolute load from address 0, written in asm because a null read in Rust is UB.
    // SAFETY: the load only faults; it writes no memory.
    unsafe { asm!("mov {}, qword ptr [0]", out(reg) _, options(nostack, readonly)) };
    // Only reached if the load did not fault.
    1
}
