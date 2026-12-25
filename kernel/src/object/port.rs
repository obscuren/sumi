//! Ports: queues of packets (`port_create`, `port_wait`, `port_queue`).
//!
//! A port holds two kinds of packet, taken oldest first:
//! - **signal packets**, posted by observations (`wait_async`, see `wait`'s "Observations").
//!   Each is part of its observation ([`PacketLink`], inside a `wait::Observer`), so posting one
//!   links it into the port and never allocates or fails. They form an intrusive doubly linked
//!   list, so a cancel can take one back out from anywhere in it.
//! - **user packets** (`port_queue`), allocated for the caller's job (in a charging scope of
//!   [`PACKET_HEADROOM`], `mm::heap`) and held by it until read or the port dies. At most
//!   [`PORT_USER_PACKETS_MAX`] at a time (invariant W7): past it `queue_user` is `ShouldWait`, as a full channel is. Signal packets need no
//!   such limit: each is part of an observation, and those are limited already.
//!
//! Each packet gets a sequence number when it is queued; a take picks the head of the two
//! lists with the lower one.
//!
//! **Taking a packet.** [`Port::wait_through`] (and [`Port::wait`] for kernel threads) copies
//! the packet out *under the port's lock*, before it leaves the queue: if the copy faults, the
//! packet stays at the head and the call returns `Fault` (phase 5's commit-point rule). Once it
//! has left, a signal packet's observation is freed by the reader (`wait::consume`), after the
//! port's lock is dropped, while the reader still holds the port.
//!
//! **Oldest waiter first.** The threads in `port_wait` queue up in the port as *takers* (a node
//! on each one's kernel stack, linked under the port's lock), oldest first, and only the first
//! taker may take a packet. Queueing a packet wakes that one taker and nobody else (no herd);
//! a taker that leaves, whether with a packet or without (deadline, kill, closed handle,
//! `Fault`), wakes the next one if a packet is still queued. So a packet is never handed to a
//! thread that then gives up: it stays queued until a taker has copied it out, and goes to the
//! oldest taker still waiting. The ruling "taken versus cancelled" (see `wait`) is untouched:
//! a packet leaves the queue only when its taker has copied it out. Threads waiting for the
//! port's signal (`wait_one`) are a separate list, [`Port::waiters`], woken as for any object.
//! A handle to the port leaving a table wakes every taker, so that each checks its handle
//! again; for that, and only that, the takers are also on a waiter list of their own, woken in
//! batches like any other ([`Port::wake_all`]), never by a walk of the line.
//!
//! **A port that dies** frees its user packets and nothing else: it never walks its signal
//! packets, which stay linked to each other in memory nobody reads any more. Their
//! observations are freed by whoever next takes them off their object's list (a cancel, which
//! finds the port gone). So a cancel never races a teardown over the links.
//!
//! **Locks.** A port's lock comes after observer lists and before waiter lists (see `wait`'s
//! "Locks"). No interrupt takes it: posts come from threads (the deferred-work thread among
//! them, see `sched::deferred`). Every hold is constant work (a post, a take, a withdrawal, a
//! user packet queued, a taker joining or leaving the line, waking its first taker), and the
//! lock is fair (`IrqSpinLock` serves cores in the order they asked), so a deferred-work
//! thread posting to a port waits on its lock for at most one such hold per other core,
//! however hard other threads use the port (invariant L7). A port's teardown frees its user
//! packets and drops their charges, so it runs only in thread context with interrupts on and
//! no spinning lock held (asserted in all builds), never under an observer list's lock
//! (asserted in ktest builds).

use crate::arch::interrupts;
use alloc::collections::LinkedList;
use alloc::sync::Arc;
use core::fmt;
use core::ptr;

use sumi_abi::{Error, Handle, PACKET_USER, PORT_USER_PACKETS_MAX, Packet};

use super::job::{Job, entry_headroom};
use super::wait::{self, KILLED, Observer, WaiterList};
use crate::mm::heap;
use crate::sched::{self, Thread, Wake};
use crate::sync::IrqSpinLock;
use crate::user::process::Process;

/// The headroom of a [`Port`] in its `Arc` (`mm::heap::charging`).
pub const PORT_HEADROOM: u64 = heap::arc_headroom::<Port>();

/// The headroom of a queued user packet: its node in the port's list.
pub const PACKET_HEADROOM: u64 = entry_headroom::<UserPacket>();

/// A queue of packets, and the threads waiting for one or for its signal.
pub struct Port {
    queue: IrqSpinLock<Queue>,
    waiters: WaiterList,
    /// The takers again, as a waiter list: each links into it for the length of each block,
    /// so that a handle to the port leaving a table can wake them all in batches
    /// ([`Port::wake_all`]) without walking the line under the port's lock. A packet wakes
    /// only the first taker, through the line.
    takers: WaiterList,
}

/// A port's packets.
struct Queue {
    /// The oldest and newest signal packet, linked through their [`PacketLink`]s.
    first: *mut Observer,
    last: *mut Observer,
    /// The user packets, oldest first; the list keeps their count, at most
    /// [`PORT_USER_PACKETS_MAX`].
    user: LinkedList<UserPacket>,
    /// The sequence number of the next packet queued.
    next_seq: u64,
    /// The oldest and newest taker: the threads in `port_wait`, oldest first (see "Oldest
    /// waiter first").
    first_taker: *mut Taker,
    last_taker: *mut Taker,
}

// SAFETY: the observation pointers are followed only under the port's lock, and point at
// observations that stay alive while their packets are linked here (see "Who frees an
// observation" in `wait`); a dead port never follows them. The taker pointers are followed
// only under the port's lock, and point at nodes their threads keep in place, and alive, until
// they unlink them under that lock.
unsafe impl Send for Queue {}

/// A thread in `port_wait`, in its port's line of takers: a node on its kernel stack, linked
/// under the port's lock for the length of the wait ([`Port::wait_checking`]).
struct Taker {
    /// The waiting thread, alive while the node is linked.
    thread: *const Thread,
    prev: *mut Taker,
    next: *mut Taker,
}

/// A user packet in a port.
struct UserPacket {
    seq: u64,
    packet: Packet,
}

/// An observation's place in its port's queue, and its packet. Part of a `wait::Observer`;
/// under the port's lock.
pub struct PacketLink {
    prev: *mut Observer,
    next: *mut Observer,
    /// Whether it is in the port's queue now.
    queued: bool,
    seq: u64,
    packet: Packet,
}

impl PacketLink {
    /// Not queued anywhere.
    pub const fn new() -> PacketLink {
        PacketLink {
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
            queued: false,
            seq: 0,
            packet: Packet {
                key: 0,
                kind: 0,
                reserved: 0,
                data: [0; 4],
            },
        }
    }
}

impl Default for PacketLink {
    fn default() -> PacketLink {
        PacketLink::new()
    }
}

/// A packet taken off the queue, to be finished with ([`Port::finish`]) once the port's lock
/// is dropped.
enum Taken {
    /// A signal packet: its observation, which the reader frees.
    Signal(*mut Observer),
    /// A user packet, alone in its list, freed (with its charge) when dropped.
    User(LinkedList<UserPacket>),
}

/// The packet links of `obs`.
///
/// # Safety
///
/// `obs` is live, and the caller holds the lock of the port it is (or is to be) queued in.
unsafe fn link<'a>(obs: *mut Observer) -> &'a mut PacketLink {
    // SAFETY: the caller's guarantees: the links are ours under the port's lock.
    unsafe { &mut *Observer::packet_link(obs) }
}

impl Queue {
    /// Unlinks the signal packet of `obs`.
    ///
    /// # Safety
    ///
    /// `obs` is live and its packet is queued here; the port's lock is held (`self`).
    unsafe fn unlink(&mut self, obs: *mut Observer) {
        // SAFETY: the caller's guarantees: `obs` and its neighbours are queued here, under
        // this lock.
        unsafe {
            let l = link(obs);
            let (prev, next) = (l.prev, l.next);
            if prev.is_null() {
                self.first = next;
            } else {
                link(prev).next = next;
            }
            if next.is_null() {
                self.last = prev;
            } else {
                link(next).prev = prev;
            }
            l.prev = ptr::null_mut();
            l.next = ptr::null_mut();
            l.queued = false;
        }
    }

    fn is_empty(&self) -> bool {
        self.first.is_null() && self.user.is_empty()
    }

    /// Links `taker` at the end of the line.
    ///
    /// # Safety
    ///
    /// `taker` is in place and alive, and on no line, until [`remove_taker`] unlinks it.
    ///
    /// [`remove_taker`]: Queue::remove_taker
    unsafe fn push_taker(&mut self, taker: *mut Taker) {
        // SAFETY: the caller's guarantees; the line's nodes are ours under the port's lock.
        unsafe {
            (*taker).prev = self.last_taker;
            (*taker).next = ptr::null_mut();
            if self.last_taker.is_null() {
                self.first_taker = taker;
            } else {
                (*self.last_taker).next = taker;
            }
        }
        self.last_taker = taker;
    }

    /// Unlinks `taker` from the line.
    ///
    /// # Safety
    ///
    /// `taker` is on this port's line.
    unsafe fn remove_taker(&mut self, taker: *mut Taker) {
        // SAFETY: the caller's guarantee: `taker` and its neighbours are on the line, under
        // the port's lock.
        unsafe {
            let (prev, next) = ((*taker).prev, (*taker).next);
            if prev.is_null() {
                self.first_taker = next;
            } else {
                (*prev).next = next;
            }
            if next.is_null() {
                self.last_taker = prev;
            } else {
                (*next).prev = prev;
            }
        }
    }

    /// Wakes the first taker if a packet is queued: its turn (see "Oldest waiter first").
    /// Takes that thread's lock and a run queue's, which come after the port's.
    fn wake_first_taker(&self) {
        if !self.first_taker.is_null() && !self.is_empty() {
            // SAFETY: a linked taker's thread is alive (see `Taker::thread`).
            sched::wake_waiter(unsafe { &*(*self.first_taker).thread });
        }
    }
}

impl fmt::Debug for Port {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Port").finish_non_exhaustive()
    }
}

impl Port {
    /// An empty port, allocated for `job` ([`PORT_HEADROOM`]).
    pub fn new(job: &Arc<Job>) -> Result<Arc<Port>, Error> {
        heap::charging(job, PORT_HEADROOM, || {
            Arc::new(Port {
                queue: IrqSpinLock::new(Queue {
                    first: ptr::null_mut(),
                    last: ptr::null_mut(),
                    user: LinkedList::new(),
                    next_seq: 0,
                    first_taker: ptr::null_mut(),
                    last_taker: ptr::null_mut(),
                }),
                waiters: WaiterList::new(),
                takers: WaiterList::new(),
            })
        })
    }

    /// `SIG_READABLE` while it holds a packet.
    pub fn signals(&self) -> u32 {
        if self.queue.lock().is_empty() {
            0
        } else {
            sumi_abi::SIG_READABLE
        }
    }

    /// The threads waiting for its signal (`wait_one` for `SIG_READABLE`). The threads in
    /// `port_wait` wait in its line of takers instead (see "Oldest waiter first").
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// Wakes every thread waiting on the port: those waiting for its signal and every taker,
    /// each of which checks its handle again. Called when a handle to it leaves a table
    /// (`wait::wake_waiters_of`), with no lock held. Both are waiter lists, woken in batches
    /// ([`WaiterList::wake_all`]), and the port's lock is not taken: so no lock is held for
    /// longer than a batch, however many threads users park in `port_wait` (invariant L7).
    /// A deferred-work thread posting to the port meanwhile waits on its lock for at most one
    /// post or take per other core: every hold of it is constant work, and the lock serves
    /// cores in the order they asked ([`IrqSpinLock`](crate::sync::IrqSpinLock)), so threads
    /// using the port in a loop cannot keep taking it from under the poster.
    pub fn wake_all(&self) {
        self.waiters.wake_all();
        self.takers.wake_all();
    }

    /// Queues `packet` as a user packet (`kind` [`PACKET_USER`], reserved word 0), allocated
    /// for `job` ([`PACKET_HEADROOM`]) until it is read or the port dies. `NoMemory` if `job` has
    /// no room; `ShouldWait` if the port holds [`PORT_USER_PACKETS_MAX`] user packets already.
    pub fn queue_user(&self, job: &Arc<Job>, packet: Packet) -> Result<(), Error> {
        // Allocated here, before the lock; linked under it without allocating.
        let mut one = heap::charging(job, PACKET_HEADROOM, || {
            let mut one = LinkedList::new();
            one.push_back(UserPacket {
                seq: 0,
                packet: Packet {
                    kind: PACKET_USER,
                    reserved: 0,
                    ..packet
                },
            });
            one
        })?;
        {
            let mut q = self.queue.lock();
            if q.user.len() >= PORT_USER_PACKETS_MAX {
                drop(q);
                // Freed with no lock held.
                drop(one);
                return Err(Error::ShouldWait);
            }
            if let Some(p) = one.front_mut() {
                p.seq = q.next_seq;
            }
            q.next_seq += 1;
            q.user.append(&mut one);
            q.wake_first_taker();
        }
        self.waiters.wake_all();
        Ok(())
    }

    /// Links the packet of the observation `obs`, set to `packet`, at the tail of the queue and
    /// wakes the first taker (one thread: constant work). Never allocates or fails. Called by
    /// `ObserverList::notify`, under the observation's list's lock, holding this port; the
    /// threads waiting for the port's signal are woken by `notify` once it has let go of that
    /// lock ([`WaiterList::wake_all`] of [`waiters`](Port::waiters)), so no walk of a waiter
    /// list, which grows with how many threads users park on the port, runs under an observer
    /// list's lock (invariant L7).
    ///
    /// # Safety
    ///
    /// `obs` is live, posted (by the caller, under its list's lock), its port is this one, and
    /// its packet is not queued.
    pub(super) unsafe fn post(&self, obs: *mut Observer, packet: Packet) {
        #[cfg(feature = "ktest")]
        sched::budget::step();
        {
            let mut q = self.queue.lock();
            // SAFETY: the caller's guarantees; the port's lock is held.
            unsafe {
                let l = link(obs);
                assert!(!l.queued, "port: a packet posted twice");
                l.packet = packet;
                l.seq = q.next_seq;
                l.queued = true;
                l.prev = q.last;
                l.next = ptr::null_mut();
                if q.last.is_null() {
                    q.first = obs;
                } else {
                    link(q.last).next = obs;
                }
            }
            q.next_seq += 1;
            q.last = obs;
            q.wake_first_taker();
        }
    }

    /// Takes the packet of the observation `obs` back out of the queue if it is still there;
    /// whether it was (if not, a reader took it). Called by a cancel, under the observation's
    /// list's lock.
    ///
    /// # Safety
    ///
    /// `obs` is live, posted, and its port is this one.
    pub(super) unsafe fn withdraw(&self, obs: *mut Observer) -> bool {
        let mut q = self.queue.lock();
        // SAFETY: the caller's guarantees; the port's lock is held, and a queued packet is in
        // this queue.
        unsafe {
            if !link(obs).queued {
                return false;
            }
            q.unlink(obs);
        }
        true
    }

    /// If `taker` is the first in line, copies the oldest packet out through `out`, under the
    /// port's lock, and takes it off the queue if that succeeded. `None` if the queue is empty
    /// or another taker is first; `Some(Err(..))`, with the packet still at the head, if `out`
    /// failed.
    fn take(
        &self,
        taker: *mut Taker,
        out: &mut impl FnMut(&Packet) -> Result<(), Error>,
    ) -> Option<Result<Taken, Error>> {
        let mut q = self.queue.lock();
        if q.first_taker != taker {
            return None;
        }
        #[cfg(feature = "ktest")]
        if !q.is_empty() && tests::give_up_first() {
            return Some(Err(Error::TimedOut));
        }
        // SAFETY: a queued signal packet's observation is live; the port's lock is held.
        let signal = (!q.first.is_null()).then(|| unsafe { link(q.first).seq });
        let user = q.user.front().map(|p| p.seq);
        let from_signal = match (signal, user) {
            (None, None) => return None,
            (Some(s), Some(u)) => s < u,
            (Some(_), None) => true,
            (None, Some(_)) => false,
        };
        if from_signal {
            let obs = q.first;
            // SAFETY: as above.
            if let Err(e) = out(unsafe { &link(obs).packet }) {
                return Some(Err(e));
            }
            // SAFETY: `obs` is the head of this queue, under its lock.
            unsafe { q.unlink(obs) };
            Some(Ok(Taken::Signal(obs)))
        } else {
            let head = q.user.front().map(|p| p.packet)?;
            if let Err(e) = out(&head) {
                return Some(Err(e));
            }
            // Splitting moves the nodes without freeing any: the taken one is freed, with its
            // charge, once the lock is dropped.
            let rest = q.user.split_off(1);
            Some(Ok(Taken::User(core::mem::replace(&mut q.user, rest))))
        }
    }

    /// Finishes with a packet [`take`](Port::take) took, after the port's lock is dropped:
    /// frees a signal packet's observation (taking it off its object's list), or the user
    /// packet. The caller holds the port (it calls this through an `Arc`), so a cancel that
    /// finds the observation taken leaves it alone.
    fn finish(&self, taken: Taken) {
        match taken {
            Taken::Signal(obs) => {
                #[cfg(feature = "ktest")]
                tests::consume_delay();
                // SAFETY: `take` took its packet off this port's queue, and the caller still
                // holds this port.
                unsafe { wait::consume(obs) };
            }
            Taken::User(packet) => drop(packet),
        }
    }

    /// Blocks until a packet is queued, copies it out through `out` (under the port's lock:
    /// see "Taking a packet") and takes it, or returns `TimedOut` once `deadline` has passed
    /// with none queued (`None` waits forever; a deadline already passed checks once). Each
    /// check first confirms that `handle` still names a port in the table of `process` (the
    /// `port_wait` system call, for a thread of `process`): `BadHandle` if it does not, at the
    /// start or once a close or move of the handle wakes the wait. `Fault` (or whatever `out`
    /// returned), with the packet left at the head, if `out` failed. A killed thread gives up
    /// at once (see `wait::KILLED`). The caller holds the port, and has checked the handle's
    /// type and rights.
    pub fn wait_through(
        &self,
        process: &Process,
        handle: Handle,
        deadline: Option<u64>,
        mut out: impl FnMut(&Packet) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.wait_checking(deadline, &mut out, || process.handles.lock().names(handle))
    }

    /// [`wait_through`](Port::wait_through) for a kernel thread, which holds the port: no
    /// handle to check, and the packet is returned.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn wait(&self, deadline: Option<u64>) -> Result<Packet, Error> {
        let mut got = Packet::default();
        self.wait_checking(
            deadline,
            &mut |p| {
                got = *p;
                Ok(())
            },
            || true,
        )?;
        Ok(got)
    }

    /// The wait of [`wait_through`](Port::wait_through) and [`wait`](Port::wait): joins the
    /// line of takers, waits for its turn and a packet, and leaves the line, waking the next
    /// taker if a packet is still queued (see "Oldest waiter first"). Packets wake takers one
    /// at a time, through the line (`sched::wake_waiter`); each block also links into the
    /// takers' waiter list, through which a handle leaving a table wakes them all
    /// ([`wake_all`](Port::wake_all)), and every check confirms the handle first, after that
    /// link: so a handle that leaves either is gone at the check or its wake finds the link
    /// (see `wait`'s "Waiting without lost wakeups").
    fn wait_checking(
        &self,
        deadline: Option<u64>,
        out: &mut impl FnMut(&Packet) -> Result<(), Error>,
        named: impl Fn() -> bool,
    ) -> Result<(), Error> {
        let me = sched::current();
        let mut node = Taker {
            thread: Arc::as_ptr(&me),
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
        };
        let taker: *mut Taker = &raw mut node;
        // SAFETY: `node` stays in this frame, untouched but through `taker`, until it is
        // unlinked below, which every way out of the loop reaches (this thread holds `me`, so
        // it is alive meanwhile).
        unsafe { self.queue.lock().push_taker(taker) };
        let result = loop {
            let ready = || {
                if !named() {
                    return Some(Err(Error::BadHandle));
                }
                self.take(taker, out)
            };
            match sched::block_on(&[&self.takers], deadline, ready) {
                Wake::Ready(result) => break result,
                Wake::TimedOut => break Err(Error::TimedOut),
                Wake::Killed => break Err(KILLED),
                Wake::Woken => {
                    #[cfg(feature = "ktest")]
                    tests::woken(self);
                }
            }
        };
        {
            let mut q = self.queue.lock();
            // SAFETY: linked above, and only this thread unlinks it.
            unsafe { q.remove_taker(taker) };
            q.wake_first_taker();
        }
        drop(me);
        let taken = result?;
        self.finish(taken);
        Ok(())
    }

    /// How many threads are in the line of takers (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn takers(&self) -> usize {
        let q = self.queue.lock();
        let (mut n, mut at) = (0, q.first_taker);
        while !at.is_null() {
            n += 1;
            // SAFETY: a linked taker is in place, under the port's lock.
            at = unsafe { (*at).next };
        }
        n
    }

    /// How many packets are queued (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn len(&self) -> usize {
        let q = self.queue.lock();
        let (mut n, mut at) = (q.user.len(), q.first);
        while !at.is_null() {
            n += 1;
            // SAFETY: a queued packet's observation is live; the port's lock is held.
            at = unsafe { link(at).next };
        }
        n
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // Its teardown may take the last references to user packets' jobs: never in interrupt
        // context or under a spinning lock (see "Locks").
        assert!(
            interrupts::are_enabled(),
            "port: dropped under a spinning lock or in interrupt context"
        );
        // Nor under an observer list's lock (see `wait`'s "Dropping what a post upgraded").
        #[cfg(feature = "ktest")]
        assert!(
            !wait::observer_lock_held(),
            "port: torn down under an observer list's lock"
        );
        // The user packets go first, here, so the test hook below sees the teardown done (a
        // test waiting for it then finds their pages and charges released). The signal packets
        // still linked are left as they are: their observations are freed by whoever takes
        // them off their lists.
        drop(core::mem::take(&mut self.queue.get_mut().user));
        #[cfg(feature = "ktest")]
        tests::dropping(self);
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

    use sumi_abi::{
        Error, JobLimits, PACKET_SIGNAL, Packet, SIG_EXITED, SIG_READABLE, SIG_SIGNALED,
        TIMER_RIGHTS,
    };

    use super::*;
    use crate::ktest::ktest;
    use crate::object::channel;
    use crate::object::job::{ChargeKind, KERNEL_BYTES_MIN};
    use crate::object::timer::Timer;
    use crate::object::wait::tests::{code, exited_within, hold, job, process, write};
    use crate::object::wait::{self, Waitable, deadline_after, observe, observers_of};
    use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
    use crate::sched::deferred::DEFERRED_BATCH;
    use crate::sched::deferred::tests::{
        hold_before_deliver, in_deferred_thread, release, wait_held,
    };
    use crate::sched::{self, ExitStatus, ThreadId, ThreadState};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process;
    use crate::user::{TEST_EXIT_ZERO_ELF, TEST_PORT_RULES_ELF};

    /// The port (its address) whose teardown [`dropping`] records in [`DROPPED`]; 0 for none.
    static DROP_WATCH: AtomicUsize = AtomicUsize::new(0);
    /// How the watched port was torn down: [`NOT_YET`], [`IN_DEFERRED`] (in a deferred-work
    /// thread, with interrupts on) or [`ELSEWHERE`].
    static DROPPED: AtomicU32 = AtomicU32::new(NOT_YET);
    const NOT_YET: u32 = 0;
    const IN_DEFERRED: u32 = 1;
    const ELSEWHERE: u32 = 2;

    /// Records where `port` is torn down, if it is the watched one.
    pub(super) fn dropping(port: &Port) {
        let me = ptr::from_ref(port).addr();
        if DROP_WATCH
            .compare_exchange(me, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let how = if interrupts::are_enabled() && in_deferred_thread() {
                IN_DEFERRED
            } else {
                ELSEWHERE
            };
            DROPPED.store(how, Ordering::SeqCst);
        }
    }

    /// How the reader of a signal packet pauses between taking it and consuming it, to widen
    /// the window a close can fall into: 0 not at all, [`HOLD`] until [`RELEASE`] is set (at
    /// most 5 s), anything else sleeps that many nanoseconds.
    static CONSUME_DELAY_NS: AtomicU64 = AtomicU64::new(0);
    const HOLD: u64 = u64::MAX;
    /// Set while a reader pauses in that window.
    static IN_WINDOW: AtomicBool = AtomicBool::new(false);
    /// Ends a [`HOLD`].
    static RELEASE: AtomicBool = AtomicBool::new(false);

    /// Makes the next first taker that finds a packet queued give up instead of taking it, as
    /// if its deadline had passed just then (`TimedOut`).
    static GIVE_UP: AtomicBool = AtomicBool::new(false);

    pub(super) fn give_up_first() -> bool {
        GIVE_UP.swap(false, Ordering::SeqCst)
    }

    /// How many times a taker of the port in [`FIFO`] was woken.
    static WOKEN: AtomicU32 = AtomicU32::new(0);

    /// Counts a taker of `port` woken, if `port` is the one in [`FIFO`].
    pub(super) fn woken(port: &Port) {
        let fifo = FIFO.lock();
        if fifo.as_ref().is_some_and(|p| ptr::eq(Arc::as_ptr(p), port)) {
            WOKEN.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn consume_delay() {
        match CONSUME_DELAY_NS.load(Ordering::SeqCst) {
            0 => {}
            HOLD => {
                IN_WINDOW.store(true, Ordering::SeqCst);
                let start = time::nanos_since_boot();
                while !RELEASE.swap(false, Ordering::SeqCst)
                    && time::nanos_since_boot() - start < 5_000_000_000
                {
                    sched::sleep(1_000_000);
                }
                IN_WINDOW.store(false, Ordering::SeqCst);
            }
            ns => sched::sleep(ns),
        }
    }

    fn user(key: u64) -> Packet {
        Packet {
            key,
            kind: 99,
            reserved: 7,
            data: [key, 2 * key, 3 * key, 4 * key],
        }
    }

    ktest!(port_rules_hold, {
        let job = job();
        let spawn_into = job_child(&job);
        // Frozen, as `init` hands out its programs: `spawn` runs only code (phase 7.8).
        let image = crate::user::test_hooks::code_file(&job, TEST_EXIT_ZERO_ELF);
        let (_, program) = process::spawn(
            &job,
            TEST_PORT_RULES_ELF,
            "port_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(spawn_into.clone()), JOB_RIGHTS),
                (
                    Object::Memory(image),
                    crate::user::test_hooks::COPIED_CODE_RIGHTS
                ),
            ],
            b"debug_log\0job\0exit_zero\0",
        )
        .expect("port_rules loads");
        let ended = wait::wait_one(
            &Waitable::Process(program.clone()),
            SIG_EXITED,
            deadline_after(120_000_000_000),
        );
        assert_eq!(ended, Ok(SIG_EXITED), "port_rules did not end in time");
        assert_eq!(
            program.status(),
            Some(ExitStatus::Exited(0)),
            "number of the first port rule that failed"
        );
        drop(program);
        assert!(spawn_into.pids().is_empty());
        assert_eq!(spawn_into.usage(), JobLimits::default());
        drop(spawn_into);
        // A job goes once its last page lets go of it (the deferred releases, settled here).
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), JobLimits::default());
    });

    fn job_child(job: &Arc<Job>) -> crate::object::job::LiveJob {
        Job::new_child(job, JobLimits::UNLIMITED, false).expect("room for a job")
    }

    ktest!(user_packet_charged, {
        let job = job();
        let port = Port::new(&job).expect("room for a port");
        let start = job.usage().kernel_bytes;
        for key in 1..=3 {
            port.queue_user(&job, user(key)).unwrap();
            // Charged the pages the packets take, no more than their headroom.
            assert_eq!(job.usage().kernel_bytes, heap::held(&job));
            assert!(job.usage().kernel_bytes <= start + key * PACKET_HEADROOM);
        }
        assert_eq!(port.signals(), SIG_READABLE);
        for key in 1..=3 {
            let got = port.wait(Some(0)).unwrap();
            assert_eq!(
                got,
                Packet {
                    kind: PACKET_USER,
                    reserved: 0,
                    ..user(key)
                }
            );
            assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        }
        assert_eq!(port.signals(), 0);
        assert_eq!(port.wait(Some(0)), Err(Error::TimedOut));
        // A packet still queued goes, with its charge, with the port.
        port.queue_user(&job, user(9)).unwrap();
        drop(port);
        assert_eq!(job.usage(), JobLimits::default());
        // No room: NoMemory, and nothing queued.
        let tight = Job::new_child(
            &job,
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let port = Port::new(&tight).expect("room for the port alone");
        let fill = KERNEL_BYTES_MIN - tight.usage().kernel_bytes;
        let filled = Job::charge(&tight, ChargeKind::KernelBytes, fill).unwrap();
        assert_eq!(port.queue_user(&tight, user(1)), Err(Error::NoMemory));
        assert_eq!(port.len(), 0);
        assert_eq!(tight.usage().kernel_bytes, KERNEL_BYTES_MIN);
        drop((port, filled, tight));
        // The job goes once its last page lets go of it (the deferred releases, settled here).
        heap::settle_releases();
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The port the threads of [`port_wait_many_threads`] wait on.
    static MANY: IrqSpinLock<Option<Arc<Port>>> = IrqSpinLock::new(None);
    /// The keys they received (each bit once), and how many.
    static SEEN: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
    static COUNT: AtomicU32 = AtomicU32::new(0);
    static REPEATS: AtomicU32 = AtomicU32::new(0);
    const MANY_PACKETS: u32 = 400;

    /// Takes packets from [`MANY`] until 400 were counted overall or none came for 5 s;
    /// exits with the sum of its keys.
    fn take_many() {
        let port = MANY.lock().clone().expect("a port");
        let mut sum = 0i64;
        while COUNT.load(Ordering::SeqCst) < MANY_PACKETS {
            match port.wait(deadline_after(5_000_000_000)) {
                Ok(p) => {
                    let bit = 1u64 << (p.key % 64);
                    if SEEN[(p.key / 64) as usize].fetch_or(bit, Ordering::SeqCst) & bit != 0 {
                        REPEATS.fetch_add(1, Ordering::SeqCst);
                    }
                    sum += p.key as i64;
                    COUNT.fetch_add(1, Ordering::SeqCst);
                }
                Err(_) => break,
            }
        }
        drop(port);
        sched::exit(sum)
    }

    ktest!(port_wait_many_threads, {
        let job = job();
        let port = Port::new(&job).expect("room for a port");
        *MANY.lock() = Some(port.clone());
        let ids: Vec<ThreadId> = (0..4)
            .map(|_| sched::spawn_kernel(take_many, "port-taker").expect("a thread"))
            .collect();
        for key in 1..=u64::from(MANY_PACKETS) {
            port.queue_user(&job, user(key)).unwrap();
        }
        let mut sum = 0;
        for id in ids {
            match sched::join_within(id, 60_000_000_000) {
                ExitStatus::Exited(s) => sum += s,
                other => panic!("a taker ended as {other:?}"),
            }
        }
        // Threads still blocked when the last packet went wake by their deadline.
        assert_eq!(COUNT.load(Ordering::SeqCst), MANY_PACKETS);
        assert_eq!(REPEATS.load(Ordering::SeqCst), 0, "a key came twice");
        assert_eq!(sum, 80_200);
        MANY.lock().take();
        assert_eq!(port.len(), 0);
        drop(port);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The port the takers of [`port_wait_oldest_first`] wait on.
    static FIFO: IrqSpinLock<Option<Arc<Port>>> = IrqSpinLock::new(None);

    /// Takes one packet from [`FIFO`] (10 s deadline); exits with its key, or the error's code.
    fn fifo_taker() {
        let port = FIFO.lock().clone().expect("a port");
        let result = port.wait(deadline_after(10_000_000_000));
        drop(port);
        sched::exit(result.map_or_else(|e| e as i64, |p| p.key as i64))
    }

    /// Starts a [`fifo_taker`] and returns once it is the `n`th in line and blocked (so a
    /// packet queued next wakes it, rather than being found by its first check, and the no-herd
    /// count in [`port_wait_oldest_first`] sees exactly one wake).
    fn line_up(n: usize) -> ThreadId {
        let port = FIFO.lock().clone().expect("a port");
        let id = sched::spawn_kernel(fifo_taker, "fifo-taker").expect("a thread");
        let start = time::nanos_since_boot();
        while port.takers() < n || sched::thread_state(id) != Some(ThreadState::Blocked) {
            assert!(
                time::nanos_since_boot() - start < 5_000_000_000,
                "taker {n} never lined up"
            );
            sched::sleep(1_000_000);
        }
        id
    }

    ktest!(port_wait_oldest_first, {
        let job = job();
        let port = Port::new(&job).expect("room for a port");
        *FIFO.lock() = Some(port.clone());
        for round in 0..3 {
            // Three takers line up one at a time; three packets then go to them in order.
            let ids: Vec<ThreadId> = (1..=3).map(line_up).collect();
            for key in 1..=3 {
                port.queue_user(&job, user(key)).unwrap();
            }
            for (key, id) in (1..).zip(ids) {
                assert_eq!(
                    sched::join_within(id, 15_000_000_000),
                    ExitStatus::Exited(key),
                    "round {round}: taker {key} got another packet"
                );
            }
        }
        // Only the oldest is woken: with one packet for three takers, the other two sleep on.
        let ids: Vec<ThreadId> = (1..=3).map(line_up).collect();
        WOKEN.store(0, Ordering::SeqCst);
        port.queue_user(&job, user(1)).unwrap();
        assert_eq!(
            sched::join_within(ids[0], 15_000_000_000),
            ExitStatus::Exited(1)
        );
        // Time for any other taker woken to run and count itself.
        sched::sleep(50_000_000);
        assert_eq!(WOKEN.load(Ordering::SeqCst), 1, "more than one taker woke");
        assert_eq!(port.takers(), 2);
        for key in 2..=3 {
            port.queue_user(&job, user(key)).unwrap();
        }
        for (key, &id) in (2..).zip(&ids[1..]) {
            assert_eq!(
                sched::join_within(id, 15_000_000_000),
                ExitStatus::Exited(key)
            );
        }
        // The first taker gives up just as a packet is queued (as if its deadline passed): it
        // passes its turn on, and the packet goes to the next in line.
        let (first, second) = (line_up(1), line_up(2));
        GIVE_UP.store(true, Ordering::SeqCst);
        port.queue_user(&job, user(7)).unwrap();
        assert_eq!(
            sched::join_within(first, 15_000_000_000),
            ExitStatus::Exited(Error::TimedOut as i64)
        );
        assert_eq!(
            sched::join_within(second, 15_000_000_000),
            ExitStatus::Exited(7)
        );
        assert!(!GIVE_UP.load(Ordering::SeqCst));
        assert_eq!((port.len(), port.takers()), (0, 0));
        FIFO.lock().take();
        drop(port);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(many_observers_one_port, {
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let start = job.usage();
        let mut writers = Vec::new();
        for key in 0..1000 {
            let (a, b) = channel::create(&job).expect("room for a channel");
            let hb = hold(&p, b.clone());
            observe(&Object::Channel(b), &p, hb, SIG_READABLE, &port, key, &job).unwrap();
            writers.push((a, hb));
        }
        assert_eq!(port.len(), 0);
        for (a, _) in &writers {
            write(&job, a, b"x");
        }
        assert_eq!(port.len(), 1000);
        let mut seen = [false; 1000];
        for _ in 0..1000 {
            let got = port.wait(Some(0)).expect("a packet");
            assert_eq!(got.kind, PACKET_SIGNAL);
            assert!(!seen[got.key as usize], "key {} came twice", got.key);
            seen[got.key as usize] = true;
        }
        assert_eq!(port.wait(Some(0)), Err(Error::TimedOut));
        for (a, hb) in writers {
            p.close_handle(hb).expect("the handle is open");
            drop(a);
        }
        // Only the handle table's growth is left, on top of where it started.
        assert_eq!(job.usage().frames, start.frames);
        drop((p, port));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(dead_port_frees_observations, {
        let job = job();
        // The channels, and so the messages queued on them, are charged elsewhere, so only the
        // observations change `job`'s usage.
        let writes = job_child(&Job::root());
        let p = process(&job);
        let mut ends = Vec::new();
        for _ in 0..100 {
            let (a, b) = channel::create(&writes).expect("room for a channel");
            let hb = hold(&p, b.clone());
            ends.push((a, b, hb));
        }
        let (before, held) = (job.usage(), heap::held(&job));
        let port = Port::new(&job).expect("room for a port");
        for (key, (_, b, hb)) in ends.iter().enumerate() {
            let object = Object::Channel(b.clone());
            observe(&object, &p, *hb, SIG_READABLE, &port, key as u64, &job).unwrap();
        }
        drop(port);
        // Still charged the pages the observers take (no more than their headroom).
        let taken = heap::held(&job) - held;
        assert!(taken > 0 && taken <= 100 * wait::OBSERVER_HEADROOM);
        assert_eq!(job.usage().kernel_bytes, before.kernel_bytes + taken);
        // Triggered with their port gone, they free themselves and their charge.
        for (a, b, _) in &ends {
            write(&writes, a, b"x");
            assert_eq!(observers_of(&Object::Channel(b.clone())).unwrap().len(), 0);
        }
        assert_eq!(job.usage(), before);
        drop(ends);
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(writes.usage(), JobLimits::default());
    });

    ktest!(dead_observations_do_not_count, {
        let job = job();
        let p = process(&job);
        let (a, b) = channel::create(&job).expect("room for a channel");
        let hb = hold(&p, b.clone());
        let object = Object::Channel(b.clone());
        let (before, held) = (job.usage(), heap::held(&job));
        let old = Port::new(&job).expect("room for a port");
        for key in 0..wait::OBSERVERS_PER_HANDLE as u64 {
            observe(&object, &p, hb, SIG_READABLE, &old, key, &job).unwrap();
        }
        let full = observe(&object, &p, hb, SIG_READABLE, &old, 99, &job);
        assert_eq!(full, Err(Error::NoMemory));
        // With the port gone its observations are dead: the next observe frees them, and they
        // leave the whole cap to new ones.
        drop(old);
        let new = Port::new(&job).expect("room for a port");
        for key in 0..wait::OBSERVERS_PER_HANDLE as u64 {
            observe(&object, &p, hb, SIG_READABLE, &new, key, &job).unwrap();
        }
        let len = observers_of(&object).unwrap().len();
        assert_eq!(len, wait::OBSERVERS_PER_HANDLE);
        let full = observe(&object, &p, hb, SIG_READABLE, &new, 99, &job);
        assert_eq!(full, Err(Error::NoMemory));
        drop(new);
        let charged = heap::held(&job) - held;
        assert!(
            charged > 0 && charged <= wait::OBSERVERS_PER_HANDLE as u64 * wait::OBSERVER_HEADROOM
        );
        assert_eq!(job.usage().kernel_bytes, before.kernel_bytes + charged);
        drop((a, b, object));
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// A port, a process and its handle to the port.
    type PortHandle = (Arc<Port>, Arc<Process>, Handle);

    /// Hands a [`PortHandle`] to a kernel thread.
    static WAIT_ON: IrqSpinLock<Option<PortHandle>> = IrqSpinLock::new(None);

    /// Waits, without a deadline, through the handle in [`WAIT_ON`]; exits with the key or
    /// the error's code.
    fn port_wait_through() {
        let (port, p, h) = WAIT_ON.lock().take().expect("a port to wait on");
        let mut key = 0;
        let result = port.wait_through(&p, h, deadline_after(10_000_000_000), |got| {
            key = got.key;
            Ok(())
        });
        drop((port, p));
        sched::exit(result.map_or_else(|e| e as i64, |()| key as i64))
    }

    ktest!(close_port_while_waiting, {
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let h = p
            .handles
            .lock()
            .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
            .unwrap();
        *WAIT_ON.lock() = Some((port.clone(), p.clone(), h));
        let waiter = sched::spawn_kernel(port_wait_through, "port-waiter").expect("a thread");
        assert!(
            wait::tests::until_blocked(waiter),
            "the waiter ended without blocking"
        );
        p.close_handle(h).expect("the handle is open");
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        // A packet queued now is still there: the waiter took nothing.
        port.queue_user(&job, user(4)).unwrap();
        assert_eq!(port.len(), 1);
        drop((p, port));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(close_races_port_wait, {
        // Each round: a packet posted for an observation; a reader takes it while the
        // observation's handle is closed. Even rounds close inside the reader's window between
        // take and consume (the cancel must leave the observation to the reader); odd rounds
        // close after giving the reader a varying head start, and either may come first. A
        // user packet queued after the close ends the reader's wait if the cancel took the
        // signal packet back.
        const ROUNDS: u32 = 40;
        let job = job();
        let (mut read, mut withdrawn, mut skipped) = (0, 0, 0);
        for round in 0..ROUNDS {
            let p = process(&job);
            let port = Port::new(&job).expect("room for a port");
            let (a, b) = channel::create(&job).expect("room for a channel");
            let hb = hold(&p, b.clone());
            let object = Object::Channel(b);
            observe(&object, &p, hb, SIG_READABLE, &port, 1, &job).unwrap();
            let list = observers_of(&object).expect("an end").clone();
            drop(object);
            write(&job, &a, b"x");
            assert_eq!(port.len(), 1);
            let in_window = round % 2 == 0;
            CONSUME_DELAY_NS.store(if in_window { HOLD } else { 1_000_000 }, Ordering::SeqCst);
            let (w0, s0) = (wait::tests::withdrawn(), wait::tests::skipped());
            // The reader waits through a handle of its own to the port.
            let h = p
                .handles
                .lock()
                .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
                .unwrap();
            *WAIT_ON.lock() = Some((port.clone(), p.clone(), h));
            let reader = sched::spawn_kernel(port_wait_through, "port-reader").expect("a thread");
            let start = time::nanos_since_boot();
            if in_window {
                while !IN_WINDOW.load(Ordering::SeqCst) {
                    assert!(
                        time::nanos_since_boot() - start < 5_000_000_000,
                        "the reader never took the packet"
                    );
                    sched::sleep(1_000_000);
                }
            } else {
                // A varying head start for the reader, 0 to 4 ms, so the close lands before,
                // during or after its take.
                let head_start = u64::from(round / 2 % 5) * 1_000_000;
                while time::nanos_since_boot() - start < head_start {
                    core::hint::spin_loop();
                }
            }
            p.close_handle(hb).expect("the handle is open");
            RELEASE.store(true, Ordering::SeqCst);
            port.queue_user(&job, user(2)).unwrap();
            let status = sched::join_within(reader, 15_000_000_000);
            CONSUME_DELAY_NS.store(0, Ordering::SeqCst);
            RELEASE.store(false, Ordering::SeqCst);
            let (dw, ds) = (wait::tests::withdrawn() - w0, wait::tests::skipped() - s0);
            let got_signal = match status {
                ExitStatus::Exited(1) => true,
                ExitStatus::Exited(2) => false,
                other => panic!("round {round}: the reader ended as {other:?}"),
            };
            if in_window {
                assert!(got_signal, "round {round}: the reader lost its packet");
                assert_eq!((dw, ds), (0, 1), "round {round}: the cancel took it back");
            }
            // Either the reader consumed it or the cancel took it back: never both, never
            // neither.
            assert_eq!(u32::from(got_signal) + dw, 1, "round {round}");
            read += u32::from(got_signal);
            withdrawn += dw;
            skipped += ds;
            assert_eq!(list.len(), 0);
            // Only the user packet can be left.
            while let Ok(left) = port.wait(Some(0)) {
                assert_eq!(left.key, 2);
            }
            drop((p, port, a, list));
            assert_eq!(job.usage(), JobLimits::default());
        }
        crate::klog::kinfo!(
            tag: "port",
            "close_races_port_wait: {ROUNDS} rounds: {read} read ({skipped} with the close \
             in the window), {withdrawn} taken back by the close"
        );
    });

    ktest!(port_closed_mid_batch, {
        // Review Focus 3: 64 timers due at once, each observed on one port that also holds
        // 100 user packets. The deferred-work thread delivers its first batch, takes its
        // second and stops at its gate; the port's last handle closes; the thread goes on and
        // posts the rest to a dead port. Every drop happens with interrupts on (asserted), and
        // the job's usage returns to where it started.
        const TIMERS: usize = 64;
        const USER_PACKETS: usize = 100;
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let hp = p
            .handles
            .lock()
            .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
            .expect("room for a handle");
        for key in 0..USER_PACKETS as u64 {
            port.queue_user(&job, user(key)).expect("room for a packet");
        }
        let timers: Vec<(Arc<Timer>, Handle)> = (0..TIMERS as u64)
            .map(|key| {
                let timer = Timer::new(&job, &p.timers).expect("room for a timer");
                let h = p
                    .handles
                    .lock()
                    .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
                    .expect("room for a handle");
                observe(
                    &Object::Timer(timer.clone()),
                    &p,
                    h,
                    SIG_SIGNALED,
                    &port,
                    key,
                    &job,
                )
                .expect("room");
                (timer, h)
            })
            .collect();
        // All due at the same deadline, on this core's queue.
        let cpu = interrupts::without_interrupts(|| {
            let cpu = crate::arch::percpu::index();
            hold_before_deliver(cpu);
            let deadline = time::nanos_since_boot() + 20_000_000;
            for (timer, _) in &timers {
                timer.set(deadline);
            }
            cpu
        });
        // Held after the first take; let it deliver that batch and stop after the second.
        wait_held(cpu);
        hold_before_deliver(cpu);
        wait_held(cpu);
        assert_eq!(
            port.len(),
            USER_PACKETS + DEFERRED_BATCH,
            "the first batch posted"
        );
        let weak = Arc::downgrade(&port);
        drop(port);
        p.close_handle(hp).expect("the handle is open");
        assert!(
            weak.upgrade().is_none(),
            "the port outlived its last handle"
        );
        release(cpu);
        let begun = time::nanos_since_boot();
        while timers.iter().any(|(timer, _)| timer.signals() == 0) {
            assert!(
                time::nanos_since_boot() - begun < 5_000_000_000,
                "the deferred-work thread did not fire every timer"
            );
            sched::sleep(1_000_000);
        }
        for (timer, h) in timers {
            p.close_handle(h).expect("the handle is open");
            drop(timer);
        }
        // The port's block, charged to the job, goes with its last weak reference.
        drop((p, weak));
        // The deferred-work thread may still hold a timer that it fired (J7).
        crate::ktest::settle_usage(&job, JobLimits::default(), 5_000_000_000);
    });

    ktest!(port_last_dropped_by_deferred_thread, {
        // Review Focus 3, the last reference: a timer's fire, in the deferred-work thread, has
        // upgraded the observation's port and posted to it, and pauses holding it; the port's
        // last handle closes meanwhile. The thread's drop of what it kept is then the port's
        // last reference: the port is torn down there, with interrupts on, freeing its user
        // packets and their charges, and the job's usage returns to where it started.
        const USER_PACKETS: usize = 100;
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let hp = p
            .handles
            .lock()
            .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
            .expect("room for a handle");
        for key in 0..USER_PACKETS as u64 {
            port.queue_user(&job, user(key)).expect("room for a packet");
        }
        let timer = Timer::new(&job, &p.timers).expect("room for a timer");
        let h = p
            .handles
            .lock()
            .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
            .expect("room for a handle");
        let object = Object::Timer(timer.clone());
        observe(&object, &p, h, SIG_SIGNALED, &port, 1, &job).expect("room");
        let list = timer.observers().clone();
        wait::tests::hold_kept(&list);
        DROPPED.store(NOT_YET, Ordering::SeqCst);
        DROP_WATCH.store(Arc::as_ptr(&port).addr(), Ordering::SeqCst);
        timer.set(time::nanos_since_boot() + 20_000_000);
        wait::tests::wait_kept_held();
        assert_eq!(port.len(), USER_PACKETS + 1, "the packet was posted");
        let weak = Arc::downgrade(&port);
        drop(port);
        p.close_handle(hp).expect("the handle is open");
        assert_eq!(
            weak.strong_count(),
            1,
            "only the paused notify holds the port"
        );
        assert_eq!(DROPPED.load(Ordering::SeqCst), NOT_YET);
        let (before, held) = (job.usage().kernel_bytes, heap::held(&job));
        wait::tests::release_kept();
        let start = time::nanos_since_boot();
        while DROPPED.load(Ordering::SeqCst) == NOT_YET {
            assert!(
                time::nanos_since_boot() - start < 5_000_000_000,
                "the paused notify never dropped the port"
            );
            sched::sleep(1_000_000);
        }
        assert_eq!(
            DROPPED.load(Ordering::SeqCst),
            IN_DEFERRED,
            "torn down outside the deferred-work thread, or with interrupts off"
        );
        assert!(weak.upgrade().is_none());
        // The port's user packets are freed, with their charges (before `dropping` records
        // the teardown); its own block stays while `weak` does.
        let freed = held - heap::held(&job);
        assert!(freed > 0 && freed <= PORT_HEADROOM + USER_PACKETS as u64 * PACKET_HEADROOM);
        assert_eq!(job.usage().kernel_bytes, before - freed);
        // The posted observation, its port gone, goes with its handle.
        assert_eq!(list.len(), 1);
        p.close_handle(h).expect("the handle is open");
        assert_eq!(list.len(), 0);
        drop((object, timer, list, weak, p));
        // The deferred-work thread may still hold the timer, or free the port's block (J7).
        crate::ktest::settle_usage(&job, JobLimits::default(), 5_000_000_000);
    });
}
