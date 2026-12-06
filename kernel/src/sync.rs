//! Interrupt-safe spin lock.

use core::marker::PhantomData;
use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};

use x86_64::instructions::interrupts;

/// A spin lock that disables interrupts while held, so an interrupt handler on the same CPU
/// can never deadlock against the code it interrupted.
pub struct IrqSpinLock<T> {
    inner: spin::Mutex<T>,
}

/// Guard returned by [`IrqSpinLock::lock`]; restores the previous interrupt state on drop.
///
/// Not `Send`: the interrupt state it restores belongs to the CPU that took the lock, so the
/// guard must be dropped on that CPU.
pub struct IrqSpinGuard<'a, T> {
    guard: ManuallyDrop<spin::MutexGuard<'a, T>>,
    was_enabled: bool,
    _not_send: PhantomData<*mut ()>,
}

impl<T> IrqSpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            inner: spin::Mutex::new(value),
        }
    }

    pub fn lock(&self) -> IrqSpinGuard<'_, T> {
        let was_enabled = interrupts::are_enabled();
        interrupts::disable();
        IrqSpinGuard {
            guard: ManuallyDrop::new(self.inner.lock()),
            was_enabled,
            _not_send: PhantomData,
        }
    }

    /// Like `lock`, but returns `None` instead of spinning if the lock is held.
    pub fn try_lock(&self) -> Option<IrqSpinGuard<'_, T>> {
        let was_enabled = interrupts::are_enabled();
        interrupts::disable();
        match self.inner.try_lock() {
            Some(g) => Some(IrqSpinGuard {
                guard: ManuallyDrop::new(g),
                was_enabled,
                _not_send: PhantomData,
            }),
            None => {
                if was_enabled {
                    interrupts::enable();
                }
                None
            }
        }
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

impl<T> Drop for IrqSpinGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: `guard` is dropped exactly once, here, and never used afterwards. It is
        // released before interrupts are re-enabled so no handler can observe a held lock.
        unsafe { ManuallyDrop::drop(&mut self.guard) };
        if self.was_enabled {
            interrupts::enable();
        }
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
