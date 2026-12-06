//! The first userspace program.
#![no_std]
#![no_main]

use sumi_rt::{DEBUG_LOG, debug_write};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let _ = debug_write(DEBUG_LOG, "hello from userspace");
    0
}
