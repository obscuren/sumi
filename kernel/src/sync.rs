//! Interrupt-safe spin lock and the interrupt save/restore guard it is built on; and a
//! sleeping lock ([`Mutex`]), for data no interrupt path touches that is held for long work.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::instructions::interrupts;

use crate::object::wait::WaiterList;
use crate::sched::{self, Wake};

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
    /// The hold's steps, measured in a deferred-work thread (ktest builds, `sched::budget`):
    /// dropped first, while the lock is still held.
    #[cfg(feature = "ktest")]
    _hold: crate::sched::budget::Hold,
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
        let guard = self.inner.lock();
        IrqSpinGuard {
            #[cfg(feature = "ktest")]
            _hold: crate::sched::budget::Hold::begin(),
            guard,
            _irq: irq,
        }
    }

    /// The value, through exclusive access to the lock (so no locking is needed).
    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }

    /// Takes the lock whether or not it is held, without spinning: for the panic handler alone.
    /// `None` only if another core took it in between, which the contract below rules out.
    ///
    /// # Safety
    ///
    /// Whoever holds the lock must never touch the value again: it is the calling core, in a
    /// panic that never returns to the holder, or a core halted for good. Then the holder's
    /// guard is dead, and the returned one is the only live view of the value. Every other
    /// core must be halted, so none can take the lock meanwhile.
    pub unsafe fn steal(&self) -> Option<IrqSpinGuard<'_, T>> {
        let irq = IrqOff::new();
        // SAFETY: by the caller's contract the holder (if any) never uses its guard again, so
        // releasing the lock on its behalf leaves no live access to the value.
        unsafe { self.inner.force_unlock() };
        self.inner.try_lock().map(|guard| IrqSpinGuard {
            #[cfg(feature = "ktest")]
            _hold: crate::sched::budget::Hold::none(),
            guard,
            _irq: irq,
        })
    }

    /// Like `lock`, but returns `None` instead of spinning if the lock is held.
    pub fn try_lock(&self) -> Option<IrqSpinGuard<'_, T>> {
        let irq = IrqOff::new();
        // On `None`, dropping `irq` restores the interrupt state.
        self.inner.try_lock().map(|guard| IrqSpinGuard {
            #[cfg(feature = "ktest")]
            _hold: crate::sched::budget::Hold::begin(),
            guard,
            _irq: irq,
        })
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

/// A sleeping lock: a thread that finds it held blocks (`sched::block_on_unkillable`) until
/// it is its turn, instead of spinning. For data held for long work, or across a wait, that
/// no interrupt path touches: the address-space lock (the `space` field of `Process`).
///
/// **Why it sleeps.** Its holder runs with interrupts on and can be preempted, or block,
/// while it holds it. Under strict priorities a thread that spun for it on the holder's core
/// would never let a lower-priority holder run again; and a core spinning for it would sit
/// out a whole wait of the holder's (a TLB shootdown, say). A sleeping waiter gives its core
/// to whoever can run.
///
/// **FIFO hand-off.** Each [`lock`](Mutex::lock) takes a ticket; the lock serves tickets in
/// order. Unlocking serves the next ticket and wakes the waiters: ownership passes at once to
/// the oldest waiter, before it has even run again, so a thread that comes along meanwhile
/// (on another core, say) takes a later ticket and cannot barge in ahead of it. Every waiter
/// wakes and checks its ticket; only the one served goes on, the others block again. (A
/// handful of waiters at most, in practice: the threads of one process and the processes
/// reading its memory.)
///
/// **No lost wakeup.** A waiter links into the lock's waiter list *before* it checks whether
/// its ticket is served, and blocks only if it is not (see `object::wait`). Unlocking serves
/// the next ticket *before* it wakes the list. The list's lock orders the two: either the
/// wake takes it after the waiter linked, and finds the waiter, or before, and then the
/// waiter's check comes after the new ticket was served, and sees it. It does not matter which
/// cores they run on.
///
/// **A killed waiter keeps its place.** [`lock`](Mutex::lock) cannot fail: its callers have
/// nowhere to report a lock they did not get. So a kill does not end the wait: it wakes the
/// waiter, which finds its ticket not yet served and blocks again (it does not spin). Every
/// holder lets go within its system call, so the killed waiter then gets the lock, finishes
/// its system call body and ends at its return (`sched::exit_if_killed`). No ticket is ever
/// abandoned, and no hand-off lost.
///
/// Rules: never take it with interrupts off (asserted: a holder may block, and a waiter
/// blocks), and so never under an [`IrqSpinLock`]. An [`IrqSpinLock`] may be taken while it
/// is held. It is not reentrant: a thread that takes it twice waits for itself forever.
pub struct Mutex<T> {
    /// The next ticket to hand out.
    next: AtomicU64,
    /// The ticket that holds the lock (or may take it, if nobody holds that ticket yet).
    serving: AtomicU64,
    /// The threads waiting for their ticket.
    waiters: WaiterList,
    value: UnsafeCell<T>,
}

// SAFETY: the value is reached only through a `MutexGuard`, and the tickets give one guard at
// a time (on whichever core); the Release/Acquire pair on `serving` orders one holder's
// accesses before the next holder's. `T: Send` because the value moves between the threads
// that hold the lock in turn.
unsafe impl<T: Send> Sync for Mutex<T> {}
// SAFETY: as for `Sync`; the lock itself is plain atomics and a waiter list.
unsafe impl<T: Send> Send for Mutex<T> {}

/// Holds a [`Mutex`]; unlocks it when dropped. Not `Send`: the thread that locked it unlocks
/// it.
pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            next: AtomicU64::new(0),
            serving: AtomicU64::new(0),
            waiters: WaiterList::new(),
            value: UnsafeCell::new(value),
        }
    }

    /// Takes the lock, blocking while other threads hold it or have waited for it longer (see
    /// the type's docs). Panics if interrupts are off.
    pub fn lock(&self) -> MutexGuard<'_, T> {
        assert!(
            interrupts::are_enabled(),
            "sync: Mutex locked with interrupts off"
        );
        // Relaxed: only the ticket's uniqueness matters here; what the holder wrote is
        // ordered by `serving` (below).
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        // Acquire, paired with the Release in `unlock`: the previous holder's writes are
        // visible once its unlock is seen.
        let mine = || (self.serving.load(Ordering::Acquire) == ticket).then_some(());
        if mine().is_none() {
            #[cfg(feature = "ktest")]
            MUTEX_WAITS.fetch_add(1, Ordering::Relaxed);
            // Woken by `unlock` (every waiter, which checks its ticket again), or by a kill
            // (see the type's docs). Never `TimedOut` or `Killed`.
            while !matches!(
                sched::block_on_unkillable(&[&self.waiters], mine),
                Wake::Ready(())
            ) {}
        }
        MutexGuard {
            mutex: self,
            _not_send: PhantomData,
        }
    }

    /// Serves the next ticket, then wakes the waiters (see the type's docs).
    fn unlock(&self) {
        // Release, paired with the Acquire in `lock`: this holder's writes are visible to the
        // next. Before the wake: the waiter whose ticket this serves either sees it in its
        // check or is linked by the time the wake walks the list.
        self.serving.fetch_add(1, Ordering::Release);
        self.waiters.wake_all();
    }
}

/// Times [`Mutex::lock`] found the lock taken and waited (ktest builds).
#[cfg(feature = "ktest")]
pub static MUTEX_WAITS: AtomicU64 = AtomicU64::new(0);

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard's ticket holds the lock, so no other guard exists.
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and `&mut self` makes this the only use of the guard.
        unsafe { &mut *self.mutex.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.unlock();
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::sched::{ExitStatus, ThreadId, ThreadState};
    use crate::time;

    /// The order in which the waiters of `mutex_hands_off_in_order` got the lock.
    static ORDER: Mutex<alloc::vec::Vec<u8>> = Mutex::new(alloc::vec::Vec::new());

    /// Takes [`ORDER`] and records `who`.
    fn take_and_record(who: u8) {
        ORDER.lock().push(who);
    }

    /// Sleeps until thread `id` is blocked (at most 5 s); whether it is.
    fn until_blocked(id: ThreadId) -> bool {
        let start = time::nanos_since_boot();
        while time::nanos_since_boot().saturating_sub(start) < 5_000_000_000 {
            if sched::thread_state(id) == Some(ThreadState::Blocked) {
                return true;
            }
            sched::sleep(1_000_000);
        }
        false
    }

    ktest!(mutex_hands_off_in_order, {
        let held = {
            let mut order = ORDER.lock();
            order.clear();
            order.reserve(3);
            order
        };
        // Three waiters queue up behind this thread, in this order.
        let entries: [fn(); 3] = [
            || take_and_record(b'1'),
            || take_and_record(b'2'),
            || take_and_record(b'3'),
        ];
        let ids = entries.map(|entry| {
            let id = sched::spawn_kernel(entry, "mutex-waiter").expect("a thread");
            assert!(until_blocked(id), "a waiter did not block");
            id
        });
        // A kill wakes the second, which keeps its place and blocks again (it does not spin).
        sched::kill_thread(ids[1]);
        assert!(
            until_blocked(ids[1]),
            "the killed waiter did not block again"
        );
        drop(held);
        for id in ids {
            assert_eq!(sched::join_within(id, 5_000_000_000), ExitStatus::Exited(0));
        }
        assert_eq!(ORDER.lock().as_slice(), b"123");
    });

    /// What the threads of `mutex_across_cores` count, under the lock.
    static COUNTED: Mutex<u64> = Mutex::new(0);
    const INCREMENTS: u64 = 500;

    /// Adds [`INCREMENTS`] to [`COUNTED`], one at a time, each a read, a pause and a write.
    fn count() {
        for _ in 0..INCREMENTS {
            let mut n = COUNTED.lock();
            let seen = *n;
            for _ in 0..100 {
                core::hint::spin_loop();
            }
            *n = seen + 1;
        }
    }

    ktest!(mutex_across_cores, {
        use crate::arch::x86_64::smp;

        let cores = smp::cores();
        assert!(cores >= 2, "needs two cores");
        *COUNTED.lock() = 0;
        let waits = MUTEX_WAITS.load(Ordering::Relaxed);
        // One counter queued on every core (where each starts; they may move afterwards).
        let ids: alloc::vec::Vec<ThreadId> = (0..cores)
            .map(|c| sched::spawn_kernel_on(c, count, "mutex-counter").expect("a thread"))
            .collect();
        for id in ids {
            assert_eq!(
                sched::join_within(id, 60_000_000_000),
                ExitStatus::Exited(0)
            );
        }
        assert_eq!(*COUNTED.lock(), u64::from(cores) * INCREMENTS);
        assert!(
            MUTEX_WAITS.load(Ordering::Relaxed) > waits,
            "the counters never contended"
        );
    });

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
