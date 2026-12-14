//! The phase 5 demo, which the services boot starts (and the kernel's tests run, embedded;
//! the shipped image no longer carries it): [`THREADS`] threads (one per core of QEMU's
//! `-smp 4`) each add 1 to a shared counter [`INCREMENTS`] times, every time under the
//! futex-based `sumi_rt::sync::Mutex`, and note the core they start and end on. Once all have
//! been joined it logs which cores did the work and whether the total is exact, as
//! `4 threads on cores 0 1 2 3, counter 400000 exact`.
//!
//! Exits with 0 if the total is exact; 1 if the debug log is missing, 2 if a thread could not
//! be started, 3 if one did not end as expected, 4 if the total is wrong.
#![no_std]
#![no_main]

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::sync::Mutex;
use sumi_rt::{
    Handle, ProcessStatus, STATUS_EXITED, ThreadHandle, bootstrap, cpu_current, debug_format,
    spawn_thread, thread_exit,
};

/// The threads that add, one per core.
const THREADS: usize = 4;
/// The additions each thread makes.
const INCREMENTS: u64 = 100_000;
/// Each thread's stack.
const STACK: u64 = 16 << 10;

/// The counter the threads add to.
static COUNTER: Mutex<u64> = Mutex::new(0);
/// The cores the threads were seen on (at their start and their end), a bit per core.
static SEEN: AtomicU64 = AtomicU64::new(0);

/// Notes the core the calling thread runs on now (a hint: it may move right after).
fn note_core() {
    // Cores past 63 are not shown (QEMU runs 4).
    if let Some(bit) = 1u64.checked_shl(cpu_current()) {
        SEEN.fetch_or(bit, Ordering::Relaxed);
    }
}

/// One adder: [`INCREMENTS`] additions to [`COUNTER`], each under its lock.
extern "C" fn adder(_: usize) -> ! {
    note_core();
    for _ in 0..INCREMENTS {
        *COUNTER.lock() += 1;
    }
    note_core();
    thread_exit(0)
}

/// The cores of a bit mask, in order, separated by spaces.
struct Cores(u64);

impl fmt::Display for Cores {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut sep = "";
        for core in (0..64).filter(|c| self.0 & (1 << c) != 0) {
            write!(f, "{sep}{core}")?;
            sep = " ";
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let mut threads = [ThreadHandle(Handle(0)); THREADS];
    for t in &mut threads {
        match spawn_thread(STACK, adder, 0) {
            Ok(h) => *t = h,
            Err(_) => return 2,
        }
    }
    let done = ProcessStatus {
        state: STATUS_EXITED,
        code: 0,
        vector: 0,
    };
    for t in threads {
        if t.join() != Ok(done) {
            return 3;
        }
    }
    let total = *COUNTER.lock();
    // Relaxed: every adder has been joined, and the join orders their notes before this.
    let cores = Cores(SEEN.load(Ordering::Relaxed));
    let expected = THREADS as u64 * INCREMENTS;
    if total == expected {
        let _ = debug_format(
            log,
            format_args!("{THREADS} threads on cores {cores}, counter {total} exact"),
        );
        0
    } else {
        let _ = debug_format(
            log,
            format_args!("{THREADS} threads on cores {cores}, counter {total}, not {expected}"),
        );
        4
    }
}
