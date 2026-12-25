//! Timers: deadlines turned into a signal (`timer_create`, `timer_set`, `timer_cancel`).
//!
//! A [`Timer`] asserts `SIG_SIGNALED` once the deadline it was armed with ([`Timer::set`]) has
//! passed, and keeps it until it is set again or cancelled ([`Timer::cancel`]). A service loop
//! waits for several deadlines through one port: one observation (`wait_async`) per timer.
//!
//! # How many
//!
//! A process may have at most [`TIMERS_PER_PROCESS`] timers alive (invariant W8). Each process
//! has a [`TimerCount`]; [`Timer::new`] takes one from its creator's count (`NoMemory` at the
//! limit), and the timer gives it back only when it dies. So a timer counts for the process
//! that made it wherever its handles went: moving timers into messages or other processes does
//! not get past the limit. The count is an atomic, taken and given back by read-modify-writes,
//! so it is exact across cores without a lock.
//!
//! # Arming
//!
//! An armed timer sits in the per-core timer queue of the core that armed it (`sched::timer`),
//! as a node that is part of the timer ([`TimerNode::for_timer`]) and holds it only weakly
//! (a `Weak<Timer>`): the queue never keeps a timer alive, and the timer's `Drop` (its last
//! reference gone, its last handle closed) takes the node out. Arming allocates nothing.
//!
//! `set` and `cancel` run under the timer's own lock. Each bumps the timer's **generation**,
//! takes the node out of the queue it was in (`sched::timer::disarm`, the core recorded in the
//! node), and `set` then inserts it into the running core's queue (`arm`) with its deadline and
//! the new generation. One queue lock at a time, under the timer's lock: so a timer is never
//! queued twice, and re-arming an armed timer, from any core, at any moment, is an ordinary
//! unlink and insert, never the queue's "queued twice" assert (pre-flight F8). A deadline
//! already past is not queued: `set` asserts the signal at once.
//!
//! # Firing
//!
//! The tick of the core whose queue holds the node only sees that the queue's earliest deadline
//! has passed, and kicks the core's deferred-work thread (`sched::deferred`). That thread takes
//! the node out under the queue's lock, copying its `Weak` and the generation it was armed
//! with, releases the lock, and only then fires it ([`fire`]): upgrade the `Weak` (a timer that
//! is gone fires nothing), take the timer's lock, and assert `SIG_SIGNALED` only if the
//! generation still matches; then, with that lock released, wake the timer's waiters and post
//! its observations. A `set` or `cancel` that came between the take and the fire changed the
//! generation, so a stale fire does nothing: a re-arm that races a fire on another core never
//! leaves the signal asserted for the old deadline.
//!
//! The same race has a second window: after the fire's check (its lock released) and before
//! its notify has posted. A `set` there, then a new `wait_async`, would get a packet for the
//! replaced deadline, reporting a signal the timer no longer asserts (spec §5.3: `data[1]` is
//! what the object asserted *when posted*). So the notify checks the generation again, under
//! the observer list's lock, before it posts anything (`notify_unlocked_if`, with the
//! generation mirrored in [`Timer::current`]): an observation linked after the re-arm is
//! linked under that lock after `set` stored the new generation, so a notify that finds it
//! there finds the generation changed and posts nothing. A `cancel` there is the same. The
//! wake is left alone: a woken waiter checks the signal again. `set`'s own "past deadline"
//! post checks its generation the same way.
//!
//! The fire runs in thread context, interrupts on, holding no lock, so it takes the timer's
//! lock, the waiter list, the observer list, a port's queue, threads' and run queues' locks in
//! their order from nothing held, as a system call would. What it may drop last is dropped
//! there too, never in an interrupt: the upgraded `Arc<Timer>` (another core may close the last
//! handle meanwhile; the timer's `Drop` asserts interrupts are on), a port the notify upgraded,
//! and observations freed because their port is gone.
//!
//! # Locks
//!
//! A timer's own lock comes before a core's timer queue (the side chain "timer state → timer
//! queue" of `sched`'s "Locks"), and is never held while a waiter list, an observer list or a
//! port is taken. No interrupt takes it. A timer is in the list of objects whose last reference
//! is never dropped under a spinning lock or in interrupt context: its `Drop` takes a timer
//! queue's lock (and asserts interrupts are on).

use crate::arch::interrupts;
use alloc::sync::{Arc, Weak};
use core::cell::UnsafeCell;
use core::fmt;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use sumi_abi::{Error, SIG_SIGNALED, TIMERS_PER_PROCESS};

use super::job::Job;
use super::wait::{OBSERVER_LIST_HEADROOM, ObserverList, WaiterList};
use crate::mm::heap;
use crate::sched::timer::{self as queue, TimerNode};
use crate::sync::IrqSpinLock;
use crate::time;

/// The headroom of a [`Timer`]: itself in its `Arc`, and its observer list. Its creator's
/// [`TimerCount`], which it may keep allocated once the creator is gone, stays on the
/// creator's job's page, which that job holds until then.
pub const TIMER_HEADROOM: u64 = heap::arc_headroom::<Timer>() + OBSERVER_LIST_HEADROOM;

/// The headroom of a [`TimerCount`] in its `Arc` (made with its process).
pub const TIMER_COUNT_HEADROOM: u64 = heap::arc_headroom::<TimerCount>();

/// How many timers a process has alive, at most [`TIMERS_PER_PROCESS`] (see "How many"):
/// shared between the process and the timers it made, each of which holds one until it dies.
pub struct TimerCount(AtomicUsize);

impl TimerCount {
    /// No timers yet, for a new process.
    pub fn new() -> Arc<TimerCount> {
        Arc::new(TimerCount(AtomicUsize::new(0)))
    }

    /// Takes one for a new timer: `NoMemory` if `count` is at [`TIMERS_PER_PROCESS`].
    fn take(count: &Arc<TimerCount>) -> Result<TimerSlot, Error> {
        // Relaxed: a count, exact through the read-modify-write alone; it orders no other
        // access.
        count
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < TIMERS_PER_PROCESS).then_some(n + 1)
            })
            .map_err(|_| Error::NoMemory)?;
        Ok(TimerSlot(count.clone()))
    }

    /// How many timers are alive (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn get(&self) -> usize {
        // Relaxed: as in `take`.
        self.0.load(Ordering::Relaxed)
    }
}

/// One timer's place in its creator's [`TimerCount`], given back when dropped (with the timer).
struct TimerSlot(Arc<TimerCount>);

impl Drop for TimerSlot {
    fn drop(&mut self) {
        // Relaxed: as in `TimerCount::take`.
        self.0.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A deadline turned into `SIG_SIGNALED` (see the module docs).
pub struct Timer {
    state: IrqSpinLock<State>,
    /// `state`'s generation, mirrored for a notify to check under its observer list's lock
    /// (see "Firing"): stored under `state`'s lock whenever the generation changes.
    current: AtomicU64,
    /// Its place in a core's timer queue. Its deadline and generation are written only while
    /// it is in no queue, under `state`'s lock; its links under the lock of the queue it is in
    /// (see `sched::timer`'s "Timer-object nodes").
    node: UnsafeCell<TimerNode>,
    waiters: WaiterList,
    /// The observations of the timer (`wait_async` for `SIG_SIGNALED`).
    observers: Arc<ObserverList>,
    /// Its place in its creator's [`TimerCount`], until it dies.
    _slot: TimerSlot,
}

/// A timer's state; under its lock.
struct State {
    /// Bumped by every `set` and `cancel`; a fire of another generation is stale.
    generation: u64,
    /// `SIG_SIGNALED` is asserted.
    fired: bool,
}

// SAFETY: `node` is the only field without its own synchronisation. Its deadline and
// generation are written only under `state`'s lock while it is in no queue, and read only by a
// queue's holder while it is linked there; its links only under the lock of the queue it is
// in; its `cpu` only under `state`'s lock (or in `Drop`, with the only reference). So any core
// may hold and share a `Timer`.
unsafe impl Send for Timer {}
// SAFETY: as for `Send`.
unsafe impl Sync for Timer {}

impl fmt::Debug for Timer {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Timer").finish_non_exhaustive()
    }
}

impl Timer {
    /// A disarmed timer, allocated for `job` ([`TIMER_HEADROOM`]), holding one of `count` (its
    /// creator's) until it dies. `NoMemory` if `job` has no room or `count` is at
    /// [`TIMERS_PER_PROCESS`].
    pub fn new(job: &Arc<Job>, count: &Arc<TimerCount>) -> Result<Arc<Timer>, Error> {
        let slot = TimerCount::take(count)?;
        heap::charging(job, TIMER_HEADROOM, || {
            Arc::new_cyclic(|me| Timer {
                state: IrqSpinLock::new(State {
                    generation: 0,
                    fired: false,
                }),
                current: AtomicU64::new(0),
                node: UnsafeCell::new(TimerNode::for_timer(me.clone())),
                waiters: WaiterList::new(),
                observers: ObserverList::new(),
                _slot: slot,
            })
        })
    }

    /// Clears `SIG_SIGNALED` and arms the timer for `deadline` (absolute, nanoseconds since
    /// boot), replacing any deadline it had. A deadline already past asserts the signal at
    /// once (waking the waiters and posting the observations, with no lock held: call it with
    /// interrupts on and no spinning lock held, as a system call does).
    pub fn set(&self, deadline: u64) {
        let now = time::nanos_since_boot();
        let node = self.node.get();
        let (fired, generation) = {
            let mut s = self.state.lock();
            s.generation += 1;
            // Release: pairs with the Acquire load of a notify (see `current`).
            self.current.store(s.generation, Ordering::Release);
            // SAFETY: under the timer's lock, which serialises every arm and disarm; no queue,
            // thread or run-queue lock is held.
            unsafe { queue::disarm(node) };
            s.fired = deadline <= now;
            if !s.fired {
                // SAFETY: as above; disarmed just now, and `Drop` disarms it before the node
                // goes. Interrupts are off: the timer's lock is held.
                unsafe { queue::arm(node, deadline, s.generation) };
            }
            (s.fired, s.generation)
        };
        if fired {
            self.waiters.wake_all();
            // Unless set again (or cancelled) meanwhile.
            self.observers
                .notify_unlocked_if(SIG_SIGNALED, || self.current(generation));
        }
    }

    /// Disarms the timer and clears `SIG_SIGNALED`.
    pub fn cancel(&self) {
        let mut s = self.state.lock();
        s.generation += 1;
        // Release: as in `set`.
        self.current.store(s.generation, Ordering::Release);
        s.fired = false;
        // SAFETY: as in `set`.
        unsafe { queue::disarm(self.node.get()) };
    }

    /// Whether `generation` is still the timer's: no `set` or `cancel` since the one that made
    /// it. For a notify's check under its observer list's lock.
    fn current(&self, generation: u64) -> bool {
        // Acquire: pairs with the Release store in `set` and `cancel`. An observation found
        // on the list was linked (under that lock) after any `set` its maker made before it,
        // so that `set`'s store is seen here.
        self.current.load(Ordering::Acquire) == generation
    }

    /// `SIG_SIGNALED` while fired.
    pub fn signals(&self) -> u32 {
        if self.state.lock().fired {
            SIG_SIGNALED
        } else {
            0
        }
    }

    /// The threads waiting for its signal.
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// The observations waiting for its signal.
    pub fn observers(&self) -> &Arc<ObserverList> {
        &self.observers
    }

    /// The core whose timer queue holds it, if it is armed (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn queued_on(&self) -> Option<u32> {
        let _s = self.state.lock();
        // SAFETY: under the timer's lock (see `set`).
        unsafe { queue::queued_on(self.node.get()) }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        assert!(
            interrupts::are_enabled(),
            "timer: dropped under a spinning lock or in interrupt context"
        );
        // Out of its queue before the node goes. The deferred-work thread may have taken it
        // out already, and may still deliver that fire: its `Weak` no longer upgrades.
        // SAFETY: the last reference, so nothing else arms or disarms it; no timer is dropped
        // under a queue, thread or run-queue lock (asserted just above: see "Locks").
        unsafe { queue::disarm(self.node.get()) };
    }
}

/// Fires `timer` for the arming of `generation` (the deferred-work thread, through
/// `sched::timer::Fired`, once its queue's lock is released): asserts `SIG_SIGNALED` if the
/// timer is still alive and still armed with that generation, then wakes its waiters and posts
/// its observations. Thread context, interrupts on, holding no lock (see "Firing").
pub fn fire(timer: &Weak<Timer>, generation: u64) {
    #[cfg(feature = "ktest")]
    let parked = tests::fire_delay(timer);
    let Some(timer) = timer.upgrade() else {
        return;
    };
    let fired = {
        let mut s = timer.state.lock();
        let current = s.generation == generation && !s.fired;
        s.fired |= current;
        current
    };
    #[cfg(feature = "ktest")]
    tests::count(fired, parked);
    #[cfg(feature = "ktest")]
    tests::hold_after_check(fired);
    if fired {
        timer.waiters.wake_all();
        // Unless set again (or cancelled) since the check above: checked again under the
        // observer list's lock (see "Firing").
        timer
            .observers
            .notify_unlocked_if(SIG_SIGNALED, || timer.current(generation));
    }
    // Possibly the last reference (its last handle closed meanwhile): thread context, no lock
    // held (see "Firing").
    drop(timer);
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

    use sumi_abi::{Error, JobLimits, PACKET_SIGNAL, SIG_EXITED, SIG_SIGNALED, TIMER_RIGHTS};

    use super::*;
    use crate::arch::{percpu, smp};
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::port::Port;
    use crate::object::wait::tests::{job, process};
    use crate::object::wait::{self, Waitable, deadline_after, observe};
    use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
    use crate::sched::deferred::tests::{hold_before_deliver, release, wait_held};
    use crate::sched::timer::Fired;
    use crate::sched::{self, ExitStatus, ThreadId};
    use crate::user::identity::Identity;
    use crate::user::process as user_process;
    use crate::user::{TEST_BLOCKER_ELF, TEST_TIMER_RULES_ELF};

    const SECOND: u64 = 1_000_000_000;
    /// The deadline of an arming whose fire the test makes itself (`take_as_due`, a parked
    /// fire): far enough that it never comes due first, however slow the host is.
    const FAR: u64 = 3600 * SECOND;

    /// How long a fire pauses between leaving its queue and taking the timer's lock (busy, in
    /// nanoseconds; 0 not at all), to widen the window a re-arm can fall into.
    static FIRE_DELAY_NS: AtomicU64 = AtomicU64::new(0);
    /// Fires that asserted the signal, and fires of a live timer whose generation was stale.
    static FIRED: AtomicU32 = AtomicU32::new(0);
    static STALE: AtomicU32 = AtomicU32::new(0);

    /// The timer (its address) whose next fire parks between leaving its queue and taking the
    /// timer's lock, until [`UNPARK`] is set (at most 5 s), with [`PARKED`] set meanwhile and
    /// its core in [`PARKED_ON`]; 0 for none.
    static PARK_FOR: AtomicUsize = AtomicUsize::new(0);
    static PARKED: AtomicBool = AtomicBool::new(false);
    static PARKED_ON: AtomicU32 = AtomicU32::new(u32::MAX);
    static UNPARK: AtomicBool = AtomicBool::new(false);
    /// What the parked fire did once it went on: [`NOT_YET`], [`WENT_STALE`] or [`ASSERTED`].
    static PARKED_OUTCOME: AtomicU32 = AtomicU32::new(NOT_YET);
    const NOT_YET: u32 = 0;
    const WENT_STALE: u32 = 1;
    const ASSERTED: u32 = 2;

    /// The ktest pause of a fire of `timer`, before it takes the timer's lock: parked if it is
    /// [`PARK_FOR`]'s timer (returns true), then [`FIRE_DELAY_NS`].
    pub(super) fn fire_delay(timer: &Weak<Timer>) -> bool {
        let me = timer.as_ptr() as usize;
        let parked = PARK_FOR
            .compare_exchange(me, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if parked {
            PARKED_ON.store(percpu::index(), Ordering::SeqCst);
            PARKED.store(true, Ordering::SeqCst);
            let start = time::nanos_since_boot();
            while !UNPARK.swap(false, Ordering::SeqCst)
                && time::nanos_since_boot() - start < 5 * SECOND
            {
                core::hint::spin_loop();
            }
            PARKED.store(false, Ordering::SeqCst);
        }
        let ns = FIRE_DELAY_NS.load(Ordering::Relaxed);
        if ns != 0 {
            let start = time::nanos_since_boot();
            while time::nanos_since_boot() - start < ns {
                core::hint::spin_loop();
            }
        }
        parked
    }

    /// Makes the next fire that asserts the signal pause, between its check and its wake and
    /// notify, until [`RELEASE`] is set (at most 5 s), with [`IN_WINDOW`] set meanwhile.
    static HOLD: AtomicBool = AtomicBool::new(false);
    static IN_WINDOW: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);

    pub(super) fn hold_after_check(fired: bool) {
        if fired && HOLD.swap(false, Ordering::SeqCst) {
            IN_WINDOW.store(true, Ordering::SeqCst);
            let start = time::nanos_since_boot();
            while !RELEASE.swap(false, Ordering::SeqCst)
                && time::nanos_since_boot() - start < 5 * SECOND
            {
                core::hint::spin_loop();
            }
            IN_WINDOW.store(false, Ordering::SeqCst);
        }
    }

    /// Counts a fire of a live timer; `parked`: it was the parked fire (see [`fire_delay`]).
    pub(super) fn count(fired: bool, parked: bool) {
        if fired {
            FIRED.fetch_add(1, Ordering::Relaxed);
        } else {
            STALE.fetch_add(1, Ordering::Relaxed);
        }
        if parked {
            let outcome = if fired { ASSERTED } else { WENT_STALE };
            PARKED_OUTCOME.store(outcome, Ordering::SeqCst);
        }
    }

    /// Delivers `fired` as the deferred-work thread does: in thread context, interrupts on, no
    /// lock held.
    fn deliver(fired: Fired) {
        assert!(interrupts::are_enabled());
        fired.deliver();
    }

    /// Takes the node of `timer` out of its queue as the deferred-work thread would once it is
    /// due.
    fn take_as_due(timer: &Timer) -> Option<Fired> {
        let _s = timer.state.lock();
        // SAFETY: under the timer's lock (see `Timer::set`).
        unsafe { queue::take_as_due(timer.node.get()) }
    }

    ktest!(timer_rules_hold, {
        let job = job();
        let spawn_into = Job::new_child(&job, JobLimits::UNLIMITED, false).expect("room for a job");
        // Frozen, as `init` hands out its programs: `spawn` runs only code (phase 7.8).
        let image = crate::user::test_hooks::code_file(&job, TEST_BLOCKER_ELF);
        let (_, program) = user_process::spawn(
            &job,
            TEST_TIMER_RULES_ELF,
            "timer_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(spawn_into.clone()), JOB_RIGHTS),
                (
                    Object::Memory(image),
                    crate::user::test_hooks::COPIED_CODE_RIGHTS
                ),
            ],
            b"debug_log\0job\0blocker\0",
        )
        .expect("timer_rules loads");
        let ended = wait::wait_one(
            &Waitable::Process(program.clone()),
            SIG_EXITED,
            deadline_after(120 * SECOND),
        );
        assert_eq!(ended, Ok(SIG_EXITED), "timer_rules did not end in time");
        assert_eq!(
            program.status(),
            Some(ExitStatus::Exited(0)),
            "number of the first timer rule that failed"
        );
        drop(program);
        assert!(spawn_into.pids().is_empty());
        assert_eq!(spawn_into.usage(), JobLimits::default());
        drop(spawn_into);
        // A job goes once its last page lets go of it (the deferred releases, settled here).
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(closed_armed_timer_unlinks, {
        let job = job();
        let p = process(&job);
        let start = job.usage();
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
        let h = p
            .handles
            .lock()
            .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
            .expect("room for a handle");
        timer.set(time::nanos_since_boot() + FAR);
        let cpu = timer.queued_on().expect("armed: queued");
        let queue = percpu::get(cpu).expect("its core").timer_queue();
        let node = timer.node.get();
        assert!(queue.lock().contains(node));
        // Keeps the allocation, so the node's address cannot be reused by another node.
        let weak = Arc::downgrade(&timer);
        drop(timer);
        // The last handle.
        p.close_handle(h).expect("the handle is open");
        assert!(
            weak.upgrade().is_none(),
            "the timer outlived its last handle"
        );
        assert!(
            !queue.lock().contains(node),
            "the closed timer is still queued"
        );
        drop(weak);
        // Only the handle table's growth is left, on top of where it started.
        assert_eq!(job.usage().frames, start.frames);
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(stale_fire_ignored, {
        let job = job();
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
        // Armed, then taken out as the deferred-work thread takes it once due; re-armed (as from
        // another core) before that fire is delivered: the stale fire leaves the signal clear.
        timer.set(time::nanos_since_boot() + FAR);
        let stale = take_as_due(&timer).expect("armed: queued");
        timer.set(time::nanos_since_boot() + FAR);
        deliver(stale);
        assert_eq!(timer.signals(), 0, "a stale fire asserted the signal");
        assert!(timer.queued_on().is_some(), "the re-arm left its queue");
        // Cancelled in between: the same.
        let stale = take_as_due(&timer).expect("armed: queued");
        timer.cancel();
        deliver(stale);
        assert_eq!(
            timer.signals(),
            0,
            "a fire after cancel asserted the signal"
        );
        assert_eq!(timer.queued_on(), None);
        // The fire of the current arming asserts it (what the deferred-work thread does once it
        // is due), and it stays asserted.
        timer.set(time::nanos_since_boot() + FAR);
        let current = take_as_due(&timer).expect("armed: queued");
        deliver(current);
        assert_eq!(timer.signals(), SIG_SIGNALED);
        assert_eq!(timer.signals(), SIG_SIGNALED);
        // A fire whose timer is gone does nothing.
        timer.set(time::nanos_since_boot() + FAR);
        let orphan = take_as_due(&timer).expect("armed: queued");
        drop(timer);
        deliver(orphan);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The fire [`deliver_held`] delivers.
    static HELD_FIRE: IrqSpinLock<Option<Fired>> = IrqSpinLock::new(None);

    /// Delivers the fire in [`HELD_FIRE`] as the deferred-work thread does.
    fn deliver_held() {
        let fired = HELD_FIRE.lock().take().expect("a fire");
        deliver(fired);
        sched::exit(0)
    }

    ktest!(stale_fire_posts_nothing, {
        // A fire checks its generation under the timer's lock and notifies after releasing it.
        // A re-arm in between, followed by a new observation, must not get the old fire's
        // packet: the notify checks the generation again under the observer list's lock.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
        let h = p
            .handles
            .lock()
            .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
            .expect("room for a handle");
        let object = Object::Timer(timer.clone());
        timer.set(time::nanos_since_boot() + FAR);
        *HELD_FIRE.lock() = Some(take_as_due(&timer).expect("armed: queued"));
        RELEASE.store(false, Ordering::SeqCst);
        HOLD.store(true, Ordering::SeqCst);
        // On another core: it spins in the window, as the deferred-work thread would (with
        // interrupts on, preemptible).
        let here = interrupts::without_interrupts(percpu::index);
        let there = (here + 1) % smp::cores();
        let id = sched::spawn_kernel_on(there, deliver_held, "timer-fire").expect("a thread");
        let start = time::nanos_since_boot();
        while !IN_WINDOW.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the fire never reached its window"
            );
            sched::sleep(1_000_000);
        }
        // In the window: the signal is asserted, then re-armed away, and observed afresh.
        timer.set(time::nanos_since_boot() + FAR);
        assert_eq!(timer.signals(), 0);
        observe(&object, &p, h, SIG_SIGNALED, &port, 7, &job).expect("room");
        // Still in the window, so the fire's notify comes after the re-arm and the observe.
        assert!(
            IN_WINDOW.load(Ordering::SeqCst),
            "the fire left its window early"
        );
        RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(sched::join_within(id, 10 * SECOND), ExitStatus::Exited(0));
        assert!(!IN_WINDOW.load(Ordering::SeqCst));
        assert_eq!(port.len(), 0, "a stale fire posted a packet");
        assert_eq!(timer.signals(), 0);
        // The observation is still armed, and the re-armed deadline posts it.
        let current = take_as_due(&timer).expect("armed: queued");
        deliver(current);
        let got = port.wait(Some(0)).expect("the current fire posts");
        assert_eq!((got.key, got.kind), (7, PACKET_SIGNAL));
        assert_eq!(
            got.data[1] & u64::from(SIG_SIGNALED),
            u64::from(SIG_SIGNALED)
        );
        drop(object);
        p.close_handle(h).expect("the handle is open");
        drop((timer, port, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The timer the threads of [`rearm_across_cores`] re-arm.
    static STORM: IrqSpinLock<Option<Arc<Timer>>> = IrqSpinLock::new(None);
    /// How many times each storm thread sets or cancels it.
    const STORM_ROUNDS: u64 = 3000;

    /// Sets [`STORM`] to a deadline of now (asserted at once), now + 0.5 ms or now + 1 ms, or
    /// cancels it, over and over, pausing now and then so that fires fall in between.
    fn storm() {
        let timer = STORM.lock().clone().expect("a timer");
        // Each thread starts the pattern at its own step.
        let me = u64::from(interrupts::without_interrupts(percpu::index));
        for i in 0..STORM_ROUNDS {
            match (i + me) % 5 {
                4 => timer.cancel(),
                k => timer.set(time::nanos_since_boot() + (k * 500_000).saturating_sub(500_000)),
            }
            if i % 64 == 0 {
                sched::sleep(1_000_000);
            }
        }
        drop(timer);
        sched::exit(0)
    }

    /// Whether [`rearm_in_window`] sets the timer (true) or cancels it.
    static REARM_SETS: AtomicBool = AtomicBool::new(false);
    /// [`rearm_in_window`] is spinning.
    static REARMER_READY: AtomicBool = AtomicBool::new(false);
    /// [`rearm_in_window`] is done.
    static REARMER_DONE: AtomicBool = AtomicBool::new(false);
    /// The core [`rearm_in_window`] re-armed from.
    static REARMED_ON: AtomicU32 = AtomicU32::new(u32::MAX);
    /// [`rearm_in_window`]'s exit codes but 0.
    const NEVER_PARKED: i64 = 1;
    const LEFT_EARLY: i64 = 2;

    /// Spins (never blocking, so it stays running on a core of its own) until a fire of
    /// [`STORM`] is parked in its window on another core, then sets or cancels the timer
    /// ([`REARM_SETS`]) and lets the fire go on. Exits 0, or [`NEVER_PARKED`] if no fire
    /// parked within 5 s, or [`LEFT_EARLY`] if the fire left its window before the re-arm was
    /// done.
    fn rearm_in_window() {
        let timer = STORM.lock().clone().expect("a timer");
        REARMER_READY.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        let mut code = 0;
        while !PARKED.load(Ordering::SeqCst) {
            if time::nanos_since_boot() - start >= 5 * SECOND {
                code = NEVER_PARKED;
                break;
            }
            core::hint::spin_loop();
        }
        if code == 0 {
            REARMED_ON.store(sched::this_core(), Ordering::SeqCst);
            if REARM_SETS.load(Ordering::SeqCst) {
                timer.set(time::nanos_since_boot() + FAR);
            } else {
                timer.cancel();
            }
            // Still parked: the re-arm fell between the fire's take and its check.
            if !PARKED.load(Ordering::SeqCst) {
                code = LEFT_EARLY;
            }
            UNPARK.store(true, Ordering::SeqCst);
        }
        drop(timer);
        REARMER_DONE.store(true, Ordering::SeqCst);
        sched::exit(code)
    }

    /// Arms [`STORM`]'s timer here with a near deadline, parks its fire in the deferred-work
    /// thread of this core, and has a thread on another core set it again (`sets`) or cancel it
    /// right then: the race of `rearm_across_cores`, made to happen. Returns the cores the fire
    /// and the re-arm ran on.
    fn race_one_fire(timer: &Arc<Timer>, sets: bool) -> (u32, u32) {
        PARKED.store(false, Ordering::SeqCst);
        UNPARK.store(false, Ordering::SeqCst);
        PARKED_OUTCOME.store(NOT_YET, Ordering::SeqCst);
        REARMER_READY.store(false, Ordering::SeqCst);
        REARMER_DONE.store(false, Ordering::SeqCst);
        REARM_SETS.store(sets, Ordering::SeqCst);
        let there = (sched::this_core() + 1) % smp::cores();
        let id = sched::spawn_kernel_on(there, rearm_in_window, "timer-rearm").expect("a thread");
        // This thread spins (never blocks) until the re-armer is done, as the re-armer does:
        // neither is queued again meanwhile, so neither moves, and the re-armer, running while
        // this thread arms, runs on another core than the one the fire parks on.
        let wait_for = |flag: &AtomicBool, what: &str| {
            let start = time::nanos_since_boot();
            while !flag.load(Ordering::SeqCst) {
                assert!(
                    time::nanos_since_boot() - start < 10 * SECOND,
                    "the re-armer {what}"
                );
                core::hint::spin_loop();
            }
        };
        wait_for(&REARMER_READY, "never started");
        PARK_FOR.store(Arc::as_ptr(timer) as usize, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        loop {
            timer.set(time::nanos_since_boot() + 20_000_000);
            // Armed, unless a stall of the host longer than the deadline sent `set` down its
            // "deadline already past" path (no fire to park): then again.
            if timer.signals() == 0 {
                break;
            }
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the timer could not be armed"
            );
        }
        wait_for(&REARMER_DONE, "did not finish");
        assert_eq!(
            sched::join_within(id, 10 * SECOND),
            ExitStatus::Exited(0),
            "the re-armer's exit code: {NEVER_PARKED} the fire never parked, {LEFT_EARLY} it \
             left its window before the re-arm was done"
        );
        // The parked fire goes on once the re-armer lets it.
        let start = time::nanos_since_boot();
        while PARKED_OUTCOME.load(Ordering::SeqCst) == NOT_YET {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the parked fire never went on"
            );
            core::hint::spin_loop();
        }
        assert_eq!(
            PARKED_OUTCOME.load(Ordering::SeqCst),
            WENT_STALE,
            "a fire raced by a re-arm asserted the signal"
        );
        assert_eq!(timer.signals(), 0, "a stale fire asserted the signal");
        // The re-armer ran while the fire was parked on its core, spinning, so on another core
        // (checked all the same), and a set there queued the timer there.
        let fired_on = PARKED_ON.load(Ordering::SeqCst);
        let rearmed_on = REARMED_ON.load(Ordering::SeqCst);
        assert_ne!(fired_on, rearmed_on, "the race was not across cores");
        if sets {
            let queued_on = timer.queued_on().expect("the re-arm is queued");
            assert_ne!(
                queued_on, fired_on,
                "the re-arm is queued on the fire's core"
            );
        } else {
            assert_eq!(timer.queued_on(), None, "a cancelled timer is queued");
        }
        timer.cancel();
        (fired_on, rearmed_on)
    }

    ktest!(rearm_across_cores, {
        assert!(smp::cores() > 1, "needs two cores");
        let job = job();
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
        *STORM.lock() = Some(timer.clone());
        // The race this test is for, made to happen rather than hoped for: a set, then a
        // cancel, on another core between the deferred-work thread's take of the timer and its
        // fire. The generation makes each fire a no-op.
        for sets in [true, false] {
            let (fired_on, rearmed_on) = race_one_fire(&timer, sets);
            let what = if sets { "set" } else { "cancel" };
            kinfo!(tag: "timer", "parked fire on core {fired_on}, {what} on {rearmed_on}: ignored");
        }
        // Then every core sets and cancels it at once, for a while: a re-arm of an armed timer
        // from any core, at any moment, is an unlink and an insert (never "a node queued
        // twice"). A fire lingers between leaving its queue and taking the timer's lock, so
        // re-arms may fall into that window here too; how often depends on timing, so those
        // fires are only counted for the log.
        FIRED.store(0, Ordering::SeqCst);
        STALE.store(0, Ordering::SeqCst);
        FIRE_DELAY_NS.store(300_000, Ordering::SeqCst);
        let ids: Vec<ThreadId> = (0..smp::cores())
            .map(|cpu| sched::spawn_kernel_on(cpu, storm, "timer-storm").expect("a thread"))
            .collect();
        for id in ids {
            assert_eq!(sched::join_within(id, 120 * SECOND), ExitStatus::Exited(0));
        }
        FIRE_DELAY_NS.store(0, Ordering::SeqCst);
        STORM.lock().take();
        let (fired, stale) = (FIRED.load(Ordering::SeqCst), STALE.load(Ordering::SeqCst));
        kinfo!(tag: "timer", "re-arm storm: {fired} fires, {stale} stale fires ignored");
        // Whatever the storm left, a cancel leaves the timer in no queue, and a new deadline
        // fires once.
        timer.cancel();
        let node = timer.node.get();
        for cpu in 0..smp::cores() {
            let queue = percpu::get(cpu).expect("a core").timer_queue();
            assert!(!queue.lock().contains(node), "a cancelled timer is queued");
        }
        assert_eq!(timer.signals(), 0);
        timer.set(time::nanos_since_boot() + 5_000_000);
        let woke = wait::wait_one(
            &Waitable::Timer(timer.clone()),
            SIG_SIGNALED,
            deadline_after(2 * SECOND),
        );
        assert_eq!(woke, Ok(SIG_SIGNALED));
        assert_eq!(timer.queued_on(), None, "a fired timer is still queued");
        drop(timer);
        // A deferred-work thread may still hold the timer for a fire (J7).
        crate::ktest::settle_usage(&job, JobLimits::default(), 5 * SECOND);
    });

    ktest!(wait_one_through_closed_timer_handle, {
        // A wait through a handle to a timer ends with `BadHandle` once the handle is closed,
        // and lets go of the timer.
        let job = job();
        let p = process(&job);
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
        let h = p
            .handles
            .lock()
            .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
            .expect("room for a handle");
        let weak = Arc::downgrade(&timer);
        drop(timer);
        *CLOSER.lock() = Some((p.clone(), h));
        let id = sched::spawn_kernel(close_soon, "timer-closer").expect("a thread");
        let deadline = time::nanos_since_boot() + 10 * SECOND;
        let result = wait::wait_handle(&p, h, SIG_SIGNALED, Some(deadline));
        assert_eq!(result, Err(Error::BadHandle));
        // Woken by the close, not by its deadline (whose check would also see the handle gone).
        assert!(
            time::nanos_since_boot() < deadline,
            "the close did not wake the wait"
        );
        assert_eq!(sched::join_within(id, 10 * SECOND), ExitStatus::Exited(0));
        assert!(weak.upgrade().is_none(), "the wait kept the timer");
        // Dropped after the lock (a process must not be let go of under one).
        let closer = CLOSER.lock().take();
        drop(closer);
        // A block a weak reference still names stays charged to its job: let go of them.
        drop((p, weak));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The handle [`close_soon`] closes, and its process.
    static CLOSER: IrqSpinLock<Option<(Arc<crate::user::process::Process>, sumi_abi::Handle)>> =
        IrqSpinLock::new(None);

    /// Closes the handle in [`CLOSER`] after 20 ms.
    fn close_soon() {
        sched::sleep(20_000_000);
        let (p, h) = CLOSER.lock().clone().expect("a handle");
        p.close_handle(h).expect("the handle is open");
        drop(p);
        sched::exit(0)
    }

    ktest!(timer_posts_with_interrupts_on, {
        // A timer's fire runs in its core's deferred-work thread: its observation is posted
        // there, in thread context, with interrupts on.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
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
            5,
            &job,
        )
        .expect("room");
        wait::tests::watch_notifies(timer.observers());
        timer.set(time::nanos_since_boot() + 20_000_000);
        let got = port
            .wait(deadline_after(5 * SECOND))
            .expect("the fire posts");
        assert_eq!((got.key, got.kind), (5, PACKET_SIGNAL));
        assert_eq!(
            got.data[1] & u64::from(SIG_SIGNALED),
            u64::from(SIG_SIGNALED)
        );
        assert_eq!(
            wait::tests::watched_notify(),
            wait::tests::SEEN_ON,
            "the fire's notify did not run with interrupts on"
        );
        p.close_handle(h).expect("the handle is open");
        drop((timer, port, p));
        // The deferred-work thread may still hold the timer after it posted (J7).
        crate::ktest::settle_usage(&job, JobLimits::default(), 5 * SECOND);
    });

    ktest!(stale_fire_after_deferral, {
        // Review Focus 2: a timer set again, or cancelled, after its deadline passed and the
        // deferred-work thread took it as due, but before that thread delivered the fire, posts
        // nothing for the old deadline and leaves its signal clear.
        for cancel in [false, true] {
            let job = job();
            let p = process(&job);
            let port = Port::new(&job).expect("room for a port");
            let timer = Timer::new(&job, &TimerCount::new()).expect("room for a timer");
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
                9,
                &job,
            )
            .expect("room");
            let stale = STALE.load(Ordering::SeqCst);
            // Armed on this core, whose deferred-work thread stops at its gate once it has
            // taken the node.
            let cpu = interrupts::without_interrupts(|| {
                let cpu = percpu::index();
                hold_before_deliver(cpu);
                timer.set(time::nanos_since_boot() + 20_000_000);
                cpu
            });
            wait_held(cpu);
            assert_eq!(timer.queued_on(), None, "the deferred thread took the node");
            assert_eq!(timer.signals(), 0, "delivered before the gate");
            if cancel {
                timer.cancel();
            } else {
                timer.set(time::nanos_since_boot() + SECOND);
            }
            release(cpu);
            // The held fire is delivered, and found stale.
            let start = time::nanos_since_boot();
            while STALE.load(Ordering::SeqCst) == stale {
                assert!(
                    time::nanos_since_boot() - start < 5 * SECOND,
                    "the held fire was never delivered"
                );
                sched::sleep(1_000_000);
            }
            assert_eq!(
                port.wait(deadline_after(100_000_000)),
                Err(Error::TimedOut),
                "a stale fire posted a packet"
            );
            assert_eq!(timer.signals(), 0, "a stale fire asserted the signal");
            assert_eq!(timer.queued_on().is_some(), !cancel);
            p.close_handle(h).expect("the handle is open");
            drop((timer, port, p));
            assert_eq!(job.usage(), JobLimits::default());
        }
    });
}
