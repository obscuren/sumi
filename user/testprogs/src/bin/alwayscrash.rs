//! A service that fails at once: exits with 1 (the services boot's `flaky` supervisor
//! restarts it twice, gives up and escalates).
#![no_std]
#![no_main]

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

#[unsafe(no_mangle)]
fn main() -> i64 {
    1
}
