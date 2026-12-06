//! The first userspace program.
#![no_std]
#![no_main]

use sumi_rt::debug_write;

#[unsafe(no_mangle)]
fn main() -> i64 {
    debug_write("hello from userspace");
    0
}
