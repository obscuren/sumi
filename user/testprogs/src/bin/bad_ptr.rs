//! Passes `debug_write` pointers that do not name readable user memory. Exits with 0 if the
//! kernel rejected every one with `Error::Fault`; otherwise with a bitmask of the cases it did
//! not (bit `i` for `CASES[i]`).
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicI64, Ordering};

use sumi_rt::{Error, Handle, bootstrap, debug_write_raw};

/// `(ptr, len)` arguments to `debug_write`.
const CASES: [(u64, u64); 5] = [
    // The kernel half.
    (0xffff_8000_0000_0000, 8),
    // Not canonical.
    (0x0000_9000_0000_0000, 8),
    // Starts in user space but ends above USER_TOP.
    (0x7FFF_FFFF_F000, 0x2000),
    // Wraps around the end of the address space.
    (u64::MAX - 8, 16),
    // A user address with nothing mapped.
    (0x1000_0000, 8),
];

/// What each case returned. A writable (`.bss`) static, so this image also has a RW segment
/// for the kernel's loader tests.
static RESULTS: [AtomicI64; CASES.len()] = [const { AtomicI64::new(0) }; CASES.len()];

#[unsafe(no_mangle)]
fn main() -> i64 {
    // Without a debug log every case gives `BadHandle`, which the kernel test reports.
    let log = bootstrap().take("debug_log").unwrap_or(Handle(0));
    for (result, &(ptr, len)) in RESULTS.iter().zip(&CASES) {
        result.store(debug_write_raw(log, ptr, len), Ordering::Relaxed);
    }
    let mut failed = 0;
    for (i, result) in RESULTS.iter().enumerate() {
        if result.load(Ordering::Relaxed) != Error::Fault as i64 {
            failed |= 1 << i;
        }
    }
    failed
}
