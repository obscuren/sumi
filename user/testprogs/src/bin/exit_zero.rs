//! Returns 0 at once (no system calls besides the runtime's `exit`): the smallest process, for
//! tests that only need something to spawn and join.
#![no_std]
#![no_main]

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

#[unsafe(no_mangle)]
fn main() -> i64 {
    0
}
