//! Sets its own priority to 31 (the root job's ceiling), then spins for 300 ms by the clock
//! and exits with 0; with 1 if it could not get a handle to itself, 2 if the priority was
//! refused.
#![no_std]
#![no_main]

use sumi_rt::{PRIORITY_MAX, clock_get, thread_self, thread_set_priority};

/// How long it spins.
const SPIN_NS: u64 = 300_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Ok(me) = thread_self() else {
        return 1;
    };
    if thread_set_priority(me.handle(), PRIORITY_MAX).is_err() {
        return 2;
    }
    let end = clock_get() + SPIN_NS;
    while clock_get() < end {
        // Mostly in user mode: the clock is read every thousand rounds.
        for _ in 0..1000 {
            core::hint::spin_loop();
        }
    }
    0
}
