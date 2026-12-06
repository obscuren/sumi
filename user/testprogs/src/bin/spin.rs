//! Spins forever without a system call: a process that only a kill ends, and only from the
//! timer tick (it never enters the kernel by itself).
#![no_std]
#![no_main]

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

#[unsafe(no_mangle)]
fn main() -> i64 {
    loop {
        core::hint::spin_loop();
    }
}
