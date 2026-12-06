//! The first userspace program.
#![no_std]
#![no_main]

use sumi_rt::{bootstrap, debug_write};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(log) = bootstrap().take("debug_log") else {
        return 1;
    };
    let _ = debug_write(log, "hello from userspace");
    0
}
