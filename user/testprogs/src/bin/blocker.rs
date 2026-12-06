//! Blocks in `wait_one` with no deadline on the channel end its bootstrap passes as `chan`,
//! for a kernel test to kill it there. Exits with 1 if the wait ever returns, 2 without `chan`.
#![no_std]
#![no_main]

use sumi_rt::{SIG_READABLE, WAIT_FOREVER, bootstrap, wait_one};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(chan) = bootstrap().take("chan") else {
        return 2;
    };
    let _ = wait_one(chan, SIG_READABLE, WAIT_FOREVER);
    1
}
