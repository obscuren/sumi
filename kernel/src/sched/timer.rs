//! Per-core timer queues: the deadlines of threads blocked in `block_on`, and of armed timer
//! objects (`object::timer`).
//!
//! Each core has a [`TimerQueue`] in its `PerCpu`, holding the [`TimerNode`]s queued *on that
//! core* in a binary min-heap, ordered by deadline (earliest first; equal deadlines in the order
//! they came). The timer tick only looks at the root ([`TimerQueue::peek_deadline`]): if its
//! deadline has passed, it kicks the core's deferred-work thread (`sched::deferred`), which
//! takes the due nodes off in batches of at most [`DEFERRED_BATCH`] ([`TimerQueue::take_due`]).
//! So a tick costs the same however many deadlines wait, and nothing ever walks a list of all
//! of them.
//!
//! The heap is *intrusive*: each node links to its parent and its two children, and the queue
//! holds only the root and the count. It is a complete binary tree: position `k` (1-based) is
//! reached from the root by the bits of `k` below its top bit (0 left, 1 right). Inserting a
//! node ([`TimerQueue::insert`]) links it at position `len + 1` and sifts it up; removing one
//! (`TimerQueue::remove_node`), wherever it is, moves the node at position `len` into its
//! place and sifts that up or down. Both take O(log n) link steps, so no deadline makes
//! another one's insert or removal walk past the rest with interrupts off. A node is moved by
//! relinking (swapping its links with its neighbour's), never by copying, since its owner holds
//! a pointer to it: the node pointer is a timer's O(1) place in the heap, and neither
//! `block_on` nor the deferred-work thread ever allocates or fails (an array heap would have to
//! grow).
//!
//! # Thread nodes
//!
//! A thread's node lives in its `block_on` frame, on its kernel stack, and the thread's wait
//! record (`WaitState::timer`) points at it: queueing allocates nothing, so blocking cannot
//! fail. The node records the core whose queue it is in, so the thread can take it out of that
//! queue from whichever core it runs on once woken ([`remove`]): a thread woken early may be
//! picked up by another core.
//!
//! A thread's node is linked only while its thread is inside `block_on`. It is inserted as the
//! thread blocks, and leaves its queue either through the deferred-work thread taking it as due
//! or through the thread itself, under that queue's lock, before `block_on` returns. So under a
//! queue's lock every thread node in it is valid and in place, and its thread is alive (its own
//! reference lasts until it is reaped, which needs it to have left `block_on` and exited). The
//! deferred-work thread wakes a due thread under the queue's lock, so the thread cannot leave
//! its wait meanwhile.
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
//! The deferred-work thread takes a due timer node out under the queue's lock, unlinking it and
//! copying its `Weak` and generation ([`Fired`]); then, with the lock released and interrupts
//! on, it delivers the fire ([`Fired::deliver`], `object::timer::fire`), which upgrades the
//! timer, asserts its signal if the generation still matches, wakes its waiters and posts its
//! observations. A re-arm or cancel bumps the generation, so a fire that raced it (taken out of
//! the queue just before) does nothing.
//!
//! # Locks
//!
//! A timer queue's lock sits between waiter lists and threads' own locks (the full order is in
//! `sched`'s "Locks"):
//! waiter lists → a core's timer queue → a thread's own lock → a core's run queue,
//! with one side chain: a timer object's own lock → a core's timer queue.
//! The tick takes its own core's queue lock only to look at the root, and releases it before it
//! kicks the deferred-work thread. That thread wakes due threads while holding the queue's lock
//! (taking each thread's lock, then a run queue's), and delivers a timer's fire with no lock
//! held; `block_on` takes its core's queue lock before its own lock when it blocks with a
//! deadline, and takes a queue lock with no other lock held to remove its node; `arm` and
//! `disarm` take one queue lock at a time under the timer's lock. No path holds two timer-queue
//! locks, or takes one under a thread's lock or a run queue's lock.

use alloc::sync::Weak;
use core::ptr;

use super::deferred::DEFERRED_BATCH;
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
/// `seq`, `linked`, `parent`, `left` and `right` are only touched under the lock of the queue
/// it was inserted into.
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
    /// Its arrival in its queue (from [`TimerQueue::insert`]): of two equal deadlines, the
    /// lower `seq` leaves first.
    seq: u64,
    /// In its queue (cleared when the deferred-work thread takes it as due or its owner takes it
    /// out).
    linked: bool,
    /// Its parent in the heap (null at the root), and its children (null where there is none).
    parent: *mut TimerNode,
    left: *mut TimerNode,
    right: *mut TimerNode,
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
            seq: 0,
            linked: false,
            parent: ptr::null_mut(),
            left: ptr::null_mut(),
            right: ptr::null_mut(),
        }
    }
}

/// A queued thread's [`TimerNode`], as its wait record keeps it (`WaitState::timer`).
#[derive(Clone, Copy)]
pub struct TimerRef(pub *mut TimerNode);

// SAFETY: a `TimerRef` is only used by the thread whose stack the node is on, to remove the
// node (through `remove`, which takes the right queue's lock).
unsafe impl Send for TimerRef {}

/// A timer object's node the deferred-work thread took out of its queue as due: the timer,
/// weakly, and the generation it was armed with. Delivered ([`Fired::deliver`]) once the
/// queue's lock is released.
pub struct Fired {
    timer: Weak<Timer>,
    generation: u64,
}

impl Fired {
    /// Fires the timer if it is still alive and still armed with this generation
    /// (`object::timer::fire`). Takes the timer's lock, then wakes and notifies: call it in
    /// thread context (the deferred-work thread), with no lock held and interrupts on.
    pub fn deliver(self) {
        #[cfg(feature = "ktest")]
        super::tick_trace::note(super::tick_trace::Did::Fire);
        timer::fire(&self.timer, self.generation);
    }
}

/// Counts one link step of [`TimerQueue::insert`] or `TimerQueue::remove_node` (one per link
/// followed down to a position, and one per sift) as a step of the interrupts-off budget
/// (`sched::budget`, ktest builds; nothing otherwise).
#[inline(always)]
fn heap_step() {
    #[cfg(feature = "ktest")]
    super::budget::step();
}

/// Whether `a` leaves before `b`: the earlier deadline, or on equal deadlines the earlier
/// arrival.
///
/// # Safety
///
/// Both are valid, and their `deadline` and `seq` are not being written (they are linked in a
/// queue whose lock the caller holds).
unsafe fn less(a: *const TimerNode, b: *const TimerNode) -> bool {
    // SAFETY: the caller's guarantees.
    unsafe { ((*a).deadline, (*a).seq) < ((*b).deadline, (*b).seq) }
}

/// A core's deadlines: an intrusive binary min-heap of [`TimerNode`]s, by deadline then
/// arrival (see the module docs). Lives in an `IrqSpinLock` in the core's `PerCpu`.
pub struct TimerQueue {
    /// The core this queue belongs to (recorded in every node inserted).
    cpu: u32,
    /// The earliest node (null when empty).
    root: *mut TimerNode,
    len: usize,
    /// The `seq` the next node inserted gets.
    next_seq: u64,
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
            root: ptr::null_mut(),
            len: 0,
            next_seq: 0,
        }
    }

    /// The earliest deadline queued, if any: all the tick looks at.
    pub fn peek_deadline(&self) -> Option<u64> {
        // SAFETY: the root is linked here, so valid under our lock.
        (!self.root.is_null()).then(|| unsafe { (*self.root).deadline })
    }

    /// The node at position `k` (1-based, at most `len`): from the root, the bits of `k` below
    /// its top bit, highest first, pick the left (0) or right (1) child. One link step per
    /// level.
    ///
    /// Panics unless `1 <= k <= len`: past that the walk would follow null links. Checked in
    /// every build, a compare next to the walk.
    fn at(&self, k: usize) -> *mut TimerNode {
        assert!(
            k >= 1 && k <= self.len,
            "timer: heap position {k} of {}",
            self.len
        );
        let mut node = self.root;
        for bit in (0..k.ilog2()).rev() {
            heap_step();
            // SAFETY: positions up to `len` all hold a node (the tree is complete), and every
            // node on the way to one is linked here, so valid under our lock.
            node = unsafe {
                if (k >> bit) & 1 == 0 {
                    (*node).left
                } else {
                    (*node).right
                }
            };
        }
        node
    }

    /// Links `node` in at position `len + 1`, sifts it up into deadline-then-arrival order,
    /// and records this queue's core in it. O(log n) link steps.
    ///
    /// # Safety
    ///
    /// `node` is valid and not linked, and stays valid and in place until it leaves the queue
    /// ([`TimerQueue::take_due`], [`remove`] or [`disarm`]); a thread's node's thread is alive
    /// until then too.
    pub unsafe fn insert(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` is valid and not linked (the caller's contract), so nothing else
        // touches it; every node reached from the root is linked here, valid under our lock.
        unsafe {
            assert!(!(*node).linked, "timer: a node queued twice");
            (*node).cpu = self.cpu;
            (*node).linked = true;
            (*node).seq = self.next_seq;
            self.next_seq += 1;
            (*node).left = ptr::null_mut();
            (*node).right = ptr::null_mut();
            let k = self.len + 1;
            if k == 1 {
                (*node).parent = ptr::null_mut();
                self.root = node;
            } else {
                let parent = self.at(k / 2);
                (*node).parent = parent;
                if k.is_multiple_of(2) {
                    (*parent).left = node;
                } else {
                    (*parent).right = node;
                }
            }
            self.len = k;
            self.sift_up(node);
        }
    }

    /// Takes `node` out of this queue, wherever it is in the heap: the node at position `len`
    /// takes its place and sifts up or down. O(log n) link steps.
    ///
    /// # Safety
    ///
    /// `node` is linked here (so valid, under our lock).
    unsafe fn remove_node(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` and every node reached from the root are linked here: valid under
        // our lock.
        unsafe {
            let last = self.at(self.len);
            // Detach the last position (possibly `node` itself, or one of its children).
            let up = (*last).parent;
            if up.is_null() {
                self.root = ptr::null_mut();
            } else if ptr::eq((*up).left, last) {
                (*up).left = ptr::null_mut();
            } else {
                (*up).right = ptr::null_mut();
            }
            self.len -= 1;
            if !ptr::eq(last, node) {
                // `last` takes `node`'s links, read after the detaching above so that it never
                // becomes its own child.
                let (parent, left, right) = ((*node).parent, (*node).left, (*node).right);
                (*last).parent = parent;
                (*last).left = left;
                (*last).right = right;
                self.replace_child(parent, node, last);
                if !left.is_null() {
                    (*left).parent = last;
                }
                if !right.is_null() {
                    (*right).parent = last;
                }
                if !parent.is_null() && less(last, parent) {
                    self.sift_up(last);
                } else {
                    self.sift_down(last);
                }
            }
            (*node).linked = false;
            (*node).parent = ptr::null_mut();
            (*node).left = ptr::null_mut();
            (*node).right = ptr::null_mut();
        }
    }

    /// Points `parent`'s link to `old` (or the root, if `parent` is null) at `new` instead.
    ///
    /// # Safety
    ///
    /// `parent` is null or linked here, and is `old`'s parent.
    unsafe fn replace_child(
        &mut self,
        parent: *mut TimerNode,
        old: *mut TimerNode,
        new: *mut TimerNode,
    ) {
        if parent.is_null() {
            self.root = new;
            return;
        }
        // SAFETY: linked here (the caller's contract), so valid under our lock.
        unsafe {
            if ptr::eq((*parent).left, old) {
                (*parent).left = new;
            } else {
                (*parent).right = new;
            }
        }
    }

    /// Swaps `node` with its parent by relinking the two and their neighbours: `node` takes
    /// its parent's place, and the parent `node`'s. One link step.
    ///
    /// # Safety
    ///
    /// `node` is linked here and has a parent.
    unsafe fn swap_with_parent(&mut self, node: *mut TimerNode) {
        heap_step();
        // SAFETY: `node`, its parent, grandparent, children and sibling are all null or
        // linked here, so valid under our lock.
        unsafe {
            let parent = (*node).parent;
            let (left, right) = ((*node).left, (*node).right);
            let grand = (*parent).parent;
            self.replace_child(grand, parent, node);
            (*node).parent = grand;
            if ptr::eq((*parent).left, node) {
                let sibling = (*parent).right;
                (*node).left = parent;
                (*node).right = sibling;
                if !sibling.is_null() {
                    (*sibling).parent = node;
                }
            } else {
                let sibling = (*parent).left;
                (*node).left = sibling;
                (*node).right = parent;
                // A right child always has a left sibling (the tree is complete).
                (*sibling).parent = node;
            }
            (*parent).parent = node;
            (*parent).left = left;
            (*parent).right = right;
            if !left.is_null() {
                (*left).parent = parent;
            }
            if !right.is_null() {
                (*right).parent = parent;
            }
        }
    }

    /// Moves `node` up while it leaves before its parent.
    ///
    /// # Safety
    ///
    /// `node` is linked here.
    unsafe fn sift_up(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` and its parents are linked here, so valid under our lock.
        unsafe {
            while !(*node).parent.is_null() && less(node, (*node).parent) {
                self.swap_with_parent(node);
            }
        }
    }

    /// Moves `node` down while a child leaves before it, swapping it with the earlier child.
    ///
    /// # Safety
    ///
    /// `node` is linked here.
    unsafe fn sift_down(&mut self, node: *mut TimerNode) {
        // SAFETY: `node` and its children are linked here, so valid under our lock.
        unsafe {
            loop {
                let (left, right) = ((*node).left, (*node).right);
                // The tree is complete: no left child, no children.
                if left.is_null() {
                    break;
                }
                let child = if !right.is_null() && less(right, left) {
                    right
                } else {
                    left
                };
                if !less(child, node) {
                    break;
                }
                self.swap_with_parent(child);
            }
        }
    }

    /// Takes up to [`DEFERRED_BATCH`] nodes whose deadline is at or before `now` off the root of
    /// the heap, earliest first: calls `wake` with each thread's, still holding the queue's lock
    /// (so the thread cannot leave its wait meanwhile), and copies each timer object's into the
    /// next free slot of `fired`, to be delivered once the lock is released
    /// ([`Fired::deliver`]). Returns whether more nodes are due (the batch ended full with the
    /// root still due). For the deferred-work thread, under the queue's lock (interrupts off):
    /// `wake` must not allocate or block, and neither does this (copying a `Weak` only counts).
    /// `fired` starts empty; thread and timer nodes both count towards the batch.
    pub fn take_due(
        &mut self,
        now: u64,
        mut wake: impl FnMut(&Thread),
        fired: &mut [Option<Fired>; DEFERRED_BATCH],
    ) -> bool {
        let mut taken = 0;
        let mut timers = 0;
        while !self.root.is_null() {
            #[cfg(feature = "ktest")]
            super::budget::step();
            let node = self.root;
            // SAFETY: the root is linked here, so valid under our lock.
            if unsafe { (*node).deadline } > now {
                return false;
            }
            if taken == DEFERRED_BATCH {
                return true;
            }
            // SAFETY: as above.
            unsafe { self.remove_node(node) };
            taken += 1;
            // SAFETY: as above: unlinked just now, under our lock, so still valid.
            match unsafe { &(*node).target } {
                // SAFETY: its thread is alive: it is still inside `block_on`, which it cannot
                // leave without taking this queue's lock, held here (see "Thread nodes").
                Target::Thread(thread) => wake(unsafe { &**thread }),
                Target::Timer(_) => {
                    debug_assert!(fired[timers].is_none(), "timer: `fired` was not empty");
                    // SAFETY: a timer node is valid while linked, and was until just now.
                    fired[timers] = Some(unsafe { fired_from(node) });
                    timers += 1;
                }
            }
        }
        false
    }

    /// How many nodes are queued.
    #[cfg(feature = "ktest")]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no node is queued.
    #[cfg(feature = "ktest")]
    pub fn is_empty(&self) -> bool {
        self.root.is_null()
    }

    /// Whether `node` is queued here (ktest builds): looks at every position, so it never
    /// follows `node`'s own links, which another queue's lock may guard.
    #[cfg(feature = "ktest")]
    pub fn contains(&self, node: *const TimerNode) -> bool {
        (1..=self.len).any(|k| ptr::eq(self.at(k), node))
    }
}

/// What the deferred-work thread delivers for the timer node `node`.
///
/// # Safety
///
/// `node` is a timer object's node, and valid; the caller holds the lock of the queue it was
/// in, and has just taken it out.
unsafe fn fired_from(node: *mut TimerNode) -> Fired {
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
        unsafe { queue.remove_node(node) };
    }
}

/// Takes a thread's `node` out of the queue it was inserted into, if it is still there (the
/// deferred-work thread may have taken it as due already): the queue of the core it records,
/// whichever core runs this. Takes that queue's lock; the caller holds no thread or run-queue lock.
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

/// Takes a timer object's `node` out of the queue it was last inserted into, if it is still there
/// (the deferred-work thread may have taken it out already). Takes that queue's lock. A node never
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

/// Takes a timer object's `node` out of its queue as the deferred-work thread would once it is
/// due (ktest builds): what that thread would deliver, or `None` if it is not queued.
///
/// # Safety
///
/// As for [`disarm`].
#[cfg(feature = "ktest")]
pub unsafe fn take_as_due(node: *mut TimerNode) -> Option<Fired> {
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
        queue.remove_node(node);
        Some(fired_from(node))
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::{Arc, Weak};
    use alloc::vec::Vec;
    use core::ptr;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use x86_64::instructions::interrupts;

    use super::{DEFERRED_BATCH, TimerNode, TimerQueue, less};
    use crate::arch::x86_64::percpu;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::wait::WaiterList;
    use crate::sched::budget;
    use crate::sched::{
        ExitStatus, Thread, ThreadId, ThreadState, Wake, block_on, exit, join, occupy_other_cores,
        sleep, spawn_kernel, spawn_kernel_on, this_core, thread_state, tick, yield_now,
    };
    use crate::time;

    /// The far waiters of `timer_queue_no_scan` wait on this list until this deadline.
    static FAR: WaiterList = WaiterList::new();
    static FAR_DEADLINE: AtomicU64 = AtomicU64::new(0);
    /// The deadline of the thread whose due tick `timer_queue_no_scan` times.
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
    /// `timer_queue_no_scan`) that finds the deadline of one thread that blocked on `here`
    /// passed, and so kicks the core's deferred-work thread, which wakes it: the least of five.
    /// The core's tick hook must be paused (the test calls `tick` itself).
    fn due_tick_cycles(here: u32) -> u64 {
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
            // The deferred-work thread wakes it (this thread blocks, so it runs here).
            assert_eq!(join(id), ExitStatus::Exited(0));
            best = best.min(cycles);
        }
        best
    }

    ktest!(timer_queue_no_scan, {
        // Everything runs, and blocks, on this core (ruling 6): the others are kept busy, so
        // none goes idle to take a waiter, and nothing here outranks what they run. Only the
        // test's own `tick()` calls look at this core's deadlines, so the tick it times is the
        // one that finds the deadline passed.
        let occupied = occupy_other_cores();
        let here = occupied.core();
        let paused = time::pause_tick_hook_here();
        assert_eq!(paused.core(), here);
        let alone = due_tick_cycles(here);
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
        let crowded = due_tick_cycles(here);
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
        kinfo!(tag: "timer", "a due tick: {alone} cycles alone, {crowded} with 200 timed waiters (TSC step {step})");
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

    /// One [`TimerQueue::take_due`] at `now` of a queue of timer nodes only, as the
    /// deferred-work thread takes a batch: the generations of the fires it took, in order, and
    /// whether more are due. Checks the batch bound: at most [`DEFERRED_BATCH`], and a full
    /// batch whenever more are due.
    fn take_batch(queue: &mut TimerQueue, now: u64) -> (Vec<u64>, bool) {
        let mut fired = [const { None }; DEFERRED_BATCH];
        let more = queue.take_due(now, |_| unreachable!("no thread nodes"), &mut fired);
        let taken: Vec<u64> = fired.into_iter().flatten().map(|f| f.generation).collect();
        assert!(taken.len() <= DEFERRED_BATCH);
        assert!(
            !more || taken.len() == DEFERRED_BATCH,
            "a short batch left due nodes"
        );
        (taken, more)
    }

    ktest!(insert_keeps_deadline_order, {
        // Deadlines later, earlier, equal and in between: the heap keeps its shape and order,
        // and the nodes leave by deadline, equal deadlines in the order they came.
        let deadlines = [50, 60, 60, 10, 70, 60, 5, 5, 65, 100, 1, 60];
        let mut nodes: Vec<TimerNode> = deadlines
            .iter()
            .map(|_| TimerNode::for_timer(Weak::new()))
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(99);
        for (i, &d) in deadlines.iter().enumerate() {
            // SAFETY: new and not linked; `nodes` is not touched again until the queue is
            // emptied below, and never reallocated, so `base` stays valid.
            unsafe {
                let node = base.add(i);
                (*node).deadline = d;
                (*node).generation = i as u64;
                queue.insert(node);
            }
            check_heap(&queue);
        }
        assert_eq!(queue.len(), deadlines.len());
        let mut sorted: Vec<(u64, u64)> = deadlines
            .iter()
            .enumerate()
            .map(|(i, &d)| (d, i as u64))
            .collect();
        sorted.sort();
        // Taking what is due at 60 takes the earliest in order, and leaves the rest in shape.
        let mut taken = Vec::new();
        loop {
            let (batch, more) = take_batch(&mut queue, 60);
            taken.extend(batch);
            check_heap(&queue);
            if !more {
                break;
            }
        }
        let upto: Vec<u64> = sorted
            .iter()
            .filter(|&&(d, _)| d <= 60)
            .map(|&(_, i)| i)
            .collect();
        assert_eq!(taken, upto);
        assert_eq!(queue.len(), deadlines.len() - upto.len());
        assert_eq!(queue.peek_deadline(), Some(65));
        // A later deadline than every queued one leaves last.
        let mut last = TimerNode::for_timer(Weak::new());
        last.deadline = 1000;
        last.generation = 1000;
        // SAFETY: as above; `last` stays in this frame until the queue is emptied.
        unsafe { queue.insert(&mut last) };
        check_heap(&queue);
        let mut rest = Vec::new();
        loop {
            let (batch, more) = take_batch(&mut queue, u64::MAX);
            rest.extend(batch);
            if !more {
                break;
            }
        }
        assert_eq!(rest.last(), Some(&1000));
        assert!(queue.is_empty() && queue.root.is_null() && queue.peek_deadline().is_none());
        drop(nodes);
    });

    /// The entry of the threads `heap_orders_by_deadline_then_arrival` makes, which are never
    /// started.
    extern "C" fn never_runs(_: usize) -> ! {
        unreachable!("timer: a test thread that is never started ran")
    }

    /// Checks `queue`'s shape: each node's parent link points back at its parent, no node
    /// comes before its parent (by deadline, then arrival), position `k` holds a node for
    /// every `k` up to `len` and for none past it (so the tree is complete), and every node is
    /// marked linked on the queue's core.
    fn check_heap(queue: &TimerQueue) {
        /// The nodes below and at `node`, which is at position `k` under `parent`.
        ///
        /// # Safety
        ///
        /// `node` is null or linked in `queue`, which only this thread uses.
        unsafe fn walk(
            queue: &TimerQueue,
            node: *mut TimerNode,
            parent: *mut TimerNode,
            k: usize,
        ) -> usize {
            if node.is_null() {
                assert!(
                    k > queue.len,
                    "timer: no node at position {k} of {}",
                    queue.len
                );
                return 0;
            }
            assert!(
                k <= queue.len,
                "timer: a node at position {k} of {}",
                queue.len
            );
            // SAFETY: linked in `queue` (the caller's contract), as are its children.
            unsafe {
                assert!(
                    ptr::eq((*node).parent, parent),
                    "timer: a parent link is wrong"
                );
                assert!((*node).linked && (*node).cpu == queue.cpu);
                assert!(
                    parent.is_null() || !less(node, parent),
                    "timer: a node comes before its parent"
                );
                1 + walk(queue, (*node).left, node, 2 * k)
                    + walk(queue, (*node).right, node, 2 * k + 1)
            }
        }
        // SAFETY: the root is null or linked in `queue`.
        let count = unsafe { walk(queue, queue.root, ptr::null_mut(), 1) };
        assert_eq!(count, queue.len, "timer: the heap lost or gained a node");
    }

    /// The next number of a xorshift64 generator.
    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    ktest!(heap_orders_by_deadline_then_arrival, {
        let deadlines = [50, 10, 30, 10, 20];
        let threads: Vec<Arc<Thread>> = deadlines
            .iter()
            .map(|_| Thread::new("heap", never_runs, 0, 0).expect("a kernel stack"))
            .collect();
        let mut nodes: Vec<TimerNode> = threads
            .iter()
            .zip(&deadlines)
            .map(|(t, &d)| TimerNode::new(t, d))
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(0);
        for i in 0..nodes.len() {
            // SAFETY: new and not linked; `nodes` is not touched until the queue is empty,
            // and its threads outlive it.
            unsafe { queue.insert(base.add(i)) };
            check_heap(&queue);
        }
        assert_eq!(queue.peek_deadline(), Some(10));
        let mut order = Vec::new();
        let mut fired = [const { None }; DEFERRED_BATCH];
        assert!(!queue.take_due(u64::MAX, |t| order.push(t.id), &mut fired));
        assert!(
            fired.iter().all(Option::is_none),
            "a thread node fired as a timer's"
        );
        let want: Vec<ThreadId> = [1, 3, 4, 2, 0].iter().map(|&i| threads[i].id).collect();
        assert_eq!(order, want, "not by deadline, then arrival");
        assert!(queue.is_empty() && queue.peek_deadline().is_none());
        drop(nodes);
        drop(threads);
    });

    ktest!(heap_removes_any_node, {
        const N: u64 = 64;
        let mut nodes: Vec<TimerNode> = (0..N)
            .map(|i| {
                let mut node = TimerNode::for_timer(Weak::new());
                node.deadline = i * 7 % N;
                node.generation = i;
                node
            })
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(0);
        for i in 0..N as usize {
            // SAFETY: new and not linked; `nodes` is not touched until the queue is empty.
            unsafe { queue.insert(base.add(i)) };
            assert_eq!(queue.len(), i + 1);
        }
        check_heap(&queue);
        let mut left = N as usize;
        for i in (0..N as usize).step_by(3) {
            // SAFETY: linked in `queue` (inserted above, not removed since).
            unsafe {
                queue.remove_node(base.add(i));
                assert!(!(*base.add(i)).linked);
            }
            left -= 1;
            assert_eq!(queue.len(), left);
            check_heap(&queue);
        }
        let mut out = Vec::new();
        loop {
            let (batch, more) = take_batch(&mut queue, u64::MAX);
            out.extend(batch.iter().map(|g| g * 7 % N));
            left -= batch.len();
            assert_eq!(queue.len(), left);
            check_heap(&queue);
            if !more {
                break;
            }
        }
        // The deadlines are distinct (7 and 64 are coprime): the rest come out sorted.
        let want: Vec<u64> = {
            let mut want: Vec<u64> = (0..N).filter(|i| i % 3 != 0).map(|i| i * 7 % N).collect();
            want.sort();
            want
        };
        assert_eq!(out, want);
        assert!(queue.is_empty());
        drop(nodes);
    });

    ktest!(heap_remove_sifts_the_last_node_up, {
        // Positions 1 to 6 hold 0; 100, 10; 101, 102, 11. Removing 101 (position 4, under
        // 100) moves the last node, 11 (from under 10, the other subtree), into its place,
        // where it comes before its new parent: `remove_node` must sift it up, past 100 to
        // position 2. Sifting it down instead would leave 11 under 100.
        let deadlines = [0, 100, 10, 101, 102, 11];
        let mut nodes: Vec<TimerNode> = deadlines
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                let mut node = TimerNode::for_timer(Weak::new());
                node.deadline = d;
                node.generation = i as u64;
                node
            })
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(0);
        for i in 0..nodes.len() {
            // SAFETY: new and not linked; `nodes` is not touched until the queue is empty.
            unsafe { queue.insert(base.add(i)) };
        }
        check_heap(&queue);
        // SAFETY: positions up to `len` are linked in `queue`.
        let at = |queue: &TimerQueue, k: usize| unsafe { (*queue.at(k)).deadline };
        let laid_out: Vec<u64> = (1..=deadlines.len()).map(|k| at(&queue, k)).collect();
        assert_eq!(
            laid_out, deadlines,
            "the heap is not laid out as the test needs"
        );
        // SAFETY: linked in `queue` (inserted above, not removed since).
        unsafe { queue.remove_node(base.add(3)) };
        check_heap(&queue);
        assert_eq!(at(&queue, 2), 11, "the moved node was not sifted up");
        assert_eq!(at(&queue, 4), 100, "its old parent did not move down");
        while take_batch(&mut queue, u64::MAX).1 {}
        assert!(queue.is_empty());
        drop(nodes);
    });

    ktest!(heap_random_ops_match_a_model, {
        const POOL: usize = 128;
        const OPS: usize = 10_000;
        let mut nodes: Vec<TimerNode> = (0..POOL)
            .map(|i| {
                let mut node = TimerNode::for_timer(Weak::new());
                node.generation = i as u64;
                node
            })
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(0);
        // The queued nodes as (deadline, seq, index into `nodes`), sorted; and the free ones.
        let mut model: Vec<(u64, u64, usize)> = Vec::new();
        let mut free: Vec<usize> = (0..POOL).collect();
        let mut rng = 0x2545_f491_4f6c_dd1d_u64;
        let (mut inserted, mut removed, mut popped) = (0, 0, 0);
        for op in 0..OPS {
            let r = xorshift(&mut rng);
            // Grows for a thousand operations, then shrinks for a thousand, and so on.
            let insert = if (op / 1000) % 2 == 0 {
                !r.is_multiple_of(3)
            } else {
                r.is_multiple_of(3)
            };
            if insert && !free.is_empty() {
                let i = free.swap_remove(xorshift(&mut rng) as usize % free.len());
                // Few distinct deadlines, so equal ones are common.
                let deadline = xorshift(&mut rng) % 64;
                let node = base.wrapping_add(i);
                // SAFETY: free, so not linked; `nodes` is not touched until the end.
                let seq = unsafe {
                    (*node).deadline = deadline;
                    queue.insert(node);
                    (*node).seq
                };
                let at = model.partition_point(|&(d, s, _)| (d, s) < (deadline, seq));
                model.insert(at, (deadline, seq, i));
                inserted += 1;
            } else if !insert && !model.is_empty() && r & 8 == 0 {
                let (_, _, i) = model.remove(xorshift(&mut rng) as usize % model.len());
                // SAFETY: in the model, so linked in `queue`.
                unsafe { queue.remove_node(base.wrapping_add(i)) };
                free.push(i);
                removed += 1;
            } else if !insert && !model.is_empty() {
                // Everything due at the earliest deadline, oldest first, a batch at most.
                let earliest = model[0].0;
                let (batch, more) = take_batch(&mut queue, earliest);
                let due = model.iter().take_while(|&&(d, _, _)| d == earliest).count();
                assert_eq!(batch.len(), due.min(DEFERRED_BATCH), "a wrong batch size");
                assert_eq!(more, due > DEFERRED_BATCH, "a wrong `more`");
                for g in batch {
                    let (_, _, i) = model.remove(0);
                    assert_eq!(g, i as u64, "popped the wrong node");
                    free.push(i);
                    popped += 1;
                }
            }
            assert_eq!(queue.peek_deadline(), model.first().map(|&(d, _, _)| d));
            assert_eq!(queue.len(), model.len());
            check_heap(&queue);
        }
        kinfo!(tag: "timer", "heap model: {inserted} inserts, {removed} removes, {popped} pops");
        assert!(inserted > 1000 && removed > 1000 && popped > 1000);
        while take_batch(&mut queue, u64::MAX).1 {}
        drop(nodes);
    });

    ktest!(heap_insert_is_logarithmic, {
        const N: usize = 4096;
        // 4096 = 2^12: a node at the bottom is 12 links below the root.
        const BOUND: u64 = 2 * 13;
        let mut nodes: Vec<TimerNode> = (0..=N)
            .map(|i| {
                let mut node = TimerNode::for_timer(Weak::new());
                node.deadline = 1000 + i as u64;
                node
            })
            .collect();
        let base = nodes.as_mut_ptr();
        let mut queue = TimerQueue::new(0);
        for i in 0..N {
            // SAFETY: new and not linked; `nodes` is not touched until the queue is empty.
            unsafe { queue.insert(base.add(i)) };
        }
        check_heap(&queue);
        // SAFETY: in bounds (the last of `nodes`), not yet linked.
        let extra = unsafe { base.add(N) };
        // SAFETY: not linked.
        unsafe { (*extra).deadline = 0 };
        // Counted on this core alone, with interrupts off (`budget::measure`).
        // SAFETY: as above. The earliest deadline: it sifts up from the bottom to the root.
        let ((), insert) = budget::measure(|| unsafe { queue.insert(extra) });
        assert!(ptr::eq(queue.root, extra));
        // SAFETY: linked just now. The root: the last node moves into its place and sifts down
        // to the bottom.
        let ((), remove) = budget::measure(|| unsafe { queue.remove_node(extra) });
        check_heap(&queue);
        kinfo!(tag: "timer", "a heap of {N}: an insert takes {insert} link steps, a removal {remove}");
        assert!(insert <= BOUND && remove <= BOUND, "not logarithmic");
        // The counter counts: each walks at least the 12 links down to the bottom.
        assert!(
            insert >= 12 && remove >= 12,
            "the step counter does not count"
        );
        while take_batch(&mut queue, u64::MAX).1 {}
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
