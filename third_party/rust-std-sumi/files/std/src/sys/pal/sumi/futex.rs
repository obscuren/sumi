//! Futexes for `std`'s locks (`sys::sync`: `Mutex`, `Condvar`, `RwLock`, `Once`, thread
//! parking), over the kernel's `futex_wait` and `futex_wake`, which act on a 32-bit word in
//! the process's own memory.

use sumi_sys::{Error, WAIT_FOREVER};

use crate::sync::atomic::Atomic;
use crate::time::Duration;

/// An atomic for use as a futex that is at least 32-bits but may be larger
pub type Futex = Atomic<Primitive>;
/// Must be the underlying type of Futex
pub type Primitive = u32;

/// An atomic for use as a futex that is at least 8-bits but may be larger.
pub type SmallFutex = Atomic<SmallPrimitive>;
/// Must be the underlying type of SmallFutex
pub type SmallPrimitive = u32;

/// Waits while `futex` holds `expected`, until a wake or `timeout` (none: forever). Returns
/// false only if it timed out; a wake, a changed value or a spurious return are all true.
pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
    let deadline = match timeout {
        // Saturates: a timeout too long to count is forever.
        Some(d) => sumi_sys::deadline_after(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        None => WAIT_FOREVER,
    };
    !matches!(
        sumi_sys::futex_wait(futex, expected, deadline),
        Err(Error::TimedOut)
    )
}

/// Wakes one thread waiting on `futex`; true if one was woken.
#[inline]
pub fn futex_wake(futex: &Atomic<u32>) -> bool {
    sumi_sys::futex_wake(futex, 1).is_ok_and(|woken| woken > 0)
}

/// Wakes every thread waiting on `futex`.
#[inline]
pub fn futex_wake_all(futex: &Atomic<u32>) {
    // It fails only for a word outside this process's memory, which a reference is not.
    let _ = sumi_sys::futex_wake(futex, u64::MAX);
}
