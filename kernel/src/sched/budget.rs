//! The interrupts-off budget (ktest builds): counts the work done with interrupts off, in loop
//! iterations ("steps"), never in time (TCG is far too noisy for that).
//!
//! Each core has a step counter. [`step`] adds one to the running core's, and is called once
//! per loop iteration in every path that runs with interrupts off and could walk something a
//! user can make large:
//! - the tick's deadline check (`sched::tick`), and every waiter a list's walk visits
//!   (`WaiterList::for_each_waiter`: the kick wakes the deferred-work thread through one) or a
//!   wake takes off its list (`WaiterList::wake_all`);
//! - a device interrupt's fire (`Irq::fire`);
//! - the timer heap's link steps and sifts (`TimerQueue::insert` and `remove_node`) and each
//!   node `TimerQueue::take_due` looks at;
//! - each observation the walks of an observer list pass (`ObserverList::notify`, `cancel`,
//!   `observe`), and each packet `Port::post` links;
//! - each node a futex wake's walk of its bucket visits (`futex::wake`);
//! - each list operation and each split or merge of the kernel heap (`mm::heap`): at most
//!   [`HEAP_STEP_BUDGET`] per allocation or free, counted inside whatever hold allocates.
//!
//! [`measure`] counts the steps a stretch of code takes on its core, with interrupts off. The
//! timer tick and the device-interrupt handler measure their own interrupts-off work and keep
//! the most each took since [`reset_max_interrupt`] ([`max_interrupt`]). And every
//! `IrqSpinLock` hold in a deferred-work thread, or in the one thread a test names
//! ([`measure_holds_here`]), is measured from taking to releasing the lock ([`Hold`], made by
//! `IrqSpinLock::lock`): [`max_hold`] is the longest since [`reset_max_hold`].
//!
//! The budgets are constants, whatever users hold (invariant L7): a tick or a device interrupt
//! takes at most 8 steps, and a deferred-work thread holds a lock for at most one walk of a full
//! observer list ([`OBSERVERS_PER_OBJECT`]) plus 64 (a timer-heap operation's worth, or a batch
//! of waiters a wake takes off a list). The test [`interrupts_off_budget`](tests) fills every
//! limit at once, with threads waiting on the objects it fires, and checks all three;
//! `teardown_cancels_handle_by_handle` checks a process's teardown against the same hold
//! budget. The system calls that used to walk what users hold with a lock held are checked in
//! a thread [`measure_holds_here`] names: a futex wake (`futex_wake_holds_bounded`), closing a
//! port's handle under its takers (`port_close_wakes_in_batches`), a channel write and read
//! under the table's lock (`channel_wakes_outside_the_table_lock`, at most a wake's batch) and
//! a message or spawn moving handles (`moving_handles_cancels_outside_the_table_lock`, at most
//! one walk of an observer list).

use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use sumi_abi::OBSERVERS_PER_OBJECT;
use x86_64::instructions::interrupts;

use super::{Thread, deferred};
use crate::arch::x86_64::percpu::{self, MAX_CPUS};

/// The most steps one timer tick's interrupts-off work may take.
pub const TICK_STEP_BUDGET: u64 = 8;
/// The most steps one device interrupt's handler may take.
pub const IRQ_STEP_BUDGET: u64 = 8;
/// The most steps a deferred-work thread may take while it holds any one `IrqSpinLock`: one
/// walk of a full observer list, plus a timer-heap operation's worth.
pub const DEFERRED_HOLD_BUDGET: u64 = OBSERVERS_PER_OBJECT as u64 + 64;
/// The budget for one kernel-heap allocation or free (`mm::heap`). The most either takes is
/// 31: a block taken off (or put on) its free list, a split (or a merge) and a list operation
/// for each of the 14 orders below the top, the slab page put on (or taken off) its owner's
/// class list and the object taken (or put back), the same for the kernel's pages and a
/// job's (`heap_worst_case_steps_add_up` measures 31 and 31). 32 is the budget.
pub const HEAP_STEP_BUDGET: u64 = 32;

/// Each core's steps so far. Relaxed throughout: a core reads and writes only its own, with
/// interrupts off (see [`step`]).
static STEPS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Counts one step on the running core (nothing before the core has its `PerCpu`).
#[inline]
pub fn step() {
    interrupts::without_interrupts(|| {
        if let Some(cpu) = percpu::try_current() {
            STEPS[cpu.index() as usize].fetch_add(1, Ordering::Relaxed);
        }
    });
}

/// Runs `f` with interrupts off and returns what it returned and the steps it took on this
/// core. `f` must leave interrupts off (asserted), so everything counted is its own.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, u64) {
    interrupts::without_interrupts(|| {
        let core = percpu::index() as usize;
        let start = STEPS[core].load(Ordering::Relaxed);
        let r = f();
        assert!(
            !interrupts::are_enabled(),
            "budget: a measured stretch turned interrupts on"
        );
        (r, STEPS[core].load(Ordering::Relaxed) - start)
    })
}

/// An interrupt path whose interrupts-off work is measured as it runs.
#[derive(Clone, Copy)]
pub enum Path {
    /// The timer tick's deadline check (`sched::tick`).
    Tick = 0,
    /// A device interrupt's handler (`object::irq`), up to its EOI.
    Irq = 1,
}

/// The most steps each [`Path`] took since [`reset_max_interrupt`].
static MAX_INTERRUPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Runs `f`, the interrupts-off work of `path` (interrupt context), and keeps its steps if they
/// are the most yet.
pub fn record<R>(path: Path, f: impl FnOnce() -> R) -> R {
    let (r, steps) = measure(f);
    MAX_INTERRUPT[path as usize].fetch_max(steps, Ordering::SeqCst);
    r
}

/// The most steps `path` took, on any core, since [`reset_max_interrupt`].
pub fn max_interrupt(path: Path) -> u64 {
    MAX_INTERRUPT[path as usize].load(Ordering::SeqCst)
}

/// Starts [`max_interrupt`] afresh.
pub fn reset_max_interrupt() {
    for max in &MAX_INTERRUPT {
        max.store(0, Ordering::SeqCst);
    }
}

/// Whether lock holds are measured: from the first [`reset_max_hold`] on (before that, taking a
/// lock costs one load more than without ktests).
static TRACKING: AtomicBool = AtomicBool::new(false);
/// The most steps a deferred-work thread (or the thread [`measure_holds_here`] names) took
/// holding one `IrqSpinLock`, since [`reset_max_hold`].
static MAX_HOLD: AtomicU64 = AtomicU64::new(0);

/// The most steps a deferred-work thread (on any core) took between taking and releasing any one
/// `IrqSpinLock`, since [`reset_max_hold`].
pub fn max_hold() -> u64 {
    MAX_HOLD.load(Ordering::SeqCst)
}

/// Starts [`max_hold`] afresh (and starts measuring holds, the first time).
pub fn reset_max_hold() {
    MAX_HOLD.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);
}

/// A thread whose lock holds are measured too, besides the deferred-work threads' (null if
/// none): see [`measure_holds_here`].
static MEASURED: AtomicPtr<Thread> = AtomicPtr::new(ptr::null_mut());

/// Measures the running thread's lock holds too ([`max_hold`]) if `on`, or stops measuring
/// them. One thread at a time; it must stop before it exits.
pub fn measure_holds_here(on: bool) {
    let me = if on {
        interrupts::without_interrupts(|| percpu::current().current_thread().cast_mut())
    } else {
        ptr::null_mut()
    };
    // SeqCst: read by `Hold::begin` on any core; only identity is compared, never followed.
    MEASURED.store(me, Ordering::SeqCst);
}

/// One `IrqSpinLock` hold, measured if a deferred-work thread holds it (or the thread
/// [`measure_holds_here`] names): the core and its step
/// count when the lock was taken. Made under the lock (interrupts off), and dropped while the
/// lock is still held, so on the same core.
pub struct Hold(Option<(usize, u64)>);

impl Hold {
    /// A hold not measured (a panic's stolen lock).
    pub const fn none() -> Hold {
        Hold(None)
    }

    /// The hold of a lock just taken, with interrupts off.
    #[inline]
    pub fn begin() -> Hold {
        if !TRACKING.load(Ordering::Relaxed) {
            return Hold(None);
        }
        let Some(cpu) = percpu::try_current() else {
            return Hold(None);
        };
        let me = cpu.current_thread();
        // Relaxed: compared by address only; a stale value at most measures one hold more or
        // less, around the test's own call.
        if !deferred::is_deferred(me) && !ptr::eq(MEASURED.load(Ordering::Relaxed), me) {
            return Hold(None);
        }
        let core = cpu.index() as usize;
        Hold(Some((core, STEPS[core].load(Ordering::Relaxed))))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some((core, start)) = self.0 {
            let steps = STEPS[core].load(Ordering::Relaxed) - start;
            MAX_HOLD.fetch_max(steps, Ordering::SeqCst);
        }
    }
}

mod tests {
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    use core::sync::atomic::AtomicUsize;

    use sumi_abi::{
        CHANNEL_QUEUE_MAX, Error, Handle, IRQ_RIGHTS, JobLimits, MSG_MAX_BYTES, MSG_MAX_HANDLES,
        PACKET_SIGNAL, PACKET_USER, PORT_RIGHTS, PORT_USER_PACKETS_MAX, Packet, SIG_READABLE,
        SIG_SIGNALED, SIG_WRITABLE, SPAWN_MAX_HANDLES, TIMER_RIGHTS, TIMERS_PER_PROCESS,
    };

    use super::*;
    use crate::arch::x86_64::apic;
    use crate::ktest::ktest;
    use crate::object::Object;
    use crate::object::channel::{self, End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::irq::Irq;
    use crate::object::job::Job;
    use crate::object::port::Port;
    use crate::object::timer::Timer;
    use crate::object::wait::tests::{hold, job, process};
    use crate::object::wait::{
        OBSERVERS_PER_HANDLE, WAKE_BATCH, Waitable, deadline_after, observe, wait_one,
    };
    use crate::sched::deferred::DEFERRED_BATCH;
    use crate::sched::deferred::tests::{hold_before_deliver, release, wait_held};
    use crate::sched::{self, tick_trace};
    use crate::sync::IrqSpinLock;
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process::Process;
    use crate::user::syscalls::channel::write_from;
    use crate::user::syscalls::process::move_out;

    const SECOND: u64 = 1_000_000_000;
    /// How far ahead `interrupts_off_budget` arms its timers, with interrupts off.
    const ARM_MARGIN: u64 = 2 * SECOND;

    /// Spins (yielding, never sleeping: a sleep's deadline could sit in a held deferred-work
    /// thread's queue) until `done` holds, at most `ns`; panics with `what` past it.
    fn spin_until(ns: u64, what: &str, mut done: impl FnMut() -> bool) {
        let start = time::nanos_since_boot();
        while !done() {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < ns,
                "budget: {what}"
            );
            sched::yield_now();
        }
    }

    /// Threads waiting on timer 0 in `interrupts_off_budget`: more than a deferred-work thread
    /// may take steps under one lock, so a wake that took them all in one hold of the timer's
    /// waiter list would break the budget.
    const TIMER_WAITERS: usize = DEFERRED_HOLD_BUDGET as usize + 64;
    /// Threads waiting for the signal of the port that timer 0's observations post to: more
    /// than a deferred-work thread may take steps under one lock, so a post that woke them
    /// under the observer list's lock (its first post wakes them all) would break the budget
    /// on its own.
    const PORT_WAITERS: usize = DEFERRED_HOLD_BUDGET as usize + 64;
    /// How long a waiter waits at most: far past the test's own bounds, so that one never
    /// woken shows as a failure rather than a hang.
    const WAITER_NS: u64 = 300 * SECOND;

    /// What the waiter threads wait on (kernel threads take no argument).
    static WAIT_TIMER: IrqSpinLock<Option<Arc<Timer>>> = IrqSpinLock::new(None);
    static WAIT_PORT: IrqSpinLock<Option<Arc<Port>>> = IrqSpinLock::new(None);
    /// Waiters that saw their signal, and waiters that did not.
    static WOKEN: AtomicUsize = AtomicUsize::new(0);
    static FAILED: AtomicUsize = AtomicUsize::new(0);

    /// Counts how a waiter's wait for `wanted` ended.
    fn waited(result: Result<u32, Error>, wanted: u32) {
        // SeqCst: read by the test thread after it saw every waiter counted.
        match result {
            Ok(signals) if signals & wanted != 0 => WOKEN.fetch_add(1, Ordering::SeqCst),
            _ => FAILED.fetch_add(1, Ordering::SeqCst),
        };
    }

    /// A waiter thread: `wait_one` on the test's timer for `SIG_SIGNALED`.
    fn wait_timer() {
        let timer = WAIT_TIMER.lock().clone().expect("a timer to wait on");
        let result = wait_one(
            &Waitable::Timer(timer),
            SIG_SIGNALED,
            deadline_after(WAITER_NS),
        );
        waited(result, SIG_SIGNALED);
    }

    /// A waiter thread: `wait_one` on the test's port for `SIG_READABLE`.
    fn wait_port() {
        let port = WAIT_PORT.lock().clone().expect("a port to wait on");
        let result = wait_one(
            &Waitable::Port(port),
            SIG_READABLE,
            deadline_after(WAITER_NS),
        );
        waited(result, SIG_READABLE);
    }

    /// Observes `object`, through 16 new handles in `p`'s table which it returns,
    /// `OBSERVERS_PER_OBJECT` times on `port`, with keys from `first_key` on; one more is
    /// `NoMemory`.
    fn observe_full(
        p: &Process,
        job: &Arc<Job>,
        object: &Object,
        rights: u32,
        port: &Arc<Port>,
        first_key: usize,
    ) -> Vec<Handle> {
        let insert = || {
            p.handles
                .lock()
                .insert(object.clone(), rights)
                .expect("room for a handle")
        };
        let handles: Vec<Handle> = (0..OBSERVERS_PER_OBJECT / OBSERVERS_PER_HANDLE)
            .map(|_| insert())
            .collect();
        for (i, &h) in handles.iter().enumerate() {
            for k in 0..OBSERVERS_PER_HANDLE {
                let key = (first_key + i * OBSERVERS_PER_HANDLE + k) as u64;
                observe(object, p, h, SIG_SIGNALED, port, key, job).expect("room");
            }
        }
        let extra = insert();
        let past = observe(object, p, extra, SIG_SIGNALED, port, u64::MAX, job);
        assert_eq!(
            past,
            Err(Error::NoMemory),
            "the object's observations are full"
        );
        p.close_handle(extra).expect("the handle is open");
        handles
    }

    /// Waits (sleeping) until `job`'s usage is back to nothing: a deferred-work thread may still
    /// hold what it delivered, for a moment.
    fn until_released(job: &Arc<Job>) {
        let start = time::nanos_since_boot();
        while job.usage() != JobLimits::default() {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "usage did not return: {:?}",
                job.usage()
            );
            sched::sleep(1_000_000);
        }
    }

    ktest!(interrupts_off_budget, {
        // Every limit at once: a port holding `PORT_USER_PACKETS_MAX` user packets; a process
        // with `TIMERS_PER_PROCESS` timers, all due at one instant on this core, the first
        // observed `OBSERVERS_PER_OBJECT` times (16 handles x 64) on a second port; an MSI
        // interrupt object observed as often on the first. And threads parked on what fires:
        // `TIMER_WAITERS` in `wait_one` on the first timer, `PORT_WAITERS` on the second port.
        // The tick and the interrupt's handler still take a constant number of steps, and the
        // deferred-work thread holds no lock for longer than one walk of a full observer list
        // and a heap operation; every waiter wakes.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let quiet = Port::new(&job).expect("room for a port");
        for key in 0..PORT_USER_PACKETS_MAX as u64 {
            let packet = Packet {
                key: u64::MAX - key,
                ..Packet::default()
            };
            port.queue_user(&job, packet).expect("room for a packet");
        }
        let past = port.queue_user(&job, Packet::default());
        assert_eq!(past, Err(Error::ShouldWait), "the port is full");
        let timers: Vec<(Arc<Timer>, Handle)> = (0..TIMERS_PER_PROCESS)
            .map(|_| {
                let timer = Timer::new(&job, &p.timers).expect("room for a timer");
                let h = p
                    .handles
                    .lock()
                    .insert(Object::Timer(timer.clone()), TIMER_RIGHTS)
                    .expect("room for a handle");
                (timer, h)
            })
            .collect();
        assert_eq!(p.timers.get(), TIMERS_PER_PROCESS);
        let past = Timer::new(&job, &p.timers).map(drop);
        assert_eq!(past, Err(Error::NoMemory), "the process's timers are full");
        let first = &timers[0].0;
        let timer_handles = observe_full(
            &p,
            &job,
            &Object::Timer(first.clone()),
            TIMER_RIGHTS,
            &quiet,
            0,
        );
        let irq = Irq::new_msi(&job).expect("a free vector");
        let irq_handles = observe_full(
            &p,
            &job,
            &Object::Irq(irq.clone()),
            IRQ_RIGHTS,
            &port,
            OBSERVERS_PER_OBJECT,
        );

        // The waiters, all linked before anything is armed.
        *WAIT_TIMER.lock() = Some(first.clone());
        *WAIT_PORT.lock() = Some(quiet.clone());
        WOKEN.store(0, Ordering::SeqCst);
        FAILED.store(0, Ordering::SeqCst);
        let waiters: Vec<_> = (0..TIMER_WAITERS)
            .map(|_| sched::spawn_kernel(wait_timer, "budget-timer-waiter"))
            .chain((0..PORT_WAITERS).map(|_| sched::spawn_kernel(wait_port, "budget-port-waiter")))
            .map(|id| id.expect("room for a waiter"))
            .collect();
        spin_until(60 * SECOND, "the waiters did not all link", || {
            first.waiters().linked_count() == TIMER_WAITERS
                && quiet.waiters().linked_count() == PORT_WAITERS
        });

        reset_max_interrupt();
        reset_max_hold();
        // All due at one deadline on this core's queue; its deferred-work thread stops after
        // its first batch, so the queue stays full while ticks look at it. The deadline is far
        // enough ahead that arming cannot reach it even on a slow host (a set past its
        // deadline would fire at once, here, with interrupts off); checked before each set.
        let (cpu, deadline) = interrupts::without_interrupts(|| {
            let cpu = percpu::index();
            hold_before_deliver(cpu);
            let deadline = time::nanos_since_boot() + ARM_MARGIN;
            for (timer, _) in &timers {
                assert!(
                    time::nanos_since_boot() < deadline,
                    "budget: arming the timers took longer than the margin"
                );
                timer.set(deadline);
            }
            (cpu, deadline)
        });
        wait_held(cpu);
        let core = percpu::get(cpu).expect("a core that is up");
        spin_until(
            ARM_MARGIN + 10 * SECOND,
            "the deadline never passed",
            || time::nanos_since_boot() > deadline,
        );
        let (ticks, kicks) = (core.ticks(), tick_trace::counts(cpu)[0]);
        spin_until(5 * SECOND, "no ticks", || core.ticks() >= ticks + 3);
        assert!(
            core.timer_queue().lock().len() >= TIMERS_PER_PROCESS - DEFERRED_BATCH,
            "the queue stayed full"
        );
        assert!(
            tick_trace::counts(cpu)[0] > kicks,
            "no tick saw the queue due"
        );
        // A real interrupt on the object's vector (a self-IPI), taken as interrupts come back
        // on.
        interrupts::without_interrupts(|| apic::send_self_ipi(irq.vector()));
        spin_until(SECOND, "the self-IPI did not arrive", || irq.signals() != 0);
        let tick = max_interrupt(Path::Tick);
        let handler = max_interrupt(Path::Irq);
        crate::klog::kinfo!(
            tag: "budget",
            "with every limit full: a tick took at most {tick} steps, an interrupt {handler}"
        );
        assert!(
            (1..=TICK_STEP_BUDGET).contains(&tick),
            "a tick took {tick} steps"
        );
        assert!(
            (1..=IRQ_STEP_BUDGET).contains(&handler),
            "an interrupt took {handler} steps"
        );

        // Let the deferred-work threads drain it all.
        release(cpu);
        let start = time::nanos_since_boot();
        while port.len() < PORT_USER_PACKETS_MAX + OBSERVERS_PER_OBJECT
            || quiet.len() < OBSERVERS_PER_OBJECT
            || timers.iter().any(|(timer, _)| timer.signals() == 0)
            || WOKEN.load(Ordering::SeqCst) + FAILED.load(Ordering::SeqCst)
                < TIMER_WAITERS + PORT_WAITERS
        {
            assert!(
                time::nanos_since_boot() - start < 120 * SECOND,
                "the deferred-work threads did not deliver everything"
            );
            sched::sleep(10_000_000);
        }
        let hold = max_hold();
        crate::klog::kinfo!(
            tag: "budget",
            "with {} waiters: a deferred-work thread held a lock for at most {hold} steps",
            TIMER_WAITERS + PORT_WAITERS
        );
        assert!(
            hold <= DEFERRED_HOLD_BUDGET,
            "a deferred-work thread held a lock for {hold} steps"
        );
        assert!(
            hold >= OBSERVERS_PER_OBJECT as u64,
            "a full observer list's walk was not counted ({hold} steps)"
        );
        assert_eq!(FAILED.load(Ordering::SeqCst), 0, "a waiter was not woken");
        assert_eq!(
            WOKEN.load(Ordering::SeqCst),
            TIMER_WAITERS + PORT_WAITERS,
            "every waiter woke"
        );
        for id in waiters {
            sched::join(id);
        }
        let parked = (WAIT_TIMER.lock().take(), WAIT_PORT.lock().take());
        drop(parked);

        let signal = 2 * OBSERVERS_PER_OBJECT;
        let mut seen = vec![false; signal];
        let mut users = 0;
        for (from, packets) in [
            (&quiet, OBSERVERS_PER_OBJECT),
            (&port, PORT_USER_PACKETS_MAX + OBSERVERS_PER_OBJECT),
        ] {
            for _ in 0..packets {
                let got = from.wait(Some(0)).expect("a packet");
                match got.kind {
                    PACKET_USER => users += 1,
                    PACKET_SIGNAL => {
                        let key = got.key as usize;
                        assert!(key < signal && !seen[key], "signal key {key}");
                        seen[key] = true;
                    }
                    kind => panic!("a packet of kind {kind}"),
                }
            }
            assert_eq!(from.wait(Some(0)), Err(Error::TimedOut));
        }
        assert_eq!(users, PORT_USER_PACKETS_MAX);
        assert!(seen.iter().all(|&s| s), "a signal packet is missing");

        for h in timer_handles.into_iter().chain(irq_handles) {
            p.close_handle(h).expect("the handle is open");
        }
        for (timer, h) in timers {
            p.close_handle(h).expect("the handle is open");
            drop(timer);
        }
        let count = p.timers.clone();
        drop((irq, port, quiet, p));
        // The count is charged to the job too: read it once nothing else holds it (a
        // deferred-work thread may hold a timer for a moment), then let it go.
        let start = time::nanos_since_boot();
        while Arc::strong_count(&count) > 1 {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the timer count outlived its process"
            );
            sched::sleep(1_000_000);
        }
        assert_eq!(count.get(), 0, "every timer gave its place back");
        drop(count);
        until_released(&job);
    });

    ktest!(teardown_cancels_handle_by_handle, {
        // A process that never ran, holding 16 handles to one timer, each observed 64 times
        // (the object's full `OBSERVERS_PER_OBJECT`). Its teardown empties its table under the
        // table's lock, then cancels handle by handle with no table lock held: no lock is held
        // for more than one walk of the observer list, where cancelling every handle under the
        // table's lock would hold it for 16 walks.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let timer = Timer::new(&job, &p.timers).expect("room for a timer");
        let handles = observe_full(
            &p,
            &job,
            &Object::Timer(timer.clone()),
            TIMER_RIGHTS,
            &port,
            0,
        );
        assert_eq!(timer.observers().len(), OBSERVERS_PER_OBJECT);
        assert_eq!(
            Arc::strong_count(&p),
            1,
            "the test holds the process's last reference"
        );
        drop(handles);
        reset_max_hold();
        measure_holds_here(true);
        // Its last reference: `Process::drop` releases what it holds.
        drop(p);
        measure_holds_here(false);
        let hold = max_hold();
        crate::klog::kinfo!(
            tag: "budget",
            "a process's teardown held a lock for at most {hold} steps"
        );
        assert!(
            hold <= DEFERRED_HOLD_BUDGET,
            "a teardown held a lock for {hold} steps"
        );
        assert!(
            hold >= OBSERVERS_PER_OBJECT as u64,
            "a cancel's walk was not counted ({hold} steps)"
        );
        assert_eq!(
            timer.observers().len(),
            0,
            "every observation was cancelled"
        );
        drop((timer, port));
        until_released(&job);
    });

    /// Threads parked on one object in the system-call tests below: far more than a wake may
    /// take off a list in one hold.
    const PARKED: usize = 256;

    /// A port, and the process and handle to wait through.
    type Through = (Arc<Port>, Arc<Process>, Handle);
    /// What the port takers wait on.
    static TAKE_FROM: IrqSpinLock<Option<Through>> = IrqSpinLock::new(None);
    /// Takers whose wait ended with `BadHandle`, and those whose wait ended otherwise.
    static BAD_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static NOT_BAD: AtomicUsize = AtomicUsize::new(0);

    /// A taker: `port_wait` (as `Port::wait_through`) on the port in [`TAKE_FROM`].
    fn port_taker() {
        let (port, p, h) = TAKE_FROM.lock().clone().expect("a port to wait on");
        let result = port.wait_through(&p, h, deadline_after(WAITER_NS), |_| Ok(()));
        drop((port, p));
        // SeqCst: read by the test thread once it has seen every taker counted.
        match result {
            Err(Error::BadHandle) => BAD_HANDLE.fetch_add(1, Ordering::SeqCst),
            _ => NOT_BAD.fetch_add(1, Ordering::SeqCst),
        };
    }

    ktest!(port_close_wakes_in_batches, {
        // 256 threads in `port_wait` through one handle. Closing the handle wakes them all
        // (each finds its handle gone), without holding any lock, the port's included, for
        // more than a batch of `WAKE_BATCH` of them: a deferred-work thread posting to the
        // port meanwhile waits on its lock for at most one hold per other core (the lock is
        // fair; `irq_lock_is_fair`).
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let h = p
            .handles
            .lock()
            .insert(Object::Port(port.clone()), PORT_RIGHTS)
            .expect("room for a handle");
        *TAKE_FROM.lock() = Some((port.clone(), p.clone(), h));
        BAD_HANDLE.store(0, Ordering::SeqCst);
        NOT_BAD.store(0, Ordering::SeqCst);
        let takers: Vec<_> = (0..PARKED)
            .map(|_| sched::spawn_kernel(port_taker, "budget-taker").expect("room"))
            .collect();
        spin_until(60 * SECOND, "the takers did not all queue up", || {
            port.takers() == PARKED
        });
        reset_max_hold();
        measure_holds_here(true);
        p.close_handle(h).expect("the handle is open");
        measure_holds_here(false);
        let hold = max_hold();
        spin_until(60 * SECOND, "the takers did not all wake", || {
            BAD_HANDLE.load(Ordering::SeqCst) + NOT_BAD.load(Ordering::SeqCst) == PARKED
        });
        crate::klog::kinfo!(
            tag: "budget",
            "closing a port handle with {PARKED} takers held a lock for at most {hold} steps"
        );
        assert_eq!(
            BAD_HANDLE.load(Ordering::SeqCst),
            PARKED,
            "every taker saw its handle go"
        );
        assert!(
            (1..=WAKE_BATCH as u64).contains(&hold),
            "closing the handle held a lock for {hold} steps"
        );
        for id in takers {
            sched::join(id);
        }
        let parked = TAKE_FROM.lock().take();
        drop(parked);
        drop((port, p));
        until_released(&job);
    });

    /// What the channel waiters wait on, and for which signal.
    static WAIT_END: IrqSpinLock<Option<(Arc<End>, u32)>> = IrqSpinLock::new(None);

    /// A waiter thread: `wait_one` on the end in [`WAIT_END`] for its signal.
    fn wait_end() {
        let (end, signal) = WAIT_END.lock().clone().expect("an end to wait on");
        let result = wait_one(&Waitable::Channel(end), signal, deadline_after(WAITER_NS));
        waited(result, signal);
    }

    /// Parks [`PARKED`] threads in `wait_one` on `end` for `signal`; returns them once all are
    /// linked.
    fn park_on(end: &Arc<End>, signal: u32) -> Vec<sched::ThreadId> {
        *WAIT_END.lock() = Some((end.clone(), signal));
        WOKEN.store(0, Ordering::SeqCst);
        FAILED.store(0, Ordering::SeqCst);
        let ids = (0..PARKED)
            .map(|_| sched::spawn_kernel(wait_end, "budget-end-waiter").expect("room"))
            .collect();
        spin_until(60 * SECOND, "the waiters did not all link", || {
            end.waiters().linked_count() == PARKED
        });
        ids
    }

    /// Waits until every parked thread has woken with its signal, and joins them.
    fn all_woke(ids: Vec<sched::ThreadId>) {
        spin_until(60 * SECOND, "the waiters did not all wake", || {
            WOKEN.load(Ordering::SeqCst) + FAILED.load(Ordering::SeqCst) == PARKED
        });
        assert_eq!(FAILED.load(Ordering::SeqCst), 0, "a waiter was not woken");
        for id in ids {
            sched::join(id);
        }
        let parked = WAIT_END.lock().take();
        drop(parked);
    }

    /// A message of `bytes` and room for `handles` handles, to write on `end`.
    fn message(end: &End, handles: usize) -> Message {
        Message::new(end, Identity::ROOT.stamp(1, 1), 4, handles).expect("room for a message")
    }

    ktest!(channel_wakes_outside_the_table_lock, {
        // A channel write and read run under the caller's handle-table lock, which keeps
        // interrupts off. With 256 threads waiting on the end they make readable (a write) or
        // writable (a read from a full queue), neither may hold that lock, or any other, for
        // more than one batch of the wake (`WAKE_BATCH`).
        let job = job();
        let p = process(&job);
        let (a, b) = channel::create(&job).expect("room for a channel");
        let ha = hold(&p, a.clone());
        let hb = hold(&p, b.clone());

        let readers = park_on(&b, SIG_READABLE);
        reset_max_hold();
        measure_holds_here(true);
        write_from(&p, ha, &a, message(&a, 0), &[]).expect("the write");
        measure_holds_here(false);
        let write_hold = max_hold();
        all_woke(readers);

        // Fill b's queue (it holds one message), then read one from it: a is writable again.
        for _ in 1..CHANNEL_QUEUE_MAX {
            write_from(&p, ha, &a, message(&a, 0), &[]).expect("room in the queue");
        }
        let writers = park_on(&a, SIG_WRITABLE);
        let peeked = b.peek(MSG_MAX_BYTES, 0).expect("a message");
        reset_max_hold();
        measure_holds_here(true);
        let mut table = p.handles.lock();
        let taken = b.take(&mut table, &peeked, |_, _| Ok(()));
        drop(table);
        let (received, notify) = taken.expect("the read").expect("still the head");
        notify.fire();
        measure_holds_here(false);
        let read_hold = max_hold();
        drop((received, peeked));
        all_woke(writers);

        crate::klog::kinfo!(
            tag: "budget",
            "with {PARKED} waiters on a channel end: a write held a lock for at most {write_hold} steps, a read {read_hold}"
        );
        for hold in [write_hold, read_hold] {
            assert!(
                (1..=WAKE_BATCH as u64).contains(&hold),
                "a channel call held a lock for {hold} steps"
            );
        }
        for h in [ha, hb] {
            p.close_handle(h).expect("the handle is open");
        }
        drop((a, b, p));
        until_released(&job);
    });

    ktest!(moving_handles_cancels_outside_the_table_lock, {
        // A message moves 16 handles to one timer, which hold the timer's full 1024
        // observations; a spawn moves 64, to four such timers. The observations go with the
        // handles, but no lock is held for more than one walk of an observer list: cancelling
        // them all under the sender's table lock would hold it for 16 (or 64) walks.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let timers: Vec<Arc<Timer>> = (0..4)
            .map(|_| Timer::new(&job, &p.timers).expect("room for a timer"))
            .collect();
        let mut handles: Vec<Handle> = Vec::new();
        for (i, timer) in timers.iter().enumerate() {
            let object = Object::Timer(timer.clone());
            let first_key = i * OBSERVERS_PER_OBJECT;
            handles.extend(observe_full(
                &p,
                &job,
                &object,
                TIMER_RIGHTS,
                &port,
                first_key,
            ));
        }
        assert_eq!(handles.len(), SPAWN_MAX_HANDLES);

        // A message: the first timer's 16 handles.
        let (a, b) = channel::create(&job).expect("room for a channel");
        let ha = hold(&p, a.clone());
        let in_message = &handles[..MSG_MAX_HANDLES];
        reset_max_hold();
        measure_holds_here(true);
        write_from(&p, ha, &a, message(&a, MSG_MAX_HANDLES), in_message).expect("the write");
        measure_holds_here(false);
        let message_hold = max_hold();
        assert_eq!(
            timers[0].observers().len(),
            0,
            "the message's handles kept observations"
        );
        let mut table = HandleTable::new(&job);
        let received = b
            .read(&mut table, MSG_MAX_BYTES, MSG_MAX_HANDLES)
            .expect("the message");
        drop((received, table));

        // A spawn: 64 handles, put back first (the first 16 moved away with the message).
        let object = Object::Timer(timers[0].clone());
        let again = observe_full(&p, &job, &object, TIMER_RIGHTS, &port, 0);
        drop(object);
        handles.splice(..MSG_MAX_HANDLES, again);
        reset_max_hold();
        measure_holds_here(true);
        let moved = move_out(p.pid, p.handles.lock(), &handles);
        measure_holds_here(false);
        let spawn_hold = max_hold();
        for timer in &timers {
            assert_eq!(
                timer.observers().len(),
                0,
                "a spawn's handles kept observations"
            );
        }
        drop(moved);

        crate::klog::kinfo!(
            tag: "budget",
            "moving handles with full observer lists held a lock for at most {message_hold} steps (message), {spawn_hold} (spawn)"
        );
        for hold in [message_hold, spawn_hold] {
            assert!(
                hold <= DEFERRED_HOLD_BUDGET,
                "moving handles held a lock for {hold} steps"
            );
            assert!(
                hold >= OBSERVERS_PER_OBJECT as u64,
                "a cancel's walk was not counted ({hold} steps)"
            );
        }
        p.close_handle(ha).expect("the handle is open");
        drop((a, b, timers, port, p));
        until_released(&job);
    });
}
