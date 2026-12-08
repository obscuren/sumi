//! The deferred-work threads: interrupts do constant work, and everything else they used to do
//! runs in a thread.
//!
//! Each core has a kernel thread at [`KERNEL_PRIORITY`], its *deferred-work thread* (thread
//! name `deferred`), made by [`create`] as the core starts its scheduler. Interrupt context only
//! notes that there is work and wakes it ([`kick`]):
//! - the timer tick looks at the root of its core's timer queue, and kicks if its deadline has
//!   passed (`sched::tick`);
//! - a device interrupt bound to an interrupt object masks a level-triggered line, counts,
//!   asserts the object's signal, lists the object on its core's pending list once
//!   ([`queue_irq`]) and kicks (`object::irq`).
//!
//! - a line appended to the kernel's log ring with a log reader alive ([`kick_log`]) sets the
//!   global log flag and, with interrupts on, kicks the running core's thread; with interrupts
//!   off (a line may be logged under any lock) the next tick on any core, seeing the flag,
//!   kicks its own (ruling F7).
//!
//! The thread does the rest, with interrupts on: it takes the log flag and, if it was set,
//! wakes and notifies the log readers (`object::log::notify_readers`); under its core's
//! timer-queue lock it takes at most [`DEFERRED_BATCH`] due nodes (`TimerQueue::take_due`),
//! waking the threads among them there; it releases the lock and delivers the timers among them
//! (`Fired::deliver`); once nothing is due it takes the pending interrupt objects one at a time
//! and delivers each (`Irq::deliver`). Waking waiters, posting observations and dropping what that upgraded or
//! held (a port, a timer, an interrupt object, possibly their last reference) so all happen in
//! thread context, preemptible between batches, and no interrupt ever walks an observer list or
//! tears down an object.
//!
//! The thread is not pinned: it works on its core's queue and pending list by index, so it is
//! correct wherever it runs. It starts on its core, and a kick wakes it there (where the work
//! was noticed); like any thread, an idle core may then take it from a busy one, and it then
//! does this core's work at level 32 on that one. Accepted for now: every hold stays bounded,
//! but one core's timers can keep another busy (invariant S13 and "Open gaps").
//!
//! # Waking
//!
//! The thread waits on its core's own [`WaiterList`] (it is the only waiter there) with "is the
//! pending flag set?" as its check, and clears the flag as the check passes. A kick sets the
//! flag, then wakes the list: so a kick either comes before the check, which sees the flag, or
//! its wake finds the thread linked (see `object::wait`'s "Waiting without lost wakeups"). A kick
//! while the thread is busy only sets the flag, and the thread goes round again before it
//! blocks.
//!
//! # Placing what it wakes
//!
//! The thread runs at [`KERNEL_PRIORITY`], at or above the level of every thread it wakes, but
//! only until it has drained its queues (every due timer and every pending interrupt object, in
//! batches; see `work`). So a thread it wakes on its own core is placed as if the core ran
//! what it will run once the deferred-work thread blocks again ([`runs_its_own`], used by
//! `sched::wake_target`): it goes back to the core it last ran on, as it did when the tick woke
//! it, not to whichever core is idle.
//!
//! # Locks
//!
//! A kick takes the core's waiter list, then the thread's own lock and a run queue's (placing
//! it): waiter lists come before both (`sched`'s "Locks"). The pending list is a leaf, taken
//! by [`queue_irq`] under the irq table's lock (see `object::irq`'s "Delivery") and by the
//! thread with nothing held.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use x86_64::instructions::interrupts;

use super::{KERNEL_PRIORITY, Placing, Thread, Wake, block_on, enqueue_new, finish_switch};
use crate::arch::x86_64::percpu::{self, MAX_CPUS, PerCpu};
use crate::arch::x86_64::vectors::DEVICE_VECTORS;
use crate::object::irq::Irq;
use crate::object::wait::WaiterList;
use crate::sync::IrqSpinLock;
use crate::time;

/// The most due nodes the deferred-work thread takes off a timer queue per hold of its lock.
pub const DEFERRED_BATCH: usize = 16;

/// One core's deferred work.
struct Core {
    /// Work was noticed since the thread last looked: set by [`kick`], cleared by the thread's
    /// check (see "Waking").
    pending: AtomicBool,
    /// The core's deferred-work thread waits here, alone.
    waiters: WaiterList,
    /// Interrupt objects whose interrupts arrived on this core and are not delivered yet.
    irqs: IrqSpinLock<PendingIrqs>,
    /// The test gate (ktest builds; see `tests`).
    #[cfg(feature = "ktest")]
    gate: core::sync::atomic::AtomicU8,
}

impl Core {
    const fn new() -> Core {
        Core {
            pending: AtomicBool::new(false),
            waiters: WaiterList::new(),
            irqs: IrqSpinLock::new(PendingIrqs::new()),
            #[cfg(feature = "ktest")]
            gate: core::sync::atomic::AtomicU8::new(tests::OPEN),
        }
    }
}

/// A core's pending interrupt objects, oldest first: a ring of [`DEVICE_VECTORS`] slots, so
/// listing one never allocates. It never fills: an object is listed at most once at a time
/// (its own `pending` flag), each listed object holds a vector until its `Drop`, and there are
/// [`DEVICE_VECTORS`] vectors in all.
struct PendingIrqs {
    slots: [Option<Arc<Irq>>; DEVICE_VECTORS],
    /// The oldest entry's slot.
    head: usize,
    len: usize,
}

impl PendingIrqs {
    const fn new() -> PendingIrqs {
        PendingIrqs {
            slots: [const { None }; DEVICE_VECTORS],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, irq: Arc<Irq>) {
        assert!(
            self.len < DEVICE_VECTORS,
            "deferred: more pending interrupt objects than vectors"
        );
        let at = (self.head + self.len) % DEVICE_VECTORS;
        let old = self.slots[at].replace(irq);
        assert!(old.is_none(), "deferred: a pending slot was taken");
        self.len += 1;
    }

    fn pop(&mut self) -> Option<Arc<Irq>> {
        if self.len == 0 {
            return None;
        }
        let irq = self.slots[self.head].take();
        self.head = (self.head + 1) % DEVICE_VECTORS;
        self.len -= 1;
        irq
    }
}

/// Every core's deferred work, by core index.
static CORES: [Core; MAX_CPUS] = [const { Core::new() }; MAX_CPUS];

/// A line was appended to the log ring with a reader alive, and no deferred-work thread has
/// notified the readers since: set by [`kick_log`], taken by whichever thread gets to it first.
static LOG_PENDING: AtomicBool = AtomicBool::new(false);

/// A job's last heap page gave up its reference and no deferred-work thread has dropped it
/// since: set by [`kick_release`], taken by whichever thread gets to it first.
static RELEASE_PENDING: AtomicBool = AtomicBool::new(false);

/// Makes core `cpu`'s deferred-work thread at [`KERNEL_PRIORITY`] and queues it on that core
/// (where it starts, not where it must stay). Called once per core as it starts its scheduler,
/// once the core is registered (a thread is only placed on a registered core): `sched::init`
/// (core 0, beside the reaper) and `sched::run_ap` (every other core, after `init_ap` gave it
/// its idle thread and the core registered); interrupts are off. A kick before it exists only
/// sets the flag, which the thread's first check sees.
pub fn create(cpu: u32) {
    assert!((cpu as usize) < MAX_CPUS, "deferred: no core {cpu}");
    let t = Thread::new("deferred", deferred_start, cpu as usize, KERNEL_PRIORITY)
        .unwrap_or_else(|| panic!("deferred: no memory for core {cpu}'s thread"));
    THREADS[cpu as usize].store(Arc::as_ptr(&t).cast_mut(), Ordering::SeqCst);
    // It never exits, so it is never joined or reaped.
    enqueue_new(t, Placing::On(cpu));
}

/// Every core's deferred-work thread, by core index; null until made. Its threads never exit,
/// so a pointer here always names one. Only compared, never followed.
static THREADS: [core::sync::atomic::AtomicPtr<Thread>; MAX_CPUS] =
    [const { core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];

/// Whether the running core (`cpu`, with interrupts off) runs its own deferred-work thread: a
/// thread it wakes is placed as if the core ran what it will run once that thread blocks again
/// (`sched::wake_target`).
pub(super) fn runs_its_own(cpu: &PerCpu) -> bool {
    // Relaxed: written once, before the thread first runs (and so before it can be the running
    // thread anywhere); a null or another thread compares unequal.
    core::ptr::eq(
        THREADS[cpu.index() as usize].load(Ordering::Relaxed),
        cpu.current_thread(),
    )
}

/// Whether `t` is a deferred-work thread (ktest builds). Takes no lock: `sched::budget` asks
/// it as an `IrqSpinLock` is taken.
#[cfg(feature = "ktest")]
pub fn is_deferred(t: *const Thread) -> bool {
    // Relaxed: each entry is written once, before its thread first runs (and so before it
    // can be the running thread anywhere).
    !t.is_null()
        && THREADS
            .iter()
            .any(|p| core::ptr::eq(p.load(Ordering::Relaxed), t))
}

/// Entry of a deferred-work thread, reached through `context`'s trampoline on its first
/// switch-in (interrupts disabled), with its core's index as `cpu`.
extern "C" fn deferred_start(cpu: usize) -> ! {
    finish_switch();
    interrupts::enable();
    // `create` passed a core index below `MAX_CPUS`.
    run(cpu as u32)
}

/// Notes that core `cpu` has deferred work and wakes its thread there (interrupt context: the
/// tick, a device interrupt; or a thread). Constant work: one flag, and one waiter on the
/// core's own list.
pub fn kick(cpu: u32) {
    #[cfg(feature = "ktest")]
    super::tick_trace::note(super::tick_trace::Did::Kick);
    let core = &CORES[cpu as usize];
    // SeqCst: the flag is set before the wake takes the list's lock; the thread's check
    // (under its own wait, after it linked into the list) clears it. See "Waking".
    core.pending.store(true, Ordering::SeqCst);
    core.waiters
        .for_each_waiter(|t| super::wake_waiter_on(t, cpu));
}

/// Notes that a line was appended to the log ring, for the log readers (`object::log`'s
/// "Notifying"); nothing while no reader is alive. Sets the log flag; then, only with
/// interrupts on (so no `IrqSpinLock` is held on this core) and once this core's deferred-work
/// thread exists, kicks it. With interrupts off the flag waits for the next tick on any core
/// ([`log_pending`], `sched::tick`), at most one tick later (ruling F7): a line may be logged
/// under any lock, and a kick takes a waiter list, a thread's lock and a run queue. Constant
/// work.
pub fn kick_log() {
    if !crate::object::log::any_alive() {
        return;
    }
    // SeqCst: set before the kick, taken by the thread with a swap (see `work`), as for the
    // core's own flag ("Waking").
    LOG_PENDING.store(true, Ordering::SeqCst);
    kick_here();
}

/// Notes that a job's last heap page gave up its reference to the job, for
/// `mm::heap::release_jobs` (which may drop the job: never inside `dealloc`, which may be under
/// any lock). Sets the release flag and kicks this core's thread exactly as [`kick_log`] does:
/// at once with interrupts on, else at the next tick on any core. Constant work.
pub fn kick_release() {
    // SeqCst: set before the kick, taken by the thread with a swap (see `work`).
    RELEASE_PENDING.store(true, Ordering::SeqCst);
    kick_here();
}

/// Whether job references wait for `mm::heap::release_jobs`: the tick kicks its core's
/// deferred-work thread if so (one load).
pub fn release_pending() -> bool {
    // Relaxed: a hint for the tick; the thread takes the flag with a swap.
    RELEASE_PENDING.load(Ordering::Relaxed)
}

/// Kicks the running core's deferred-work thread, only with interrupts on (so no
/// `IrqSpinLock` is held on this core) and once the thread exists; else nothing, and the next
/// tick sees the caller's flag.
fn kick_here() {
    if !interrupts::are_enabled() {
        return;
    }
    interrupts::without_interrupts(|| {
        let Some(cpu) = percpu::try_current().map(PerCpu::index) else {
            return;
        };
        // Relaxed: only compared with null; a thread made later sees the flag on its first
        // check.
        if !THREADS[cpu as usize].load(Ordering::Relaxed).is_null() {
            kick(cpu);
        }
    });
}

/// Whether a log line waits for its readers to be notified: the tick kicks its core's
/// deferred-work thread if so (one load).
pub fn log_pending() -> bool {
    // Relaxed: a hint for the tick; the thread takes the flag with a swap.
    LOG_PENDING.load(Ordering::Relaxed)
}

/// Lists interrupt object `irq` on core `cpu`'s pending list and kicks the core (interrupt
/// context). Called only when `irq`'s own `pending` flag went from false to true, under the irq
/// table's lock (`object::irq`'s "Delivery"): so an object is listed at most once, and the list
/// never fills (see [`PendingIrqs`]). Never allocates.
pub fn queue_irq(cpu: u32, irq: Arc<Irq>) {
    CORES[cpu as usize].irqs.lock().push(irq);
    kick(cpu);
}

/// A deferred-work thread's loop, for core `cpu`'s work: never returns.
fn run(cpu: u32) -> ! {
    let core = &CORES[cpu as usize];
    loop {
        // Woken by `kick`; a kick while it worked left the flag set, so this passes at once.
        let check = || core.pending.swap(false, Ordering::SeqCst).then_some(());
        if let Wake::Ready(()) = block_on(&[&core.waiters], None, check) {
            work(cpu);
        }
    }
}

/// Does core `cpu`'s deferred work until none is left: the log readers, if a line is pending
/// for them; batches of due timer-queue nodes, then the pending interrupt objects one at a time
/// (looking at the queue again between them). Interrupts are on between batches; everything
/// taken is dropped here, in thread context.
fn work(cpu: u32) {
    // SeqCst: pairs with `kick_log`'s store.
    if LOG_PENDING.swap(false, Ordering::SeqCst) {
        crate::object::log::notify_readers();
    }
    // SeqCst: pairs with `kick_release`'s store.
    if RELEASE_PENDING.swap(false, Ordering::SeqCst) {
        crate::mm::heap::release_jobs();
    }
    // Core `cpu`'s queue by index, not the running core's: kept across switches on purpose.
    let queue = percpu::get(cpu)
        .expect("deferred: a core that is not up")
        .timer_queue();
    loop {
        let mut fired = [const { None }; DEFERRED_BATCH];
        let now = time::nanos_since_boot();
        let more = queue
            .lock()
            .take_due(now, |t| super::wake_deadline(t, cpu), &mut fired);
        if fired.iter().any(Option::is_some) {
            #[cfg(feature = "ktest")]
            tests::at_gate(cpu);
        }
        for f in fired.into_iter().flatten() {
            f.deliver();
        }
        if more {
            continue;
        }
        let irq = CORES[cpu as usize].irqs.lock().pop();
        let Some(irq) = irq else {
            return;
        };
        #[cfg(feature = "ktest")]
        tests::at_gate(cpu);
        irq.deliver();
        // Possibly the last reference (its last handle closed meanwhile): thread context.
        drop(irq);
    }
}

/// How many interrupt objects core `cpu` has listed and not yet taken (ktest builds).
#[cfg(feature = "ktest")]
pub fn listed(cpu: u32) -> usize {
    CORES[cpu as usize].irqs.lock().len
}

/// The test gate (ktest builds): stops a core's deferred-work thread between taking work and
/// delivering it, so a test can act in that window (a re-arm, a close).
#[cfg(feature = "ktest")]
pub mod tests {
    use core::sync::atomic::Ordering;

    use x86_64::instructions::interrupts;

    use super::CORES;
    use crate::arch::x86_64::percpu;
    use crate::sched::yield_now;
    use crate::time;

    /// The gate's states: open; armed (stop at the next take); held (stopped there).
    pub(super) const OPEN: u8 = 0;
    const ARMED: u8 = 1;
    const HELD: u8 = 2;

    /// The longest the thread stays held, or a test waits for it: the gate opens by itself
    /// after this, so no test can leave a core's deferred work stuck.
    const LIMIT_NS: u64 = 10_000_000_000;

    /// Makes core `cpu`'s deferred-work thread stop after its next take that has something to
    /// deliver (a batch with a timer fire in it, or a pending interrupt object), before it
    /// delivers. Called while it is held, it lets it go on and stop again after the next take.
    pub fn hold_before_deliver(cpu: u32) {
        CORES[cpu as usize].gate.store(ARMED, Ordering::SeqCst);
    }

    /// Returns once core `cpu`'s deferred-work thread has stopped at the gate (at most 10 s,
    /// else panics). Spins with `yield_now`, never sleeping: a sleep's deadline could sit in
    /// the held thread's own queue.
    pub fn wait_held(cpu: u32) {
        let start = time::nanos_since_boot();
        while CORES[cpu as usize].gate.load(Ordering::SeqCst) != HELD {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < LIMIT_NS,
                "deferred: core {cpu}'s thread never reached its gate"
            );
            yield_now();
        }
    }

    /// Lets core `cpu`'s deferred-work thread go on, and opens its gate.
    pub fn release(cpu: u32) {
        CORES[cpu as usize].gate.store(OPEN, Ordering::SeqCst);
    }

    /// Whether the running thread is a deferred-work thread.
    pub fn in_deferred_thread() -> bool {
        interrupts::without_interrupts(|| super::is_deferred(percpu::current().current_thread()))
    }

    /// The gate, in core `cpu`'s deferred-work thread: stops there if armed, until released
    /// (or re-armed), yielding so that nothing else on its core starves.
    pub(super) fn at_gate(cpu: u32) {
        let gate = &CORES[cpu as usize].gate;
        if gate
            .compare_exchange(ARMED, HELD, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let start = time::nanos_since_boot();
        while gate.load(Ordering::SeqCst) == HELD {
            if time::nanos_since_boot().saturating_sub(start) >= LIMIT_NS {
                let _ = gate.compare_exchange(HELD, OPEN, Ordering::SeqCst, Ordering::SeqCst);
                break;
            }
            yield_now();
        }
    }
}
