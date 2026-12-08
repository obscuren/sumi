//! Counts forever in a shared memory object, without a system call: the process job suspend
//! tests stop and resume (plan 7a Task 8).
//!
//! Its bootstrap passes a memory object of at least a page as `counter`; it maps it writable and
//! adds 1 to the `u64` at its start, again and again. Given a port as `port`, it first waits
//! for a packet there (with no deadline), then counts. Exits with 99 without `counter`, 98 if
//! the mapping fails, 97 if the wait fails; it never exits otherwise.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::{MAP_WRITE, WAIT_FOREVER, bootstrap, port_wait, vm::map_anywhere};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(counter) = boot.take("counter") else {
        return 99;
    };
    let Ok(addr) = map_anywhere(counter, 4096, MAP_WRITE) else {
        return 98;
    };
    if let Some(port) = boot.take("port")
        && port_wait(port, WAIT_FOREVER).is_err()
    {
        return 97;
    }
    // SAFETY: `addr` is the start of a writable mapping of at least a page, aligned to a page,
    // that this process keeps for its whole life; others touch the word only atomically.
    let word = unsafe { AtomicU64::from_ptr(addr as *mut u64) };
    loop {
        // Relaxed: others only watch whether it moves.
        word.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
}
