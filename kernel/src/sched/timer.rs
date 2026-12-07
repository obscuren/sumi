//! Per-core timer queues: the threads blocked in `block_on` with a deadline.
//!
//! Each core has a [`TimerQueue`] in its `PerCpu`, holding the threads that blocked *on that
//! core* with a deadline, sorted by deadline (earliest first; equal deadlines in the order they
//! came). The timer tick looks at the head only ([`TimerQueue::expire`]): it takes off every
//! node whose deadline has passed and wakes its thread, then stops. So a tick costs the same
//! however many threads wait, and nothing ever walks a list of all timed waiters.
//!
//! # Nodes
//!
//! A [`TimerNode`] lives in the waiting thread's `block_on` frame, on its kernel stack, and the
//! thread's wait record (`WaitState::timer`) points at it: queueing allocates nothing, so
//! neither blocking nor the tick (interrupt context) can fail. The node records the core whose
//! queue it is in, so the thread can take it out of that queue from whichever core it runs on
//! once woken ([`remove`]): a thread woken early may be picked up by another core.
//!
//! A node is linked only while its thread is inside `block_on`. It is inserted as the thread
//! blocks, and leaves its queue either through the tick that expires it or through the thread
//! itself, under that queue's lock, before `block_on` returns. So under a queue's lock every
//! node in it is valid and in place, and its thread is alive (its own reference lasts until
//! it is reaped, which needs it to have left `block_on` and exited).
//!
//! # Locks
//!
//! A timer queue's lock sits between waiter lists and threads' own locks:
//! waiter lists → a core's timer queue → a thread's own lock → a core's run queue.
//! The tick wakes expired threads while holding its queue's lock (taking each thread's lock,
//! then its own core's run queue); `block_on` takes its core's queue lock before its own lock
//! when it blocks with a deadline, and takes a queue lock with no other lock held to remove
//! its node. No path holds two timer-queue locks, or takes one under a thread's lock or a run
//! queue's lock.

use core::ptr;

use super::thread::Thread;
use crate::arch::x86_64::percpu;

/// One thread waiting for its deadline in a core's [`TimerQueue`]. Its `prev`, `next` and
/// `linked` are only touched under the lock of the queue it was inserted into.
pub struct TimerNode {
    /// Nanoseconds since boot.
    deadline: u64,
    /// The waiting thread, alive while the node is linked (see the module docs).
    thread: *const Thread,
    /// The core whose queue it was inserted into: written by [`TimerQueue::insert`] (by the
    /// owning thread, under that queue's lock) and read afterwards only by the owning thread.
    cpu: u32,
    /// In its queue (cleared when the tick expires it or the thread removes it).
    linked: bool,
    prev: *mut TimerNode,
    next: *mut TimerNode,
}

impl TimerNode {
    /// A node for `thread`, waiting until `deadline` (nanoseconds since boot), not yet queued.
    pub fn new(thread: &Thread, deadline: u64) -> TimerNode {
        TimerNode {
            deadline,
            thread: ptr::from_ref(thread),
            cpu: 0,
            linked: false,
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
        }
    }
}

/// A queued [`TimerNode`], as a thread's wait record keeps it (`WaitState::timer`).
#[derive(Clone, Copy)]
pub struct TimerRef(pub *mut TimerNode);

// SAFETY: a `TimerRef` is only used by the thread whose stack the node is on, to remove the
// node (through `remove`, which takes the right queue's lock).
unsafe impl Send for TimerRef {}

/// A core's threads blocked with a deadline: an intrusive doubly linked list, sorted by
/// deadline. Lives in an `IrqSpinLock` in the core's `PerCpu`.
pub struct TimerQueue {
    /// The core this queue belongs to (recorded in every node inserted).
    cpu: u32,
    head: *mut TimerNode,
    len: usize,
}

// SAFETY: the raw pointers are nodes that their threads keep valid and in place while they
// are linked, and they are only followed under the queue's lock (it lives in an
// `IrqSpinLock`), whichever core holds it.
unsafe impl Send for TimerQueue {}

impl TimerQueue {
    /// The empty queue of core `cpu`.
    pub const fn new(cpu: u32) -> TimerQueue {
        TimerQueue {
            cpu,
            head: ptr::null_mut(),
            len: 0,
        }
    }

    /// Links `node` in deadline order, after any node with the same deadline, and records this
    /// queue's core in it.
    ///
    /// # Safety
    ///
    /// `node` is valid and not linked, its thread is alive, and both stay so (and the node in
    /// place) until the node leaves the queue ([`TimerQueue::expire`] or [`remove`]).
    pub unsafe fn insert(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` is valid and not linked (the caller's contract), so nothing else
        // touches it; every node reached from `head` is linked here, valid under our lock.
        unsafe {
            assert!(!(*node).linked, "timer: a node queued twice");
            let deadline = (*node).deadline;
            let (mut prev, mut next) = (ptr::null_mut::<TimerNode>(), self.head);
            while !next.is_null() && (*next).deadline <= deadline {
                prev = next;
                next = (*next).next;
            }
            (*node).cpu = self.cpu;
            (*node).linked = true;
            (*node).prev = prev;
            (*node).next = next;
            if prev.is_null() {
                self.head = node;
            } else {
                (*prev).next = node;
            }
            if !next.is_null() {
                (*next).prev = node;
            }
        }
        self.len += 1;
    }

    /// Unlinks `node`, which is linked in this queue.
    ///
    /// # Safety
    ///
    /// `node` is linked here (so valid, under our lock).
    unsafe fn unlink(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` and its neighbours are linked here: valid under our lock.
        unsafe {
            let (prev, next) = ((*node).prev, (*node).next);
            if prev.is_null() {
                self.head = next;
            } else {
                (*prev).next = next;
            }
            if !next.is_null() {
                (*next).prev = prev;
            }
            (*node).linked = false;
            (*node).prev = ptr::null_mut();
            (*node).next = ptr::null_mut();
        }
        self.len -= 1;
    }

    /// Takes every node whose deadline is at or before `now` off the head of the queue, and
    /// calls `f` with its thread, still holding the queue's lock (so the thread cannot leave
    /// its wait meanwhile). Stops at the first node whose deadline is still to come. For the
    /// timer tick: interrupts are off, and `f` must not allocate or block.
    pub fn expire(&mut self, now: u64, mut f: impl FnMut(&Thread)) {
        while !self.head.is_null() {
            let node = self.head;
            // SAFETY: the head is linked here, so valid under our lock.
            let (deadline, thread) = unsafe { ((*node).deadline, (*node).thread) };
            if deadline > now {
                break;
            }
            // SAFETY: as above.
            unsafe { self.unlink(node) };
            // SAFETY: its thread is alive: it is still inside `block_on`, which it cannot
            // leave without taking this queue's lock, held here (see the module docs).
            f(unsafe { &*thread });
        }
    }

    /// How many nodes are queued.
    #[cfg(feature = "ktest")]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no node is queued.
    #[cfg(feature = "ktest")]
    pub fn is_empty(&self) -> bool {
        self.head.is_null()
    }
}

/// Takes `node` out of the queue it was inserted into, if it is still there (the tick may
/// have expired it already): the queue of the core it records, whichever core runs this.
/// Takes that queue's lock; the caller holds no thread or run-queue lock.
///
/// # Safety
///
/// `node` was inserted ([`TimerQueue::insert`]) and has not been removed with this function
/// since; the caller is the thread waiting on it (so the node is in place, on its stack).
pub unsafe fn remove(node: *mut TimerNode) {
    // SAFETY: `cpu` was written by `insert` on this thread's behalf and is never written
    // again; reading just that field races with nothing.
    let cpu = unsafe { (*node).cpu };
    let core = percpu::get(cpu).expect("timer: a node recorded a core that is not up");
    let mut queue = core.timer_queue().lock();
    // SAFETY: `linked` is only written under this lock, which we hold.
    if unsafe { (*node).linked } {
        // SAFETY: it is linked in this queue (it records it) and valid (the caller's contract).
        unsafe { queue.unlink(node) };
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use x86_64::instructions::interrupts;

    use crate::arch::x86_64::percpu;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::wait::WaiterList;
    use crate::sched::{
        ExitStatus, ThreadId, ThreadState, Wake, block_on, exit, join, occupy_other_cores, sleep,
        spawn_kernel, spawn_kernel_on, this_core, thread_state, tick, yield_now,
    };
    use crate::time;

    /// The far waiters of `timer_queue_no_scan` wait on this list until this deadline.
    static FAR: WaiterList = WaiterList::new();
    static FAR_DEADLINE: AtomicU64 = AtomicU64::new(0);
    /// The deadline of the thread whose expiry `timer_queue_no_scan` times.
    static SHORT_DEADLINE: AtomicU64 = AtomicU64::new(0);

    /// Waits once on [`FAR`] with [`FAR_DEADLINE`]; exits 1 if woken before it, 2 after it.
    fn far_waiter() {
        let deadline = FAR_DEADLINE.load(Ordering::SeqCst);
        let _ = block_on(&[&FAR], Some(deadline), || None::<()>);
        exit(if time::nanos_since_boot() < deadline {
            1
        } else {
            2
        })
    }

    /// Waits once for [`SHORT_DEADLINE`].
    fn short_sleeper() {
        let _ = block_on(
            &[],
            Some(SHORT_DEADLINE.load(Ordering::SeqCst)),
            || None::<()>,
        );
    }

    /// Yields until every thread of `ids` is blocked (at most 10 000 yields).
    fn until_all_blocked(ids: &[ThreadId]) {
        for _ in 0..10_000 {
            if ids
                .iter()
                .all(|&id| thread_state(id) == Some(ThreadState::Blocked))
            {
                return;
            }
            yield_now();
        }
        panic!("the waiters did not all block");
    }

    /// The step the TSC counts in: the greatest common divisor of a few nonzero differences
    /// between back-to-back reads. Under TCG it counts in steps of about a microsecond, so a
    /// cost below a step reads as 0 or one step.
    fn tsc_step() -> u64 {
        let gcd = |mut a: u64, mut b: u64| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let mut step = 0;
        for _ in 0..10 {
            let a = time::rdtsc();
            let mut b = a;
            for _ in 0..1_000_000 {
                b = time::rdtsc();
                if b != a {
                    break;
                }
            }
            step = gcd(step, b.saturating_sub(a));
        }
        assert!(step > 0, "the TSC stands still");
        step
    }

    /// TSC cycles of one `tick()` on core `here` (the running one, which keeps it: see
    /// `timer_queue_no_scan`) that wakes one thread whose deadline has passed, and that blocked
    /// on `here`: the least of five. The core's tick hook must be paused (the test calls `tick`
    /// itself).
    fn expiring_tick_cycles(here: u32) -> u64 {
        let mut best = u64::MAX;
        for _ in 0..5 {
            let deadline = time::nanos_since_boot() + 2_000_000;
            SHORT_DEADLINE.store(deadline, Ordering::SeqCst);
            let id = spawn_kernel_on(here, short_sleeper, "short").expect("a thread");
            until_all_blocked(&[id]);
            let start = time::nanos_since_boot();
            while time::nanos_since_boot() <= deadline {
                assert!(
                    time::nanos_since_boot().saturating_sub(start) < 1_000_000_000,
                    "the clock stands still"
                );
                core::hint::spin_loop();
            }
            let cycles = interrupts::without_interrupts(|| {
                let t0 = time::rdtsc();
                tick();
                time::rdtsc().saturating_sub(t0)
            });
            assert_eq!(
                thread_state(id),
                Some(ThreadState::Ready),
                "the tick did not wake the thread whose deadline passed"
            );
            assert_eq!(join(id), ExitStatus::Exited(0));
            best = best.min(cycles);
        }
        best
    }

    ktest!(timer_queue_no_scan, {
        // Everything runs, and blocks, on this core (ruling 6): the others are kept busy, so
        // none goes idle to take a waiter, and nothing here outranks what they run. Only the
        // test's own `tick()` calls expire deadlines on this core, so the tick it times is the
        // one that finds the deadline passed.
        let occupied = occupy_other_cores();
        let here = occupied.core();
        let paused = time::pause_tick_hook_here();
        assert_eq!(paused.core(), here);
        let alone = expiring_tick_cycles(here);
        // 200 threads blocked with a deadline a second ahead (queued, not yet run: this thread
        // keeps the CPU until it yields).
        let far: Vec<ThreadId> = (0..200)
            .map(|_| spawn_kernel_on(here, far_waiter, "far").expect("a thread"))
            .collect();
        FAR_DEADLINE.store(time::nanos_since_boot() + 1_000_000_000, Ordering::SeqCst);
        until_all_blocked(&far);
        // The precondition: they all wait in the queue of the core this thread runs (and
        // measures) on, else the measurement would prove nothing.
        let queued =
            interrupts::without_interrupts(|| percpu::current().timer_queue().lock().len());
        assert_eq!(
            queued, 200,
            "the far waiters are not all in this core's timer queue"
        );
        let crowded = expiring_tick_cycles(here);
        assert!(
            time::nanos_since_boot() < FAR_DEADLINE.load(Ordering::SeqCst),
            "measuring took past the far deadline"
        );
        // Woken through their list, long before their deadline; each takes its node out.
        FAR.wake_all();
        for id in far {
            assert_eq!(join(id), ExitStatus::Exited(1), "woken early");
        }
        assert_eq!(this_core(), here, "the measuring thread moved");
        let empty =
            interrupts::without_interrupts(|| percpu::current().timer_queue().lock().is_empty());
        assert!(empty, "a node was left in the timer queue");
        drop(paused);
        drop(occupied);
        let step = tsc_step();
        kinfo!(tag: "timer", "an expiring tick: {alone} cycles alone, {crowded} with 200 timed waiters (TSC step {step})");
        assert!(
            crowded < 4 * alone.max(step),
            "a tick costs {crowded} cycles with 200 timed waiters, {alone} without"
        );
    });

    /// The early waiter's list, and the core whose timer queue it blocked into.
    static EARLY: WaiterList = WaiterList::new();
    static EARLY_CPU: AtomicU32 = AtomicU32::new(u32::MAX);

    /// Waits once on [`EARLY`] with a deadline a second ahead; exits 1 if woken before it, 2
    /// after it.
    fn early_waiter() {
        let deadline = time::nanos_since_boot() + 1_000_000_000;
        // The check runs with interrupts off on the core the thread then blocks on.
        let woke = block_on(&[&EARLY], Some(deadline), || {
            EARLY_CPU.store(percpu::index(), Ordering::SeqCst);
            None::<()>
        });
        assert!(matches!(woke, Wake::Woken), "the wait did not block");
        exit(if time::nanos_since_boot() < deadline {
            1
        } else {
            2
        })
    }

    ktest!(early_wake_unlinks_timer, {
        EARLY_CPU.store(u32::MAX, Ordering::SeqCst);
        let id = spawn_kernel(early_waiter, "early").expect("a thread");
        sleep(10_000_000);
        assert_eq!(thread_state(id), Some(ThreadState::Blocked));
        let cpu = percpu::get(EARLY_CPU.load(Ordering::SeqCst)).expect("the waiter's core");
        // This thread's own sleep has left the queue; the waiter's node is there.
        assert_eq!(
            cpu.timer_queue().lock().len(),
            1,
            "the waiter's node is queued"
        );
        EARLY.wake_all();
        assert_eq!(
            join(id),
            ExitStatus::Exited(1),
            "woken early, through its list"
        );
        assert!(
            cpu.timer_queue().lock().is_empty(),
            "the early waiter left its node in the timer queue"
        );
    });
}
