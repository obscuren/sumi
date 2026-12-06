//! Interrupt-safe spin lock and the interrupt save/restore guard it is built on; and a plain
//! spin lock, for data no interrupt path touches that is held for long work.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use x86_64::instructions::interrupts;

/// Disables interrupts until dropped, then restores the state they were in before.
///
/// It may be held across a context switch, even one after which the thread resumes on another
/// core: the saved state is the thread's (`context::switch` saves and restores RFLAGS with the
/// thread's registers), not the core's. Not `Send`: it restores the state of the thread that
/// created it.
pub struct IrqOff {
    was_enabled: bool,
    _not_send: PhantomData<*mut ()>,
}

impl IrqOff {
    pub fn new() -> Self {
        let was_enabled = interrupts::are_enabled();
        interrupts::disable();
        IrqOff {
            was_enabled,
            _not_send: PhantomData,
        }
    }
}

impl Drop for IrqOff {
    fn drop(&mut self) {
        if self.was_enabled {
            interrupts::enable();
        }
    }
}

/// A spin lock that disables interrupts while held, so an interrupt handler on the same CPU
/// can never deadlock against the code it interrupted.
pub struct IrqSpinLock<T> {
    inner: spin::Mutex<T>,
}

/// Guard returned by [`IrqSpinLock::lock`]; restores the previous interrupt state on drop.
///
/// Fields drop in declaration order: the lock is released before interrupts are restored, so
/// no handler can observe a held lock. Not `Send` (through [`IrqOff`]).
pub struct IrqSpinGuard<'a, T> {
    guard: spin::MutexGuard<'a, T>,
    _irq: IrqOff,
}

impl<T> IrqSpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            inner: spin::Mutex::new(value),
        }
    }

    pub fn lock(&self) -> IrqSpinGuard<'_, T> {
        let irq = IrqOff::new();
        IrqSpinGuard {
            guard: self.inner.lock(),
            _irq: irq,
        }
    }

    /// The value, through exclusive access to the lock (so no locking is needed).
    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }

    /// Like `lock`, but returns `None` instead of spinning if the lock is held.
    pub fn try_lock(&self) -> Option<IrqSpinGuard<'_, T>> {
        let irq = IrqOff::new();
        // On `None`, dropping `irq` restores the interrupt state.
        self.inner
            .try_lock()
            .map(|guard| IrqSpinGuard { guard, _irq: irq })
    }
}

impl<T> Deref for IrqSpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for IrqSpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// A spin lock that leaves interrupts as they are: its holder can be interrupted, and
/// preempted, while it holds it. For data that is held for work too long to do with
/// interrupts off (such as work linear in a size a user chose), and that **no interrupt path
/// ever takes**: an interrupt handler that took it on the CPU holding it would spin forever.
/// A thread that finds it held spins until the holder has run again (the timer preempts the
/// spinner), so it suits data that one thread uses almost always alone.
///
/// Never take it with interrupts off (under an [`IrqSpinLock`], say) if its holder can be
/// preempted while holding it, which is the point of this lock: on one CPU the spinner would
/// never be preempted, and the holder would never run again to release it. The address-space
/// lock states this as its rule (the `space` field of `Process`).
pub struct SpinLock<T> {
    inner: spin::Mutex<T>,
}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            inner: spin::Mutex::new(value),
        }
    }

    /// Spins until the lock is free and takes it; interrupts stay as they were.
    pub fn lock(&self) -> spin::MutexGuard<'_, T> {
        self.inner.lock()
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(irq_lock_restores_state, {
        use x86_64::instructions::interrupts;
        let lock = IrqSpinLock::new(5u32);
        let before = interrupts::are_enabled();
        {
            let mut g = lock.lock();
            assert!(
                !interrupts::are_enabled(),
                "interrupts must be off while locked"
            );
            *g += 1;
        }
        assert_eq!(interrupts::are_enabled(), before);
        assert_eq!(*lock.lock(), 6);
    });

    ktest!(spin_lock_leaves_interrupts_on, {
        let was_enabled = interrupts::are_enabled();
        interrupts::enable();
        let lock = SpinLock::new(1u32);
        {
            let mut g = lock.lock();
            assert!(interrupts::are_enabled(), "interrupts stay on while held");
            *g += 1;
        }
        assert_eq!(*lock.lock(), 2);
        if !was_enabled {
            interrupts::disable();
        }
    });

    ktest!(irq_off_nests_and_restores, {
        let was_enabled = interrupts::are_enabled();
        interrupts::enable();
        {
            let _outer = IrqOff::new();
            {
                let _inner = IrqOff::new();
                assert!(!interrupts::are_enabled());
            }
            assert!(
                !interrupts::are_enabled(),
                "the inner guard restores the outer's state (off)"
            );
        }
        assert!(interrupts::are_enabled());
        if !was_enabled {
            interrupts::disable();
        }
    });

    ktest!(irq_lock_restores_enabled_state, {
        use x86_64::instructions::interrupts;
        let was_enabled = interrupts::are_enabled();
        interrupts::enable();
        let lock = IrqSpinLock::new(0u32);
        {
            let _g = lock.lock();
            assert!(
                !interrupts::are_enabled(),
                "interrupts must be off while held"
            );
        }
        assert!(
            interrupts::are_enabled(),
            "interrupts must be re-enabled after drop"
        );
        if !was_enabled {
            interrupts::disable();
        }
    });
}
