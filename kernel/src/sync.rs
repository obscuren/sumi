//! Interrupt-safe spin lock and the interrupt save/restore guard it is built on; and a
//! sleeping lock ([`Mutex`]), for data no interrupt path touches that is held for long work.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::AtomicU64;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::arch::interrupts;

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
    #[cfg(target_arch = "aarch64")]
    priority_mask: bool,
    _not_send: PhantomData<*mut ()>,
}

impl IrqOff {
    fn for_lock() -> Self {
        #[cfg(target_arch = "aarch64")]
        {
            let enabled = interrupts::are_enabled();
            if enabled {
                interrupts::mask_for_lock();
            }
            Self {
                was_enabled: enabled,
                priority_mask: enabled,
                _not_send: PhantomData,
            }
        }
        #[cfg(target_arch = "x86_64")]
        Self::new()
    }

    pub fn new() -> Self {
        let was_enabled = interrupts::are_enabled();
        if was_enabled {
            interrupts::disable();
        }
        IrqOff {
            was_enabled,
            #[cfg(target_arch = "aarch64")]
            priority_mask: false,
            _not_send: PhantomData,
        }
    }
}

impl Drop for IrqOff {
    fn drop(&mut self) {
        #[cfg(target_arch = "aarch64")]
        if self.priority_mask {
            interrupts::restore_after_lock();
            return;
        }
        if self.was_enabled {
            interrupts::enable();
        }
    }
}

/// A spin lock that disables interrupts while held, so an interrupt handler on the same CPU
/// can never deadlock against the code it interrupted.
///
/// **Fair: first come, first served.** It is a ticket lock: [`lock`](IrqSpinLock::lock) turns
/// interrupts off, takes the next ticket and spins until the lock serves it; letting go serves
/// the next ticket. So a core that comes back for the lock at once, as a wake in batches does
/// between batches, takes a ticket behind every core already waiting, and cannot take the
/// lock from under them however fast it is. A waiter's spin, with interrupts off, lasts at
/// most the holds of those ahead of it: at most one per other core (a core waits for one lock
/// at a time, with interrupts off, and never for a lock it holds), each no longer than that
/// lock's longest hold (invariant L7). A test-and-set lock bounds no wait: a core that lets
/// go and takes it again within a few instructions wins almost every time
/// (`irq_lock_is_fair`).
///
/// **No ticket is abandoned.** [`try_lock`](IrqSpinLock::try_lock) takes a ticket only if it
/// is the one served (the lock free and nobody waiting), so a failed try leaves nothing
/// behind for others to wait on. Only [`steal`](IrqSpinLock::steal), for the panic path,
/// skips tickets: their holders are halted for good.
pub struct IrqSpinLock<T> {
    /// The next ticket to hand out.
    next: AtomicU32,
    /// The ticket that holds the lock (or may take it, if nobody holds that ticket yet).
    serving: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: the value is reached only through an `IrqSpinGuard`, and the tickets give one guard
// at a time (on whichever core); the Release/Acquire pair on `serving` orders one holder's
// accesses before the next holder's. `T: Send` because the value is used by one core after
// another.
unsafe impl<T: Send> Sync for IrqSpinLock<T> {}
// SAFETY: as for `Sync`; the lock itself is two atomics.
unsafe impl<T: Send> Send for IrqSpinLock<T> {}

/// Guard returned by [`IrqSpinLock::lock`]; restores the previous interrupt state on drop.
///
/// Fields drop in declaration order: the lock is released before interrupts are restored, so
/// no handler can observe a held lock. Not `Send` (through [`IrqOff`]).
pub struct IrqSpinGuard<'a, T> {
    /// The hold's steps, measured in a deferred-work thread (ktest builds, `sched::budget`):
    /// dropped first, while the lock is still held.
    #[cfg(feature = "ktest")]
    _hold: crate::sched::budget::Hold,
    held: Held<'a, T>,
    _irq: IrqOff,
}

/// The hold of an [`IrqSpinLock`]: serves the next ticket when dropped.
struct Held<'a, T> {
    lock: &'a IrqSpinLock<T>,
}

impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        // Release, paired with the Acquire in `lock` and `try_lock`: this holder's writes are
        // visible to the next. Only the holder moves `serving`, so the add cannot race.
        self.lock.serving.fetch_add(1, Ordering::Release);
    }
}

impl<T> IrqSpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            next: AtomicU32::new(0),
            serving: AtomicU32::new(0),
            value: UnsafeCell::new(value),
        }
    }

    /// The guard of a hold that has begun, under `irq`.
    fn held(&self, irq: IrqOff) -> IrqSpinGuard<'_, T> {
        IrqSpinGuard {
            #[cfg(feature = "ktest")]
            _hold: crate::sched::budget::Hold::begin(),
            held: Held { lock: self },
            _irq: irq,
        }
    }

    /// Takes the lock, in turn (see the type's docs), spinning with interrupts off until then.
    pub fn lock(&self) -> IrqSpinGuard<'_, T> {
        let irq = IrqOff::for_lock();
        // Relaxed: only the ticket's uniqueness matters here; what the holder wrote is ordered
        // by `serving`. Tickets wrap, and are only ever compared for equality: fewer than 2^32
        // can be outstanding (one per core).
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        // Acquire, paired with the Release in `Held::drop`.
        while self.serving.load(Ordering::Acquire) != ticket {
            core::hint::spin_loop();
        }
        self.held(irq)
    }

    /// [`lock`](IrqSpinLock::lock), calling `queued` once this caller holds its ticket, before
    /// it spins; returns the guard and how many times it spun (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn lock_counting(&self, queued: impl FnOnce()) -> (IrqSpinGuard<'_, T>, u64) {
        let irq = IrqOff::for_lock();
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        queued();
        let mut spins = 0;
        while self.serving.load(Ordering::Acquire) != ticket {
            spins += 1;
            core::hint::spin_loop();
        }
        (self.held(irq), spins)
    }

    /// The value, through exclusive access to the lock (so no locking is needed).
    pub fn get_mut(&mut self) -> &mut T {
        self.value.get_mut()
    }

    /// Takes the lock whether or not it is held, without spinning: for the panic handler alone.
    /// It serves a ticket of its own at once, skipping the holder's and every waiter's.
    ///
    /// # Safety
    ///
    /// Whoever holds the lock must never touch the value again: it is the calling core, in a
    /// panic that never returns to the holder, or a core halted for good. Then the holder's
    /// guard is dead, and the returned one is the only live view of the value. Every other
    /// core must be halted, so none can take the lock meanwhile, and no waiter skipped ever
    /// runs again.
    pub unsafe fn steal(&self) -> IrqSpinGuard<'_, T> {
        let irq = IrqOff::for_lock();
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        // By the caller's contract the holder (if any) never uses its guard again and no
        // skipped waiter runs again, so serving this ticket leaves no other live access to the
        // value. SeqCst: the other cores are halted, and nothing is ordered against them.
        self.serving.store(ticket, Ordering::SeqCst);
        IrqSpinGuard {
            #[cfg(feature = "ktest")]
            _hold: crate::sched::budget::Hold::none(),
            held: Held { lock: self },
            _irq: irq,
        }
    }

    /// Like `lock`, but returns `None` instead of spinning if the lock is held or another core
    /// waits for it. Takes a ticket only if it is served at once, so a failed try leaves none
    /// behind.
    pub fn try_lock(&self) -> Option<IrqSpinGuard<'_, T>> {
        let irq = IrqOff::for_lock();
        // Acquire, paired with the Release in `Held::drop`. If `next` still equals the
        // `serving` read here, nobody holds the lock or waits, and `serving` cannot have moved
        // since (it moves only past a ticket handed out), so the ticket taken is served.
        let serving = self.serving.load(Ordering::Acquire);
        self.next
            .compare_exchange(
                serving,
                serving.wrapping_add(1),
                Ordering::Acquire,
                Ordering::Relaxed,
            )
            .ok()
            // On `None`, dropping `irq` restores the interrupt state.
            .map(|_| self.held(irq))
    }
}

impl<T> Deref for IrqSpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard's ticket holds the lock, so no other guard exists.
        unsafe { &*self.held.lock.value.get() }
    }
}

impl<T> DerefMut for IrqSpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and `&mut self` makes this the only use of the guard.
        unsafe { &mut *self.held.lock.value.get() }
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
        // The thread counts the sleeping locks it holds (`sched::current_holds_mutex`): a
        // user copy made under one does not take the address-space lock to fill a page.
        sched::count_mutex(true);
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
        // By the thread that locked it: a guard is not `Send`.
        sched::count_mutex(false);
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
        use crate::arch::smp;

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

    /// The lock `irq_lock_is_fair` contends for; the holds [`fair_hog`] has begun under it;
    /// whether it should stop.
    static FAIR: IrqSpinLock<()> = IrqSpinLock::new(());
    static HOG_HOLDS: AtomicU64 = AtomicU64::new(0);
    static HOG_STOP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    /// Spins per hold of [`fair_hog`], and how often the test thread takes the lock.
    const HOG_HOLD: u32 = 64;
    const FAIR_TRIALS: u32 = 2000;

    /// Takes [`FAIR`] again as soon as it has let go of it, as a wake in batches does, until
    /// [`HOG_STOP`]; counts each hold in [`HOG_HOLDS`] as it begins.
    fn fair_hog() {
        while !HOG_STOP.load(Ordering::SeqCst) {
            let held = FAIR.lock();
            HOG_HOLDS.fetch_add(1, Ordering::SeqCst);
            for _ in 0..HOG_HOLD {
                core::hint::spin_loop();
            }
            drop(held);
        }
    }

    ktest!(irq_lock_is_fair, {
        // One core takes a lock again as soon as it lets go of it, as a wake in batches does
        // between batches; another wants it. Once the second waits its turn, the first may
        // begin at most one more hold before it: otherwise the second spins, interrupts off,
        // for as many holds as the first cares to take (invariant L7). Counted in holds, not
        // time.
        use crate::arch::{percpu, smp};
        assert!(smp::cores() >= 2, "needs two cores");
        HOG_STOP.store(false, Ordering::SeqCst);
        HOG_HOLDS.store(0, Ordering::SeqCst);
        let here = interrupts::without_interrupts(percpu::index);
        let hog = sched::spawn_kernel_on((here + 1) % smp::cores(), fair_hog, "fair-hog")
            .expect("a thread");
        while HOG_HOLDS.load(Ordering::SeqCst) < 100 {
            sched::sleep(1_000_000);
        }
        let (mut most_overtaken, mut most_spins, mut overtaken_total) = (0, 0, 0);
        for _ in 0..FAIR_TRIALS {
            let mut seen = 0;
            let (held, spins) = FAIR.lock_counting(|| seen = HOG_HOLDS.load(Ordering::SeqCst));
            let overtaken = HOG_HOLDS.load(Ordering::SeqCst) - seen;
            drop(held);
            most_overtaken = most_overtaken.max(overtaken);
            overtaken_total += overtaken;
            most_spins = most_spins.max(spins);
            for _ in 0..HOG_HOLD {
                core::hint::spin_loop();
            }
        }
        HOG_STOP.store(true, Ordering::SeqCst);
        assert_eq!(
            sched::join_within(hog, 5_000_000_000),
            ExitStatus::Exited(0)
        );
        crate::klog::kinfo!(tag: "sync", "{FAIR_TRIALS} takes against a hog: at most {most_overtaken} of its holds began while one waited ({overtaken_total} in all), at most {most_spins} spins");
        assert!(
            most_overtaken <= 1,
            "{most_overtaken} holds began while a waiter waited its turn"
        );
    });

    ktest!(irq_try_lock_leaves_no_ticket, {
        // A failed try takes no ticket: had it taken one and walked away, the lock would wait
        // for it for ever once let go.
        let lock = IrqSpinLock::new(0u32);
        let held = lock.lock();
        for _ in 0..3 {
            assert!(lock.try_lock().is_none(), "taken while held");
        }
        drop(held);
        *lock.try_lock().expect("free, with no ticket in the way") += 1;
        *lock.lock() += 1;
        assert_eq!(*lock.lock(), 2);
        assert_eq!(
            lock.next.load(Ordering::SeqCst),
            lock.serving.load(Ordering::SeqCst)
        );
    });

    ktest!(irq_lock_steal_skips_waiters, {
        // The panic path takes a lock from a holder that will never let go, past waiters that
        // will never run (both halted): it must not wait for either.
        let before = interrupts::are_enabled();
        let lock = IrqSpinLock::new(7u32);
        // The forgotten guard's interrupt state goes with it: this guard restores the state.
        let irq = IrqOff::new();
        core::mem::forget(lock.lock());
        // A waiter's ticket, as a core halted while spinning would leave it.
        lock.next.fetch_add(1, Ordering::SeqCst);
        assert!(lock.try_lock().is_none());
        // SAFETY: the holder's guard was forgotten and the "waiter" is no thread at all.
        let mut stolen = unsafe { lock.steal() };
        *stolen += 1;
        drop(stolen);
        assert_eq!(*lock.try_lock().expect("free after the stolen hold"), 8);
        drop(irq);
        assert_eq!(
            interrupts::are_enabled(),
            before,
            "interrupts left as they were"
        );
    });

    ktest!(irq_lock_restores_state, {
        use crate::arch::interrupts;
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
        use crate::arch::interrupts;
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
