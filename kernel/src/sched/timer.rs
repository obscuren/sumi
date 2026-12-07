//! Per-core timer queues: the deadlines of threads blocked in `block_on`, and of armed timer
//! objects (`object::timer`).
//!
//! Each core has a [`TimerQueue`] in its `PerCpu`, holding the [`TimerNode`]s queued *on that
//! core*, sorted by deadline (earliest first; equal deadlines in the order they came). The timer
//! tick looks at the head only ([`TimerQueue::expire`]): it takes off every node whose deadline
//! has passed, then stops. So a tick costs the same however many deadlines wait, and nothing
//! ever walks a list of all of them. A node is inserted by walking from the tail
//! ([`TimerQueue::insert`]), so a deadline later than every queued one (the usual case) links in
//! one step; an earlier one walks back past the later ones (pre-flight F9).
//!
//! # Thread nodes
//!
//! A thread's node lives in its `block_on` frame, on its kernel stack, and the thread's wait
//! record (`WaitState::timer`) points at it: queueing allocates nothing, so neither blocking nor
//! the tick (interrupt context) can fail. The node records the core whose queue it is in, so the
//! thread can take it out of that queue from whichever core it runs on once woken ([`remove`]):
//! a thread woken early may be picked up by another core.
//!
//! A thread's node is linked only while its thread is inside `block_on`. It is inserted as the
//! thread blocks, and leaves its queue either through the tick that expires it or through the
//! thread itself, under that queue's lock, before `block_on` returns. So under a queue's lock
//! every thread node in it is valid and in place, and its thread is alive (its own reference
//! lasts until it is reaped, which needs it to have left `block_on` and exited). The tick wakes
//! an expired thread under the queue's lock, so the thread cannot leave its wait meanwhile.
//!
//! # Timer-object nodes
//!
//! A timer object's node is part of the timer (made by [`TimerNode::for_timer`]) and holds the
//! timer only weakly (a `Weak<Timer>`), never keeping it alive. It also records the generation
//! the timer was armed with (pre-flight F8). Every [`arm`] and [`disarm`] of it is serialised by
//! the timer's own lock, or runs in the timer's `Drop` (the only reference): under it, a re-arm
//! first takes the node out of the queue it was in (the core it records), then inserts it into
//! the running core's queue, one queue lock at a time. So a node is never queued twice, and the
//! "queued twice" assert in [`TimerQueue::insert`] is out of reach of a user re-arming a timer.
//! The timer's `Drop` disarms it, so under a queue's lock every timer node in it is valid.
//!
//! The tick takes a fired timer node out *one at a time*: under the queue's lock it unlinks the
//! node and copies its `Weak` and generation ([`Fired`]); then, with the lock released, it
//! delivers the fire ([`Fired::deliver`], `object::timer::fire`), which upgrades the timer,
//! asserts its signal if the generation still matches, wakes its waiters and posts its
//! observations. A re-arm or cancel bumps the generation, so a fire that raced it (taken out of
//! the queue just before) does nothing.
//!
//! # Locks
//!
//! A timer queue's lock sits between waiter lists and threads' own locks (the full order is in
//! `sched`'s "Locks"):
//! waiter lists → a core's timer queue → a thread's own lock → a core's run queue,
//! with one side chain: a timer object's own lock → a core's timer queue.
//! The tick wakes expired threads while holding its queue's lock (taking each thread's lock,
//! then its own core's run queue), and delivers a timer's fire with no lock held; `block_on`
//! takes its core's queue lock before its own lock when it blocks with a deadline, and takes a
//! queue lock with no other lock held to remove its node; `arm` and `disarm` take one queue lock
//! at a time under the timer's lock. No path holds two timer-queue locks, or takes one under a
//! thread's lock or a run queue's lock.

use alloc::sync::Weak;
use core::ptr;

use super::thread::Thread;
use crate::arch::x86_64::percpu;
use crate::object::timer::{self, Timer};

/// What a node's deadline is for.
enum Target {
    /// A thread in `block_on`, alive while the node is linked (see "Thread nodes").
    Thread(*const Thread),
    /// A timer object, held weakly; the node is part of it (see "Timer-object nodes").
    Timer(Weak<Timer>),
}

/// One deadline in a core's [`TimerQueue`]: a waiting thread's, or a timer object's. Its
/// `prev`, `next` and `linked` are only touched under the lock of the queue it was inserted
/// into.
pub struct TimerNode {
    /// Nanoseconds since boot.
    deadline: u64,
    target: Target,
    /// The generation a timer object was armed with (0 for a thread).
    generation: u64,
    /// The core whose queue it was inserted into: written by [`TimerQueue::insert`] (on the
    /// owner's behalf, under that queue's lock) and read afterwards only by the owner (the
    /// waiting thread, or whoever holds the timer's lock).
    cpu: u32,
    /// In its queue (cleared when the tick expires it or its owner takes it out).
    linked: bool,
    prev: *mut TimerNode,
    next: *mut TimerNode,
}

impl TimerNode {
    /// A node for `thread`, waiting until `deadline` (nanoseconds since boot), not yet queued.
    pub fn new(thread: &Thread, deadline: u64) -> TimerNode {
        TimerNode::with_target(Target::Thread(ptr::from_ref(thread)), deadline)
    }

    /// The node of a timer object, which `timer` names: not queued, armed later by [`arm`].
    pub fn for_timer(timer: Weak<Timer>) -> TimerNode {
        TimerNode::with_target(Target::Timer(timer), 0)
    }

    fn with_target(target: Target, deadline: u64) -> TimerNode {
        TimerNode {
            deadline,
            target,
            generation: 0,
            cpu: 0,
            linked: false,
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
        }
    }
}

/// A queued thread's [`TimerNode`], as its wait record keeps it (`WaitState::timer`).
#[derive(Clone, Copy)]
pub struct TimerRef(pub *mut TimerNode);

// SAFETY: a `TimerRef` is only used by the thread whose stack the node is on, to remove the
// node (through `remove`, which takes the right queue's lock).
unsafe impl Send for TimerRef {}

/// A timer object's node the tick took out of its queue: the timer, weakly, and the generation
/// it was armed with. Delivered ([`Fired::deliver`]) once the queue's lock is released.
pub struct Fired {
    timer: Weak<Timer>,
    generation: u64,
}

impl Fired {
    /// Fires the timer if it is still alive and still armed with this generation
    /// (`object::timer::fire`). Takes the timer's lock, then wakes and notifies: call it with
    /// no lock held (interrupt context included).
    pub fn deliver(self) {
        timer::fire(&self.timer, self.generation);
    }
}

/// A core's deadlines: an intrusive doubly linked list of [`TimerNode`]s, sorted by deadline.
/// Lives in an `IrqSpinLock` in the core's `PerCpu`.
pub struct TimerQueue {
    /// The core this queue belongs to (recorded in every node inserted).
    cpu: u32,
    head: *mut TimerNode,
    tail: *mut TimerNode,
    len: usize,
}

// SAFETY: the raw pointers are nodes that their owners keep valid and in place while they are
// linked (see the module docs), and they are only followed under the queue's lock (it lives in
// an `IrqSpinLock`), whichever core holds it.
unsafe impl Send for TimerQueue {}

impl TimerQueue {
    /// The empty queue of core `cpu`.
    pub const fn new(cpu: u32) -> TimerQueue {
        TimerQueue {
            cpu,
            head: ptr::null_mut(),
            tail: ptr::null_mut(),
            len: 0,
        }
    }

    /// Links `node` in deadline order, after any node with the same deadline, walking from the
    /// tail, and records this queue's core in it.
    ///
    /// # Safety
    ///
    /// `node` is valid and not linked, and stays valid and in place until it leaves the queue
    /// ([`TimerQueue::expire`], [`remove`] or [`disarm`]); a thread's node's thread is alive
    /// until then too.
    pub unsafe fn insert(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` is valid and not linked (the caller's contract), so nothing else
        // touches it; every node reached from `tail` is linked here, valid under our lock.
        unsafe {
            assert!(!(*node).linked, "timer: a node queued twice");
            let deadline = (*node).deadline;
            let mut prev = self.tail;
            while !prev.is_null() && (*prev).deadline > deadline {
                prev = (*prev).prev;
            }
            let next = if prev.is_null() {
                self.head
            } else {
                (*prev).next
            };
            (*node).cpu = self.cpu;
            (*node).linked = true;
            (*node).prev = prev;
            (*node).next = next;
            if prev.is_null() {
                self.head = node;
            } else {
                (*prev).next = node;
            }
            if next.is_null() {
                self.tail = node;
            } else {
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
            if next.is_null() {
                self.tail = prev;
            } else {
                (*next).prev = prev;
            }
            (*node).linked = false;
            (*node).prev = ptr::null_mut();
            (*node).next = ptr::null_mut();
        }
        self.len -= 1;
    }

    /// Takes nodes whose deadline is at or before `now` off the head of the queue: calls `f`
    /// with each thread's, still holding the queue's lock (so the thread cannot leave its wait
    /// meanwhile), and stops at the first timer object's, which it returns to be delivered
    /// once the lock is released ([`Fired::deliver`]). `None` once the head's deadline is still
    /// to come (or the queue is empty). For the timer tick: interrupts are off, and `f` must not
    /// allocate or block. Neither does this (copying a `Weak` only counts).
    pub fn expire(&mut self, now: u64, mut f: impl FnMut(&Thread)) -> Option<Fired> {
        while !self.head.is_null() {
            let node = self.head;
            // SAFETY: the head is linked here, so valid under our lock.
            if unsafe { (*node).deadline } > now {
                break;
            }
            // SAFETY: as above.
            unsafe { self.unlink(node) };
            // SAFETY: as above: unlinked just now, under our lock, so still valid.
            match unsafe { &(*node).target } {
                // SAFETY: its thread is alive: it is still inside `block_on`, which it cannot
                // leave without taking this queue's lock, held here (see "Thread nodes").
                Target::Thread(thread) => f(unsafe { &**thread }),
                // SAFETY: a timer node is valid while linked, and was until just now.
                Target::Timer(_) => return Some(unsafe { fired(node) }),
            }
        }
        None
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

    /// Whether `node` is queued here (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn contains(&self, node: *const TimerNode) -> bool {
        let mut at = self.head;
        while !at.is_null() {
            if ptr::eq(at, node) {
                return true;
            }
            // SAFETY: linked here, so valid under our lock.
            at = unsafe { (*at).next };
        }
        false
    }
}

/// What the tick delivers for the timer node `node`.
///
/// # Safety
///
/// `node` is a timer object's node, and valid; the caller holds the lock of the queue it was
/// in, and has just taken it out.
unsafe fn fired(node: *mut TimerNode) -> Fired {
    // SAFETY: the caller's guarantees; the fields are not written while we hold that lock
    // (a re-arm takes the node out under it first).
    match unsafe { &(*node).target } {
        Target::Timer(timer) => Fired {
            timer: timer.clone(),
            // SAFETY: as above.
            generation: unsafe { (*node).generation },
        },
        Target::Thread(_) => unreachable!("timer: a thread's node fired as a timer's"),
    }
}

/// Takes `node` out of the queue it was inserted into (the one of the core it records), if it
/// is still there. Takes that queue's lock.
///
/// # Safety
///
/// `node` is valid, and its `cpu` names a core that is up and is not being written (the
/// caller is the node's owner).
unsafe fn take_out(node: *mut TimerNode) {
    // SAFETY: the caller's guarantees: `cpu` is written by `insert` on the owner's behalf
    // only, so reading just that field races with nothing.
    let cpu = unsafe { (*node).cpu };
    let core = percpu::get(cpu).expect("timer: a node recorded a core that is not up");
    let mut queue = core.timer_queue().lock();
    // SAFETY: `linked` is only written under this lock, which we hold.
    if unsafe { (*node).linked } {
        // SAFETY: it is linked in this queue (it records it) and valid (the caller's contract).
        unsafe { queue.unlink(node) };
    }
}

/// Takes a thread's `node` out of the queue it was inserted into, if it is still there (the
/// tick may have expired it already): the queue of the core it records, whichever core runs
/// this. Takes that queue's lock; the caller holds no thread or run-queue lock.
///
/// # Safety
///
/// `node` was inserted ([`TimerQueue::insert`]) and has not been removed with this function
/// since; the caller is the thread waiting on it (so the node is in place, on its stack).
pub unsafe fn remove(node: *mut TimerNode) {
    // SAFETY: the caller's guarantees: it owns the node, which was inserted (so its `cpu`
    // names a core that is up).
    unsafe { take_out(node) };
}

/// Takes a timer object's `node` out of the queue it was last inserted into, if it is still
/// there (the tick may have taken it out already). Takes that queue's lock. A node never
/// armed records core 0, which is always up, and is not linked.
///
/// # Safety
///
/// `node` was made by [`TimerNode::for_timer`] and is valid. Every [`arm`] and `disarm` of it
/// is serialised: the caller holds its timer's lock, or is the timer's `Drop`. The caller
/// holds no timer-queue, thread or run-queue lock.
pub unsafe fn disarm(node: *mut TimerNode) {
    // SAFETY: the caller's guarantees: only `arm` writes `cpu`, under the same serialisation.
    unsafe { take_out(node) };
}

/// Arms a timer object's `node` for `deadline` with `generation`: inserts it into the running
/// core's queue.
///
/// # Safety
///
/// As for [`disarm`], and `node` is not linked ([`disarm`]ed under the same serialisation),
/// and stays valid until it is disarmed again (the timer's `Drop` disarms it). Interrupts are
/// off, so the running core does not change.
pub unsafe fn arm(node: *mut TimerNode, deadline: u64, generation: u64) {
    // SAFETY: the caller's guarantees: unlinked, so no queue reaches these fields, and every
    // arm is serialised.
    unsafe {
        (*node).deadline = deadline;
        (*node).generation = generation;
    }
    let mut queue = percpu::current().timer_queue().lock();
    // SAFETY: valid, not linked, and valid until disarmed (the caller's contract).
    unsafe { queue.insert(node) };
}

/// The core whose queue a timer object's `node` is in, if it is queued (ktest builds).
///
/// # Safety
///
/// As for [`disarm`].
#[cfg(feature = "ktest")]
pub unsafe fn queued_on(node: *mut TimerNode) -> Option<u32> {
    // SAFETY: the caller's guarantees, as in `take_out`.
    let cpu = unsafe { (*node).cpu };
    let core = percpu::get(cpu).expect("timer: a node recorded a core that is not up");
    let _queue = core.timer_queue().lock();
    // SAFETY: `linked` is only written under this lock, which we hold.
    unsafe { (*node).linked }.then_some(cpu)
}

/// Takes a timer object's `node` out of its queue as the tick would on its deadline (ktest
/// builds): what the tick would deliver, or `None` if it is not queued.
///
/// # Safety
///
/// As for [`disarm`].
#[cfg(feature = "ktest")]
pub unsafe fn take_as_tick(node: *mut TimerNode) -> Option<Fired> {
    // SAFETY: the caller's guarantees, as in `take_out`.
    let cpu = unsafe { (*node).cpu };
    let core = percpu::get(cpu).expect("timer: a node recorded a core that is not up");
    let mut queue = core.timer_queue().lock();
    // SAFETY: `linked` is only written under this lock, which we hold; once linked here, the
    // node is ours to unlink, and a timer's.
    unsafe {
        if !(*node).linked {
            return None;
        }
        queue.unlink(node);
        Some(fired(node))
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use x86_64::instructions::interrupts;

    use super::{TimerNode, TimerQueue};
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

    ktest!(insert_keeps_deadline_order, {
        // Deadlines later, earlier, equal and in between, inserted from the tail: the queue
        // stays sorted, equal deadlines in the order they came, and both directions agree.
        let deadlines = [50, 60, 60, 10, 70, 60, 5, 5, 65, 100, 1, 60];
        let mut nodes: Vec<TimerNode> = deadlines
            .iter()
            .map(|_| TimerNode::for_timer(alloc::sync::Weak::new()))
            .collect();
        let mut queue = TimerQueue::new(99);
        for (i, (node, &d)) in nodes.iter_mut().zip(&deadlines).enumerate() {
            node.deadline = d;
            node.generation = i as u64;
            // SAFETY: new and not linked; `nodes` is not touched again until the queue is
            // emptied below, and never reallocated.
            unsafe { queue.insert(node) };
        }
        assert_eq!(queue.len(), deadlines.len());
        let mut sorted: Vec<(u64, u64)> = deadlines
            .iter()
            .enumerate()
            .map(|(i, &d)| (d, i as u64))
            .collect();
        sorted.sort();
        // Backwards from the tail matches forwards from the head.
        let mut back = Vec::new();
        let mut at = queue.tail;
        while !at.is_null() {
            // SAFETY: linked in `queue`, which only this thread uses.
            unsafe {
                back.push(((*at).deadline, (*at).generation));
                at = (*at).prev;
            }
        }
        back.reverse();
        assert_eq!(back, sorted);
        // Expiring up to 60 takes the head in order, and leaves the rest linked both ways.
        let mut taken = Vec::new();
        while let Some(fired) = queue.expire(60, |_| unreachable!("no thread nodes")) {
            taken.push(fired.generation);
        }
        let upto: Vec<u64> = sorted
            .iter()
            .filter(|&&(d, _)| d <= 60)
            .map(|&(_, i)| i)
            .collect();
        assert_eq!(taken, upto);
        assert_eq!(queue.len(), deadlines.len() - upto.len());
        // SAFETY: the tail is linked; this thread alone uses the queue.
        assert_eq!(unsafe { (*queue.tail).deadline }, 100);
        // A later deadline goes after the tail.
        let mut last = TimerNode::for_timer(alloc::sync::Weak::new());
        last.deadline = 1000;
        // SAFETY: as above.
        unsafe { queue.insert(&mut last) };
        assert!(core::ptr::eq(queue.tail, &last));
        while queue
            .expire(u64::MAX, |_| unreachable!("no thread nodes"))
            .is_some()
        {}
        assert!(queue.is_empty() && queue.tail.is_null());
        drop(nodes);
    });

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
