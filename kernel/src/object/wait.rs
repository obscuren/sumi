//! Signals, blocking waits with deadlines, and observations: signals turned into packets in a
//! port (`wait_async`).
//!
//! # Signals
//!
//! An object with signals ([`Waitable`]) asserts a set of `SIG_*` bits, computed from its
//! state on demand ([`Waitable::signals`]). A channel end asserts `SIG_READABLE` while its
//! inbound queue holds a message, `SIG_WRITABLE` while its peer is open with room in its
//! queue, and `SIG_PEER_CLOSED` once its peer is closed; a stream end the same three, for the
//! bytes of its rings (`stream`). A process asserts `SIG_EXITED` once
//! it has ended and released what it held, and a thread once it has ended and been reaped
//! ([`ExitSignal`]). A port asserts `SIG_READABLE` while it holds a packet (`port`), and a
//! timer `SIG_SIGNALED` once its deadline has passed, until it is set again or cancelled
//! (`timer`), and an interrupt from its arrival until it is acknowledged (`irq`).
//!
//! # Waiting without lost wakeups
//!
//! Each such object has a [`WaiterList`]: the threads waiting on it. A waiter ([`sched::block_on`])
//! records its wait in its thread's state, links a node into the list of the object it waits on,
//! *then* checks the signals, and blocks only if none it wants is asserted and no wakeup was noted
//! in that record since. The record comes before the link: a wake takes the node off the list, and
//! its only trace is in the record (see [`WaitNodes::link`]). Whoever changes an object's state
//! does so first and calls [`WaiterList::wake_all`] afterwards. So a change either comes before the
//! check, which sees it, or its `wake_all` finds the node and wakes the waiter (or, if it has not
//! blocked yet, makes it check again instead of blocking). A woken waiter unlinks and checks again,
//! so a spurious wakeup only costs a check. `wake_all` takes the waiters off the list in batches of
//! at most [`WAKE_BATCH`], letting go of the list's lock between batches, and only those linked
//! before it began: one that links meanwhile links after the change, so its check sees it (see
//! [`WaiterList::wake_all`]). Linking and unlinking are constant work, so no hold of a waiter
//! list's lock grows with how many threads wait on it (invariant L7). A deadline is absolute
//! (nanoseconds since boot, the clock `clock_get` returns) and kept in its core's timer queue
//! (`sched::timer`): once the tick sees it due, the core's deferred-work thread (`sched::deferred`)
//! wakes the waiter, whose check then reports `TimedOut`. A waiter whose process is killed is woken
//! the same way and gives up the wait (see `sched::block_on`), so that its system call returns and
//! the thread ends there.
//!
//! The nodes live on the waiting thread's kernel stack and the lists link them by raw
//! pointer, so waiting allocates nothing. A node stays linked only while its thread is inside
//! `block_on`; a thread that exits from there (inside its check) is unlinked by `sched` before
//! its stack can be freed. The waiter and whoever changes the object may run on different
//! cores; the list's lock orders the link before the wake or the change before the check.
//!
//! # Waits never keep an object open
//!
//! A wait through a handle, the `wait_one` system call ([`wait_handle`]), holds what it needs
//! to see the object's signals ([`Watch`]: for a channel end, the channel's shared state, not
//! the end), plus the handle it was given, and every check first confirms that the handle
//! still names the object (rulings R15 and R17, applied to single waits). Closing a handle, or
//! moving it out of the table (into a message or a new process), wakes the object's waiters
//! ([`wake_waiters_of`]): a wait through that handle ends with `BadHandle`, and the object
//! closes when its last holder lets go, whoever else is waiting on it. A wait on a port
//! through a handle (`port_wait`) checks its handle the same way (ruling S16); it holds the
//! port itself, which a close ends at once. A wait on a timer holds the timer the same way.
//! (The kernel's own waits, [`wait_one`], hold the object they wait on.)
//!
//! # Observations
//!
//! `wait_async(h, signals, port, key)` makes an [`Observer`]: a one-shot request for one
//! packet in `port` the first time the object of `h` asserts any of `signals`. It is linked
//! into the object's [`ObserverList`] (one per waitable object, next to its waiter list), and
//! stays there, *armed* or *posted*, until it is consumed (`port_wait` returned its packet) or
//! cancelled. Its packet is part of it, allocated for the caller's job
//! ([`OBSERVER_HEADROOM`]) by `wait_async`, so posting links it into the port's queue and never
//! allocates or fails. Posting always runs in thread context, with interrupts on: a timer's
//! fire and an interrupt's post run in their core's deferred-work thread (`sched::deferred`;
//! `timer`'s "Firing", `irq`'s "Delivery"), never in the tick or a device's handler.
//!
//! The rules of observations are the rules wait-set entries had (rulings R15 and R17), which
//! they replace:
//! - **An observation follows its handle.** It is made through a handle value in the caller's
//!   table and is reported only while that value names its object. When the handle leaves the
//!   table (closed, moved into a message, passed at spawn, or dropped with its process's
//!   table), its observations are cancelled ([`cancel_observers`]) and a packet one of them
//!   has queued, unread, is taken back out of its port, before the call that took the handle
//!   out returns. So once it has, a port never reports a packet for a handle that no longer
//!   names its object (Review Focus 2). A handle value is never reissued, so "the handle
//!   still names an object" means "it names the same object".
//! - **An observation keeps nothing open.** It holds no reference to its object, only its
//!   object's observer list (which a list keeps alive, not the object), the owner's pid, and
//!   a weak reference to its port. A port that dies frees its queue; its observations become
//!   dead and are freed, with their charge, when they next trigger or when their handle is
//!   closed.
//! - **Link, then check.** [`observe`] links the observation (under the owner's table lock,
//!   which serialises it with a close of the handle), *then* checks the signals and posts at
//!   once if one is asserted. Every place that calls `wake_all` after a state change calls
//!   [`ObserverList::notify`] too, after the object's own lock is released. So, as for
//!   waiters, a change either comes before the check or its notify finds the observation.
//! - **Bounded.** At most [`OBSERVERS_PER_HANDLE`] live observations per handle, and at most
//!   [`OBSERVERS_PER_OBJECT`] per object through all its handles (`NoMemory` beyond either),
//!   so a loop that re-arms without consuming meets a clear error, and no walk of an object's
//!   list (`notify`'s, with interrupts off under the list's lock) passes more than
//!   [`OBSERVERS_PER_OBJECT`] observations, whatever users hold (invariants W2, L7). Live
//!   means armed or posted, with its port still there: [`observe`] walks the list and frees
//!   every dead one (port gone, whichever handle made it) before it compares, so the list
//!   keeps a count of what is on it ([`ObserverList`]'s `live`), which never passes the cap.
//!
//! **Who frees an observation.** Its state (armed, posted) and its place on its object's list
//! are guarded by that list's lock; its place in a port's queue by the port's lock. Whoever
//! takes it off its object's list frees it, and only these do, each under the list's lock:
//! - `notify`, an armed one whose port is gone;
//! - [`observe`], as it counts, any one whose port is gone (nobody can read its packet);
//! - a cancel, an armed one, or a posted one whose packet it took back out of the port (or
//!   whose port is gone, so that nobody can read the port's queue any more);
//! - the `port_wait` that took its packet ([`consume`]), after dropping the port's lock.
//!
//! A cancel that finds a posted observation whose packet is no longer queued, in a port that
//! still lives, knows a reader took it and is on its way to consume it: it leaves it alone.
//! So taken-or-cancelled is decided under the list's lock, and nothing is freed twice.
//!
//! # Dropping what a post upgraded
//!
//! `notify` upgrades an observation's weak reference to its port, to link the packet, and may
//! meanwhile see the port's other references go, making the upgraded one the last. A port's
//! teardown frees its user packets and releases charges (possibly a job's last reference), so
//! it must not run under the observer list's lock: `notify` keeps what it upgraded past that
//! lock and drops it after (in batches of [`NOTIFY_BATCH`]). And so that it does not run under
//! any other spinning lock, nor in interrupt context, `notify` is only ever called in thread
//! context with no spinning lock held, and asserts that interrupts are on: a change made under
//! a handle table's lock (a channel write or read) returns a [`Notify`] that its caller fires
//! once it has released every lock, every other caller ([`ObserverList::notify_unlocked`])
//! holds none, and a timer's fire and an interrupt's post run in a deferred-work thread. A late
//! notify is safe for the lost-wakeup rule: "link, then check" holds whenever it runs. But a
//! signal can be withdrawn between the change and its notify (a read empties the channel queue
//! a write filled, a write fills the queue a read made room in, a timer is set again), and a
//! packet must report what its object asserted when it was posted (spec §5.3). So every notify
//! of an object whose signals can be withdrawn reads them again under the list's lock and posts
//! only what still stands: a channel end's ([`EndWatch::notify`], and [`observe`]'s check), a
//! timer's (its generation, `_if` forms) and an interrupt's (its signal, which an ack clears;
//! `irq`'s "Stale posts"). Only an exit signal, which stays raised for good, posts what it was
//! given.
//!
//! A cancel that takes a packet back moves the port it upgraded into the observation it frees,
//! and its caller frees those ([`Freed`]) once it holds no spinning lock. `notify` never
//! upgrades anything else: an observation names its owner by pid, so posting never touches a
//! process, whose teardown needs interrupts on.
//!
//! # Locks
//!
//! Outermost first (pre-flight F47): a process's handle table, then an observer list, then a
//! port's queue, then waiter lists (futex buckets among them), then a core's timer queue, a
//! thread's own lock and a core's run queue (`sched`). Side chains: a timer's own lock comes
//! before a core's timer queue (`timer`), and is never held while a waiter list, an observer
//! list or a port's queue is taken; the irq table comes before the I/O APIC's lock, which comes
//! before the vector pool's (`irq`), and none of them is held while an observer list or a
//! port's queue is taken (a device interrupt kicks its core's deferred-work thread under the
//! table's lock: that thread's waiter list, then a thread's own lock and a run queue); a DMA
//! object's list of pins comes before a memory object's uses lock (`dma`, `memory`: a pin is
//! checked and counted under both), and neither is held while anything else is taken. The
//! uses lock, the PCI configuration lock (`pci`), the physical-range claims (`memory`), the I/O
//! port claims (`ioport`), the rejected I/O APIC pages (`ioapic`), the per-function DMA table
//! (`dma`), a core's pending-interrupt list (`sched::deferred`), a job's lists lock (`job`)
//! and the job accounts lock (`job::ACCOUNTS`, taken by every charge and release, from under
//! any of these), the log ring's lock (`log_ring::RING`), the log readers' registry
//! (`object::log::READERS`) and the random generator's lock (`random::GENERATOR`) are leaves
//! (invariant L6 gives their order among themselves); under the job's lists lock only `Weak`
//! upgrades and list edits (which may allocate) happen, and under the accounts lock only one walk
//! of the claims up or down the job chain. A port's lock also nests a taker's thread lock and a run
//! queue's (`port`'s "Oldest waiter first").
//!
//! **Interrupt context** takes none of these but the scheduler's and the irq side chain's
//! (`sched`'s "Locks"): the tick takes its own core's timer queue, only to look at the root,
//! and the deferred-work thread's waiter list (with a thread's own lock and a run queue) to
//! kick it; a device interrupt takes the irq table (to look its owner up), the I/O APIC's lock
//! (to mask) and its core's pending list, and kicks the same way. No observer list, port queue,
//! timer lock, job's lists lock, job accounts lock or other waiter list is taken there.
//!
//! No handle table or channel owner lock (`channel`'s `OWNER_LOCK`) is held while waking or
//! notifying: a channel write or read defers its wake and notify past them ([`Notify`]); a
//! stream's calls look their end up and let the table go before they read or write. An
//! object's own state lock (a channel's core, a stream's state, an exit status, a timer's
//! state) is never held while an observer list, a port's queue or a waiter list is taken:
//! `wake_all` and `notify` are called after it is released. It may be taken under an observer
//! list's lock: a notify (and `observe`'s check) reads the object's signals there, and lets go
//! of it before it takes a port's lock. A stream's reader and writer turns are sleeping locks
//! (`sync::Mutex`), taken with interrupts on before its state lock and before any of these,
//! never under one (invariant L6 item 8); a turn's holder wakes and notifies while it holds
//! it, holding no spinning lock. A process's list of threads nests the handle table only to insert
//! a thread's handle; no cancel runs under it. A close cancels under the handle table it takes the
//! handle out of (one handle, one walk); a message or a spawn that moves handles, and a process's
//! end, take them out under the table's lock and cancel after letting go of it, one handle at a
//! time ([`handle_left`], `Process::release`), so no hold of a table's lock grows with how many
//! handles a call moves (invariant L7). No last reference to anything is dropped under any of these
//! locks, nor in interrupt context (see "Dropping what a post upgraded"): not to a process, channel
//! end, memory object, thread or port; nor to a timer, whose teardown takes a timer queue's lock;
//! nor to an interrupt, whose teardown takes the irq table's; nor to a DMA object, whose teardown
//! takes the PCI configuration lock and releases memory objects. Ports, timers and interrupt
//! objects assert it in their `Drop` (interrupts are on).

use crate::arch::interrupts;
use alloc::boxed::Box;
use alloc::sync::{Arc, Weak};
use core::cell::UnsafeCell;
use core::ptr;
#[cfg(feature = "ktest")]
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{
    Error, Handle, OBSERVERS_PER_OBJECT, PACKET_SIGNAL, Packet, SIG_EXITED, WAIT_FOREVER,
};

use super::Object;
use super::channel::{End, EndWatch};
use super::irq::Irq;
use super::job::Job;
use super::log::LogReader;
use super::port::{PacketLink, Port};
use super::stream::{self, StreamWatch};
use super::timer::Timer;
use crate::mm::heap;
use crate::sched::{self, ExitStatus, Thread, Wake};
use crate::sync::{IrqSpinGuard, IrqSpinLock};
use crate::time;
use crate::user::process::Process;

/// The most waiter lists one wait links into: every wait in the kernel waits on one object.
pub const MAX_WAIT_LISTS: usize = 1;

/// The most nodes one wait links: one per list.
const MAX_NODES: usize = MAX_WAIT_LISTS;

/// The most live (armed or posted) observations one handle may have; `wait_async` past it is
/// `NoMemory`.
pub const OBSERVERS_PER_HANDLE: usize = 64;

/// The headroom of an [`ObserverList`] in its `Arc` (`mm::heap::charging`).
pub const OBSERVER_LIST_HEADROOM: u64 = heap::arc_headroom::<ObserverList>();

/// The headroom of an observation: the [`Observer`] in its box. The port allocation its weak
/// reference can keep alive once the port is gone stays on the port's creator's page, held by
/// that job until then.
pub const OBSERVER_HEADROOM: u64 = heap::box_headroom::<Observer>();

/// The bytes an observation takes of its page (`heap::block_size`), for per-handle bounds.
#[cfg(feature = "ktest")]
pub const OBSERVER_BLOCK: u64 = heap::block_size(core::alloc::Layout::new::<Observer>());

/// How many ports one round of [`ObserverList::notify`] keeps before it lets go of the list's
/// lock to drop them.
const NOTIFY_BATCH: usize = 16;

/// A system call's `deadline_ns` as a wait's deadline: `None` (no deadline) for
/// [`WAIT_FOREVER`]; any other value is absolute, in nanoseconds since boot, and one already
/// past (0 included) checks once.
pub fn deadline_arg(deadline_ns: u64) -> Option<u64> {
    (deadline_ns != WAIT_FOREVER).then_some(deadline_ns)
}

/// The deadline `ns` nanoseconds from now; none if that is [`WAIT_FOREVER`] or beyond.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn deadline_after(ns: u64) -> Option<u64> {
    deadline_arg(time::nanos_since_boot().saturating_add(ns))
}

/// The most waiters a wake takes off a [`WaiterList`] in one hold of its lock
/// ([`WaiterList::wake_all`]): the deferred-work thread's batch (`sched::deferred`).
pub const WAKE_BATCH: usize = sched::deferred::DEFERRED_BATCH;

/// The threads waiting on one object: an intrusive list of nodes on their kernel stacks,
/// newest first. A node links at the front and leaves from wherever it is, in constant work
/// either way; a wake takes nodes from the back, oldest first.
pub struct WaiterList {
    nodes: IrqSpinLock<Nodes>,
}

/// A [`WaiterList`]'s nodes and its count of wakes, guarded by its lock.
struct Nodes {
    /// The newest node; null if the list is empty.
    first: *mut WaitNode,
    /// The oldest node; null if the list is empty.
    last: *mut WaitNode,
    /// How many wakes have begun on the list. A node records it as it links, so a wake can
    /// tell the nodes linked before it began from those linked since (see
    /// [`WaiterList::wake_all`]).
    wakes: u64,
}

// SAFETY: the node pointers are only followed under the lock of the list they are in, and
// point at nodes that their threads keep alive and in place until they unlink them under that
// same lock (or a wake takes them off under it).
unsafe impl Send for Nodes {}

impl Nodes {
    /// Takes `node` off the list.
    ///
    /// # Safety
    ///
    /// `node` is on this list, whose lock is held.
    unsafe fn remove(&mut self, node: *mut WaitNode) {
        // SAFETY: the caller's guarantee: `node` and its neighbours are on this list, and
        // valid under its lock.
        unsafe {
            let (prev, next) = ((*node).prev, (*node).next);
            if prev.is_null() {
                self.first = next;
            } else {
                (*prev).next = next;
            }
            if next.is_null() {
                self.last = prev;
            } else {
                (*next).prev = prev;
            }
            (*node).linked = false;
        }
    }
}

/// One thread waiting on one list.
struct WaitNode {
    /// The waiting thread, alive while the node is on its list: it takes the node off (or
    /// finds a wake took it off) under the list's lock before it can exit (see
    /// `sched::block_on`).
    thread: *const Thread,
    /// The list it is linked into.
    list: *const WaiterList,
    /// The next newer node; null for the newest.
    prev: *mut WaitNode,
    /// The next older node; null for the oldest.
    next: *mut WaitNode,
    /// The list's count of wakes when it linked.
    wakes: u64,
    /// Whether it is on its list: [`unlink`] takes it off only if no wake has.
    linked: bool,
}

impl WaiterList {
    pub const fn new() -> WaiterList {
        WaiterList {
            nodes: IrqSpinLock::new(Nodes {
                first: ptr::null_mut(),
                last: ptr::null_mut(),
                wakes: 0,
            }),
        }
    }

    /// Wakes every thread that was waiting on this list when the call began; each checks its
    /// condition again. Call after changing the state the waiters check, with the lock
    /// guarding it released.
    ///
    /// The waiters are taken off the list and woken oldest first, at most [`WAKE_BATCH`] per
    /// hold of the list's lock, which is let go between batches: so one hold does constant
    /// work however many threads users park on one object (invariant L7), and a deferred-work
    /// thread's wakes (a timer's fire, an interrupt's delivery, a port's posts) stay within its
    /// budget. Taking the lock again at once after a gap does not shut other cores out: the
    /// lock serves cores in the order they asked (`IrqSpinLock`), so one that wants the list
    /// meanwhile waits for at most a batch per core ahead of it. Only the waiters linked before
    /// this call began are taken: their nodes record an older count of wakes than the one it
    /// bumps, and lie behind every node linked since.
    ///
    /// No waiter misses the change for it. One linked before the call is taken off and woken
    /// by one of its batches, unless it has left on its own first (its check saw the change,
    /// or its deadline passed). One that links after the call began, between two batches or
    /// during one, links under the list's lock after this call bumped the count under it, and
    /// so after the change, which the caller made before calling: its check, which comes after
    /// its link (see "Waiting without lost wakeups"), sees the change. So it needs no wake, and
    /// leaving it on the list costs nothing; a waiter that keeps coming back cannot keep the
    /// call going either.
    pub fn wake_all(&self) {
        let mut nodes = self.nodes.lock();
        let began = nodes.wakes;
        nodes.wakes += 1;
        loop {
            for _ in 0..WAKE_BATCH {
                let at = nodes.last;
                // SAFETY: a node on the list is valid under its lock, held here.
                if at.is_null() || unsafe { (*at).wakes } > began {
                    return;
                }
                #[cfg(feature = "ktest")]
                sched::budget::step();
                // SAFETY: `at` is on this list, whose lock is held. Its thread is alive: it
                // cannot leave its wait before it takes this lock to unlink, and then finds
                // the node already off the list and leaves it alone.
                unsafe {
                    nodes.remove(at);
                    sched::wake_waiter(&*(*at).thread);
                }
            }
            // Between batches the lock is free: interrupts come back on (unless the caller
            // holds another spinning lock), and the waiters can link and leave.
            drop(nodes);
            nodes = self.nodes.lock();
        }
    }

    /// Calls `f` for every thread waiting on this list, holding the list's lock: for a list
    /// with at most one waiter (a deferred-work thread's own, `sched::deferred::kick`).
    pub fn for_each_waiter(&self, mut f: impl FnMut(&Thread)) {
        let nodes = self.nodes.lock();
        let mut at = nodes.first;
        while !at.is_null() {
            #[cfg(feature = "ktest")]
            sched::budget::step();
            // SAFETY: a linked node stays valid and in place until it is taken off the list,
            // which needs this list's lock, held here.
            let node = unsafe { &*at };
            // SAFETY: its thread is alive while the node is linked (see `WaitNode::thread`).
            f(unsafe { &*node.thread });
            at = node.next;
        }
    }

    /// How many nodes are linked.
    #[cfg(feature = "ktest")]
    pub fn linked_count(&self) -> usize {
        let nodes = self.nodes.lock();
        let (mut n, mut at) = (0, nodes.first);
        while !at.is_null() {
            n += 1;
            // SAFETY: as in `for_each_waiter`.
            at = unsafe { (*at).next };
        }
        n
    }
}

impl Default for WaiterList {
    fn default() -> WaiterList {
        WaiterList::new()
    }
}

/// The nodes one wait links into its lists. Lives on the waiting thread's stack, in
/// [`sched::block_on`].
pub struct WaitNodes {
    nodes: [WaitNode; MAX_NODES],
}

/// The nodes of a [`WaitNodes`] that [`WaitNodes::link`] links (its record, handed over before
/// it links them), to pass to [`unlink`].
#[derive(Clone, Copy)]
pub struct Linked {
    first: *mut WaitNode,
    len: usize,
}

// SAFETY: a `Linked` is only used to unlink its nodes, by the thread whose stack they are on
// (`sched` keeps it in that thread's record, so the thread's exit can unlink them too).
unsafe impl Send for Linked {}

impl WaitNodes {
    pub const fn new() -> WaitNodes {
        const UNLINKED: WaitNode = WaitNode {
            thread: ptr::null(),
            list: ptr::null(),
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
            wakes: 0,
            linked: false,
        };
        WaitNodes {
            nodes: [UNLINKED; MAX_NODES],
        }
    }

    /// Links one node for `thread` into each of `lists` (at most [`MAX_WAIT_LISTS`]), at the
    /// front, after handing `record` the record of what it links, before any node is on a
    /// list.
    ///
    /// `record` is where the waiter notes that it waits (`sched` sets the thread's wait
    /// record). It must come first: a wake takes the node off its list, and the only trace it
    /// leaves is in that record (a wakeup the thread finds before it blocks). A node that a
    /// wake could find while its thread had no record would be taken off with nothing noted,
    /// and the thread could then block with no node on the list, never to be woken.
    ///
    /// # Safety
    ///
    /// Until the record is passed to [`unlink`], `self` must not be moved, used or dropped,
    /// every list in `lists` must stay alive, and so must `thread`. The record must not be
    /// passed to [`unlink`] before this call has returned.
    pub unsafe fn link(
        &mut self,
        thread: &Thread,
        lists: &[&WaiterList],
        record: impl FnOnce(Linked),
    ) {
        assert!(lists.len() <= MAX_NODES, "wait: too many lists");
        let first = self.nodes.as_mut_ptr();
        record(Linked {
            first,
            len: lists.len(),
        });
        for (i, &list) in lists.iter().enumerate() {
            // SAFETY: `i < MAX_NODES`, so this is a node of `self.nodes`.
            let node = unsafe { first.add(i) };
            let mut nodes = list.nodes.lock();
            // SAFETY: `node` is not linked anywhere yet, so nothing else refers to it; the
            // list's nodes are ours under its lock.
            unsafe {
                node.write(WaitNode {
                    thread: ptr::from_ref(thread),
                    list: ptr::from_ref(list),
                    prev: ptr::null_mut(),
                    next: nodes.first,
                    wakes: nodes.wakes,
                    linked: true,
                });
                if nodes.first.is_null() {
                    nodes.last = node;
                } else {
                    (*nodes.first).prev = node;
                }
            }
            nodes.first = node;
        }
    }
}

impl Default for WaitNodes {
    fn default() -> WaitNodes {
        WaitNodes::new()
    }
}

/// Unlinks the nodes [`WaitNodes::link`] linked, those a wake has not taken off already.
/// Constant work per node.
///
/// # Safety
///
/// `linked` came from [`WaitNodes::link`] and has not been unlinked, and that call's
/// requirements still hold (its nodes are in place and its lists alive).
pub unsafe fn unlink(linked: Linked) {
    for i in 0..linked.len {
        // SAFETY: the first `len` nodes were linked and are still in place.
        let node = unsafe { linked.first.add(i) };
        // SAFETY: `list` was set by `link` and the list is alive; only this thread writes it.
        let list = unsafe { &*(*node).list };
        let mut nodes = list.nodes.lock();
        // SAFETY: `linked` is only written under the list's lock, held here; if it is set, the
        // node is on this list.
        unsafe {
            if (*node).linked {
                nodes.remove(node);
            }
        }
    }
}

/// How a process or a thread ended, and the threads waiting for it to (`SIG_EXITED`). Shared
/// between the object and whoever ends it, so that the one raising `SIG_EXITED` can let go of
/// the object first: whoever sees the signal then finds everything the object was charged
/// released, but what its own handles keep (see `sched::reap` and `Process::thread_reaped`).
///
/// # The raiser's reference
///
/// The signal is charged to the object's job, and raising it needs a reference to it, held
/// until the raise is done. The raiser takes that reference only while someone else still
/// holds the object (else nobody could see the signal, and the raiser lets go of everything
/// without raising it: [`ExitSignal::raise_or_drop`]). Once its holders have seen the signal
/// they may close the object before the raiser has let go; so the object's own `Drop` first
/// waits for the raiser ([`ExitSignal::wait_for_raiser`]), and the closer's last reference,
/// not the raiser's, frees the signal. Whoever closes the object last, after seeing
/// `SIG_EXITED`, finds the object and its signal released when the close returns.
pub struct ExitSignal {
    status: IrqSpinLock<Option<ExitStatus>>,
    waiters: WaiterList,
    /// The observations of the process or thread (`wait_async` for `SIG_EXITED`).
    observers: Arc<ObserverList>,
}

/// The headroom of an [`ExitSignal`] in its `Arc`, its observer list included.
pub const EXIT_SIGNAL_HEADROOM: u64 = heap::arc_headroom::<ExitSignal>() + OBSERVER_LIST_HEADROOM;

impl ExitSignal {
    /// A signal not raised yet.
    pub fn new() -> Arc<ExitSignal> {
        Arc::new(ExitSignal {
            status: IrqSpinLock::new(None),
            waiters: WaiterList::new(),
            observers: ObserverList::new(),
        })
    }

    /// How it ended; `None` until [`raise`](ExitSignal::raise).
    pub fn status(&self) -> Option<ExitStatus> {
        *self.status.lock()
    }

    /// `SIG_EXITED` once raised.
    pub fn signals(&self) -> u32 {
        if self.status().is_some() {
            SIG_EXITED
        } else {
            0
        }
    }

    /// The threads waiting for it.
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// The observations waiting for it.
    pub fn observers(&self) -> &Arc<ObserverList> {
        &self.observers
    }

    /// Records `status` (the first one only), wakes the waiters and posts the observations.
    pub fn raise(&self, status: ExitStatus) {
        self.status.lock().get_or_insert(status);
        self.waiters.wake_all();
        self.observers.notify_unlocked(SIG_EXITED);
    }

    /// Raises `status` on the signal of `object` and lets go of both, in the order "The
    /// raiser's reference" needs: if this was the last reference to `object`, nobody can see
    /// the signal, and the object and its signal are dropped here, unraised; else a reference
    /// to the signal alone is kept, the one to `object` let go, the signal raised and then
    /// let go. So the raiser never drops `object`'s last reference after the raise, and the
    /// signal's last reference after the raise only if nobody else holds the object any more
    /// (whose `Drop` waits for it). `signal` gives the object's signal. Thread context, with
    /// interrupts on and no lock held.
    pub fn raise_or_drop<T>(
        object: Arc<T>,
        signal: impl Fn(&T) -> &Arc<ExitSignal>,
        status: ExitStatus,
    ) {
        let held = signal(&object).clone();
        match Arc::into_inner(object) {
            Some(object) => {
                // The last holder: nobody can wait for it or observe it (both go through a
                // reference to the object). The clone goes first, so its `Drop` does not wait.
                drop(held);
                drop(object);
            }
            None => {
                held.raise(status);
                #[cfg(feature = "ktest")]
                pause_after_raise();
                drop(held);
            }
        }
    }

    /// Waits until no raiser holds `signal` any more (see "The raiser's reference"): called
    /// by the `Drop` of the object that owns it, before its own reference goes, so that the
    /// last reference is the object's. The raiser runs at the kernel level and takes no lock
    /// it could wait on here, and a holder can only drop the object after the raiser took its
    /// reference (it took it while the holder held the object), so this ends as soon as the
    /// raiser's few steps do. Constant work when no raise is in flight: one load. Thread
    /// context, with interrupts on (asserted when it has to wait).
    pub fn wait_for_raiser(signal: &Arc<ExitSignal>) {
        while Arc::strong_count(signal) > 1 {
            assert!(
                interrupts::are_enabled(),
                "wait: an exit signal's object dropped with interrupts off during its raise"
            );
            sched::yield_now();
        }
    }
}

/// How long a raiser sleeps right after it raises an exit signal, before it lets go of it
/// (ktest builds; 0: not at all): to hold that gap open for `exit_seen_with_charges_released`.
#[cfg(feature = "ktest")]
pub static RAISE_PAUSE_NS: AtomicU64 = AtomicU64::new(0);

/// Sleeps for [`RAISE_PAUSE_NS`], once, if it is set (ktest builds).
#[cfg(feature = "ktest")]
fn pause_after_raise() {
    let pause = RAISE_PAUSE_NS.swap(0, Ordering::SeqCst);
    if pause > 0 {
        sched::sleep(pause);
    }
}

/// A strong reference to an object with signals.
pub enum Waitable {
    Channel(Arc<End>),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    Port(Arc<Port>),
    Timer(Arc<Timer>),
    Irq(Arc<Irq>),
    LogReader(Arc<LogReader>),
    Stream(Arc<stream::End>),
}

/// An object with signals as a waiter through a handle ([`wait_handle`]) holds it while it
/// waits: its signals and waiter list, without keeping the object itself alive or open. (A
/// process or a thread is held, since its waiter list is part of it: holding it keeps only its
/// status alive, since everything it uses is released when it ends, and closing a handle to
/// one closes nothing. A port, a timer or a log reader is held too: a close of the handle ends
/// the wait at once, which lets go of it.)
pub enum Watch {
    Channel(EndWatch),
    Stream(StreamWatch),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    Port(Arc<Port>),
    Timer(Arc<Timer>),
    Irq(Arc<Irq>),
    LogReader(Arc<LogReader>),
}

impl Watch {
    /// The signals the object asserts, or `None` once it is closed.
    pub fn signals(&self) -> Option<u32> {
        match self {
            Watch::Channel(end) => end.signals(),
            Watch::Stream(end) => end.signals(),
            Watch::Process(process) => Some(process.signals()),
            Watch::Thread(thread) => Some(thread.exit_signal().signals()),
            Watch::Port(port) => Some(port.signals()),
            Watch::Timer(timer) => Some(timer.signals()),
            Watch::Irq(irq) => Some(irq.signals()),
            Watch::LogReader(reader) => Some(reader.signals()),
        }
    }

    /// The threads waiting on the object.
    pub fn waiters(&self) -> &WaiterList {
        match self {
            Watch::Channel(end) => end.waiters(),
            Watch::Stream(end) => end.waiters(),
            Watch::Process(process) => process.waiters(),
            Watch::Thread(thread) => thread.exit_signal().waiters(),
            Watch::Port(port) => port.waiters(),
            Watch::Timer(timer) => timer.waiters(),
            Watch::Irq(irq) => irq.waiters(),
            Watch::LogReader(reader) => reader.waiters(),
        }
    }
}

impl Waitable {
    /// `object` as a waitable object, or `None` if it has no signals (the debug log, I/O ports,
    /// a DMA object, a memory object, a quota, a job, an authority, the log source).
    pub fn from_object(object: Object) -> Option<Waitable> {
        match object {
            Object::Channel(end) => Some(Waitable::Channel(end)),
            Object::Stream(end) => Some(Waitable::Stream(end)),
            Object::Process(process) => Some(Waitable::Process(process)),
            Object::Thread(thread) => Some(Waitable::Thread(thread)),
            Object::Port(port) => Some(Waitable::Port(port)),
            Object::Timer(timer) => Some(Waitable::Timer(timer)),
            Object::Irq(irq) => Some(Waitable::Irq(irq)),
            Object::LogReader(reader) => Some(Waitable::LogReader(reader)),
            Object::DebugLog
            | Object::IoPorts(_)
            | Object::Dma(_)
            | Object::HardwareAuthority(_)
            | Object::CodeAuthority(_)
            | Object::PowerAuthority(_)
            | Object::ClockAuthority(_)
            | Object::Memory(_)
            | Object::Quota(_)
            | Object::Job(_)
            | Object::IdentityAuthority(_)
            | Object::DebugAuthority(_)
            | Object::LogSource(_)
            | Object::Framebuffer(_)
            | Object::SuspendToken(_) => None,
        }
    }

    /// The signals the object asserts now.
    pub fn signals(&self) -> u32 {
        match self {
            Waitable::Channel(end) => end.signals(),
            Waitable::Process(process) => process.signals(),
            Waitable::Thread(thread) => thread.exit_signal().signals(),
            Waitable::Port(port) => port.signals(),
            Waitable::Timer(timer) => timer.signals(),
            Waitable::Irq(irq) => irq.signals(),
            Waitable::LogReader(reader) => reader.signals(),
            Waitable::Stream(end) => end.signals(),
        }
    }

    /// The threads waiting on the object.
    pub fn waiters(&self) -> &WaiterList {
        match self {
            Waitable::Channel(end) => end.waiters(),
            Waitable::Process(process) => process.waiters(),
            Waitable::Thread(thread) => thread.exit_signal().waiters(),
            Waitable::Port(port) => port.waiters(),
            Waitable::Timer(timer) => timer.waiters(),
            Waitable::Irq(irq) => irq.waiters(),
            Waitable::LogReader(reader) => reader.waiters(),
            Waitable::Stream(end) => end.waiters(),
        }
    }

    /// The object as a waiter through a handle watches it.
    pub fn watch(&self) -> Watch {
        match self {
            Waitable::Channel(end) => Watch::Channel(end.watch()),
            Waitable::Process(process) => Watch::Process(process.clone()),
            Waitable::Thread(thread) => Watch::Thread(thread.clone()),
            Waitable::Port(port) => Watch::Port(port.clone()),
            Waitable::Timer(timer) => Watch::Timer(timer.clone()),
            Waitable::Irq(irq) => Watch::Irq(irq.clone()),
            Waitable::LogReader(reader) => Watch::LogReader(reader.clone()),
            Waitable::Stream(end) => Watch::Stream(end.watch()),
        }
    }
}

/// What a wait reports when its thread's process was killed. The system call returns it, but
/// the thread ends at the system call's return (`sched::exit_if_killed`), so user space never
/// sees it.
pub const KILLED: Error = Error::TimedOut;

/// Blocks until `object` asserts any of `signals` and returns all the signals it asserts, or
/// returns `TimedOut` once `deadline` (absolute, nanoseconds since boot) has passed with none
/// of them asserted. `None` waits forever; a deadline already passed checks once. With
/// `signals` 0 it only waits for the deadline. A killed thread gives up at once (see
/// [`KILLED`]).
pub fn wait_one(object: &Waitable, signals: u32, deadline: Option<u64>) -> Result<u32, Error> {
    loop {
        let ready = || {
            let asserted = object.signals();
            (asserted & signals != 0).then_some(asserted)
        };
        match sched::block_on(&[object.waiters()], deadline, ready) {
            Wake::Ready(asserted) => return Ok(asserted),
            Wake::TimedOut => return Err(Error::TimedOut),
            Wake::Killed => return Err(KILLED),
            Wake::Woken => {}
        }
    }
}

/// Whether `handle` names an object in the table of `process`. Takes that table's lock.
fn names(process: &Process, handle: Handle) -> bool {
    process.handles.lock().names(handle)
}

/// What a wait watches for the object `handle` names in the table of `process`: `None` if
/// the handle names nothing (or an object without signals). Takes the table's lock, and drops
/// what it took from the table after releasing it.
fn resolve_in(process: &Process, handle: Handle) -> Option<Watch> {
    let object = process.handles.lock().get(handle, 0).ok()?.0;
    Some(Waitable::from_object(object)?.watch())
}

/// Wakes the threads waiting on `object`, if it has signals. Called when a handle to it leaves
/// a table (closed, or moved into a message or a new process): a wait through that handle ends
/// with `BadHandle` ([`wait_handle`], `Port::wait_through`). Call after the handle left the
/// table, with no lock held.
pub fn wake_waiters_of(object: &Object) {
    match object {
        Object::Channel(end) => end.waiters().wake_all(),
        Object::Stream(end) => end.waiters().wake_all(),
        Object::Process(process) => process.waiters().wake_all(),
        Object::Thread(thread) => thread.exit_signal().waiters().wake_all(),
        Object::Port(port) => port.wake_all(),
        Object::Timer(timer) => timer.waiters().wake_all(),
        Object::Irq(irq) => irq.waiters().wake_all(),
        Object::LogReader(reader) => reader.waiters().wake_all(),
        Object::DebugLog
        | Object::IoPorts(_)
        | Object::Dma(_)
        | Object::HardwareAuthority(_)
        | Object::CodeAuthority(_)
        | Object::PowerAuthority(_)
        | Object::ClockAuthority(_)
        | Object::Memory(_)
        | Object::Quota(_)
        | Object::Job(_)
        | Object::IdentityAuthority(_)
        | Object::DebugAuthority(_)
        | Object::LogSource(_)
        | Object::Framebuffer(_)
        | Object::SuspendToken(_) => {}
    }
}

/// [`wait_one`] through `handle` in the table of `process` (the `wait_one` system call, for a
/// thread of `process`, which keeps it alive), without keeping the object open (see "Waits
/// never keep an object open"): it waits on the object's [`Watch`], and each check first
/// confirms that `handle` still names it. `BadHandle` if it does not (any more), at the start
/// or once a close or move of the handle wakes the wait. The caller has checked the handle's
/// type and rights.
pub fn wait_handle(
    process: &Process,
    handle: Handle,
    signals: u32,
    deadline: Option<u64>,
) -> Result<u32, Error> {
    let watch = resolve_in(process, handle).ok_or(Error::BadHandle)?;
    loop {
        let ready = || {
            if !names(process, handle) {
                return Some(Err(Error::BadHandle));
            }
            match watch.signals() {
                // Closed: its last holder let go, so the handle is gone by now too.
                None => Some(Err(Error::BadHandle)),
                Some(asserted) if asserted & signals != 0 => Some(Ok(asserted)),
                Some(_) => None,
            }
        };
        match sched::block_on(&[watch.waiters()], deadline, ready) {
            Wake::Ready(result) => return result,
            Wake::TimedOut => return Err(Error::TimedOut),
            Wake::Killed => return Err(KILLED),
            Wake::Woken => {}
        }
    }
}

/// The observer list of `object`, if it can be observed: a channel end, a stream end, a
/// process, a thread, a timer, an interrupt or a log reader. `None` for everything else, a port
/// included (a port posting into a port would need rules against cycles, and nothing needs it).
pub fn observers_of(object: &Object) -> Option<&Arc<ObserverList>> {
    match object {
        Object::Channel(end) => Some(end.observers()),
        Object::Stream(end) => Some(end.observers()),
        Object::Process(process) => Some(process.observers()),
        Object::Thread(thread) => Some(thread.exit_signal().observers()),
        Object::Timer(timer) => Some(timer.observers()),
        Object::Irq(irq) => Some(irq.observers()),
        Object::LogReader(reader) => Some(reader.observers()),
        Object::Port(_)
        | Object::IoPorts(_)
        | Object::Dma(_)
        | Object::HardwareAuthority(_)
        | Object::CodeAuthority(_)
        | Object::PowerAuthority(_)
        | Object::ClockAuthority(_)
        | Object::DebugLog
        | Object::Memory(_)
        | Object::Quota(_)
        | Object::Job(_)
        | Object::IdentityAuthority(_)
        | Object::DebugAuthority(_)
        | Object::LogSource(_)
        | Object::Framebuffer(_)
        | Object::SuspendToken(_) => None,
    }
}

/// The signals `object` asserts now (0 for an object without signals).
fn signals_of(object: &Object) -> u32 {
    match object {
        Object::Channel(end) => end.signals(),
        Object::Stream(end) => end.signals(),
        Object::Process(process) => process.signals(),
        Object::Thread(thread) => thread.exit_signal().signals(),
        Object::Port(port) => port.signals(),
        Object::Timer(timer) => timer.signals(),
        Object::Irq(irq) => irq.signals(),
        Object::LogReader(reader) => reader.signals(),
        Object::DebugLog
        | Object::IoPorts(_)
        | Object::Dma(_)
        | Object::HardwareAuthority(_)
        | Object::CodeAuthority(_)
        | Object::PowerAuthority(_)
        | Object::ClockAuthority(_)
        | Object::Memory(_)
        | Object::Quota(_)
        | Object::Job(_)
        | Object::IdentityAuthority(_)
        | Object::DebugAuthority(_)
        | Object::LogSource(_)
        | Object::Framebuffer(_)
        | Object::SuspendToken(_) => 0,
    }
}

/// The wake of a channel end's waiters and the notify of its observations, deferred until
/// its caller holds no spinning lock: a change made under a handle table's lock (a channel
/// write or read) returns one, and its caller fires it after releasing that lock. Neither
/// runs under the table's lock, which keeps interrupts off: the wake takes the waiters off
/// their list in batches, letting go of the list's lock between them, but a table's lock held
/// around it would keep interrupts off for all of them (invariant L7); and a notify may drop
/// the last reference to a port (see "Dropping what a post upgraded"). It posts what the end
/// asserts when it is fired ([`EndWatch::notify`]), not at the change. Must be fired: dropping
/// one unfired is a bug (asserted).
#[must_use = "fire it once no spinning lock is held"]
pub struct Notify {
    end: Option<EndWatch>,
}

impl Notify {
    /// Nothing to notify.
    pub const fn none() -> Notify {
        Notify { end: None }
    }

    /// A wake and notify of the waiters and observations of the end `end` watches. Takes no
    /// lock and allocates nothing, so it may be made under any lock.
    pub fn end(end: EndWatch) -> Notify {
        Notify { end: Some(end) }
    }

    /// Wakes the end's waiters ([`WaiterList::wake_all`]), notifies its observations
    /// ([`EndWatch::notify`]: interrupts must be on, so no spinning lock is held), then lets
    /// go of the end's channel.
    pub fn fire(mut self) {
        if let Some(end) = self.end.take() {
            end.waiters().wake_all();
            #[cfg(feature = "ktest")]
            tests::hold_before_fire();
            end.notify();
        }
    }
}

impl Drop for Notify {
    fn drop(&mut self) {
        assert!(
            self.end.is_none(),
            "wait: a deferred notify was never fired"
        );
    }
}

/// Where an observation stands; guarded by its list's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Waiting for a signal.
    Armed,
    /// Its packet was posted to its port: queued there, or taken by a reader that will consume
    /// it, or left behind in a port that died.
    Posted,
}

/// The part of an [`Observer`] its list's lock guards.
struct Links {
    prev: *mut Observer,
    next: *mut Observer,
    state: State,
    /// The port a cancel upgraded to take the packet back, dropped with the observation once
    /// no spinning lock is held (see "Dropping what a post upgraded").
    held: Option<Arc<Port>>,
}

/// One observation: a request for one packet in a port the first time its object asserts any
/// of its signals (see "Observations"). Heap-allocated by [`observe`] and freed by whoever
/// takes it off its list (see "Who frees an observation").
pub struct Observer {
    /// Its place on its object's list, and its state: under that list's lock.
    links: UnsafeCell<Links>,
    /// Its place in its port's queue, and its packet: under the port's lock.
    packet: UnsafeCell<PacketLink>,
    /// The list it is on, kept alive by it (not the object).
    list: Arc<ObserverList>,
    /// The pid of the process whose table holds `handle`.
    owner: u64,
    /// The handle it was made through.
    handle: Handle,
    key: u64,
    signals: u32,
    port: Weak<Port>,
}

// SAFETY: the fields that change (`links`, `packet`) are only reached under the lock that
// guards each (its list's, its port's), from whichever core holds it; the rest never change
// after `observe` made it. It is freed only by whoever took it off its list (see "Who frees an
// observation"), when no other core can reach it any more.
unsafe impl Send for Observer {}
// SAFETY: as for `Send`: shared access from several cores goes through those locks.
unsafe impl Sync for Observer {}

impl Observer {
    /// Its place in its port's queue and its packet. Use only under the port's lock, or while
    /// it is on no port's queue and its poster or reader is the only one to touch it.
    ///
    /// # Safety
    ///
    /// `obs` points at a live observation.
    pub(super) unsafe fn packet_link(obs: *mut Observer) -> *mut PacketLink {
        // SAFETY: the caller's guarantee; this only takes the cell's address.
        unsafe { (*obs).packet.get() }
    }
}

/// The observations of one object, an intrusive doubly linked list of [`Observer`]s. Shared
/// (`Arc`) between the object and its observations, so an observation can always reach it
/// without owning the object.
pub struct ObserverList {
    head: IrqSpinLock<Head>,
}

/// An observer list's state, under its lock.
struct Head {
    /// The first observation (null: none).
    first: *mut Observer,
    /// How many observations are on the list, armed or posted: at most
    /// [`OBSERVERS_PER_OBJECT`], which [`observe`] checks (after freeing those whose port is
    /// gone). So a walk of the list, `notify`'s included, never passes more than that many.
    live: usize,
}

// SAFETY: the pointer is only followed under the list's lock (see `Observer`).
unsafe impl Send for Head {}

/// A held observer-list lock (ktest builds count it per core; see [`observer_lock_held`]).
struct ListGuard<'a> {
    /// Dropped first, while the lock still keeps interrupts off on this core.
    #[cfg(feature = "ktest")]
    _held: tests::HeldMark,
    head: IrqSpinGuard<'a, Head>,
}

/// Whether the running core holds an observer list's lock (ktest builds): a port's teardown
/// asserts that it does not (see "Dropping what a post upgraded").
#[cfg(feature = "ktest")]
pub fn observer_lock_held() -> bool {
    tests::held_here()
}

/// Observations freed by a cancel or by `notify`, chained through their `next` links, and
/// freed with whatever they hold when this is dropped. Their takers drop it once they hold no
/// spinning lock (see "Dropping what a post upgraded").
#[must_use = "dropping it frees the observations; drop it once no spinning lock is held"]
pub struct Freed {
    first: *mut Observer,
}

impl Freed {
    /// Nothing freed yet.
    pub const fn new() -> Freed {
        Freed {
            first: ptr::null_mut(),
        }
    }

    /// Adds `obs`, which its taker has just taken off its list.
    ///
    /// # Safety
    ///
    /// `obs` is live, on no list or queue any more, and nothing else will reach it.
    unsafe fn push(&mut self, obs: *mut Observer) {
        // SAFETY: the caller's guarantee: nobody else touches `obs` any more.
        unsafe { (*(*obs).links.get()).next = self.first };
        self.first = obs;
    }
}

impl Default for Freed {
    fn default() -> Freed {
        Freed::new()
    }
}

impl Drop for Freed {
    fn drop(&mut self) {
        let mut at = self.first;
        while !at.is_null() {
            // SAFETY: every observation in the chain came from `Box::into_raw` in `observe`,
            // was taken off its list and queue by whoever pushed it, and is freed only here.
            let mut obs = unsafe { Box::from_raw(at) };
            at = obs.links.get_mut().next;
            drop(obs);
        }
    }
}

impl ObserverList {
    /// An empty list, for a new object.
    pub fn new() -> Arc<ObserverList> {
        Arc::new(ObserverList {
            head: IrqSpinLock::new(Head {
                first: ptr::null_mut(),
                live: 0,
            }),
        })
    }

    fn lock(&self) -> ListGuard<'_> {
        let head = self.head.lock();
        ListGuard {
            #[cfg(feature = "ktest")]
            _held: tests::HeldMark::new(),
            head,
        }
    }

    /// [`notify`](ObserverList::notify) from a thread holding no spinning lock (asserted:
    /// interrupts are on), so the last reference to a port it upgraded is never dropped under
    /// one (see "Dropping what a post upgraded"), for an object whose `asserted` signals
    /// cannot be withdrawn (a process or thread that has exited).
    pub fn notify_unlocked(&self, asserted: u32) {
        self.notify_unlocked_if(asserted, || true);
    }

    /// [`notify_unlocked`](ObserverList::notify_unlocked) that posts `asserted` only while
    /// `still` holds, checked under the list's lock (see [`notify`](ObserverList::notify)).
    pub fn notify_unlocked_if(&self, asserted: u32, still: impl Fn() -> bool) {
        if asserted != 0 {
            self.notify_unlocked_with(|| if still() { asserted } else { 0 });
        }
    }

    /// [`notify_unlocked`](ObserverList::notify_unlocked) that posts the signals `current`
    /// says the object asserts, read under the list's lock (see
    /// [`notify`](ObserverList::notify)).
    pub fn notify_unlocked_with(&self, current: impl Fn() -> u32) {
        self.notify(current);
    }

    /// Posts every armed observation that asks for any of the signals the object asserts now:
    /// marks it posted and links its packet into its port (`data[1]` those signals), or frees
    /// it if its port is gone; then, past the list's lock, wakes the threads waiting for those
    /// ports' signal. Called wherever the object's `wake_all` is, after its own lock is
    /// released, in thread context and never under a spinning lock (asserted: interrupts are
    /// on), through [`notify_unlocked`](ObserverList::notify_unlocked) or a [`Notify`]; a
    /// timer's fire and an interrupt's post call it from a deferred-work thread. It never
    /// allocates, blocks or fails, and takes only spinning locks.
    ///
    /// `current` gives the signals the object asserts now. It is called under the list's
    /// lock, each time that is taken and the list is not empty, before anything is posted, so
    /// a signal withdrawn between the change and its notify (a read that emptied a channel's
    /// queue, a timer re-armed, see `timer`'s "Firing") is not posted: an
    /// observation linked after the withdrawal is linked under this lock after it, so a notify
    /// that finds it there finds the signal gone too. `current` may take the object's own state
    /// lock (a channel's core, a timer's state, an exit status), which comes after an observer
    /// list (see "Locks"), and returns 0 if nothing is to be posted.
    fn notify(&self, current: impl Fn() -> u32) {
        #[cfg(feature = "ktest")]
        tests::notifying(self);
        assert!(
            interrupts::are_enabled(),
            "wait: notify under a spinning lock or in interrupt context"
        );
        let now = time::nanos_since_boot();
        loop {
            // Dropped after the list's lock: a port upgraded here may become the last
            // reference to it, and an observation freed here holds a charge and references.
            let mut kept: [Option<Arc<Port>>; NOTIFY_BATCH] = [const { None }; NOTIFY_BATCH];
            let mut freed = Freed::new();
            let full = {
                let mut list = self.lock();
                let mut n = 0;
                // Under the list's lock: a withdrawn signal is not posted (see `current`). An
                // empty list has nothing to post, so `current`, which may take the object's
                // own lock (a channel's core, on every write), is not called then.
                let asserted = if list.head.first.is_null() {
                    0
                } else {
                    current()
                };
                let mut at = if asserted != 0 {
                    list.head.first
                } else {
                    ptr::null_mut()
                };
                while !at.is_null() {
                    #[cfg(feature = "ktest")]
                    sched::budget::step();
                    // SAFETY: an observation on the list is live while the list's lock is
                    // held; its links are ours under it.
                    let (next, state) = unsafe {
                        let links = &*(*at).links.get();
                        (links.next, links.state)
                    };
                    // SAFETY: as above; these fields never change.
                    let obs = unsafe { &*at };
                    if state == State::Armed && obs.signals & asserted != 0 {
                        if n == NOTIFY_BATCH {
                            break;
                        }
                        match obs.port.upgrade() {
                            None => {
                                // SAFETY: on this list, whose lock is held; once off it, it is
                                // on no port's queue (it is armed) and nothing reaches it.
                                unsafe {
                                    remove(&mut list.head, at);
                                    freed.push(at);
                                }
                            }
                            Some(port) => {
                                #[cfg(feature = "ktest")]
                                tests::after_upgrade();
                                // SAFETY: under the list's lock, so the state is ours; armed,
                                // so on no port's queue.
                                unsafe {
                                    (*(*at).links.get()).state = State::Posted;
                                    port.post(
                                        at,
                                        Packet {
                                            key: obs.key,
                                            kind: PACKET_SIGNAL,
                                            reserved: 0,
                                            data: [
                                                u64::from(obs.signals),
                                                u64::from(asserted),
                                                now,
                                                0,
                                            ],
                                        },
                                    );
                                }
                                kept[n] = Some(port);
                                n += 1;
                            }
                        }
                    }
                    at = next;
                }
                !at.is_null()
            };
            drop(freed);
            // The threads waiting for the posted ports' signal, woken past the list's lock
            // (`Port::post` does not): a port's waiters are as many as users park there, and
            // `wake_all` takes them in batches, letting go of their list's lock between
            // batches. Each port once; the packets are queued already, so a waiter that links
            // from now on sees them.
            for (i, port) in kept.iter().enumerate() {
                let Some(port) = port else { break };
                if !kept[..i].iter().flatten().any(|k| Arc::ptr_eq(k, port)) {
                    port.waiters().wake_all();
                }
            }
            #[cfg(feature = "ktest")]
            tests::before_drop_kept(self, &kept);
            drop(kept);
            // A full batch: what was posted is posted now, so the next round goes on past it.
            if !full {
                return;
            }
        }
    }

    /// Cancels the observations made through `handle` in the table of process `owner` (see
    /// [`cancel_observers`]).
    fn cancel(&self, owner: u64, handle: Handle) -> Freed {
        let mut freed = Freed::new();
        let mut list = self.lock();
        let mut at = list.head.first;
        while !at.is_null() {
            #[cfg(feature = "ktest")]
            sched::budget::step();
            // SAFETY: as in `notify`.
            let (next, state) = unsafe {
                let links = &*(*at).links.get();
                (links.next, links.state)
            };
            // SAFETY: as in `notify`.
            let obs = unsafe { &*at };
            if obs.owner == owner && obs.handle == handle {
                let take = match state {
                    State::Armed => Some(None),
                    // A port that is gone has no reader left and nobody walks its queue any
                    // more: the observation can go.
                    State::Posted => match obs.port.upgrade() {
                        None => Some(None),
                        // SAFETY: `at` is live and its port is `port`.
                        Some(port) => match unsafe { port.withdraw(at) } {
                            true => {
                                #[cfg(feature = "ktest")]
                                tests::WITHDRAWN.fetch_add(1, Ordering::SeqCst);
                                Some(Some(port))
                            }
                            // Taken by a reader, which holds the port until it has consumed
                            // the observation (under this list's lock): it frees it, and this
                            // reference is not the port's last.
                            false => {
                                #[cfg(feature = "ktest")]
                                tests::SKIPPED.fetch_add(1, Ordering::SeqCst);
                                assert!(
                                    Arc::strong_count(&port) > 1,
                                    "wait: a taken packet's port has no reader"
                                );
                                None
                            }
                        },
                    },
                };
                if let Some(port) = take {
                    // SAFETY: on this list, whose lock is held, and on no port's queue any
                    // more; once off the list nothing else reaches it.
                    unsafe {
                        remove(&mut list.head, at);
                        (*(*at).links.get()).held = port;
                        freed.push(at);
                    }
                }
            }
            at = next;
        }
        drop(list);
        freed
    }

    /// How many observations are on the list (ktest builds): counted, and checked against
    /// the count the list keeps.
    #[cfg(feature = "ktest")]
    pub fn len(&self) -> usize {
        let list = self.lock();
        let (mut n, mut at) = (0, list.head.first);
        while !at.is_null() {
            n += 1;
            // SAFETY: as in `notify`.
            at = unsafe { (*(*at).links.get()).next };
        }
        assert_eq!(n, list.head.live, "wait: an observer list miscounts");
        n
    }
}

/// Links `obs` at the head of the list `head` belongs to.
///
/// # Safety
///
/// The list's lock is held (`head` is its guarded value), and `obs` is live and on no list.
unsafe fn push(head: &mut Head, obs: *mut Observer) {
    // SAFETY: the caller's guarantees: the links of `obs` and of the list's first observation
    // are guarded by the held lock.
    unsafe {
        let links = &mut *(*obs).links.get();
        links.prev = ptr::null_mut();
        links.next = head.first;
        if !head.first.is_null() {
            (*(*head.first).links.get()).prev = obs;
        }
    }
    head.first = obs;
    head.live += 1;
}

/// Unlinks `obs` from the list `head` belongs to.
///
/// # Safety
///
/// The list's lock is held (`head` is its guarded value), and `obs` is on that list.
unsafe fn remove(head: &mut Head, obs: *mut Observer) {
    // SAFETY: the caller's guarantees: `obs` and its neighbours are on the list, whose lock
    // guards their links.
    unsafe {
        let links = &mut *(*obs).links.get();
        let (prev, next) = (links.prev, links.next);
        if prev.is_null() {
            head.first = next;
        } else {
            (*(*prev).links.get()).next = next;
        }
        if !next.is_null() {
            (*(*next).links.get()).prev = prev;
        }
        links.prev = ptr::null_mut();
        links.next = ptr::null_mut();
    }
    head.live -= 1;
}

/// Makes a one-shot observation (`wait_async`): the first time `object` asserts any of
/// `signals`, a signal packet with `key` is queued in `port`. `object` is what `handle` names
/// in the table of `owner` (the caller looked it up there and checked the rights); the
/// observation follows that handle (see "Observations"). Allocated for `job`
/// ([`OBSERVER_HEADROOM`]).
///
/// Links first, then checks the signals, posting at once if one is asserted. `WrongType` if
/// `object` cannot be observed (see [`observers_of`]); `NoMemory` if `job` has no room, the
/// handle has [`OBSERVERS_PER_HANDLE`] live observations already, or the object has
/// [`OBSERVERS_PER_OBJECT`] (observations whose port is gone are freed as the list is walked,
/// and do not count); `BadHandle` if `handle` no longer names it (another thread closed or
/// moved it meanwhile). The walk passes at most [`OBSERVERS_PER_OBJECT`] observations.
pub fn observe(
    object: &Object,
    owner: &Process,
    handle: Handle,
    signals: u32,
    port: &Arc<Port>,
    key: u64,
    job: &Arc<Job>,
) -> Result<(), Error> {
    let list = observers_of(object).ok_or(Error::WrongType)?;
    let obs = Box::into_raw(heap::charging(job, OBSERVER_HEADROOM, || {
        Box::new(Observer {
            links: UnsafeCell::new(Links {
                prev: ptr::null_mut(),
                next: ptr::null_mut(),
                state: State::Armed,
                held: None,
            }),
            packet: UnsafeCell::new(PacketLink::new()),
            list: list.clone(),
            owner: owner.pid,
            handle,
            key,
            signals,
            port: Arc::downgrade(port),
        })
    })?);
    // Dropped after the locks: the dead observations the count below frees.
    let mut dead = Freed::new();
    let linked = {
        // Under the owner's table lock, so a close (or move) of `handle` comes either before,
        // and this sees it gone, or after, and its cancel finds the observation.
        let table = owner.handles.lock();
        if !table.names(handle) {
            Err(Error::BadHandle)
        } else {
            let mut list = list.lock();
            let mut live = 0;
            let mut at = list.head.first;
            while !at.is_null() {
                #[cfg(feature = "ktest")]
                sched::budget::step();
                // SAFETY: as in `notify`.
                let o = unsafe { &*at };
                // SAFETY: as in `notify`.
                let next = unsafe { (*o.links.get()).next };
                if o.port.strong_count() == 0 {
                    // Its port is gone (whichever handle made it): armed, it can never post;
                    // posted, nobody can read the packet, and nobody walks the dead port's
                    // queue. It does not count, and goes now.
                    // SAFETY: on this list, whose lock is held; once off it, nothing reaches
                    // it (see "Who frees an observation").
                    unsafe {
                        remove(&mut list.head, at);
                        dead.push(at);
                    }
                } else if o.owner == owner.pid && o.handle == handle {
                    live += 1;
                }
                at = next;
            }
            // Both counts under this lock, so neither can be passed by observations made
            // through other handles (or other processes) at the same time.
            if live >= OBSERVERS_PER_HANDLE || list.head.live >= OBSERVERS_PER_OBJECT {
                Err(Error::NoMemory)
            } else {
                // SAFETY: under the list's lock; `obs` is new and on no list.
                unsafe { push(&mut list.head, obs) };
                Ok(())
            }
        }
    };
    drop(dead);
    if let Err(e) = linked {
        // SAFETY: never linked anywhere: only this function knows it.
        drop(unsafe { Box::from_raw(obs) });
        return Err(e);
    }
    // Link, then check: a change after the link notifies the list and finds it. What is
    // posted is read again under the list's lock: a signal withdrawn meanwhile is not.
    if signals_of(object) & signals != 0 {
        list.notify_unlocked_with(|| signals_of(object));
    }
    Ok(())
}

/// Cancels the observations made through `handle` in the table of process `owner_pid` on
/// `object`, because the handle has left that table (closed, moved into a message or a new
/// process, or dropped with the process's table): an armed one goes, and a posted one whose
/// packet is still queued in its port goes with its packet (Review Focus 2). One whose packet
/// a reader has taken is left to that reader, which consumes it. Call after the handle has
/// left the table under the table's lock, either still holding it or once it has been let go:
/// an `observe` holds that lock from its check that the handle names the object until it has
/// linked, so once the handle has left, none through it is under way and none can begin (a
/// handle value is never reissued). Never under an object's own lock; drop the result once no
/// spinning lock is held. One walk of the object's observer list (at most
/// [`OBSERVERS_PER_OBJECT`] observations).
pub fn cancel_observers(object: &Object, owner_pid: u64, handle: Handle) -> Freed {
    match observers_of(object) {
        Some(list) => list.cancel(owner_pid, handle),
        None => Freed::new(),
    }
}

/// Ends what a handle that has left the table of process `pid` (moved into a message or a new
/// process) still has going, once that table's lock has been let go: cancels the observations
/// made through it ([`cancel_observers`], one walk of one observer list), frees what that
/// cancelled, and wakes the threads waiting on its object ([`wake_waiters_of`]: a wait through
/// it ends with `BadHandle`). Called handle by handle with no lock held, so that no hold of a
/// table's lock grows with how many handles a call moves (invariant L7).
pub fn handle_left(object: &Object, pid: u64, handle: Handle) {
    drop(cancel_observers(object, pid, handle));
    wake_waiters_of(object);
}

/// Frees the observation whose packet a `port_wait` took (`Port::take`): takes it off its
/// object's list. Called after the port's lock is dropped, holding the port.
///
/// # Safety
///
/// `obs` is live, posted, and its packet was taken off its port's queue by the caller, which
/// still holds that port (so no cancel frees it meanwhile; see "Who frees an observation").
pub(super) unsafe fn consume(obs: *mut Observer) {
    {
        // SAFETY: the caller's guarantee: `obs` is live until it is freed below, and only
        // this reader frees it.
        let list = unsafe { &(*obs).list };
        let mut list = list.lock();
        // SAFETY: under the list's lock; a taken observation stays on its list until here.
        unsafe {
            assert_eq!(
                (*(*obs).links.get()).state,
                State::Posted,
                "wait: consuming an armed observation"
            );
            remove(&mut list.head, obs);
        }
    }
    // SAFETY: off its list and its port's queue: nothing reaches it any more.
    drop(unsafe { Box::from_raw(obs) });
}

#[cfg(feature = "ktest")]
pub(crate) mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

    use sumi_abi::{
        Error, JobLimits, MSG_MAX_BYTES, OBSERVERS_PER_OBJECT, SIG_PEER_CLOSED, SIG_READABLE,
        SIG_WRITABLE,
    };

    use super::*;
    use crate::arch::percpu::{self, MAX_CPUS};
    use crate::ktest::ktest;
    use crate::mm::vmm::AddressSpace;
    use crate::object::channel::{self, END_RIGHTS, End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::{self, ExitStatus, ThreadId, ThreadState};
    use crate::sync::IrqSpinLock;
    use crate::time;
    use crate::user::TEST_WAIT_RULES_ELF;
    use crate::user::identity::Identity;
    use crate::user::process;

    /// How many posted observations cancels have taken back out of their ports, and how many
    /// they left to the reader that had taken their packets (for race tests).
    pub(super) static WITHDRAWN: AtomicU32 = AtomicU32::new(0);
    pub(super) static SKIPPED: AtomicU32 = AtomicU32::new(0);

    /// The thread whose next [`Notify`] with something to notify pauses before notifying (0:
    /// none), until [`FIRE_RELEASE`] is set (at most 5 s), with [`FIRE_IN_WINDOW`] set
    /// meanwhile: it widens the window between a channel change and its deferred notify.
    pub(crate) static FIRE_HOLD_BY: AtomicU64 = AtomicU64::new(0);
    pub(crate) static FIRE_IN_WINDOW: AtomicBool = AtomicBool::new(false);
    pub(crate) static FIRE_RELEASE: AtomicBool = AtomicBool::new(false);

    pub(super) fn hold_before_fire() {
        let me = sched::current_id();
        if me == 0
            || FIRE_HOLD_BY
                .compare_exchange(me, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        FIRE_IN_WINDOW.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        while !FIRE_RELEASE.swap(false, Ordering::SeqCst)
            && time::nanos_since_boot() - start < 5_000_000_000
        {
            sched::sleep(1_000_000);
        }
        FIRE_IN_WINDOW.store(false, Ordering::SeqCst);
    }

    /// The observer list (its address) whose next notify that posted something pauses before
    /// it drops the ports it kept (0: none), until [`release_kept`] (at most 10 s), with
    /// [`KEPT_HELD`] set meanwhile: so a test can close a port's last handle while a notify
    /// holds it.
    static HOLD_KEPT_FOR: AtomicUsize = AtomicUsize::new(0);
    static KEPT_HELD: AtomicBool = AtomicBool::new(false);

    /// The pause of a notify of `list` before it drops `kept` (see [`HOLD_KEPT_FOR`]). No lock
    /// is held there and interrupts are on: it yields.
    pub(super) fn before_drop_kept(list: &ObserverList, kept: &[Option<Arc<Port>>]) {
        if !kept.iter().any(Option::is_some)
            || HOLD_KEPT_FOR
                .compare_exchange(
                    ptr::from_ref(list).addr(),
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
        {
            return;
        }
        KEPT_HELD.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        while KEPT_HELD.load(Ordering::SeqCst) {
            if time::nanos_since_boot().saturating_sub(start) >= 10_000_000_000 {
                KEPT_HELD.store(false, Ordering::SeqCst);
                break;
            }
            sched::yield_now();
        }
    }

    /// Makes the next notify of `list` that posts something pause before it drops the ports it
    /// kept.
    pub(crate) fn hold_kept(list: &ObserverList) {
        KEPT_HELD.store(false, Ordering::SeqCst);
        HOLD_KEPT_FOR.store(ptr::from_ref(list).addr(), Ordering::SeqCst);
    }

    /// Returns once a notify pauses as [`hold_kept`] asked (at most 10 s, else panics). Spins
    /// with `yield_now`, never sleeping (the notify may be a held core's deferred work).
    pub(crate) fn wait_kept_held() {
        let start = time::nanos_since_boot();
        while !KEPT_HELD.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 10_000_000_000,
                "wait: no notify paused before dropping what it kept"
            );
            sched::yield_now();
        }
    }

    /// Lets the paused notify go on and drop what it kept.
    pub(crate) fn release_kept() {
        KEPT_HELD.store(false, Ordering::SeqCst);
    }

    /// The observer list (its address) whose notifies [`notifying`] records; 0 for none.
    static WATCHED: AtomicUsize = AtomicUsize::new(0);
    /// Whether interrupts were on in the last notify of [`WATCHED`]'s list: [`NOT_SEEN`],
    /// [`SEEN_OFF`] or [`SEEN_ON`].
    static WATCHED_IRQS: AtomicU32 = AtomicU32::new(NOT_SEEN);
    pub(crate) const NOT_SEEN: u32 = 0;
    pub(crate) const SEEN_OFF: u32 = 1;
    pub(crate) const SEEN_ON: u32 = 2;

    /// Records, for a notify of `list`, whether interrupts are on, if `list` is watched
    /// ([`watch_notifies`]).
    pub(super) fn notifying(list: &ObserverList) {
        if WATCHED.load(Ordering::SeqCst) == ptr::from_ref(list).addr() {
            let seen = if interrupts::are_enabled() {
                SEEN_ON
            } else {
                SEEN_OFF
            };
            WATCHED_IRQS.store(seen, Ordering::SeqCst);
        }
    }

    /// Watches the notifies of `list` from now on (one list at a time): [`watched_notify`]
    /// tells whether interrupts were on in the last one.
    pub(crate) fn watch_notifies(list: &ObserverList) {
        WATCHED_IRQS.store(NOT_SEEN, Ordering::SeqCst);
        WATCHED.store(ptr::from_ref(list).addr(), Ordering::SeqCst);
    }

    /// Whether interrupts were on in the last notify of the watched list ([`NOT_SEEN`],
    /// [`SEEN_OFF`], [`SEEN_ON`]); stops watching.
    pub(crate) fn watched_notify() -> u32 {
        WATCHED.store(0, Ordering::SeqCst);
        WATCHED_IRQS.load(Ordering::SeqCst)
    }

    pub(crate) fn withdrawn() -> u32 {
        WITHDRAWN.load(Ordering::SeqCst)
    }

    pub(crate) fn skipped() -> u32 {
        SKIPPED.load(Ordering::SeqCst)
    }

    /// How many observer-list locks each core holds now.
    static HELD: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

    /// Marks an observer-list lock held on the running core while it lives. Made and dropped
    /// with that lock held, so with interrupts off, on one core.
    pub(super) struct HeldMark(u32);

    impl HeldMark {
        pub(super) fn new() -> HeldMark {
            let core = percpu::index();
            // Relaxed: only this core touches its own counter, with interrupts off.
            HELD[core as usize].fetch_add(1, Ordering::Relaxed);
            HeldMark(core)
        }
    }

    impl Drop for HeldMark {
        fn drop(&mut self) {
            // Relaxed: as in `new`.
            HELD[self.0 as usize].fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Whether the running core holds an observer-list lock. Only meaningful with interrupts
    /// off, or when the answer is "no" for the caller's own locks.
    pub(super) fn held_here() -> bool {
        // Relaxed: only this core writes its own counter.
        HELD[percpu::index() as usize].load(Ordering::Relaxed) != 0
    }

    pub(crate) fn job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job")
    }

    /// A process of `job` with no thread, to hold the handles waits and observations go
    /// through.
    pub(crate) fn process(job: &Arc<Job>) -> Arc<Process> {
        let space = AddressSpace::new_user(job).expect("a PML4 frame");
        let slot = Process::reserve(job).expect("room for a process");
        Process::new(
            slot,
            "wait-test",
            Identity::ROOT,
            space,
            HandleTable::new(job),
        )
        .expect("room for a process")
    }

    /// Puts `end` into the table of `p`; returns its handle there.
    pub(crate) fn hold(p: &Process, end: Arc<End>) -> Handle {
        p.handles
            .lock()
            .insert(Object::Channel(end), END_RIGHTS)
            .expect("room for a handle")
    }

    /// Writes `bytes` on `end` (charged to the job that created its channel), from a table of
    /// `job`.
    pub(crate) fn write(job: &Arc<Job>, end: &End, bytes: &[u8]) {
        let mut m = Message::new(end, Identity::ROOT.stamp(1, 1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        let mut t = HandleTable::new(job);
        end.write(m, &mut t, &[]).expect("the write");
    }

    /// Sleeps until `done` holds; false if thread `id` exits first. (Sleeps, not yields:
    /// this thread's kernel level would keep the CPU from a user thread it waits for.)
    pub(crate) fn until(id: ThreadId, mut done: impl FnMut() -> bool) -> bool {
        loop {
            if done() {
                return true;
            }
            if matches!(sched::thread_state(id), Some(ThreadState::Exited(_)) | None) {
                return false;
            }
            sched::sleep(1_000_000);
        }
    }

    /// Yields until thread `id` is blocked; false if it exits first.
    pub(crate) fn until_blocked(id: ThreadId) -> bool {
        until(id, || sched::thread_state(id) == Some(ThreadState::Blocked))
    }

    /// Yields until a message is queued for `end`, then reads it; `None` if thread `id` exits
    /// first.
    fn next_message(id: ThreadId, end: &End) -> Option<alloc::vec::Vec<u8>> {
        let mut t = HandleTable::new(&Job::root());
        let mut got = None;
        until(id, || match end.read(&mut t, MSG_MAX_BYTES, 0) {
            Ok(r) => {
                got = Some(r.bytes().to_vec());
                true
            }
            Err(_) => false,
        });
        got
    }

    ktest!(wait_rules_hold, {
        let job = job();
        let (mine, theirs) = channel::create(&job).expect("room for a channel");
        // `theirs` moves into the program's bootstrap: the program is the end's only holder.
        let (_, program) = process::spawn(
            &job,
            TEST_WAIT_RULES_ELF,
            "wait_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), END_RIGHTS),
            ],
            b"debug_log\0partner\0",
        )
        .expect("wait_rules loads");
        let id = program.thread_id();
        // It blocks in channel_read_blocking after writing `ready`.
        if next_message(id, &mine).as_deref() == Some(b"ready") && until_blocked(id) {
            write(&job, &mine, b"ping");
            // It blocks in wait_one after writing `wait`; closing this end wakes it.
            if next_message(id, &mine).as_deref() == Some(b"wait") && until_blocked(id) {
                drop(mine);
            }
        }
        assert_eq!(
            program.wait_exit(),
            ExitStatus::Exited(0),
            "number of the first wait rule that failed"
        );
        drop(program);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Hands an end to a kernel thread (whose entry takes no arguments).
    static END: IrqSpinLock<Option<Arc<End>>> = IrqSpinLock::new(None);

    /// A wait result as an exit code: the signals, or the error's (negative) code.
    pub(crate) fn code(result: Result<u32, Error>) -> i64 {
        result.map_or_else(|e| e as i64, i64::from)
    }

    /// Waits without a deadline on the end in [`END`] for READABLE or PEER_CLOSED; exits with
    /// [`code`].
    fn wait_on_end() {
        let end = END.lock().take().expect("an end to wait on");
        let result = wait_one(
            &Waitable::Channel(end),
            SIG_READABLE | SIG_PEER_CLOSED,
            None,
        );
        sched::exit(code(result))
    }

    /// Starts [`wait_on_end`] on `end` and returns once it is blocked.
    fn spawn_waiter(end: &Arc<End>) -> ThreadId {
        *END.lock() = Some(end.clone());
        let id = sched::spawn_kernel(wait_on_end, "waiter").expect("a thread");
        assert!(until_blocked(id), "the waiter ended without blocking");
        id
    }

    ktest!(wait_returns_when_readable, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        write(&job, &a, b"hi");
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_READABLE | SIG_WRITABLE))
        );
        // Already asserted: no blocking at all, even when polling.
        let b = Waitable::Channel(b);
        assert_eq!(
            wait_one(&b, SIG_READABLE, Some(0)),
            Ok(SIG_READABLE | SIG_WRITABLE)
        );
    });

    ktest!(wait_wakes_on_peer_close, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        drop(a);
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_PEER_CLOSED))
        );
    });

    ktest!(woken_waiter_rechecks, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        let waiter = sched::lookup(id).expect("the waiter is registered");
        let wakes = waiter.wakes.load(Ordering::SeqCst);
        // A wakeup with nothing asserted: the waiter checks, finds nothing and blocks again.
        // It may run at once on another core, so only the wakeup itself is checked here.
        b.waiters().wake_all();
        assert_eq!(
            waiter.wakes.load(Ordering::SeqCst),
            wakes + 1,
            "the waiter was woken"
        );
        drop(waiter);
        sched::yield_now();
        assert!(
            until_blocked(id),
            "the waiter returned on a spurious wakeup"
        );
        write(&job, &a, b"hi");
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_READABLE | SIG_WRITABLE))
        );
    });

    ktest!(wait_times_out, {
        let job = job();
        let (_a, b) = channel::create(&job).expect("room for a channel");
        let b = Waitable::Channel(b);
        let start = time::nanos_since_boot();
        assert_eq!(
            wait_one(&b, SIG_READABLE, Some(start + 20_000_000)),
            Err(Error::TimedOut)
        );
        let ms = time::nanos_since_boot().saturating_sub(start) / 1_000_000;
        assert!((20..200).contains(&ms), "timed out after {ms} ms");
        // A deadline already passed polls once.
        assert_eq!(wait_one(&b, SIG_READABLE, Some(0)), Err(Error::TimedOut));
        assert_eq!(wait_one(&b, SIG_WRITABLE, Some(0)), Ok(SIG_WRITABLE));
        // Objects without signals cannot be waited on.
        assert!(Waitable::from_object(Object::DebugLog).is_none());
    });

    static LIST: WaiterList = WaiterList::new();

    /// Exits from inside a wait, while linked into [`LIST`].
    fn exit_while_linked() {
        let _ = sched::block_on(&[&LIST], None, || -> Option<()> { sched::exit(5) });
    }

    ktest!(exit_while_waiting_unlinks, {
        let id = sched::spawn_kernel(exit_while_linked, "exits-linked").expect("a thread");
        // Reaping frees its stack, where its node was.
        assert_eq!(sched::join(id), ExitStatus::Exited(5));
        assert_eq!(LIST.linked_count(), 0);
        LIST.wake_all();
    });

    /// Hands a process and a handle in its table to a kernel thread.
    static WAIT_IN: IrqSpinLock<Option<(Arc<Process>, Handle)>> = IrqSpinLock::new(None);
    static CLOSE_IN: IrqSpinLock<Option<(Arc<Process>, Handle)>> = IrqSpinLock::new(None);

    /// Waits, without a deadline, through the handle in [`WAIT_IN`] (as `wait_one` does for a
    /// user thread of that process) for READABLE; exits with [`code`].
    fn wait_through_handle() {
        let (p, h) = WAIT_IN.lock().take().expect("a handle to wait through");
        let result = wait_handle(&p, h, SIG_READABLE, None);
        drop(p);
        sched::exit(code(result))
    }

    /// Closes the handle in [`CLOSE_IN`] (as `handle_close` does for a user thread of that
    /// process).
    fn close_from_thread() {
        let (p, h) = CLOSE_IN.lock().take().expect("a handle to close");
        p.close_handle(h).expect("the handle is open");
    }

    /// Sleeps until thread `id` has exited, at most `ns`; whether it did.
    pub(crate) fn exited_within(id: ThreadId, ns: u64) -> bool {
        let start = time::nanos_since_boot();
        loop {
            match sched::thread_state(id) {
                Some(ThreadState::Exited(_)) | None => return true,
                _ if time::nanos_since_boot().saturating_sub(start) >= ns => return false,
                _ => sched::sleep(1_000_000),
            }
        }
    }

    ktest!(close_wakes_waiter, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        // A kernel helper process; `b` is in its table only.
        let p = process(&job);
        let hb = hold(&p, b);
        *WAIT_IN.lock() = Some((p.clone(), hb));
        let waiter = sched::spawn_kernel(wait_through_handle, "handle-waiter").expect("a thread");
        assert!(until_blocked(waiter), "the waiter ended without blocking");
        // Another thread closes the handle the waiter waits through.
        *CLOSE_IN.lock() = Some((p.clone(), hb));
        let closer = sched::spawn_kernel(close_from_thread, "closer").expect("a thread");
        assert!(exited_within(closer, 2_000_000_000), "the close hung");
        assert_eq!(sched::join(closer), ExitStatus::Exited(0));
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        // The waiter did not keep the end open.
        assert_eq!(a.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
        drop(p);
        drop(a);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(close_wakes_waiter_while_the_object_stays_open, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        // The kernel keeps `b` open: closing the handle closes nothing, so only the close's
        // own wake can end the wait.
        let hb = hold(&p, b.clone());
        *WAIT_IN.lock() = Some((p.clone(), hb));
        let waiter = sched::spawn_kernel(wait_through_handle, "handle-waiter").expect("a thread");
        assert!(until_blocked(waiter), "the waiter ended without blocking");
        p.close_handle(hb).expect("the handle is open");
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        assert_eq!(a.signals() & SIG_PEER_CLOSED, 0, "b is still open");
        drop(b);
        assert_eq!(a.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
    });

    /// Dropped right after `notify` has upgraded an observation's weak reference to its port
    /// (once armed).
    static DROP_AFTER_UPGRADE: IrqSpinLock<Option<Arc<Port>>> = IrqSpinLock::new(None);

    pub(super) fn after_upgrade() {
        let port = DROP_AFTER_UPGRADE.lock().take();
        drop(port);
    }

    ktest!(no_drop_under_spinlock, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        let hb = hold(&p, b.clone());
        let port = Port::new(&job).expect("room for a port");
        let object = Object::Channel(b);
        observe(&object, &p, hb, SIG_READABLE, &port, 1, &job).unwrap();
        let list = observers_of(&object).expect("an end has observers").clone();
        drop(object);
        let weak = Arc::downgrade(&port);
        // The observation holds the port weakly. Its only other reference goes right after
        // `notify` upgrades it, under the observer list's IrqSpinLock: the upgraded reference
        // becomes the last. The port's teardown asserts that no observer-list lock is held
        // on its core (`observer_lock_held`).
        *DROP_AFTER_UPGRADE.lock() = Some(port);
        write(&job, &a, b"hi");
        assert!(DROP_AFTER_UPGRADE.lock().is_none(), "the hook ran");
        assert!(weak.upgrade().is_none(), "the port was torn down");
        // The posted observation, its port gone, goes with its handle.
        assert_eq!(list.len(), 1);
        p.close_handle(hb).expect("the handle is open");
        assert_eq!(list.len(), 0);
        // A block a weak reference still names stays charged to its job: let go of them.
        drop((p, a, list, weak));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(observers_per_object_capped, {
        // 17 handles to one channel end: 64 observations through each of the first 16 fill the
        // object's 1024, and the 17th handle's first is `NoMemory`. Closing one handle cancels
        // its 64 and makes room. Observations whose port is gone do not count, whichever handle
        // made them.
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        let object = Object::Channel(b.clone());
        let list = observers_of(&object).expect("an end has observers").clone();
        let handles: alloc::vec::Vec<Handle> = (0..OBSERVERS_PER_OBJECT / OBSERVERS_PER_HANDLE + 1)
            .map(|_| hold(&p, b.clone()))
            .collect();
        let (&last, filled) = handles.split_last().expect("17 handles");
        let fill = |port: &Arc<Port>, through: &[Handle]| {
            for (i, &h) in through.iter().enumerate() {
                for k in 0..OBSERVERS_PER_HANDLE {
                    let key = (i * OBSERVERS_PER_HANDLE + k) as u64;
                    observe(&object, &p, h, SIG_READABLE, port, key, &job).expect("room");
                }
            }
        };
        let port = Port::new(&job).expect("room for a port");
        fill(&port, filled);
        assert_eq!(list.len(), OBSERVERS_PER_OBJECT);
        let full = observe(&object, &p, last, SIG_READABLE, &port, 9999, &job);
        assert_eq!(full, Err(Error::NoMemory), "the object's cap");
        p.close_handle(filled[3]).expect("the handle is open");
        assert_eq!(list.len(), OBSERVERS_PER_OBJECT - OBSERVERS_PER_HANDLE);
        observe(&object, &p, last, SIG_READABLE, &port, 9999, &job).expect("room again");
        // With the port gone, all of them are dead: another 16 handles fill the cap again.
        drop(port);
        let port = Port::new(&job).expect("room for a port");
        let open: alloc::vec::Vec<Handle> = handles
            .iter()
            .enumerate()
            .filter_map(|(i, &h)| (i != 3).then_some(h))
            .collect();
        fill(&port, &open);
        assert_eq!(list.len(), OBSERVERS_PER_OBJECT);
        let extra = hold(&p, b.clone());
        let full = observe(&object, &p, extra, SIG_READABLE, &port, 9999, &job);
        assert_eq!(full, Err(Error::NoMemory), "the object's cap, again");
        p.close_handle(extra).expect("the handle is open");
        for h in open {
            p.close_handle(h).expect("the handle is open");
        }
        assert_eq!(list.len(), 0);
        drop((object, list, port, p, a, b));
        assert_eq!(job.usage(), JobLimits::default());
    });
}
