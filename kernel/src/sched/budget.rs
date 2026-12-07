//! The interrupts-off budget (ktest builds): counts the work done with interrupts off, in loop
//! iterations ("steps"), never in time (TCG is far too noisy for that).
//!
//! Each core has a step counter. [`step`] adds one to the running core's, and is called once
//! per loop iteration in every path that runs with interrupts off and could walk something a
//! user can make large:
//! - the tick's deadline check (`sched::tick`), and every waiter a list's walk visits
//!   (`WaiterList::for_each_waiter`: the kick wakes the deferred-work thread through one);
//! - a device interrupt's fire (`Irq::fire`);
//! - the timer heap's link steps and sifts (`TimerQueue::insert` and `remove_node`) and each
//!   node `TimerQueue::take_due` looks at;
//! - each observation `ObserverList::notify`'s walk passes, and each packet `Port::post` links.
//!
//! [`measure`] counts the steps a stretch of code takes on its core, with interrupts off. The
//! timer tick and the device-interrupt handler measure their own interrupts-off work and keep
//! the most each took since [`reset_max_interrupt`] ([`max_interrupt`]). And every
//! `IrqSpinLock` hold in a deferred-work thread is measured from taking to releasing the lock
//! ([`Hold`], made by `IrqSpinLock::lock`): [`max_hold`] is the longest since
//! [`reset_max_hold`].
//!
//! The budgets are constants, whatever users hold (invariant L7): a tick or a device interrupt
//! takes at most 8 steps, and a deferred-work thread holds a lock for at most one walk of a full
//! observer list ([`OBSERVERS_PER_OBJECT`]) plus 64 (a heap operation's worth). The test
//! [`interrupts_off_budget`](tests) fills every limit at once and checks all three.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_abi::OBSERVERS_PER_OBJECT;
use x86_64::instructions::interrupts;

use super::deferred;
use crate::arch::x86_64::percpu::{self, MAX_CPUS};

/// The most steps one timer tick's interrupts-off work may take.
pub const TICK_STEP_BUDGET: u64 = 8;
/// The most steps one device interrupt's handler may take.
pub const IRQ_STEP_BUDGET: u64 = 8;
/// The most steps a deferred-work thread may take while it holds any one `IrqSpinLock`: one
/// walk of a full observer list, plus a heap operation's worth.
pub const DEFERRED_HOLD_BUDGET: u64 = OBSERVERS_PER_OBJECT as u64 + 64;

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
/// The most steps a deferred-work thread took holding one `IrqSpinLock`, since
/// [`reset_max_hold`].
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

/// One `IrqSpinLock` hold, measured if a deferred-work thread holds it: the core and its step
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
        if !deferred::is_deferred(cpu.current_thread()) {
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

    use sumi_abi::{
        Error, Handle, IRQ_RIGHTS, JobLimits, PACKET_SIGNAL, PACKET_USER, PORT_USER_PACKETS_MAX,
        Packet, SIG_SIGNALED, TIMER_RIGHTS, TIMERS_PER_PROCESS,
    };

    use super::*;
    use crate::arch::x86_64::apic;
    use crate::ktest::ktest;
    use crate::object::Object;
    use crate::object::irq::Irq;
    use crate::object::port::Port;
    use crate::object::timer::Timer;
    use crate::object::wait::tests::{job, process};
    use crate::object::wait::{OBSERVERS_PER_HANDLE, observe};
    use crate::sched::deferred::DEFERRED_BATCH;
    use crate::sched::deferred::tests::{hold_before_deliver, release, wait_held};
    use crate::sched::{self, tick_trace};
    use crate::time;

    const SECOND: u64 = 1_000_000_000;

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

    ktest!(interrupts_off_budget, {
        // Every limit at once: a port holding `PORT_USER_PACKETS_MAX` user packets; a process
        // with `TIMERS_PER_PROCESS` timers, all due at one instant on this core, the first
        // observed `OBSERVERS_PER_OBJECT` times (16 handles x 64) on that port; an MSI
        // interrupt object observed as often. The tick and the interrupt's handler still take
        // a constant number of steps, and the deferred-work thread holds no lock for longer
        // than one walk of a full observer list and a heap operation.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        for key in 0..PORT_USER_PACKETS_MAX as u64 {
            let packet = Packet {
                key: u64::MAX - key,
                ..Packet::default()
            };
            port.queue_user(&job, packet).expect("room for a packet");
        }
        let past = port.queue_user(&job, Packet::default());
        assert_eq!(past, Err(Error::ShouldWait), "the port is full");
        let insert = |object: Object, rights: u32| {
            p.handles
                .lock()
                .insert(object, rights)
                .expect("room for a handle")
        };
        let timers: Vec<(Arc<Timer>, Handle)> = (0..TIMERS_PER_PROCESS)
            .map(|_| {
                let timer = Timer::new(&job, &p.timers).expect("room for a timer");
                let h = insert(Object::Timer(timer.clone()), TIMER_RIGHTS);
                (timer, h)
            })
            .collect();
        assert_eq!(p.timers.get(), TIMERS_PER_PROCESS);
        let past = Timer::new(&job, &p.timers).map(drop);
        assert_eq!(past, Err(Error::NoMemory), "the process's timers are full");
        // Observes `object` `OBSERVERS_PER_OBJECT` times on `port`, with keys from
        // `first_key` on, through 16 new handles, which it returns; one more is `NoMemory`.
        let observed = |object: Object, rights: u32, first_key: usize| -> Vec<Handle> {
            let handles: Vec<Handle> = (0..OBSERVERS_PER_OBJECT / OBSERVERS_PER_HANDLE)
                .map(|_| insert(object.clone(), rights))
                .collect();
            for (i, &h) in handles.iter().enumerate() {
                for k in 0..OBSERVERS_PER_HANDLE {
                    let key = (first_key + i * OBSERVERS_PER_HANDLE + k) as u64;
                    observe(&object, &p, h, SIG_SIGNALED, &port, key, &job).expect("room");
                }
            }
            let extra = insert(object.clone(), rights);
            let past = observe(&object, &p, extra, SIG_SIGNALED, &port, u64::MAX, &job);
            assert_eq!(
                past,
                Err(Error::NoMemory),
                "the object's observations are full"
            );
            p.close_handle(extra).expect("the handle is open");
            handles
        };
        let timer_handles = observed(Object::Timer(timers[0].0.clone()), TIMER_RIGHTS, 0);
        let irq = Irq::new_msi(&job).expect("a free vector");
        let irq_handles = observed(Object::Irq(irq.clone()), IRQ_RIGHTS, OBSERVERS_PER_OBJECT);

        reset_max_interrupt();
        reset_max_hold();
        // All due at one deadline on this core's queue; its deferred-work thread stops after
        // its first batch, so the queue stays full while ticks look at it.
        let (cpu, deadline) = interrupts::without_interrupts(|| {
            let cpu = percpu::index();
            hold_before_deliver(cpu);
            let deadline = time::nanos_since_boot() + 20_000_000;
            for (timer, _) in &timers {
                timer.set(deadline);
            }
            (cpu, deadline)
        });
        wait_held(cpu);
        let core = percpu::get(cpu).expect("a core that is up");
        spin_until(5 * SECOND, "the deadline never passed", || {
            time::nanos_since_boot() > deadline
        });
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
        let signal = 2 * OBSERVERS_PER_OBJECT;
        let start = time::nanos_since_boot();
        while port.len() < PORT_USER_PACKETS_MAX + signal
            || timers.iter().any(|(timer, _)| timer.signals() == 0)
        {
            assert!(
                time::nanos_since_boot() - start < 60 * SECOND,
                "the deferred-work threads did not deliver everything"
            );
            sched::sleep(10_000_000);
        }
        let hold = max_hold();
        crate::klog::kinfo!(
            tag: "budget",
            "a deferred-work thread held a lock for at most {hold} steps"
        );
        assert!(
            hold <= DEFERRED_HOLD_BUDGET,
            "a deferred-work thread held a lock for {hold} steps"
        );
        assert!(
            hold >= OBSERVERS_PER_OBJECT as u64,
            "a full observer list's walk was not counted ({hold} steps)"
        );
        let mut seen = vec![false; signal];
        let mut users = 0;
        for _ in 0..PORT_USER_PACKETS_MAX + signal {
            let got = port.wait(Some(0)).expect("a packet");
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
        assert_eq!(users, PORT_USER_PACKETS_MAX);
        assert!(seen.iter().all(|&s| s), "a signal packet is missing");
        assert_eq!(port.wait(Some(0)), Err(Error::TimedOut));

        for h in timer_handles.into_iter().chain(irq_handles) {
            p.close_handle(h).expect("the handle is open");
        }
        for (timer, h) in timers {
            p.close_handle(h).expect("the handle is open");
            drop(timer);
        }
        let count = p.timers.clone();
        drop((irq, port, p));
        // A deferred-work thread may still hold what it delivered, for a moment.
        let start = time::nanos_since_boot();
        while job.usage() != JobLimits::default() {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "usage did not return: {:?}",
                job.usage()
            );
            sched::sleep(1_000_000);
        }
        assert_eq!(count.get(), 0, "every timer gave its place back");
    });
}
