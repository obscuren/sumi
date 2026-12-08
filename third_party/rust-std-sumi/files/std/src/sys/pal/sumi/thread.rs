//! Threads: sleeping and yielding. Starting threads comes with plan 7b Task 5; until then
//! `Thread::new` is unsupported (and `std` uses one thread).

use crate::io;
use crate::num::NonZero;
use crate::sync::atomic::{Atomic, AtomicU32};
use crate::thread::ThreadInit;
use crate::time::Duration;

pub struct Thread(!);

pub const DEFAULT_MIN_STACK_SIZE: usize = 64 * 1024;

impl Thread {
    /// # Safety
    ///
    /// `std`'s interface: see `thread::Builder::spawn_unchecked`. It starts nothing here.
    pub unsafe fn new(_stack: usize, _init: Box<ThreadInit>) -> io::Result<Thread> {
        Err(io::Error::UNSUPPORTED_PLATFORM)
    }

    pub fn join(self) {
        self.0
    }
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    // The kernel does not say how many cores run user threads; `std` then uses one.
    Err(io::Error::UNKNOWN_THREAD_COUNT)
}

pub fn yield_now() {
    sumi_sys::yield_now();
}

/// Sleeps at least `dur`: waits on a futex word of its own, which nothing wakes, until the
/// deadline (a spurious return before it waits again).
pub fn sleep(dur: Duration) {
    let word: Atomic<u32> = AtomicU32::new(0);
    // Saturates: a sleep too long to count is forever.
    let ns = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    let deadline = sumi_sys::deadline_after(ns);
    while sumi_sys::clock_get() < deadline {
        let _ = sumi_sys::futex_wait(&word, 0, deadline);
    }
}
