//! A lock on a futex, for what the threads that use one socket share.
//!
//! `std`'s own locks cannot be used here: this crate is a part of `std`. The lock is held only
//! for work that does not block (reading and writing a channel, sorting a message), never
//! while its holder waits in the kernel: `control` lets go of it first.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use sumi_abi::WAIT_FOREVER;

use crate::Kernel;

/// Nobody holds the lock.
const FREE: u32 = 0;
/// Held, and nobody has slept for it since it was free.
const HELD: u32 = 1;
/// Held, and a thread may be asleep for it: letting go wakes one.
const CONTENDED: u32 = 2;

/// A value one thread at a time may use.
pub(crate) struct Mutex<T, K: Kernel> {
    k: K,
    /// [`FREE`], [`HELD`] or [`CONTENDED`]; the futex a thread sleeps on.
    word: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: `value` is reached only through a `MutexGuard`, and `word` lets one exist at a time,
// so sharing the lock moves `T` between threads (`T: Send`) and never shares it. `k` is used
// from every thread at once (`K: Sync`).
unsafe impl<T: Send, K: Kernel + Sync> Sync for Mutex<T, K> {}

impl<T, K: Kernel> Mutex<T, K> {
    pub(crate) fn new(k: K, value: T) -> Mutex<T, K> {
        Mutex {
            k,
            word: AtomicU32::new(FREE),
            value: UnsafeCell::new(value),
        }
    }

    /// Takes the lock. A call's deadline does not count here: the holder never waits for
    /// anything (the module's docs), so this ends soon, and a poll that met another thread's
    /// short hold would otherwise say that nothing is there when something is.
    pub(crate) fn lock(&self) -> MutexGuard<'_, T, K> {
        // Acquire, with the release in `drop`: what the last holder did is seen here.
        if self
            .word
            .compare_exchange(FREE, HELD, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // A thread that has slept cannot know whether others still do, so it takes the
            // lock as `CONTENDED`: at worst one wake that finds nobody.
            while self.word.swap(CONTENDED, Ordering::Acquire) != FREE {
                // Whatever ends the sleep (a wake, a changed word), it looks again.
                let _ = self.k.futex_wait(&self.word, CONTENDED, WAIT_FOREVER);
            }
        }
        MutexGuard { lock: self }
    }
}

/// The lock, held; dropping it lets go.
pub(crate) struct MutexGuard<'a, T, K: Kernel> {
    lock: &'a Mutex<T, K>,
}

// SAFETY: a shared guard gives only `&T`. Without this the guard would be `Sync` whenever the
// lock is, which asks no more than `T: Send`.
unsafe impl<T: Sync, K: Kernel + Sync> Sync for MutexGuard<'_, T, K> {}

impl<T, K: Kernel> Deref for MutexGuard<'_, T, K> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard is the only one, so nobody else reaches the value.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T, K: Kernel> DerefMut for MutexGuard<'_, T, K> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as `deref`, and `&mut self` makes this the guard's only borrow.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T, K: Kernel> Drop for MutexGuard<'_, T, K> {
    fn drop(&mut self) {
        if self.lock.word.swap(FREE, Ordering::Release) == CONTENDED {
            self.lock.k.futex_wake(&self.lock.word, 1);
        }
    }
}
