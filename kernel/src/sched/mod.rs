//! Kernel threads and the preemptive priority scheduler.
//!
//! Every thread is an `Arc<Thread>` with its own guarded kernel stack (`mm::kstack`) and its
//! own small lock for its scheduling state. Each core has a [`RunQueue`] of ready threads in
//! its `PerCpu`, one FIFO per level, plus an idle thread that is never queued. A registry of
//! threads by id ([`THREADS`], weak references) serves lookups by id; switching, waking and
//! finding the current thread never take it.
//!
//! The bootstrap core starts the scheduler with [`init`]; every other core with [`init_ap`]
//! and [`run_ap`] (see `arch::x86_64::smp`), and then runs the same loop on its own queue.
//!
//! # Where threads run
//!
//! [`place`] is the one way a thread becomes ready (spec §6.4):
//! - a **new** thread goes to the core with the fewest ready threads (a racy read of the
//!   counters each core publishes; ties go to an idle core, then to the running one);
//! - a **woken** thread goes back to the core it last ran on, unless that core runs something
//!   of its level or higher while another core is idle: then it goes to the idle core. A core
//!   whose own deferred-work thread wakes the thread counts as running what it will run once
//!   that thread blocks again (see [`wake_target`]);
//! - if the chosen core runs a lower level than the thread's, it is told to look at its queue:
//!   another core gets a reschedule IPI; the running core itself preempts at the end of the
//!   interrupt or system call it is in ([`preempt_if_asked`], through `CoreSched::check_now`).
//!
//! Each core publishes, in its `CoreSched`, its highest ready level and its number of ready
//! threads (both updated under its run-queue lock, by [`Queue`]) and the level it runs (set
//! under that lock as it picks its next thread, so a core queueing a thread there and reading
//! the level under the same lock sees either the old pick, with the new thread among those
//! still to come, or the new one). Other cores decide from these atomics alone: no core ever
//! reads another's running thread.
//!
//! **Stealing** ([`pull`]) moves a ready thread from another core's queue into the running
//! core's, which then switches to it:
//! - a core about to go idle (blocking with nothing queued, or in its idle loop) takes the
//!   highest-level thread it can;
//! - on every tick (and reschedule IPI) a busy core takes a thread of a higher level than any
//!   it has ([`preempt`]): so a ready thread never waits more than a tick while some core runs a
//!   lower level.
//!
//! It only takes from a core that is running something: an idle core with a thread queued has
//! been told so and runs it itself at once. It skips threads still switching out (`on_cpu`).
//! It holds one run-queue lock at a time: the victim's while it takes the thread, then the
//! thread's own lock and its own queue's lock while it queues it.
//!
//! # Priorities
//!
//! User threads run at levels 0 (lowest) to 31; a process's first thread starts at
//! [`PRIORITY_DEFAULT`] (or its job's ceiling, if lower), a thread made by `thread_create` at
//! its creator's level, and `thread_set_priority` moves a thread within its job's ceiling
//! ([`set_priority`]). Every kernel thread (the reaper, `kmain`, kernel threads that tests
//! start) runs at [`KERNEL_PRIORITY`] (32), above every user level, so no user thread can
//! starve the kernel's own threads; and so does a killed user thread until it has ended
//! ([`kill`]), so no user thread can keep a process from being torn down either. A user thread
//! holding another process's address-space lock, which the reaper may need, runs at
//! [`KERNEL_PRIORITY`] meanwhile ([`raise_ceiling`], ruling S21), so no user level can keep it
//! from letting go either. It is raised *before* it asks for the lock, not once it has it
//! (ruling S23): the lock (`sync::Mutex`) hands itself to the oldest waiter before that waiter
//! has run again, so a waiter raised only on acquiring could become the holder while still
//! queued at its user level, behind higher levels on every core, which is the very stall the
//! ceiling prevents. A raised waiter that is blocked costs nothing. The idle thread runs below
//! every level.
//!
//! The highest ready level always runs. A thread runs until it blocks, yields, exits, a thread
//! of a higher level becomes ready (the next timer tick switches to it), or it has used its
//! time slice of [`SLICE_TICKS`] ticks; then it goes to the back of its level's queue, so
//! threads of one level take turns. A yield from the highest ready level with no other thread
//! there keeps the CPU.
//!
//! # Switching
//!
//! All switching goes through [`schedule`], always with interrupts disabled. It picks the next
//! thread and updates the bookkeeping under the locks, *releases them*, and only then calls
//! `context::switch`: no lock is ever held across a switch. Interrupts stay disabled from the
//! decision until the switch completes.
//!
//! A thread can be made ready (and so picked by a core) before `context::switch` has saved its
//! registers: a thread that yields is queued first, and a thread blocking may be woken by
//! another core while it switches away. Each thread's `on_cpu` flag covers that gap. A core
//! sets it on the thread it switches to; the *next* thread on that core clears it in
//! [`finish_switch`], once the switch has saved everything (a Release store).
//!
//! **A thread whose `on_cpu` is set is only ever queued on the core it is on** (the core it
//! last ran on): [`place`] reads the flag (Acquire) under the thread's lock and, if it is set,
//! ignores every other choice; yielding queues a thread on its own core; stealing skips such
//! threads. So no core ever waits for another core's switch: a core picks a thread from its
//! own queue, and a thread there either is not `on_cpu` or is `on_cpu` on this very core, which
//! means it is the running thread itself (it runs on) or the one this core switched away from,
//! whose flag the incoming thread's `finish_switch` cleared before this core could pick again.
//! Two cores waiting for each other's switch to finish (each picked a thread the other one was
//! still switching out, with interrupts off on both) cannot happen. [`switch_to`] still checks
//! the flag (Acquire) before it switches, as the hand-off that makes the saved stack pointer
//! visible.
//!
//! Preemption happens *inside* an interrupt: the timer tick, or a reschedule IPI from another
//! core ([`reschedule_interrupt`]), runs on the interrupted thread's kernel stack with IF clear
//! and calls `schedule` through [`preempt`]. The preempted thread later resumes
//! there, returns through the interrupt handler and `iretq` restores its interrupt flag. A
//! thread that switched away in `yield_now` or `block_on` resumes in `schedule` and restores IF
//! itself: interrupt state saved by an `IrqOff` belongs to the thread, and `context::switch`
//! saves and restores RFLAGS. A new thread's first switch "returns" into `context`'s
//! trampoline, which calls [`thread_start`].
//!
//! A thread can move to another core whenever it is switched out. So no code here keeps a
//! `&PerCpu` (or a core index) across a point where the thread may be switched out: it calls
//! `percpu::current()` again after every switch (see `percpu`'s "References").
//!
//! # Address spaces
//!
//! `schedule` activates the incoming thread's address space before switching: its process's
//! for a user thread, the kernel's for a kernel thread (only when CR3 differs). So no thread
//! ever runs on another process's page tables, and once a user thread has switched out for the
//! last time no CPU's CR3 refers to its address space any more, which may then be freed. The
//! switch also keeps each user address space's set of active cores, which TLB shootdowns aim
//! at (`vmm::switch_to`): a core joins the incoming one before it loads CR3, and leaves the
//! outgoing one after.
//!
//! # User threads
//!
//! A user thread has registers that `context::switch` does not keep and the kernel never
//! touches: its FPU/SSE/AVX state and its FS and user GS base (`context::UserContext`, spec
//! §8.4). [`switch_to`] saves the outgoing thread's into that thread and loads the incoming
//! one's, eagerly, on every switch (kernel threads have none). The incoming thread's are read
//! after the `on_cpu` hand-off, like its stack pointer: a thread saved on one core is restored
//! on whichever core runs it next, and no core keeps any of it cached.
//!
//! A user thread starts as a kernel thread whose entry, [`user_thread_start`], drops to ring 3.
//! It is preempted by the timer like any other thread: in ring 3 through the trap path (with
//! `swapgs`), and in a system call body, which runs with interrupts enabled, as an ordinary
//! kernel-mode preemption (no `swapgs`: the saved CS is ring 0). An exception in ring 3 makes
//! it exit from the trap handler, in the same state as the `exit` system call (see
//! `arch::x86_64::trap`).
//!
//! After every switch the incoming thread runs [`finish_switch`] (at the end of `schedule`, or
//! first thing in `thread_start`). If the outgoing thread was exiting, only then is it marked
//! `Exited` and its joiner (or, for a detached thread, the reaper) woken: from that point
//! nothing runs on its stack any more, so it may be freed.
//!
//! # Reaping
//!
//! A started thread holds a reference to itself (`SchedState::own`) until it is reaped. A
//! thread is reaped once it has `Exited` ([`reap`]): its kernel stack and user context are
//! freed, its live charges released, it leaves the registry, and only once the reaper has let
//! go of it is its `SIG_EXITED` raised (a thread handle waits for it) and, for a user thread,
//! its process told (`Process::thread_reaped`, which, after the process's last thread,
//! releases everything the process held and then raises its `SIG_EXITED`). A joinable thread
//! is reaped by [`join`]; a detached one (every user thread but those kernel tests start by
//! hand) by the reaper, a kernel thread that [`init`] starts and that waits for detached
//! threads to exit.
//!
//! # Killing
//!
//! [`kill`] marks a user thread killed (its process ends: see `process`'s "Life and death"),
//! raises it to [`KERNEL_PRIORITY`], and wakes it if it is blocked in [`block_on`], which
//! never blocks a killed thread (it returns [`Wake::Killed`], and the system call returns).
//! The one wait a kill does not end is [`block_on_unkillable`], a kernel `sync::Mutex`
//! waiting for its turn: the kill only wakes it, it blocks again, and the system call returns
//! once it has had the lock. The thread ends with `Killed { vector: KILL_BY_MANAGE }` at its
//! next kernel exit or entry ([`exit_if_killed`]): entering or returning from a system call, or
//! an interrupt in ring 3. A thread running on another core is sent a reschedule IPI, which is
//! such an entry if it runs in ring 3; and the timer interrupts every thread within a tick
//! anyway. So it ends at once even if it never makes a system call. It never ends from inside a
//! system call body, where references it holds on its stack would never be dropped.
//!
//! A user thread whose job is suspended (`object::job`'s "Suspending") stops at the same
//! boundaries, right before the kill check ([`stop_if_suspended`]), and before a new thread
//! first enters ring 3: it blocks there, killably, on its job's `resumed` list. A suspend
//! sends the same reschedule IPI to each other core whose running thread's job it suspended,
//! at most one per core ([`cores_running`], [`interrupt_cores`]): each core publishes the job
//! of the user thread it switches to (`CoreSched::running_job`), and a thread that switches in
//! after the suspend looked passes a boundary before it reaches ring 3. Its wait ends on a
//! kill, so a kill always wins: the thread leaves the stop and ends in the check after.
//!
//! # Waiting
//!
//! [`block_on`] blocks the running thread on waiter lists (`object::wait`) until a check
//! passes, with an optional deadline: an absolute time in nanoseconds since boot
//! (`time::nanos_since_boot`, the clock `clock_get` returns). [`WaiterList::wake_all`] takes
//! the threads off a list and wakes them through [`wake_waiter`]. A waiter records its wait in
//! its own state before its node is on any list: the wake leaves its trace only there (woken if
//! blocked, else `pending`, so it does not block), and a node found before the record would be
//! taken off with nothing noted (see `wait_on`). A thread that blocks with a deadline also
//! goes into its core's timer queue ([`timer`]), whose head [`tick`] looks at: once it is due,
//! the tick kicks the core's deferred-work thread ([`deferred`]), which wakes the thread. A
//! thread woken before its deadline takes itself out of that queue again (from whichever core it
//! then runs on: the node records its queue's core). A thread that exits while linked into lists
//! is unlinked in [`end`], before its stack can be freed. The waiter and the waker may be on
//! different cores; the woken thread is placed by [`place`].
//!
//! A futex wait (`object::futex`) keeps its own waiter node in a futex bucket, linked before
//! it calls [`block_on`] with no lists: a wake unlinks the node and calls [`wake_waiter`], and
//! the wait's check is "my node was unlinked". A port's takers (`object::port`) are woken the
//! same way, one at a time, when a packet comes; each also links into its port's waiter list
//! of takers while it blocks, through which a handle leaving a table wakes them all. The futex
//! wait unlinks its node, if a wake has not, before it returns, so no thread reaches its end
//! with one still linked.
//!
//! The kernel's sleeping lock (`sync::Mutex`, the address-space lock) blocks through
//! [`block_on_unkillable`]; every lock here spins (with interrupts off) and is held only for a
//! few steps.
//!
//! # Locks
//!
//! The full order (controller ruling S13, merged with phase 6's observations, ports and timers,
//! ruling F47), outermost first, in two chains and three side chains:
//! 1. a process's handle table, then an observer list, then a port's queue (`object::wait`'s
//!    "Locks"), then waiter lists (futex buckets among them), then a core's timer queue, then
//!    a thread's own lock (`Thread::sched`), then a core's run queue (and the reaper's queue).
//!    A port's queue also wakes its first taker (`object::port`'s "Oldest waiter first")
//!    directly: that thread's own lock and a run queue, under the port's;
//! 2. a process's list of threads (`process`'s "Life and death"), then the registry
//!    ([`THREADS`]), a thread's own lock and a core's run queue, in that order. The list's
//!    lock also nests the process's handle-table lock, only to insert: `Process::start_created`
//!    puts a new thread's handle in under it. No cancel of observations runs under it;
//! 3. a timer object's own lock, then a core's timer queue (`object::timer`: arming and
//!    disarming take one queue lock at a time under it). The deferred-work thread fires a timer
//!    object with no queue lock held ([`timer`]'s "Timer-object nodes"), so it takes the
//!    timer's lock, then waiter lists, an observer list and a port's queue, in the order of
//!    chain 1, from nothing held;
//! 4. the irq table, then the I/O APIC's lock, then the vector pool (`object::irq`: creating
//!    and dropping an interrupt object). A device interrupt looks its owner up and fires it
//!    under the table's lock: it masks a level-triggered line (the I/O APIC's lock) and lists
//!    the object on its core's pending list (a leaf), then kicks the deferred-work thread (its
//!    waiter list, then a thread's own lock and a run queue, as in chain 1). The deferred-work
//!    thread delivers it from nothing held: the table's lock alone (to clear its pending
//!    flag), then waiter lists, an observer list and a port's queue, in the order of chain 1;
//! 5. a DMA object's list of pins, then a memory object's uses lock (`object::dma`: pinning
//!    checks and counts the pin under both). The uses lock is a leaf, otherwise taken alone
//!    (mapping, unmapping and writing a memory object, releasing a pin); so are the PCI
//!    configuration lock, the physical-range claims, the I/O port claims, the rejected I/O
//!    APIC pages and the per-function DMA table. The job accounts lock (`object::job`'s
//!    `ACCOUNTS`) is a leaf taken by every charge and release, from under any lock here: one
//!    walk of the claims up or down the job chain, at most 33 levels, nothing taken, allocated
//!    or dropped under it. The log ring's lock (`log_ring::RING`), the log readers' registry
//!    (`object::log::READERS`) and the random generator's lock (`random::GENERATOR`) are leaves
//!    too (invariant L6 orders the leaves among themselves; `GENERATOR` is taken with no other
//!    lock held).
//!
//! **Interrupt context** takes few of them ([`deferred`]): the tick takes its own core's timer
//! queue (to look at the root, released at once) and, to kick, its deferred-work thread's
//! waiter list, a thread's own lock and a run queue (the scheduler's own locks, preempting,
//! too); a device interrupt takes the irq table (to look its owner up), the I/O APIC's lock (to
//! mask) and its core's pending list, and kicks the same way; a reschedule IPI takes only the
//! scheduler's. No observer list, port queue, timer object's lock, job accounts lock or any
//! other waiter list is ever taken in interrupt context, and nothing is torn down there.
//!
//! Waiter lists and timer queues never nest with a process's list of threads, in either direction.
//! A process starts its threads ([`start`]) and kills them ([`kill`], a batch per hold) under its
//! list's lock, and a thread ending ([`end`]) takes it with nothing else held. The registry is
//! taken alone, or under a process's list. Never two threads' locks at once, never two timer-queue
//! locks, and never two run-queue locks (stealing takes the victim's queue lock alone, then the
//! thread's and its own). All are `IrqSpinLock`s, so a timer tick can never interrupt a holder (on
//! the same CPU) and deadlock against it. No last reference to anything (a thread, process, channel
//! end, memory object, port, timer, interrupt or DMA object) is dropped under any of them, nor in
//! interrupt context: a notify that may drop the last reference to a port runs with none held and
//! interrupts on (`object::wait`'s `Notify` and `ObserverList::notify`, which asserts it), and
//! ports, timers and interrupt objects assert interrupts are on in their `Drop`.

#[cfg(feature = "ktest")]
pub(crate) mod budget;
pub(crate) mod deferred;
mod runqueue;
mod thread;
pub(crate) mod timer;

use crate::arch::interrupts;
use crate::time::TIMER_HZ;
use thread::UserParts;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, LinkedList};
use alloc::sync::{Arc, Weak};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};

use sumi_abi::{KILL_BY_MANAGE, PRIORITY_DEFAULT as PRIORITY_DEFAULT_ABI};

use crate::arch::context::{self, UserContext};
#[cfg(target_arch = "x86_64")]
use crate::arch::fpu;
use crate::arch::percpu::{self, PerCpu};
use crate::arch::smp;
use crate::arch::syscall;
use crate::klog::kok;
use crate::mm::vmm;
use crate::mm::{heap, kstack};
use crate::object::job::{ChargeKind, Job};
use crate::object::wait::{self, EXIT_SIGNAL_HEADROOM, ExitSignal, WaitNodes, WaiterList};
use crate::sync::{IrqOff, IrqSpinGuard, IrqSpinLock};
use crate::time;
use crate::user::process::{LIVE_ENTRY_HEADROOM, Process};
pub use runqueue::{KERNEL_PRIORITY, RunQueue};
pub use thread::{ExitStatus, Thread, ThreadId, ThreadState};
use thread::{SchedState, WaitState};
pub use timer::TimerQueue;
use timer::{TimerNode, TimerRef};

/// Time slice in timer ticks (8 ms at 250 Hz).
pub const SLICE_TICKS: u32 = 2;

/// The level a process's first thread starts at, unless its job's ceiling is lower.
pub const PRIORITY_DEFAULT: u8 = PRIORITY_DEFAULT_ABI as u8;

/// The headroom of a user thread (`mm::heap::charging`): its entry record, its FPU save area
/// (`fpu::layout()`), its entry in its process's list of live threads, the thread in its
/// `Arc`, and its exit signal in its own. Fixed once core 0 is up.
pub fn user_thread_headroom() -> u64 {
    /// The fixed-size part, evaluated (and each block asserted to fit a page) at compile time.
    const FIXED: u64 = heap::box_headroom::<UserEntry>()
        + LIVE_ENTRY_HEADROOM
        + heap::arc_headroom::<Thread>()
        + EXIT_SIGNAL_HEADROOM;
    #[cfg(target_arch = "x86_64")]
    {
        FIXED + heap::headroom(fpu::layout())
    }
    #[cfg(target_arch = "aarch64")]
    {
        FIXED
    } // ARM stores SIMD state inline.
}

/// A B-tree node holds up to 11 threads and at least 5 (but for the root). A leaf (192 bytes)
/// takes a 256-byte block, at most 52 per thread; an inner node (288 bytes) a 512-byte one, over
/// at least 6 leaves (30 threads), at most 18 per thread, and the levels above less again: 96
/// bytes per thread covers them. The root's slack, shared by every process, is the kernel's.
/// The table's pages are the kernel's (they hold every job's threads), so each user thread's
/// job is charged this share as bytes, with its live charges: the shares pay for the table.
pub(crate) const THREAD_TABLE_SHARE: u64 = 96;

/// Frames of a kernel stack, charged to the job of a user thread's process.
const KSTACK_FRAMES: u64 = kstack::STACK_SIZE / 4096;

/// Every thread that has not been reaped, by id, for lookups by id ([`lookup`]). Weak: a
/// thread keeps itself alive (see "Reaping"). Taken alone, and never by switching, waking or
/// the tick.
static THREADS: IrqSpinLock<BTreeMap<ThreadId, Weak<Thread>>> = IrqSpinLock::new(BTreeMap::new());

/// The reaper thread waits here for detached threads to exit.
static REAPER: WaiterList = WaiterList::new();

/// Detached threads that have exited, for the reaper: a run queue used as one FIFO (an exited
/// thread's run-queue link is free), so queueing allocates nothing.
static REAP: IrqSpinLock<RunQueue> = IrqSpinLock::new(RunQueue::new());

/// "No level": the published highest ready level of a core with nothing queued, and the
/// published running level of a core running its idle thread (which is below every level).
const NO_LEVEL: u8 = u8::MAX;

/// A core's own scheduling state (in its `PerCpu`). The first four fields are touched only by
/// that core, with interrupts disabled. The last three are published for the other cores'
/// placement and stealing decisions (see "Where threads run"): they are written under the
/// core's run-queue lock, mostly by the core itself, but `running` also by [`set_priority`] on
/// another core (for a thread running here, under this core's queue lock), and read by anyone;
/// decisions taken on them are heuristics checked again under the lock that matters, so they
/// are Relaxed.
pub struct CoreSched {
    /// The core's idle thread (null before the scheduler starts on it).
    idle: AtomicPtr<Thread>,
    /// Ticks the running thread has used of its slice.
    slice_ticks: AtomicU32,
    /// The thread this core just switched away from, for [`finish_switch`] (null otherwise).
    prev: AtomicPtr<Thread>,
    /// A thread of a higher level than the running one was queued here by this core itself:
    /// preempt at the end of the current interrupt or system call ([`preempt_if_asked`]).
    /// Cleared by [`preempt`].
    check_now: AtomicBool,
    /// The highest level queued here ([`NO_LEVEL`]: none).
    highest_ready: AtomicU8,
    /// How many threads are queued here.
    ready: AtomicU32,
    /// The level of the thread this core runs, or has picked to run next ([`NO_LEVEL`]: its
    /// idle thread).
    running: AtomicU8,
    /// The job of the user thread this core runs (null: a kernel thread), set as the core
    /// switches to it. Compared by address only, never followed: a suspend sends the cores
    /// running a job it suspended a reschedule IPI ([`cores_running`]).
    running_job: AtomicPtr<Job>,
    /// When the running thread's stretch on this core began, as far as its CPU time has been
    /// counted ([`account`]): the clock at the last switch or tick here (0: none yet). Only
    /// this core reads or writes it, with interrupts off.
    run_since: AtomicU64,
}

impl CoreSched {
    pub const fn new() -> CoreSched {
        CoreSched {
            run_since: AtomicU64::new(0),
            idle: AtomicPtr::new(ptr::null_mut()),
            slice_ticks: AtomicU32::new(0),
            prev: AtomicPtr::new(ptr::null_mut()),
            check_now: AtomicBool::new(false),
            highest_ready: AtomicU8::new(NO_LEVEL),
            ready: AtomicU32::new(0),
            running: AtomicU8::new(NO_LEVEL),
            running_job: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// Whether this core runs its idle thread.
    fn runs_idle(&self) -> bool {
        self.running.load(Ordering::Relaxed) == NO_LEVEL
    }

    /// Whether this core runs a level below `level` (its idle thread is below every level).
    fn runs_below(&self, level: u8) -> bool {
        let running = self.running.load(Ordering::Relaxed);
        running == NO_LEVEL || running < level
    }

    /// The core's idle thread.
    fn idle(&self) -> &Thread {
        let idle = self.idle.load(Ordering::Relaxed);
        assert!(!idle.is_null(), "sched: no idle thread on this core");
        // SAFETY: set by `init` from a thread whose own reference keeps it alive for good
        // (an idle thread never exits, so it is never reaped).
        unsafe { &*idle }
    }
}

/// A core's run queue, locked. Publishes the core's highest ready level and its ready count
/// when dropped, while the lock is still held (`Drop::drop` runs before the fields drop).
struct Queue<'a> {
    core: &'a CoreSched,
    rq: IrqSpinGuard<'a, RunQueue>,
}

/// Locks core `cpu`'s run queue.
fn queue(cpu: &PerCpu) -> Queue<'_> {
    Queue {
        core: cpu.core_sched(),
        rq: cpu.run_queue().lock(),
    }
}

impl Queue<'_> {
    /// Publishes the level the core runs (or has just picked): under this lock, see "Where
    /// threads run".
    fn set_running(&self, level: u8) {
        self.core.running.store(level, Ordering::Relaxed);
    }
}

impl Deref for Queue<'_> {
    type Target = RunQueue;
    fn deref(&self) -> &RunQueue {
        &self.rq
    }
}

impl DerefMut for Queue<'_> {
    fn deref_mut(&mut self) -> &mut RunQueue {
        &mut self.rq
    }
}

impl Drop for Queue<'_> {
    fn drop(&mut self) {
        let highest = self.rq.highest().unwrap_or(NO_LEVEL);
        self.core.highest_ready.store(highest, Ordering::Relaxed);
        // At most the number of threads, far below 2^32.
        let ready = self.rq.ready_count() as u32;
        self.core.ready.store(ready, Ordering::Relaxed);
    }
}

/// The cores that are up, starting at core `first` and wrapping around (indices are dense).
fn cores_from(first: u32) -> impl Iterator<Item = &'static PerCpu> {
    let n = smp::cores();
    (0..n).filter_map(move |i| percpu::get((first + i) % n))
}

/// Why a thread is made ready ([`place`]).
#[derive(Clone, Copy)]
enum Placing {
    /// A thread that never ran.
    New,
    /// A thread woken from a wait.
    Woken,
    /// Queued on this core: a deferred-work thread, new ([`deferred::create`]) or kicked by
    /// its core ([`deferred::kick`]), or a new kernel thread for a test ([`spawn_kernel_on`]).
    On(u32),
}

/// Makes thread `t`, whose locked state `s` is, Ready and queues it on a core chosen as in
/// "Where threads run"; tells that core if it runs a lower level. Interrupts are off (`s` is
/// held), so "this core" is stable here.
fn place(t: &Thread, s: &mut SchedState, why: Placing) {
    let here = percpu::current();
    // Acquire, paired with the Release in `finish_switch`: seen clear, the thread is off its
    // core for good. Seen set, it may still be switching out there, and only that core may
    // queue it (see "Switching"). A stale `true` only keeps it on its last core.
    let target = if t.on_cpu.load(Ordering::Acquire) {
        #[cfg(feature = "ktest")]
        PLACED_ON_CPU.fetch_add(1, Ordering::Relaxed);
        s.last_cpu
    } else {
        match why {
            Placing::New => least_loaded(here.index()),
            Placing::Woken => wake_target(here, s.last_cpu, s.priority),
            Placing::On(cpu) => cpu,
        }
    };
    let cpu = percpu::get(target).expect("sched: a thread placed on a core that is not up");
    s.state = ThreadState::Ready;
    s.last_cpu = target;
    let kick = {
        let mut q = queue(cpu);
        q.push(t.arc(), s.priority);
        // Read under its queue's lock: see "Where threads run".
        q.core.runs_below(s.priority)
    };
    if kick {
        kick_core(here, cpu);
    }
}

/// Tells core `cpu` that a thread of a higher level than it runs is queued there: a reschedule
/// IPI, or for the running core (`here`) a preemption at the end of the current interrupt or
/// system call. Interrupts are off.
fn kick_core(here: &PerCpu, cpu: &PerCpu) {
    if ptr::eq(here, cpu) {
        // Relaxed: set and read by this core alone, with interrupts off.
        here.core_sched().check_now.store(true, Ordering::Relaxed);
    } else {
        smp::request_reschedule(cpu);
    }
}

/// The core for a new thread: the fewest ready threads, then an idle core before a busy one,
/// then the first from `here` on.
fn least_loaded(here: u32) -> u32 {
    let load = |cpu: &PerCpu| {
        let core = cpu.core_sched();
        (core.ready.load(Ordering::Relaxed), !core.runs_idle())
    };
    cores_from(here)
        .min_by_key(|&cpu| load(cpu))
        .map_or(here, |cpu| cpu.index())
}

/// The core for a thread of `level` woken from a wait, that last ran on core `last`: `last`,
/// unless it runs `level` or higher while another core is idle (with nothing queued): then the
/// first such core from `here` (the running core) on.
///
/// If the waker is `last`'s own deferred-work thread, running there (a deadline that passed, a
/// timer's fire, an interrupt's delivery), what counts is what `last` runs once that thread
/// blocks again, once it has drained its queues: the highest level queued there. Counting the
/// deferred-work thread itself, which runs at [`KERNEL_PRIORITY`], would send every thread it
/// wakes to another core whenever one is idle, and onto a core that only looks idle (one in a
/// long stretch with interrupts off) for as long as that lasts.
fn wake_target(here: &PerCpu, last: u32, level: u8) -> u32 {
    let busy = percpu::get(last).is_none_or(|cpu| {
        let core = cpu.core_sched();
        if ptr::eq(cpu, here) && deferred::runs_its_own(here) {
            let highest = core.highest_ready.load(Ordering::Relaxed);
            highest != NO_LEVEL && highest >= level
        } else {
            !core.runs_below(level)
        }
    });
    if busy
        && let Some(idle) = cores_from(here.index()).find(|cpu| {
            let core = cpu.core_sched();
            core.runs_idle() && core.ready.load(Ordering::Relaxed) == 0
        })
    {
        return idle.index();
    }
    last
}

/// Steals a ready thread above `floor` (any level for `None`) into core `cpu`'s queue (the
/// running core's; interrupts off), from the busy core whose published highest ready level is
/// highest: see "Where threads run". Returns whether it took one. Holds one run-queue lock at a
/// time.
fn pull(cpu: &PerCpu, floor: Option<u8>) -> bool {
    let here = cpu.index();
    let mut victim: Option<(&PerCpu, u8)> = None;
    for other in cores_from(here).skip(1) {
        let core = other.core_sched();
        let highest = core.highest_ready.load(Ordering::Relaxed);
        if highest == NO_LEVEL || floor.is_some_and(|f| highest <= f) || core.runs_idle() {
            continue;
        }
        if victim.is_none_or(|(_, best)| highest > best) {
            victim = Some((other, highest));
        }
    }
    let Some((victim, _)) = victim else {
        return false;
    };
    // Checked again under its lock; skips threads still switching out.
    let Some(t) = queue(victim).steal_above(floor) else {
        return false;
    };
    // Ready and in no queue until it is in ours: a `set_priority` meanwhile finds it in no
    // queue and only sets the level, which is read here under the thread's lock.
    {
        let mut s = t.sched.lock();
        s.last_cpu = here;
        queue(cpu).push(t.clone(), s.priority);
    }
    #[cfg(feature = "ktest")]
    STEALS.fetch_add(1, Ordering::Relaxed);
    // Not the last reference: the queue holds one.
    drop(t);
    true
}

/// How long [`switch_to`] waits before it switches away from a thread that blocked (ktest
/// builds): a stress test widens the window in which a thread is blocked, so it can be woken,
/// but still runs on its core with its registers not yet saved (see `switch_handoff_stress`).
/// 0: no wait.
#[cfg(feature = "ktest")]
pub static HANDOFF_DELAY_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Spins for [`HANDOFF_DELAY_NS`] if `cur`, the thread being switched away from, blocked
/// (interrupts are off, so bounded by the setting alone). Takes `cur`'s lock only when a delay
/// is set, so that ktest timing otherwise stays close to a normal build's.
#[cfg(feature = "ktest")]
fn handoff_delay(cur: &Thread) {
    // Relaxed: a setting, ordered by nothing else.
    let delay = HANDOFF_DELAY_NS.load(Ordering::Relaxed);
    if delay != 0 && cur.sched.lock().state == ThreadState::Blocked {
        let start = time::nanos_since_boot();
        while time::nanos_since_boot().saturating_sub(start) < delay {
            core::hint::spin_loop();
        }
    }
}

/// Threads placed while still switching out (`on_cpu` set), so on their own core (ktest
/// builds). This and the other ktest counters below are statistics: Relaxed, read by a test
/// after the threads it counts have ended (a join or wait, which synchronises through locks).
#[cfg(feature = "ktest")]
pub static PLACED_ON_CPU: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Threads stolen from another core's queue (ktest builds).
#[cfg(feature = "ktest")]
pub static STEALS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Times a thread was switched in on another core than the one it ran on before (ktest builds).
#[cfg(feature = "ktest")]
pub static MIGRATIONS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Why the running thread gives up the CPU.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    /// Yield or preemption: stays Ready and goes to the back of its level's queue, unless no
    /// thread of its level or higher is ready, in which case it keeps running.
    Yield,
    /// The caller already marked itself Blocked (someone else will wake it) or exiting.
    Block,
}

/// The running thread, for its own use. The reference is valid while the thread runs: its own
/// reference keeps it alive until it is reaped, which needs it to have exited. Never handed to
/// another thread.
fn me() -> &'static Thread {
    // With interrupts off, so that the thread does not move between finding its core and
    // reading that core's field.
    let _irq = IrqOff::new();
    let t = percpu::current().current_thread();
    assert!(!t.is_null(), "sched: no thread is running yet");
    // SAFETY: `current` points at the running thread (set by `schedule`), alive as above.
    unsafe { &*t }
}

/// The running thread's charging context (`mm::heap::charging`), if a thread runs on this core
/// yet: the global allocator's question, so it takes no lock, allocates nothing and asserts
/// nothing. The reference is the running thread's own (see [`me`]).
pub fn charge_context() -> Option<&'static crate::mm::heap::ChargeContext> {
    let _irq = IrqOff::new();
    let t = percpu::try_current()?.current_thread();
    // SAFETY: as in `me`: the running thread, alive while it runs.
    (!t.is_null()).then(|| unsafe { &(*t).charging })
}

/// The running thread, if a thread runs on this core yet (see [`charge_context`]).
fn try_me() -> Option<&'static Thread> {
    let _irq = IrqOff::new();
    let t = percpu::try_current()?.current_thread();
    // SAFETY: as in `me`: the running thread, alive while it runs.
    (!t.is_null()).then(|| unsafe { &*t })
}

/// Counts a sleeping lock (`sync::Mutex`) the running thread just took, or, if `!taken`, is
/// about to release: `sync::Mutex` calls it for every lock and unlock, in the thread that
/// holds the lock (a guard is not `Send`). Nothing to count before the first thread runs.
pub fn count_mutex(taken: bool) {
    let Some(me) = try_me() else {
        return;
    };
    // Relaxed: only the running thread reads or writes its own count.
    if taken {
        me.mutexes_held.fetch_add(1, Ordering::Relaxed);
    } else {
        me.mutexes_held.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the running thread holds a sleeping lock (`sync::Mutex`): the address-space lock,
/// a stream's turn. A user copy made then must not take the address-space lock to fill a
/// page (L6: it is not reentrant, and never taken under a stream's turn), so its caller
/// fills before (`usercopy::fill_user`).
pub fn current_holds_mutex() -> bool {
    // Relaxed: as in `count_mutex`.
    try_me().is_some_and(|me| me.mutexes_held.load(Ordering::Relaxed) != 0)
}

/// Notes that a user copy of the running thread at `addr` faulted where it could not fill a
/// page (ktest builds): kept until [`take_missed_fill`]. The first of a system call stays.
#[cfg(feature = "ktest")]
pub fn note_missed_fill(addr: u64) {
    if let Some(me) = try_me() {
        // Relaxed: only the running thread reads or writes it.
        let _ = me.missed_fill.compare_exchange(
            0,
            addr.wrapping_add(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

/// Takes the address [`note_missed_fill`] kept for the running thread, if any (ktest builds).
#[cfg(feature = "ktest")]
pub fn take_missed_fill() -> Option<u64> {
    // Relaxed: only the running thread reads or writes it.
    let noted = try_me()?.missed_fill.swap(0, Ordering::Relaxed);
    noted.checked_sub(1)
}

/// The running thread. Takes no global lock.
pub fn current() -> Arc<Thread> {
    me().arc()
}

/// The running thread's id (ktest builds). Takes no lock.
#[cfg(feature = "ktest")]
pub fn current_id() -> ThreadId {
    me().id
}

/// The process of the running thread (`None` for a kernel thread). Takes no global lock.
pub fn current_process() -> Option<Arc<Process>> {
    me().process.clone()
}

/// Whether the running thread is a kernel thread or a thread of `p`. Takes no lock and
/// touches no reference count.
pub fn current_process_is_none_or(p: &Process) -> bool {
    me().process.as_deref().is_none_or(|q| ptr::eq(q, p))
}

/// The address space of the running thread's process (`None` for a kernel thread). Takes no
/// lock and touches no reference count, so it is fine under spinning locks.
pub fn current_root() -> Option<vmm::Root> {
    me().process.as_deref().map(Process::root)
}

/// Thread `id`, unless it has been reaped.
pub fn lookup(id: ThreadId) -> Option<Arc<Thread>> {
    let weak = THREADS.lock().get(&id).cloned();
    weak?.upgrade()
}

/// Makes the boot flow's continuation (`main`) the first thread, starts the idle thread and
/// preemption, and switches to `main`. The boot stack is abandoned. Call once, after
/// `cpu::init_core` and `apic::init`.
pub fn init(main: fn()) -> ! {
    interrupts::disable();
    let cpu = percpu::current();
    install_idle(cpu);
    let new_kernel = |name, entry: fn()| {
        Thread::new(name, thread_start, entry as usize, KERNEL_PRIORITY)
            .unwrap_or_else(|| panic!("sched: no memory for the {name} thread"))
    };
    let reaper = new_kernel("reaper", reaper_loop);
    let first = new_kernel("kmain", main);
    // Published first: `place` must not see this core as idle (nothing else is up yet).
    queue(cpu).set_running(KERNEL_PRIORITY);
    enqueue_new(reaper, Placing::New);
    deferred::create(cpu.index());
    register(&first);
    {
        let mut s = first.sched.lock();
        s.state = ThreadState::Running;
        s.last_cpu = cpu.index();
    }
    first.on_cpu.store(true, Ordering::Relaxed);
    cpu.set_current_thread(Arc::as_ptr(&first));
    let top = first.kstack_top();
    // SAFETY: the thread is new: nothing else switches to it.
    let rsp = unsafe { first.saved_rsp() };
    cpu.set_kernel_stack(top);
    // Its own reference keeps it alive.
    drop(first);
    time::on_tick(tick);
    kok!(tag: "sched", "preemptive, {} ms slice, priority levels 0-{KERNEL_PRIORITY}", SLICE_TICKS * 1000 / TIMER_HZ);
    let mut boot_rsp = 0u64;
    // SAFETY: interrupts are disabled; `rsp` was built by `init_stack` on a freshly allocated
    // stack; `boot_rsp` is a valid slot for the (never used) boot context.
    unsafe { context::switch(&mut boot_rsp, rsp) };
    unreachable!("the boot context is never resumed")
}

/// Makes core `cpu`'s idle thread (the running core's, interrupts disabled) and returns it.
/// It is registered and keeps itself alive (an idle thread is never reaped).
fn install_idle(cpu: &'static PerCpu) -> &'static Thread {
    let core = cpu.core_sched();
    assert!(
        core.idle.load(Ordering::Relaxed).is_null(),
        "sched: core {} already has an idle thread",
        cpu.index()
    );
    let idle = Thread::new_idle(thread_start, idle_loop as fn() as usize)
        .expect("sched: no memory for an idle thread");
    register(&idle);
    core.idle
        .store(Arc::as_ptr(&idle).cast_mut(), Ordering::Relaxed);
    // Its own reference (from `register`) keeps it alive, and an idle thread never exits.
    drop(idle);
    core.idle()
}

/// Starts the scheduler on a core other than the bootstrap core, which runs this with
/// interrupts disabled after `cpu::init_core`: its new idle thread becomes its running thread,
/// so the timer tick (which needs one) may start on it. Its deferred-work thread is made later,
/// by [`run_ap`], once the core is registered (a thread can only be placed on a registered
/// core).
pub fn init_ap() {
    assert!(
        !interrupts::are_enabled(),
        "sched::init_ap with interrupts on"
    );
    let cpu = percpu::current();
    let idle = install_idle(cpu);
    {
        let mut s = idle.sched.lock();
        s.state = ThreadState::Running;
        s.last_cpu = cpu.index();
    }
    idle.on_cpu.store(true, Ordering::Relaxed);
    cpu.set_current_thread(idle);
    let top = idle.kstack_top();
    cpu.set_kernel_stack(top);
}

/// Makes the running core's deferred-work thread (the core is registered now, so the thread
/// can be queued on it), then enters the idle thread [`init_ap`] made the core's current
/// thread, which enables interrupts and runs the idle loop: the core takes interrupts and runs
/// whatever is queued on it, its deferred-work thread first. The boot stack is abandoned.
/// Never returns.
pub fn run_ap() -> ! {
    assert!(
        !interrupts::are_enabled(),
        "sched::run_ap with interrupts on"
    );
    let idle = me();
    assert!(idle.idle, "sched::run_ap without init_ap");
    deferred::create(percpu::index());
    // SAFETY: the idle thread is new and has never run: nothing else switches to it or writes
    // its saved stack pointer.
    let rsp = unsafe { idle.saved_rsp() };
    let mut boot_rsp = 0u64;
    // SAFETY: interrupts are disabled; `rsp` was built by `init_stack` on the idle thread's
    // stack; `boot_rsp` is a valid slot for the (never used) boot context.
    unsafe { context::switch(&mut boot_rsp, rsp) };
    unreachable!("the boot context is never resumed")
}

/// Entry of every thread, reached through `context`'s trampoline on its first switch-in (with
/// interrupts disabled). `entry` is the thread's `fn()`.
extern "C" fn thread_start(entry: usize) -> ! {
    finish_switch();
    // SAFETY: every `Thread::new(.., thread_start, arg, ..)` in this module passes a `fn()`
    // cast to `usize` as `arg`.
    let entry = unsafe { core::mem::transmute::<usize, fn()>(entry) };
    interrupts::enable();
    entry();
    exit(0)
}

/// The idle thread: runs whenever nothing else is ready. Never queued, never exits. Before it
/// halts it looks for work on the other cores ([`pull`]). On aarch64 it first says that its
/// core runs on a kernel stack: an AP's first code off Limine's stack (`smp::left_boot_stack`).
fn idle_loop() {
    #[cfg(target_arch = "aarch64")]
    smp::left_boot_stack();
    loop {
        interrupts::disable();
        let cpu = percpu::current();
        let has_work = queue(cpu).highest().is_some() || pull(cpu, None);
        if has_work {
            schedule(Switch::Yield);
        } else {
            // `sti; hlt`: `sti` takes effect after the next instruction, so no interrupt (and no
            // wake-up it causes, such as a thread placed here with a reschedule IPI) can slip in
            // between the checks above and `hlt`.
            interrupts::enable_and_hlt();
        }
    }
}

/// The reaper: reaps detached threads as they exit (see the module docs). Never exits.
fn reaper_loop() {
    loop {
        // Woken by `finish_switch` when a detached thread has exited.
        if let Wake::Ready(t) = block_on(&[&REAPER], None, || REAP.lock().pop_highest()) {
            reap(t);
        }
    }
}

/// Reaps an exited thread and returns how it ended: frees its kernel stack and user context,
/// releases what it was charged while it lived, takes it out of the registry, lets go of it,
/// and only then raises its `SIG_EXITED`, lets go of that too, and tells its process (if any)
/// that it is gone (`Process::thread_reaped`, which ends the process once its last thread is
/// reaped). So whoever sees `SIG_EXITED` on the thread, or on its process, finds everything
/// they were charged released, but what their own handles keep: the reaper holds no reference
/// to the thread any more, and none to its signal by the time the process's is raised. A
/// thread nobody else holds is dropped unraised: nobody could see its signal (see
/// `ExitSignal`'s "The raiser's reference"). Runs in a kernel thread, with interrupts enabled
/// and no lock held: the process's teardown drops its objects and its address space.
fn reap(t: Arc<Thread>) -> ExitStatus {
    let (status, own, last_cpu) = {
        let mut s = t.sched.lock();
        let ThreadState::Exited(status) = s.state else {
            panic!("thread {} ({}) reaped while {:?}", t.id, t.name, s.state);
        };
        (status, s.own.take(), s.last_cpu)
    };
    let entry = THREADS.lock().remove(&t.id);
    drop(entry);
    // SAFETY: it has exited: it is off its stack for good (see `finish_switch`), no core
    // switches to it again, and only its reaper gets here. It was switched out, so no CR3
    // refers to its address space any more.
    let (stack, charge) = unsafe { t.take_stack() };
    kstack::free(stack);
    drop(charge);
    let process = t.process.clone();
    // A handle may keep the thread object (and its charge) alive; nothing here does.
    drop(own);
    ExitSignal::raise_or_drop(t, Thread::exit_signal, status);
    if let Some(process) = process {
        Process::thread_reaped(process, last_cpu);
    }
    status
}

/// The timer tick hook (interrupt context, IF clear): kicks this core's deferred-work thread if
/// the earliest deadline in its timer queue has passed (constant work: it only looks at the
/// root; the thread wakes the waiters and fires the timers, see [`deferred`]), and preempts the
/// running thread once its slice is used up or a higher level is ready.
fn tick() {
    let cpu = percpu::current();
    #[cfg(feature = "ktest")]
    let now = budget::record(budget::Path::Tick, || check_deadlines(cpu));
    #[cfg(not(feature = "ktest"))]
    let now = check_deadlines(cpu);
    // A thread that runs on and on is counted at every tick, not only when it is switched.
    account(cpu.core_sched(), me(), now);
    // The idle thread uses no slice.
    let slice_used = !me().idle
        && percpu::current()
            .core_sched()
            .slice_ticks
            .fetch_add(1, Ordering::Relaxed)
            + 1
            >= SLICE_TICKS;
    preempt(slice_used);
}

/// The tick's deadline check (interrupt context): kicks core `cpu`'s deferred-work thread if
/// the earliest deadline in its timer queue has passed, or a log line waits for its readers
/// (`deferred::log_pending`, ruling F7). Constant work: it looks at the root and one flag.
/// Returns the clock it read, which the tick counts the running thread's CPU time by.
fn check_deadlines(cpu: &PerCpu) -> u64 {
    #[cfg(feature = "ktest")]
    tick_trace::enter();
    #[cfg(feature = "ktest")]
    budget::step();
    let now = time::nanos_since_boot();
    let due = cpu
        .timer_queue()
        .lock()
        .peek_deadline()
        .is_some_and(|d| d <= now);
    if due || deferred::log_pending() || deferred::release_pending() {
        deferred::kick(cpu.index());
    }
    #[cfg(feature = "ktest")]
    tick_trace::leave();
    now
}

/// Counts the CPU time of `cur`, the thread core `core` runs, up to `now` (the clock the
/// scheduler reads, `time::nanos_since_boot`): the stretch since the last switch or tick on
/// this core goes to the thread's `run_ns` and to its process's sum (`Process::cpu_ns`), and
/// the next stretch begins at `now`. An idle thread's time is not counted. Interrupts off, on
/// the core itself (phase 7.6, invariant J14): two atomic adds, no lock, no walk.
fn account(core: &CoreSched, cur: &Thread, now: u64) {
    let since = core.run_since.swap(now, Ordering::Relaxed);
    if cur.idle || since == 0 {
        return;
    }
    let ran = now.saturating_sub(since);
    // Relaxed: counts, read by `process_info` as they are; each only grows.
    cur.run_ns.fetch_add(ran, Ordering::Relaxed);
    if let Some(process) = cur.process.as_deref() {
        process.add_cpu_ns(ran);
    }
}

/// What the tick's deadline check does on each core (ktest builds), for `tick_only_kicks`:
/// kicks, deadline wakes and timer fires are counted only while a core runs that check.
#[cfg(feature = "ktest")]
pub(crate) mod tick_trace {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use crate::arch::interrupts;

    use crate::arch::percpu::{self, MAX_CPUS};

    /// Something the tick's deadline check could do.
    #[derive(Clone, Copy)]
    pub(crate) enum Did {
        /// Kicked the deferred-work thread (`deferred::kick`).
        Kick = 0,
        /// Woke a thread whose deadline passed (`wake_deadline`).
        Wake = 1,
        /// Fired a timer object (`timer::Fired::deliver`).
        Fire = 2,
    }

    /// Each core is in its tick's deadline check. Relaxed throughout: set, cleared and read
    /// by its own core, with interrupts off.
    static IN_TICK: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
    /// What each core's check did, by [`Did`]; read by a test on the same core.
    static COUNTS: [[AtomicU64; 3]; MAX_CPUS] =
        [const { [const { AtomicU64::new(0) }; 3] }; MAX_CPUS];

    /// The running core enters its tick's deadline check (interrupts off).
    pub(super) fn enter() {
        IN_TICK[percpu::index() as usize].store(true, Ordering::Relaxed);
    }

    /// The running core leaves its tick's deadline check (interrupts off).
    pub(super) fn leave() {
        IN_TICK[percpu::index() as usize].store(false, Ordering::Relaxed);
    }

    /// Counts `did` if the running core is in its tick's deadline check.
    pub(crate) fn note(did: Did) {
        interrupts::without_interrupts(|| {
            let core = percpu::index() as usize;
            if IN_TICK[core].load(Ordering::Relaxed) {
                COUNTS[core][did as usize].fetch_add(1, Ordering::Relaxed);
            }
        });
    }

    /// What core `core`'s tick checks have done so far: kicks, wakes and fires.
    pub(crate) fn counts(core: u32) -> [u64; 3] {
        COUNTS[core as usize]
            .each_ref()
            .map(|c| c.load(Ordering::Relaxed))
    }
}

/// Reschedule IPIs each core has taken (ktest builds).
#[cfg(feature = "ktest")]
pub static RESCHEDULE_IPIS: [core::sync::atomic::AtomicU64; percpu::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; percpu::MAX_CPUS];

/// The reschedule IPI's handler (interrupt context, IF clear, after EOI): another core queued
/// a thread here that outranks the running one, or killed it. Preempts the running thread
/// through the tick's own path if a higher level is ready; the interrupt's return then ends a
/// killed thread that was in ring 3.
pub fn reschedule_interrupt() {
    #[cfg(feature = "ktest")]
    RESCHEDULE_IPIS[percpu::index() as usize].fetch_add(1, Ordering::Relaxed);
    preempt(false);
}

/// Called at the end of every interrupt and system call (IF clear): preempts the running
/// thread if this core queued a thread of a higher level meanwhile (`CoreSched::check_now`).
pub fn preempt_if_asked() {
    let Some(cpu) = percpu::try_current() else {
        return;
    };
    // Relaxed: only this core touches its flag (see `kick_core`).
    if cpu.core_sched().check_now.load(Ordering::Relaxed) {
        preempt(false);
    }
}

/// The preemption point of an interrupt (interrupt context, or the end of a system call; IF
/// clear): switches away from the running thread if `slice_used`, if a higher level than its
/// own is ready on this core, or if one is ready on another core (the tick check: it is
/// stolen, see [`pull`]).
fn preempt(slice_used: bool) {
    let cpu = percpu::current();
    cpu.core_sched().check_now.store(false, Ordering::Relaxed);
    let cur = me();
    // The idle thread is not preempted: it checks the queues after every interrupt itself.
    if cur.idle {
        return;
    }
    let priority = cur.sched.lock().priority;
    let local = queue(cpu).highest();
    // A thread outranking both this one and every thread queued here, ready on another core.
    let pulled = pull(cpu, Some(local.map_or(priority, |l| l.max(priority))));
    let outranked = pulled || local.is_some_and(|h| h > priority);
    if slice_used || outranked {
        #[cfg(feature = "ktest")]
        if cur.in_syscall.load(Ordering::Relaxed) {
            cur.syscall_preemptions.fetch_add(1, Ordering::Relaxed);
        }
        schedule(Switch::Yield);
    }
}

/// Switches to the next ready thread (or the idle thread). Interrupts must be disabled. Returns
/// when the calling thread is switched back in (never, for an exiting thread).
fn schedule(why: Switch) {
    assert!(
        !interrupts::are_enabled(),
        "schedule with interrupts enabled"
    );
    let cpu = percpu::current();
    let cur = me();
    cpu.core_sched().slice_ticks.store(0, Ordering::Relaxed);
    let next = match why {
        Switch::Yield => {
            let mut s = cur.sched.lock();
            let mut q = queue(cpu);
            let level = match q.highest() {
                Some(h) if cur.idle || h >= s.priority => h,
                // Nothing of its level or higher is ready: it keeps the CPU.
                _ => return,
            };
            s.state = ThreadState::Ready;
            if !cur.idle {
                s.last_cpu = cpu.index();
                q.push(cur.arc(), s.priority);
            }
            q.set_running(level);
            // Not `cur`: something of its level or higher was queued before it.
            q.pop_highest().expect("a ready thread")
        }
        Switch::Block => {
            // About to go idle: look for work on the other cores first.
            if queue(cpu).highest().is_none() {
                pull(cpu, None);
            }
            let mut q = queue(cpu);
            q.set_running(q.highest().unwrap_or(NO_LEVEL));
            let next = q.pop_highest();
            drop(q);
            next.unwrap_or_else(|| cpu.core_sched().idle().arc())
        }
    };
    if ptr::eq(&*next, cur) {
        // Woken and queued on this core before it switched away: it runs on. (Its own
        // reference keeps it alive, so `next` is not the last.)
        cur.sched.lock().state = ThreadState::Running;
        drop(next);
        return;
    }
    switch_to(cpu, cur, next);
    // Possibly on another core now: `cpu` is stale.
    finish_switch();
}

/// Switches from the running thread `cur` to `next` on core `cpu`; returns when `cur` is
/// switched back in (on whichever core). Interrupts disabled, no lock held.
fn switch_to(cpu: &PerCpu, cur: &Thread, next: Arc<Thread>) {
    #[cfg(feature = "ktest")]
    handoff_delay(cur);
    // The hand-off: no core is still switching away from `next` (Acquire, paired with the
    // Release in `finish_switch`, so its saved stack pointer is visible). By the placement rule
    // (see "Switching") this never actually waits for another core; the loop is the
    // hand-off's memory ordering, and would wait out the few instructions of a switch.
    while next.on_cpu.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    // `cur`'s stretch ends here, `next`'s begins.
    account(cpu.core_sched(), cur, time::nanos_since_boot());
    // Relaxed: until `next` is queued again (under a run-queue lock, which orders this store
    // before anyone reads it there), only this core looks at it.
    next.on_cpu.store(true, Ordering::Relaxed);
    {
        let mut s = next.sched.lock();
        s.state = ThreadState::Running;
        #[cfg(feature = "ktest")]
        {
            // Relaxed: under `next`'s lock; read by tests after it has ended.
            let before = next.ran_last.swap(cpu.index(), Ordering::Relaxed);
            if before != u32::MAX && before != cpu.index() {
                MIGRATIONS.fetch_add(1, Ordering::Relaxed);
            }
            next.ran_on.fetch_or(1 << cpu.index(), Ordering::Relaxed);
        }
        s.last_cpu = cpu.index();
    }
    // SAFETY: interrupts are off. Each thread's process outlives the thread's activations: it
    // is dropped only with the thread, after it has been reaped; and `cur`'s address space is
    // the one loaded here (every switch loads the incoming thread's).
    unsafe {
        vmm::switch_to(
            cur.process.as_deref().map(|p| p.root()),
            next.process.as_deref().map(|p| p.root()),
        )
    };
    let top = next.kstack_top();
    cpu.set_kernel_stack(top);
    cpu.core_sched()
        .prev
        .store(ptr::from_ref(cur).cast_mut(), Ordering::Relaxed);
    cpu.set_current_thread(Arc::as_ptr(&next));
    // SeqCst: pairs with a suspend's step of a job's count and its look at this field
    // (`cores_running`): either the suspend sees `next`'s job here, or `next`, which passes a
    // boundary (`stop_if_suspended`) before it reaches ring 3, sees the raised count.
    let job = next
        .process
        .as_deref()
        .map_or(ptr::null_mut(), |p| Arc::as_ptr(&p.job).cast_mut());
    cpu.core_sched().running_job.store(job, Ordering::SeqCst);
    // Eager FPU switching (spec §8.4): `cur`'s user registers (FPU/SSE state, FS and user GS
    // base) go into `cur` itself, never a per-core cache, and `next`'s come from `next`: it
    // may last have run on another core. The kernel touches none of them in between.
    // SAFETY: interrupts are off; `cur` runs here (its `on_cpu` is set), and `next`'s `on_cpu`
    // was seen clear above (Acquire), so its last save is visible and nobody else touches it.
    unsafe {
        cur.save_user_context();
        next.restore_user_context();
    }
    // SAFETY: `on_cpu` was seen clear above, so nothing writes `next`'s saved stack pointer;
    // `cur` runs here (its `on_cpu` is set), so its slot is ours to write.
    let (old_rsp, new_rsp) = unsafe { (cur.saved_rsp_slot(), next.saved_rsp()) };
    // Not the last reference: `next` is not Exited, so its own reference is still there.
    drop(next);
    // SAFETY: interrupts are disabled. `old_rsp` is in `cur`, alive while it runs (and until it
    // is reaped, which needs it switched out first). `new_rsp` was saved by `switch` or built
    // by `init_stack` on the next thread's stack, which stays mapped until it is reaped.
    unsafe { context::switch(old_rsp, new_rsp) };
}

/// Runs on the incoming thread right after every switch (interrupts disabled): releases the
/// outgoing thread to other cores (clears its `on_cpu`), and completes its exit if it exited:
/// it is now off its stack, so it becomes `Exited` and its joiner (or the reaper) is woken.
fn finish_switch() {
    let core = percpu::current().core_sched();
    let prev = core.prev.swap(ptr::null_mut(), Ordering::Relaxed);
    if prev.is_null() {
        // The first switch on this core.
        return;
    }
    // SAFETY: `prev` ran on this core until the switch. It is not reaped before it is
    // `Exited`, which happens only below.
    let prev = unsafe { &*prev };
    let exiting = prev.sched.lock().exiting.take();
    // Release: its registers are saved; a core that sees this clear (Acquire) may run it. From
    // here on another core may run it (and it may exit and be reaped), so it is not touched
    // again, unless it was exiting: then nothing runs or reaps it before it is `Exited`.
    prev.on_cpu.store(false, Ordering::Release);
    let Some(status) = exiting else {
        return;
    };
    let (joiner, detached) = {
        let mut s = prev.sched.lock();
        s.state = ThreadState::Exited(status);
        (s.joiner.take(), s.detached)
    };
    // A joinable `prev` may be reaped from here on; only a detached one is touched again, and
    // only the reaper reaps that, once it is queued for it.
    if let Some(joiner) = joiner {
        wake_waiter(&joiner);
    }
    if detached {
        REAP.lock().push(prev.arc(), 0);
        REAPER.wake_all();
    }
}

/// Wakes thread `t`, whose deadline in core `cpu`'s timer queue has passed, if it is still
/// blocked: called by the deferred-work thread under that queue's lock, which it takes before
/// the thread's own (and then a run queue's).
fn wake_deadline(t: &Thread, cpu: u32) {
    #[cfg(feature = "ktest")]
    tick_trace::note(tick_trace::Did::Wake);
    let mut s = t.sched.lock();
    // Not blocked: woken through a list (or killed) meanwhile; it is on its way out of the
    // wait and will find its node gone.
    if s.wait.blocked {
        s.wait.blocked = false;
        #[cfg(feature = "ktest")]
        {
            let ticks = percpu::get(cpu).map_or(0, PerCpu::ticks);
            // Relaxed: under the thread's lock; read by the thread itself once it runs again
            // (after the run-queue hand-off), or by a test after it has ended.
            t.deadline_woken_at.store(ticks, Ordering::Relaxed);
            t.deadline_woken_on.store(cpu, Ordering::Relaxed);
            t.wakes.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(not(feature = "ktest"))]
        let _ = cpu;
        place(t, &mut s, Placing::Woken);
    }
}

/// How [`block_on`] returned.
pub enum Wake<R> {
    /// The check returned this.
    Ready(R),
    /// The deadline had passed, and the check returned `None`.
    TimedOut,
    /// The thread was woken (through a list, or by its deadline), or a wakeup arrived before
    /// it blocked. The caller checks again by calling `block_on` again.
    Woken,
    /// The thread's process was killed ([`kill_thread`]): the caller gives up the wait and
    /// returns from its system call, where the thread ends.
    Killed,
}

/// Waits on `lists` (at most `wait::MAX_WAIT_LISTS`) until woken, unless `ready` returns
/// something first: records the wait in the running thread's state, links the thread into
/// every list, then calls `ready`, then blocks only if it returned `None` and no wakeup has
/// arrived since the thread linked. The record comes before the link: a wake takes a node off
/// its list and leaves its only trace in that record, so a node found before the record
/// existed would be taken off with nothing noted (see `wait_on`). So a change that `ready`
/// would see is never missed, as long as whoever makes it calls [`WaiterList::wake_all`] on
/// one of `lists` afterwards (see `object::wait`).
///
/// `deadline` is absolute, in nanoseconds since boot; the timer tick of the core the thread
/// blocked on wakes it once it has passed (see [`timer`]). If it has passed already, `ready`
/// is called once without linking or blocking.
/// `ready` runs with interrupts disabled, so it must not block. A killed thread never blocks:
/// it gets [`Wake::Killed`] (without `ready` being called) once it is linked, and a kill that
/// comes later wakes it like a wakeup through a list.
pub fn block_on<R>(
    lists: &[&WaiterList],
    deadline: Option<u64>,
    ready: impl FnOnce() -> Option<R>,
) -> Wake<R> {
    wait_on(lists, deadline, true, ready)
}

/// [`block_on`] without a deadline, for a wait that is bounded by other means and that its
/// caller cannot give up (a kernel `sync::Mutex`): a killed thread blocks like any other, and a
/// kill only wakes it, like a wakeup through a list ([`Wake::Woken`]). Never returns
/// [`Wake::Killed`] or [`Wake::TimedOut`]. The thread ends at its next system call return, as
/// for any kill.
pub fn block_on_unkillable<R>(lists: &[&WaiterList], ready: impl FnOnce() -> Option<R>) -> Wake<R> {
    wait_on(lists, None, false, ready)
}

/// [`block_on`], which a kill ends only if `killable`.
fn wait_on<R>(
    lists: &[&WaiterList],
    deadline: Option<u64>,
    killable: bool,
    ready: impl FnOnce() -> Option<R>,
) -> Wake<R> {
    // Held across the switch: the thread resumes with interrupts off, wherever it resumes.
    let _irq = IrqOff::new();
    if deadline.is_some_and(|d| time::nanos_since_boot() >= d) {
        return ready().map_or(Wake::TimedOut, Wake::Ready);
    }
    let me = me();
    assert!(lists.len() <= wait::MAX_WAIT_LISTS, "wait: too many lists");
    let mut nodes = WaitNodes::new();
    // The wait is recorded (under the thread's lock) before any node is on a list: a wake that
    // finds a node takes it off its list and then wakes the thread through this record
    // (`wake_if_waiting`: `pending` if it has not blocked yet), so the record must already be
    // there when the node can be found. The list's lock orders the two: the record is made
    // before the link, the link before a wake finds the node, and that wake takes the thread's
    // lock after it found it. Recorded after the link, a wake in between would take the node
    // off and note nothing; the thread could then block with no node on the list.
    //
    // SAFETY: `nodes` stays in this frame, untouched, until `unlink` below, and `lists` is
    // borrowed for this whole call. If the thread exits in between (from inside `ready`,
    // after `link` returned), `end` unlinks the nodes first, using the record made here; the
    // lists are still alive then, since nothing on the stack of a thread that exits is
    // dropped.
    unsafe {
        nodes.link(me, lists, |linked| {
            me.sched.lock().wait = WaitState {
                linked: Some(linked),
                ..WaitState::default()
            };
        });
    }
    #[cfg(feature = "ktest")]
    tests::after_link(lists);
    // Its place in this core's timer queue, should it block with a deadline. Only reached
    // through raw pointers once queued, and not moved: it stays in this frame until `remove`
    // below has taken it out.
    let mut timer_node = deadline.map(|d| TimerNode::new(me, d));
    // A kill since the record was made also set `pending`.
    let killed = killable && me.sched.lock().kill;
    let woke = if killed {
        Wake::Killed
    } else if let Some(r) = ready() {
        Wake::Ready(r)
    } else {
        // With a deadline, the thread blocks into this core's timer queue, whose lock comes
        // before its own (see `timer`). Interrupts are off: this is the core it blocks on.
        let mut queue = timer_node
            .is_some()
            .then(|| percpu::current().timer_queue().lock());
        let mut s = me.sched.lock();
        // A kill or wakeup since the check above set `pending` (we are linked).
        if !s.wait.pending {
            s.state = ThreadState::Blocked;
            s.wait.blocked = true;
            if let (Some(queue), Some(node)) = (&mut queue, &mut timer_node) {
                let node = ptr::from_mut(node);
                // SAFETY: the node is new, in this frame, and stays there (with this thread
                // alive) until `remove` below, which every way out of this wait reaches: the
                // thread is Blocked, so it cannot exit before it is woken and returns here.
                unsafe { queue.insert(node) };
                s.wait.timer = Some(TimerRef(node));
            }
            drop(s);
            drop(queue);
            // Woken by `wake_waiter`, `kill_thread` or `wake_deadline`.
            schedule(Switch::Block);
        }
        Wake::Woken
    };
    let WaitState { linked, timer, .. } = core::mem::take(&mut me.sched.lock().wait);
    // SAFETY: linked above and not unlinked since: only `end` would, and this thread has not
    // exited. `nodes` has not been touched.
    unsafe { wait::unlink(linked.expect("sched: the wait record was lost")) };
    if let Some(TimerRef(node)) = timer {
        // SAFETY: inserted above and not removed since; this is the waiting thread, and the
        // node is in this frame. No lock is held (the queue's lock comes first).
        unsafe { timer::remove(node) };
    }
    woke
}

/// Wakes thread `t` if it is blocked in [`block_on`]. If it is in `block_on` but has not
/// blocked yet, it checks again instead of blocking. Does nothing to a thread that is not
/// waiting.
pub fn wake_waiter(t: &Thread) {
    wake_if_waiting(t, &mut t.sched.lock(), Placing::Woken);
}

/// [`wake_waiter`], but a thread it wakes is queued on core `cpu`: a deferred-work thread
/// kicked by its core ([`deferred::kick`]).
fn wake_waiter_on(t: &Thread, cpu: u32) {
    wake_if_waiting(t, &mut t.sched.lock(), Placing::On(cpu));
}

/// [`wake_waiter`] for thread `t`, whose locked state `s` is, placed for `why` if it was
/// blocked.
fn wake_if_waiting(t: &Thread, s: &mut SchedState, why: Placing) {
    if s.wait.blocked {
        assert_eq!(s.state, ThreadState::Blocked, "sched: a waiter not blocked");
        s.wait.blocked = false;
        #[cfg(feature = "ktest")]
        t.wakes.fetch_add(1, Ordering::Relaxed);
        place(t, s, why);
    } else if s.wait.linked.is_some() {
        s.wait.pending = true;
    }
}

/// Marks thread `t` killed (see the module docs), raises it to [`KERNEL_PRIORITY`] so that no
/// user thread keeps it from reaching its end, and wakes it if it is waiting; if it runs on
/// another core, sends that core a reschedule IPI, so that a thread in ring 3 enters the
/// kernel (and ends) at once. Does nothing to a thread that is exiting, has exited, or was
/// killed already. Takes `t`'s lock and a run-queue lock (see "Locks").
pub fn kill(t: &Thread) {
    let _irq = IrqOff::new();
    let here = percpu::current();
    let mut s = t.sched.lock();
    if s.kill || s.exiting.is_some() || matches!(s.state, ThreadState::Exited(_)) {
        return;
    }
    s.kill = true;
    #[cfg(feature = "ktest")]
    if t.in_syscall.load(Ordering::Relaxed) {
        KILLED_IN_SYSCALL.fetch_add(1, Ordering::Relaxed);
    }
    if !t.idle {
        relevel(t, &mut s, KERNEL_PRIORITY, here);
    }
    wake_if_waiting(t, &mut s, Placing::Woken);
    interrupt_if_elsewhere(&s, here);
}

/// Sends the core running thread `t` (whose locked state `s` is) a reschedule IPI if that is
/// not `here`, the calling core (interrupts off, so it is stable): a thread in ring 3 there
/// enters the kernel at once. While the thread is Running, `last_cpu` is the core running it.
fn interrupt_if_elsewhere(s: &SchedState, here: &PerCpu) {
    if s.state == ThreadState::Running
        && s.last_cpu != here.index()
        && let Some(cpu) = percpu::get(s.last_cpu)
    {
        smp::request_reschedule(cpu);
    }
}

/// The cores whose running thread is a user thread of `job`, a bit per core index, as each
/// published it at its last switch (`CoreSched::running_job`): one load per core, compared by
/// address only. Call it after raising `job`'s suspend count: a core that switches to a
/// thread of `job` after this load runs it through a boundary ([`stop_if_suspended`]) before
/// ring 3, and that boundary sees the count (both sides SeqCst).
pub fn cores_running(job: &Job) -> u64 {
    let mut cores = 0;
    percpu::for_each(|cpu| {
        if ptr::eq(cpu.core_sched().running_job.load(Ordering::SeqCst), job) {
            cores |= 1 << cpu.index();
        }
    });
    cores
}

/// Sends each core in `cores` (a bit per core index) but the calling one a reschedule IPI,
/// one each, the IPI [`kill`] sends: a thread there in ring 3 enters the kernel at once, and
/// so passes a boundary ([`stop_if_suspended`]). The caller needs none: it returns to ring 3
/// only through a boundary of its own. Takes no lock; at most one step per core.
pub fn interrupt_cores(cores: u64) {
    let _irq = IrqOff::new();
    let here = percpu::current().index();
    percpu::for_each(|cpu| {
        if cores & (1 << cpu.index()) != 0 && cpu.index() != here {
            smp::request_reschedule(cpu);
        }
    });
}

/// Threads killed while in a system call body (ktest builds).
#[cfg(feature = "ktest")]
pub static KILLED_IN_SYSCALL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// [`kill`] for thread `id`, if it is still registered (ktest builds).
#[cfg(feature = "ktest")]
pub fn kill_thread(id: ThreadId) {
    if let Some(t) = lookup(id) {
        kill(&t);
    }
}

/// Ends the calling thread with `Killed { vector: KILL_BY_MANAGE }` if it was killed;
/// otherwise returns. Call only where the thread holds no reference that must be dropped (at
/// a system call's return, or on an interrupt from ring 3), with interrupts disabled. Ends
/// only the caller: whoever killed it decided for its process.
pub fn exit_if_killed() {
    if me().sched.lock().kill {
        end(
            ExitStatus::Killed {
                vector: KILL_BY_MANAGE,
            },
            false,
        );
    }
}

/// Stops the calling user thread while its process's job is suspended (`job_suspend`, see
/// "Suspending" in `object::job`): blocks on the job's `resumed` list, killably, until no
/// suspend token holds the job or the thread is killed, and returns. Kernel threads are in no
/// job and return at once. Call it where [`exit_if_killed`] is called, right before it (at a
/// system call's entry and exit, on an interrupt from ring 3, and before a new thread first
/// enters ring 3), with interrupts disabled and no reference held: the thread may block here
/// for as long as the job stays suspended. A thread killed meanwhile returns at once and ends
/// in the [`exit_if_killed`] that follows, so a kill always wins over a stop.
///
/// The wait links, then checks ([`block_on`], invariant W1): a token's close lowers the count
/// before it wakes the list, so no resume is missed. The check is one atomic load when the
/// job is not suspended.
pub fn stop_if_suspended() {
    let me = me();
    // Borrowed from the running thread, which holds its process (and the process its job) for
    // as long as it runs: no reference is taken, so none is held across the block.
    let Some(process) = me.process.as_deref() else {
        return;
    };
    let job = &process.job;
    while job.is_suspended() {
        match block_on(&[job.resumed()], None, || {
            (!job.is_suspended()).then_some(())
        }) {
            Wake::Ready(()) | Wake::Killed => return,
            // Woken (by the close that brought the count to 0, or by a kill, which the next
            // round sees): checks again.
            Wake::Woken | Wake::TimedOut => {}
        }
    }
}

/// Whether the calling thread has been killed: it ends at its next kernel exit. A system call
/// that loops checks it between rounds and returns early (see `channel_read`).
pub fn killed() -> bool {
    let _irq = IrqOff::new();
    me().sched.lock().kill
}

/// Sets thread `t`'s level (at most [`KERNEL_PRIORITY`]: asserted, so system calls check the
/// level first). A ready thread moves to the back of its new level's queue, and its core is
/// told if it now outranks what that core runs. A running thread's core publishes the new
/// level, and is told if a thread queued there now outranks it. If the calling thread lowered
/// itself below the highest ready level here, it gives up the CPU. A killed thread keeps
/// [`KERNEL_PRIORITY`] until it ends (see [`kill`]): its level is not changed; nor is an
/// exiting or exited thread's. A thread raised by [`raise_ceiling`] keeps
/// [`KERNEL_PRIORITY`] until it lets go of the lock, and then takes the level set last.
pub fn set_priority(t: &Arc<Thread>, priority: u8) {
    assert!(
        priority <= KERNEL_PRIORITY,
        "sched: no priority level {priority}"
    );
    assert!(!t.idle, "sched: the idle thread has no level");
    let _irq = IrqOff::new();
    {
        let mut s = t.sched.lock();
        // An exiting thread is still `Running` until `finish_switch` makes it `Exited`: its
        // core must not publish a level for it.
        if s.kill || s.exiting.is_some() || matches!(s.state, ThreadState::Exited(_)) {
            return;
        }
        if let Some(back_to) = &mut s.ceiling {
            // Raised for an address-space lock: it takes this level once it lets go.
            *back_to = priority;
            return;
        }
        relevel(t, &mut s, priority, percpu::current());
    }
    let outranked = || {
        queue(percpu::current())
            .highest()
            .is_some_and(|h| h > priority)
    };
    if ptr::eq(&**t, me()) && outranked() {
        schedule(Switch::Yield);
    }
}

/// Sets the level of thread `t`, whose locked state `s` is, to `priority` (see
/// [`set_priority`]), from core `here`, with interrupts off.
fn relevel(t: &Thread, s: &mut SchedState, priority: u8, here: &PerCpu) {
    s.priority = priority;
    let cpu = percpu::get(s.last_cpu);
    let kick = match (s.state, cpu) {
        (ThreadState::Ready, Some(cpu)) => {
            let mut q = queue(cpu);
            // Not there: a core has just taken it to run it (or is stealing it, and reads the
            // new level under its lock).
            q.remove(t).is_some_and(|queued| {
                q.push(queued, priority);
                q.core.runs_below(priority)
            })
        }
        // While Running, `last_cpu` is the core running it.
        (ThreadState::Running, Some(cpu)) => {
            let q = queue(cpu);
            q.set_running(priority);
            q.highest().is_some_and(|h| h > priority)
        }
        _ => false,
    };
    if let (true, Some(cpu)) = (kick, cpu) {
        kick_core(here, cpu);
    }
}

/// Raises the calling thread to [`KERNEL_PRIORITY`] until the returned [`Ceiling`] is
/// dropped (controller ruling S21): a priority ceiling for one lock, another process's
/// address-space lock (`Process::with_space`), not general priority inheritance. A kill
/// (`Process::begin_ending`) holds one too, from before the hold that begins a process's
/// ending to after its last batch: its unmarked victims, at user levels, must not keep it from
/// its last batch. So do a job's kill (`Job::kill`) and a suspend token's walks
/// (`SuspendToken::new`, its drop), each across its whole walk: the threads of the processes
/// and jobs still ahead of it must not keep it from them.
///
/// Why: the reaper (at [`KERNEL_PRIORITY`]) takes a process's address-space lock when the
/// process ends (`Process::release`). A user thread of another process that held it at a low
/// level, preempted by user threads of higher levels on every core, would never run again to
/// let go, and nothing anywhere would be reaped. Raised, it runs as a kernel thread does, for
/// the one page it copies under the lock.
///
/// Raise it *before* taking the lock: the lock's FIFO hand-off makes a waiter the holder
/// before it has run again, so a thread that raised itself only once it had the lock could
/// hold it unraised, queued behind higher levels. Drop the [`Ceiling`] *after* the lock is
/// released, with no spinning lock held: going back takes this thread's own lock and a run
/// queue's (see "Locks").
///
/// A thread that ends its whole process (`exit`, a fault: [`end`]) takes one it never drops,
/// so it stays at [`KERNEL_PRIORITY`] until it has ended.
///
/// A kill meanwhile raises it too, for good ([`kill`]): it stays at [`KERNEL_PRIORITY`] when
/// the ceiling is dropped. A [`set_priority`] meanwhile is recorded and applies when it is
/// dropped. Not nested: a thread already raised gets a [`Ceiling`] that does nothing (a job's
/// kill raises once for all the processes it kills, and no thread holds two address-space
/// locks). A kernel thread, at [`KERNEL_PRIORITY`]
/// already, stays there.
pub fn raise_ceiling() -> Ceiling {
    let _irq = IrqOff::new();
    let t = me();
    let mut s = t.sched.lock();
    if t.idle || s.ceiling.is_some() {
        return Ceiling {
            raised: false,
            _not_send: PhantomData,
        };
    }
    s.ceiling = Some(s.priority);
    if s.priority < KERNEL_PRIORITY {
        relevel(t, &mut s, KERNEL_PRIORITY, percpu::current());
    }
    Ceiling {
        raised: true,
        _not_send: PhantomData,
    }
}

/// The calling thread's raise by [`raise_ceiling`]: dropping it puts the thread back at the
/// level it had (or was given meanwhile), unless it was killed; if a thread queued on its
/// core then outranks it, it gives up the CPU. Not `Send`: it belongs to the thread that
/// raised itself. Drop it after the lock it covers is released.
pub struct Ceiling {
    raised: bool,
    _not_send: PhantomData<*mut ()>,
}

impl Drop for Ceiling {
    fn drop(&mut self) {
        if !self.raised {
            return;
        }
        let _irq = IrqOff::new();
        let t = me();
        let level = {
            let mut s = t.sched.lock();
            let back_to = s
                .ceiling
                .take()
                .expect("sched: a raised thread has its level");
            if s.kill {
                // Killed while raised: it keeps the kernel level until it ends.
                return;
            }
            if back_to != s.priority {
                relevel(t, &mut s, back_to, percpu::current());
            }
            back_to
        };
        if queue(percpu::current())
            .highest()
            .is_some_and(|h| h > level)
        {
            schedule(Switch::Yield);
        }
    }
}

/// Thread `t`'s level.
pub fn priority(t: &Thread) -> u8 {
    t.sched.lock().priority
}

/// The calling thread's level.
pub fn current_priority() -> u8 {
    let _irq = IrqOff::new();
    priority(me())
}

/// Creates a kernel thread running `entry` at [`KERNEL_PRIORITY`] and places it like any new
/// thread ([`place`]). Returning from `entry` is `exit(0)`. The thread stays registered until
/// someone [`join`]s it. `None` if there is no memory for its stack.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn spawn_kernel(entry: fn(), name: &'static str) -> Option<ThreadId> {
    let t = new_kernel_thread(entry, name)?;
    Some(enqueue_new(t, Placing::New))
}

/// [`spawn_kernel`], but queued on core `cpu` (ktest builds): where it starts, not where it
/// stays (no affinity). A core that is idle runs it at once, and no other core steals it from
/// there (stealing takes only from busy cores); once it runs it moves like any other thread,
/// only when it is queued again (woken, preempted for its own level) and another core takes
/// it.
#[cfg(any(feature = "ktest", arm_boot_check))]
pub fn spawn_kernel_on(cpu: u32, entry: fn(), name: &'static str) -> Option<ThreadId> {
    assert!(cpu < smp::cores(), "sched: core {cpu} is not up");
    let t = new_kernel_thread(entry, name)?;
    Some(enqueue_new(t, Placing::On(cpu)))
}

/// A new kernel thread running `entry` at [`KERNEL_PRIORITY`], not yet started.
fn new_kernel_thread(entry: fn(), name: &'static str) -> Option<Arc<Thread>> {
    Thread::new(name, thread_start, entry as usize, KERNEL_PRIORITY)
}

/// Gives thread `t` its own reference and adds it to the registry.
fn register(t: &Arc<Thread>) {
    t.sched.lock().own = Some(t.clone());
    let old = THREADS.lock().insert(t.id, Arc::downgrade(t));
    assert!(old.is_none(), "sched: thread {} registered twice", t.id);
}

/// Registers the new thread `t` and makes it ready ([`place`]).
fn enqueue_new(t: Arc<Thread>, why: Placing) -> ThreadId {
    register(&t);
    place(&t, &mut t.sched.lock(), why);
    t.id
}

/// Where a new user thread enters ring 3, and its arguments (in `rdi`, `rsi` and `rdx`).
struct UserEntry {
    rip: u64,
    rsp: u64,
    args: [u64; 3],
}

/// A user thread that has been made but not started: everything it needs is allocated and
/// charged, so [`start`] cannot fail. Dropping it frees it all again, the kernel stack
/// included, so it is dropped with interrupts on and no `IrqSpinLock` held (see `Thread`'s
/// `Drop`).
pub struct UserThread {
    thread: Option<Arc<Thread>>,
    /// Its `Box<UserEntry>`, leaked into its initial stack; taken back by the thread itself
    /// once it runs, or by `drop` if it never does.
    entry: *mut UserEntry,
    /// Its entry for its process's list of live threads, allocated with it (one element):
    /// linked by `Process::start_thread` without allocating.
    live_entry: LinkedList<Weak<Thread>>,
}

// SAFETY: `entry` is only dereferenced by whoever ends up owning it: the thread once started,
// or the `UserThread` dropped unstarted.
unsafe impl Send for UserThread {}

impl UserThread {
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn id(&self) -> ThreadId {
        self.thread().id
    }

    /// The thread, not started yet.
    pub fn thread(&self) -> &Arc<Thread> {
        self.thread.as_ref().expect("an unstarted thread")
    }

    /// Its entry for its process's list of live threads, to link as it starts.
    pub fn take_live_entry(&mut self) -> LinkedList<Weak<Thread>> {
        core::mem::take(&mut self.live_entry)
    }

    /// Whether it was killed before it starts ([`UserThread::kill_before_start`]).
    pub fn killed(&self) -> bool {
        self.thread().sched.lock().kill
    }

    /// Marks it killed before it starts: once started, it ends as
    /// `Killed { vector: KILL_BY_MANAGE }` without entering ring 3 ([`user_thread_start`]),
    /// at [`KERNEL_PRIORITY`] like any killed thread (see [`kill`]).
    pub fn kill_before_start(&mut self) {
        let mut s = self.thread().sched.lock();
        s.kill = true;
        s.priority = KERNEL_PRIORITY;
    }
}

impl Drop for UserThread {
    /// Frees the stack and releases the live charges here, whoever else holds the thread (a
    /// handle to it may have been made: its object outlives this, as a thread that never ran).
    fn drop(&mut self) {
        let Some(t) = self.thread.take() else {
            return;
        };
        // SAFETY: it never started (`start` takes `thread`), so no core runs or will run it,
        // and this is the one place an unstarted thread's stack is taken.
        let (stack, charge) = unsafe { t.take_stack() };
        kstack::free(stack);
        drop(charge);
        // SAFETY: `entry` came from `Box::into_raw` in `new_user_thread`, and the thread never
        // ran, so nothing else took it back.
        drop(unsafe { Box::from_raw(self.entry) });
        drop(t);
    }
}

/// Makes a thread that will run in `process` at `priority` (at most 31), entering ring 3 at
/// `rip` with stack pointer `rsp`, `args` in `rdi`, `rsi` and `rdx` (every other
/// general-purpose register 0), FS and GS base 0 and the default FPU state, without
/// starting it. Everything is charged to the process's job before it is allocated: a
/// unit of `Threads`, the kernel stack's frames and its share of the thread table (until it is
/// reaped), and a charging scope of [`user_thread_headroom`] in which its heap objects are
/// allocated for the job (held until each is freed). `None` if there is no memory or no room
/// in the job.
///
/// The kernel's own page tables for the kernel-stack window are not charged: they are shared,
/// never freed, and bounded by the number of stacks in use at once.
pub fn new_user_thread(
    process: Arc<Process>,
    rip: u64,
    rsp: u64,
    args: [u64; 3],
    priority: u8,
) -> Option<UserThread> {
    assert!(
        u64::from(priority) <= sumi_abi::PRIORITY_MAX,
        "sched: user priority {priority}"
    );
    let job = process.job.clone();
    let live = [
        Job::charge(&job, ChargeKind::Threads, 1).ok()?,
        Job::charge(&job, ChargeKind::Frames, KSTACK_FRAMES).ok()?,
        Job::charge(&job, ChargeKind::KernelBytes, THREAD_TABLE_SHARE).ok()?,
    ];
    heap::charging(&job, user_thread_headroom(), move || {
        let context = UserContext::new()?;
        let entry = Box::into_raw(Box::new(UserEntry { rip, rsp, args }));
        let parts = UserParts {
            process,
            live,
            context,
        };
        let Some(thread) = Thread::new_user(user_thread_start, entry as usize, priority, parts)
        else {
            // SAFETY: `entry` came from `Box::into_raw` just above and no thread will run it.
            drop(unsafe { Box::from_raw(entry) });
            return None;
        };
        let mut live_entry = LinkedList::new();
        live_entry.push_back(Arc::downgrade(&thread));
        Some(UserThread {
            thread: Some(thread),
            entry,
            live_entry,
        })
    })
    .ok()
    .flatten()
}

/// Makes `t` ready ([`place`]). A `detached` thread is reaped by the reaper once it exits; any
/// other stays registered until someone [`join`]s it. Called by its process, under the lock of
/// its list of threads (`Process::start_thread`; see "Locks").
pub fn start(mut t: UserThread, detached: bool) -> ThreadId {
    let thread = t.thread.take().expect("an unstarted thread");
    thread.sched.lock().detached = detached;
    enqueue_new(thread, Placing::New)
}

/// Entry of every user thread (interrupts disabled, its process's address space active).
/// `entry` is the `Box<UserEntry>` leaked by [`new_user_thread`].
extern "C" fn user_thread_start(entry: usize) -> ! {
    finish_switch();
    // SAFETY: `new_user_thread` passes a pointer from `Box::into_raw`, and this runs once per
    // thread (which `start` consumed, so its `UserThread` will not free it).
    let UserEntry {
        rip,
        rsp,
        args: [rdi, rsi, rdx],
    } = *unsafe { Box::from_raw(entry as *mut UserEntry) };
    // Its job suspended: it does not enter ring 3 until it resumes (a process started in a
    // suspended job, or in a job made below one, does not run).
    stop_if_suspended();
    // Killed before it ever ran: it ends without entering ring 3.
    exit_if_killed();
    // SAFETY: interrupts are disabled and the GS base is the kernel's (we are in the kernel,
    // switched in by `schedule`), which also activated this thread's address space and set the
    // kernel stack top in the TSS and per-CPU data. `rip` and `rsp` are user addresses (below
    // `USER_TOP`: chosen by the loader, or checked by `thread_create`), so `iretq` faults, if
    // at all, in ring 3.
    unsafe { syscall::enter_user(rip, rsp, rdi, rsi, rdx) }
}

/// Sets the running user thread's FS base to `base`, a user address (below `USER_TOP`): kept
/// with the thread across switches and cores. `false` if the running thread is a kernel thread.
pub fn set_fs_base(base: u64) -> bool {
    let _irq = IrqOff::new();
    // SAFETY: the running thread itself, with interrupts off.
    unsafe { me().set_fs_base(base) }
}

/// Gives the CPU to the next ready thread of the caller's level or higher, if any; the caller
/// goes to the back of its level's queue.
pub fn yield_now() {
    let _irq = IrqOff::new();
    schedule(Switch::Yield);
}

/// Ends the calling thread with `code`, which its joiner receives as `Exited(code)`
/// (`thread_exit`, and the end of a kernel thread). A user thread's process ends with it only
/// if it was its last thread (see `Process::thread_ending`).
pub fn exit(code: i64) -> ! {
    end(ExitStatus::Exited(code), false)
}

/// Ends the calling user thread's whole process with `code` (`exit`): every other thread of it
/// is killed, and the process ends as `Exited(code)` unless it was ending already.
pub fn exit_process(code: i64) -> ! {
    end(ExitStatus::Exited(code), true)
}

/// Ends the calling thread, killed for exception `vector`; its joiner receives
/// `Killed { vector }`. For a user thread (a fault in ring 3) the whole process ends: every
/// other thread of it is killed, and the process ends as `Killed { vector }` unless it was
/// ending already.
pub fn exit_killed(vector: u32) -> ! {
    end(ExitStatus::Killed { vector }, true)
}

/// Ends the calling thread with `status`; for a user thread, its process first takes it off
/// its list of live threads, and ends too if `whole` (or it was its last live thread). No
/// reference may be live on its stack: nothing there is ever dropped.
fn end(status: ExitStatus, whole: bool) -> ! {
    interrupts::disable();
    let me = me();
    assert!(!me.idle, "the idle thread cannot exit");
    if whole && let Some(process) = &me.process {
        // Raised for good first, as a killed thread is: a ceiling it never drops, so it runs
        // at the kernel level until it has ended, its siblings' kill included, and no user
        // thread of any level keeps it from either. A `set_priority` meanwhile only records a
        // level it never goes back to, and `begin_ending`'s own ceiling does nothing.
        core::mem::forget(raise_ceiling());
        // Its process begins to end, and its other threads are killed, a batch per hold of
        // the list's lock with interrupts on between (invariant L7). Safe from a fault's trap
        // too: this thread holds nothing and runs on its own kernel stack (a fault in ring 3
        // never uses an IST stack), and nothing here returns to ring 3.
        interrupts::enable();
        process.begin_ending(status, me);
        interrupts::disable();
    }
    if let Some(process) = &me.process {
        process.thread_ending(me, status, whole);
    }
    // Exiting from inside a wait: its nodes are on this stack, which the reaper frees, so
    // they leave their lists now.
    let WaitState { linked, timer, .. } = {
        let mut s = me.sched.lock();
        s.exiting = Some(status);
        // A raise it never drops (`whole`, above) leaves the level it had: it never goes back
        // to it (an exiting thread's level is not changed again), so the record goes now.
        s.ceiling = None;
        core::mem::take(&mut s.wait)
    };
    // A node is queued only while its thread is blocked, and leaves before `block_on` returns.
    assert!(
        timer.is_none(),
        "sched: thread {} exited with its timer node queued",
        me.id
    );
    if let Some(linked) = linked {
        // SAFETY: recorded by `block_on`, which linked these nodes and has not unlinked them;
        // they are on this stack, still in place, and their lists are alive (see `block_on`).
        unsafe { wait::unlink(linked) };
    }
    schedule(Switch::Block);
    unreachable!("an exited thread was switched back in")
}

/// Blocks until thread `id` (not a detached one) has exited, reaps it (see the module docs)
/// and returns how it ended. A thread can be joined once, by one thread. Only kernel threads
/// join, and they are never killed: a killed caller panics (its waits would return at once,
/// forever).
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn join(id: ThreadId) -> ExitStatus {
    let me = me();
    assert_ne!(id, me.id, "join: a thread cannot join itself");
    let target = lookup(id).unwrap_or_else(|| panic!("join: no thread {id}"));
    assert!(!target.idle, "join: the idle thread never exits");
    loop {
        let exited = || {
            let mut s = target.sched.lock();
            assert!(!s.detached, "join: thread {id} is detached");
            if let ThreadState::Exited(_) = s.state {
                return Some(());
            }
            match &s.joiner {
                Some(other) if other.id != me.id => panic!(
                    "join: thread {id} ({}) is already joined by {}",
                    target.name, other.id
                ),
                Some(_) => {}
                None => s.joiner = Some(me.arc()),
            }
            None
        };
        // Woken through `wake_waiter` by `finish_switch` once the target has exited.
        match block_on(&[], None, exited) {
            Wake::Ready(()) => return reap(target),
            Wake::Killed => panic!("join: thread {} was killed while joining", me.id),
            Wake::TimedOut | Wake::Woken => {}
        }
    }
}

/// Number of threads not yet reaped (including idle threads and exited, unjoined ones).
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn live_threads() -> usize {
    THREADS.lock().len()
}

/// How many registered (not yet reaped) threads run in `process` (ktest builds).
#[cfg(feature = "ktest")]
pub fn registered_in(process: &Process) -> usize {
    // Dropped after the registry's lock: one of them may be the last reference.
    let threads: alloc::vec::Vec<Arc<Thread>> =
        THREADS.lock().values().filter_map(Weak::upgrade).collect();
    threads
        .iter()
        .filter(|t| t.process.as_deref().is_some_and(|p| ptr::eq(p, process)))
        .count()
}

/// The state of thread `id`, or `None` once it has been reaped.
#[cfg(feature = "ktest")]
pub fn thread_state(id: ThreadId) -> Option<ThreadState> {
    let t = lookup(id)?;
    let state = t.sched.lock().state;
    Some(state)
}

/// Marks whether the running thread is in a system call body (ktest builds), for
/// [`syscall_preemptions`].
#[cfg(feature = "ktest")]
pub fn set_in_syscall(in_syscall: bool) {
    me().in_syscall.store(in_syscall, Ordering::Relaxed);
}

/// How many times the timer has preempted thread `id` in a system call body; `None` once it
/// has been reaped.
#[cfg(feature = "ktest")]
pub fn syscall_preemptions(id: ThreadId) -> Option<u32> {
    Some(lookup(id)?.syscall_preemptions.load(Ordering::Relaxed))
}

/// Blocks the calling thread for at least `nanos` (ktest builds). Unlike yielding, this lets
/// threads of lower levels run meanwhile.
#[cfg(any(feature = "ktest", arm_boot_check))]
pub fn sleep(nanos: u64) {
    let deadline = time::nanos_since_boot().saturating_add(nanos);
    while let Wake::Woken = block_on(&[], Some(deadline), || None::<()>) {}
}

/// Sleeps until thread `id` has exited (at most `ns`, else panics), then joins it (ktest
/// builds).
#[cfg(feature = "ktest")]
pub fn join_within(id: ThreadId, ns: u64) -> ExitStatus {
    let start = time::nanos_since_boot();
    while !matches!(thread_state(id), Some(ThreadState::Exited(_))) {
        assert!(
            time::nanos_since_boot().saturating_sub(start) < ns,
            "thread {id} did not exit within {} ms",
            ns / 1_000_000
        );
        sleep(1_000_000);
    }
    join(id)
}

/// The core thread `id` runs on, if it is running (ktest builds).
#[cfg(feature = "ktest")]
pub fn running_on(id: ThreadId) -> Option<u32> {
    let t = lookup(id)?;
    let on = {
        let s = t.sched.lock();
        (s.state == ThreadState::Running).then_some(s.last_cpu)
    };
    drop(t);
    on
}

/// The core thread `id` last ran on, or is queued on while Ready (ktest builds).
#[cfg(feature = "ktest")]
pub fn last_cpu(id: ThreadId) -> Option<u32> {
    let t = lookup(id)?;
    let last = t.sched.lock().last_cpu;
    drop(t);
    Some(last)
}

/// The cores thread `id` has been switched in on, by bit (ktest builds).
#[cfg(feature = "ktest")]
pub fn ran_on(id: ThreadId) -> Option<u64> {
    Some(lookup(id)?.ran_on.load(Ordering::Relaxed))
}

/// The running core's index, read with interrupts off (ktest builds): "this core" only while
/// nothing can move the thread.
#[cfg(feature = "ktest")]
pub fn this_core() -> u32 {
    interrupts::without_interrupts(percpu::index)
}

/// Kernel threads keeping every core but one busy at [`KERNEL_PRIORITY`] (ktest builds), so
/// that a test's threads all run on the one left, in an order only that core's scheduling
/// decides: the busy cores never go idle, so they never steal, and nothing outranks their
/// threads, so the tick check takes nothing either. The test thread and its threads stay on
/// their core because nothing ever moves them (no affinity: no core is ever idle to take them,
/// and none runs a lower level). Made by [`occupy_other_cores`]; the threads stop and are
/// joined when it is dropped.
#[cfg(feature = "ktest")]
pub struct Occupied {
    core: u32,
    threads: alloc::vec::Vec<ThreadId>,
}

/// The occupiers stop once set (and after [`OCCUPY_MAX_NS`] anyway).
#[cfg(feature = "ktest")]
static OCCUPY_STOP: AtomicBool = AtomicBool::new(false);
/// The next occupier's slot in [`OCCUPY_ON`].
#[cfg(feature = "ktest")]
static OCCUPY_NEXT: AtomicU32 = AtomicU32::new(0);
/// The core each occupier last saw itself on (`u32::MAX`: not yet).
#[cfg(feature = "ktest")]
static OCCUPY_ON: [AtomicU32; percpu::MAX_CPUS] =
    [const { AtomicU32::new(u32::MAX) }; percpu::MAX_CPUS];
/// The longest an occupier spins.
#[cfg(feature = "ktest")]
const OCCUPY_MAX_NS: u64 = 60_000_000_000;

/// An occupier: spins, recording its core, until told to stop.
#[cfg(feature = "ktest")]
fn occupier() {
    let slot = OCCUPY_NEXT.fetch_add(1, Ordering::SeqCst) as usize;
    let start = time::nanos_since_boot();
    while !OCCUPY_STOP.load(Ordering::SeqCst)
        && time::nanos_since_boot().saturating_sub(start) < OCCUPY_MAX_NS
    {
        OCCUPY_ON[slot].store(this_core(), Ordering::SeqCst);
        core::hint::spin_loop();
    }
}

/// Occupies every core but the running one (see [`Occupied`]); returns once each of them runs
/// an occupier. Not reentrant.
#[cfg(feature = "ktest")]
pub fn occupy_other_cores() -> Occupied {
    let core = this_core();
    OCCUPY_STOP.store(false, Ordering::SeqCst);
    OCCUPY_NEXT.store(0, Ordering::SeqCst);
    for on in &OCCUPY_ON {
        on.store(u32::MAX, Ordering::SeqCst);
    }
    let others: alloc::vec::Vec<u32> = (0..smp::cores()).filter(|&c| c != core).collect();
    let wanted = others.iter().fold(0u64, |m, &c| m | 1 << c);
    // Queued on idle cores, which run them at once.
    let threads: alloc::vec::Vec<ThreadId> = others
        .iter()
        .map(|&c| spawn_kernel_on(c, occupier, "occupier").expect("a thread"))
        .collect();
    // Spinning, not sleeping: this core stays busy, so it never takes an occupier itself.
    let start = time::nanos_since_boot();
    loop {
        let seen = OCCUPY_ON[..others.len()]
            .iter()
            .map(|on| on.load(Ordering::SeqCst))
            .filter(|&c| c != u32::MAX)
            .fold(0u64, |m, c| m | 1 << c);
        if seen == wanted {
            break;
        }
        assert!(
            time::nanos_since_boot().saturating_sub(start) < 10_000_000_000,
            "the occupiers did not spread over the other cores (on {})",
            smp::display_cores(seen)
        );
        core::hint::spin_loop();
    }
    assert_eq!(this_core(), core, "the occupying thread moved");
    Occupied { core, threads }
}

#[cfg(feature = "ktest")]
impl Occupied {
    /// The core left free: the one the occupying thread ran on.
    pub fn core(&self) -> u32 {
        self.core
    }
}

#[cfg(feature = "ktest")]
impl Drop for Occupied {
    fn drop(&mut self) {
        OCCUPY_STOP.store(true, Ordering::SeqCst);
        for &id in &self.threads {
            assert_eq!(join_within(id, 10_000_000_000), ExitStatus::Exited(0));
        }
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::hint::black_box;
    use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

    use super::*;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::sync::IrqSpinLock;
    use crate::time;

    static LOG: IrqSpinLock<Vec<u8>> = IrqSpinLock::new(Vec::new());
    const ROUNDS: usize = 4;

    /// The list whose next waiter `after_link` holds just after it linked (null: none).
    static LINK_HOLD: AtomicPtr<WaiterList> = AtomicPtr::new(ptr::null_mut());
    /// Set while a waiter is held there; cleared to let it go.
    static LINK_HELD: AtomicBool = AtomicBool::new(false);

    /// Called by `wait_on` just after it linked the waiter's nodes: holds the first waiter on
    /// the `LINK_HOLD` list there (spinning, interrupts off) until the test lets it go, at most
    /// 10 s.
    pub(super) fn after_link(lists: &[&WaiterList]) {
        let target = LINK_HOLD.load(Ordering::SeqCst);
        if target.is_null() || !lists.iter().any(|l| ptr::eq(*l, target)) {
            return;
        }
        // SeqCst throughout: the test reads `LINK_HELD` and then wakes the list; once set,
        // this node is on the list.
        if LINK_HOLD
            .compare_exchange(target, ptr::null_mut(), Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        LINK_HELD.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        while LINK_HELD.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 10_000_000_000,
                "sched: a waiter held after linking was never let go"
            );
            core::hint::spin_loop();
        }
    }

    static RACE_LIST: WaiterList = WaiterList::new();
    /// What the race waiter waits for: 2.
    static RACE_STATE: AtomicU32 = AtomicU32::new(0);
    /// How its wait ended: 1 its change seen, 2 not (a kill, or its deadline with no change).
    static RACE_RESULT: AtomicU32 = AtomicU32::new(0);

    fn race_waiter() {
        // Far past the test's own bound on reaching the link (10 s), so that only a lost
        // wakeup reaches it.
        let deadline = time::nanos_since_boot() + 30_000_000_000;
        loop {
            let ready = || (RACE_STATE.load(Ordering::SeqCst) == 2).then_some(());
            match block_on(&[&RACE_LIST], Some(deadline), ready) {
                Wake::Ready(()) => break RACE_RESULT.store(1, Ordering::SeqCst),
                Wake::Woken => continue,
                Wake::TimedOut | Wake::Killed => break RACE_RESULT.store(2, Ordering::SeqCst),
            }
        }
    }

    /// Of [`stay_sleeper`]'s sleeps, how many ended on the core the sleep began on.
    static STAYED: AtomicU32 = AtomicU32::new(0);
    const STAY_SLEEPS: u32 = 20;

    /// Sleeps 1 ms [`STAY_SLEEPS`] times, counting in [`STAYED`] the sleeps it woke from on the
    /// core it slept on.
    fn stay_sleeper() {
        for _ in 0..STAY_SLEEPS {
            let before = interrupts::without_interrupts(percpu::index);
            sleep(1_000_000);
            if interrupts::without_interrupts(percpu::index) == before {
                STAYED.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    ktest!(deadline_wake_stays_on_its_core, {
        // A thread whose sleep ends is woken by its core's deferred-work thread, which runs at
        // the thread's level or above while it wakes it. The woken thread still goes back to
        // the core it slept on (nothing else runs there), not to an idle core: the deferred-work
        // thread blocks again once it has drained its queues. The other cores are idle
        // meanwhile (this thread waits in `join`). Before that rule every sleep moved (0 of 20);
        // with it, 15 to 20 of 20 stay in 200 runs (an idle core's tick may still steal the
        // thread while the deferred-work thread drains its queues), so half is the bar.
        assert!(smp::cores() >= 2, "needs two cores");
        STAYED.store(0, Ordering::SeqCst);
        let here = interrupts::without_interrupts(percpu::index);
        let id = spawn_kernel_on((here + 1) % smp::cores(), stay_sleeper, "stay-sleeper")
            .expect("room for a thread");
        join(id);
        let stayed = STAYED.load(Ordering::SeqCst);
        crate::klog::kinfo!(tag: "sched", "{stayed} of {STAY_SLEEPS} sleeps woke on the core they slept on");
        assert!(
            stayed >= STAY_SLEEPS / 2,
            "only {stayed} of {STAY_SLEEPS} sleeps woke on the core they slept on"
        );
    });

    ktest!(wake_between_link_and_record, {
        // A wake that takes a waiter's node off its list just after the waiter linked it must
        // still reach the waiter. The waiter is held on another core right after its link; a
        // change it does not want is made and the list woken, which takes the node off. Let
        // go, the waiter checks, finds nothing it wants and blocks; then the change it wants
        // is made and the list woken again. If the first wake was lost (the thread had no
        // wait record yet), the waiter blocked with no node on the list, the second wake does
        // not find it, and only its deadline ends the wait: which the waiter's ktest-only
        // `deadline_woken_at` records, so no timing tells the two apart.
        assert!(smp::cores() >= 2, "needs two cores");
        RACE_STATE.store(0, Ordering::SeqCst);
        RACE_RESULT.store(0, Ordering::SeqCst);
        LINK_HELD.store(false, Ordering::SeqCst);
        LINK_HOLD.store(ptr::from_ref(&RACE_LIST).cast_mut(), Ordering::SeqCst);
        let here = interrupts::without_interrupts(percpu::index);
        let id = spawn_kernel_on((here + 1) % smp::cores(), race_waiter, "link-race")
            .expect("room for a thread");
        let waiter = lookup(id).expect("the waiter is registered");
        let start = time::nanos_since_boot();
        while !LINK_HELD.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 10_000_000_000,
                "the waiter never linked"
            );
            yield_now();
        }
        RACE_STATE.store(1, Ordering::SeqCst);
        RACE_LIST.wake_all();
        assert_eq!(
            RACE_LIST.linked_count(),
            0,
            "the wake took the node off between the link and the record"
        );
        LINK_HELD.store(false, Ordering::SeqCst);
        assert!(
            crate::object::wait::tests::until_blocked(id),
            "the waiter ended before its change"
        );
        RACE_STATE.store(2, Ordering::SeqCst);
        RACE_LIST.wake_all();
        join(id);
        // Its deadline also ends in a last check that sees the change, so the result alone
        // cannot tell a wake from the deadline; `wake_deadline` records the latter.
        assert_eq!(RACE_RESULT.load(Ordering::SeqCst), 1, "the waiter gave up");
        let at = waiter.deadline_woken_at.load(Ordering::SeqCst);
        assert_eq!(
            at, 0,
            "the waiter was woken by its deadline (at tick {at}), not by the wake: a lost wakeup"
        );
    });

    fn append_a() {
        for _ in 0..ROUNDS {
            LOG.lock().push(b'A');
            yield_now();
        }
    }

    fn append_b() {
        for _ in 0..ROUNDS {
            LOG.lock().push(b'B');
            yield_now();
        }
    }

    ktest!(yield_interleaves, {
        // Both threads run on this core (the others are kept busy), and only `yield_now`
        // switches between them: timer preemption between an append and the following yield
        // would let the other thread append twice in a row, so this core's tick hook is paused.
        // That makes the order deterministic.
        let occupied = occupy_other_cores();
        let paused = time::pause_tick_hook_here();
        assert_eq!(paused.core(), occupied.core());
        LOG.lock().clear();
        let here = occupied.core();
        let a = spawn_kernel_on(here, append_a, "append-a").expect("a thread");
        let b = spawn_kernel_on(here, append_b, "append-b").expect("a thread");
        assert_eq!(join(a), ExitStatus::Exited(0));
        assert_eq!(join(b), ExitStatus::Exited(0));
        drop(paused);
        drop(occupied);
        assert_eq!(LOG.lock().as_slice(), b"ABABABAB");
    });

    static STOP: AtomicBool = AtomicBool::new(false);
    static COUNT: AtomicU64 = AtomicU64::new(0);

    fn hog() {
        while !STOP.load(Ordering::Relaxed) {
            core::hint::spin_loop();
        }
    }

    fn counter() {
        for _ in 0..1000 {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }

    ktest!(preemption_without_yield, {
        STOP.store(false, Ordering::Relaxed);
        COUNT.store(0, Ordering::Relaxed);
        // Both on this core (the others are kept busy). `hog` is queued first and never
        // yields: `counter` (and this thread, to set STOP) only run if the timer preempts it.
        let occupied = occupy_other_cores();
        let h = spawn_kernel_on(occupied.core(), hog, "hog").expect("a thread");
        let c = spawn_kernel_on(occupied.core(), counter, "counter").expect("a thread");
        assert_eq!(join(c), ExitStatus::Exited(0));
        assert_eq!(COUNT.load(Ordering::Relaxed), 1000);
        STOP.store(true, Ordering::Relaxed);
        assert_eq!(join(h), ExitStatus::Exited(0));
        drop(occupied);
    });

    fn exit_42() {
        exit(42);
    }

    ktest!(join_returns_exit_code, {
        let t = spawn_kernel(exit_42, "exit-42").expect("a thread");
        assert_eq!(join(t), ExitStatus::Exited(42));
    });

    fn nothing() {}

    fn spawn_and_join(n: usize) {
        let before = live_threads();
        let ids: Vec<ThreadId> = (0..n)
            .map(|_| spawn_kernel(nothing, "nothing").expect("a thread"))
            .collect();
        assert_eq!(live_threads(), before + n);
        for id in ids {
            assert_eq!(join(id), ExitStatus::Exited(0));
        }
        assert_eq!(live_threads(), before);
    }

    ktest!(exited_threads_are_reaped, {
        // Warm up: new kernel stack slots may need page tables, which stay; the slots (and so
        // their tables) are reused afterwards.
        spawn_and_join(100);
        let frames = pmm::free_frames();
        spawn_and_join(100);
        // `join` freed every kernel stack.
        assert_eq!(pmm::free_frames(), frames);
    });

    /// Lines each chatty thread has logged: `[a, b]`.
    static CHATTY_LINES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    /// The cores each chatty thread logged from, by bit.
    static CHATTY_CORES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    /// Logs at least 200 lines as chatty thread `me` (0 or 1), and goes on until the other
    /// one has logged a line too (bounded by a deadline), so that the two interleave even if
    /// one would finish its 200 lines before the other starts.
    fn chatty(me: usize) {
        let deadline = time::nanos_since_boot() + 10_000_000_000;
        let name = ["a", "b"][me];
        let mut i = 0;
        while i < 200
            || (CHATTY_LINES[1 - me].load(Ordering::SeqCst) == 0
                && time::nanos_since_boot() < deadline)
        {
            kinfo!(tag: "chatty", "{name} line {i}");
            CHATTY_LINES[me].fetch_add(1, Ordering::SeqCst);
            CHATTY_CORES[me].fetch_or(1 << this_core(), Ordering::SeqCst);
            i += 1;
        }
    }

    ktest!(logging_under_preemption, {
        // Both threads hold the log lock (interrupts off) for each line, on two cores at once
        // (each new thread goes to an idle core), and get preempted between lines; a tick, or
        // the other core, while the lock is held must not deadlock.
        for n in CHATTY_LINES.iter().chain(&CHATTY_CORES) {
            n.store(0, Ordering::SeqCst);
        }
        let start = time::nanos_since_boot();
        let log = crate::klog::capture(|| {
            let a = spawn_kernel(|| chatty(0), "chatty-a").expect("a thread");
            let b = spawn_kernel(|| chatty(1), "chatty-b").expect("a thread");
            assert_eq!(join(a), ExitStatus::Exited(0));
            assert_eq!(join(b), ExitStatus::Exited(0));
        });
        let secs = time::nanos_since_boot().saturating_sub(start) / 1_000_000_000;
        assert!(secs < 30, "logging took {secs} s");
        // The threads interleaved: each logged a line after the other's first one.
        let lines: Vec<&str> = log.lines().filter(|l| l.starts_with("chatty ")).collect();
        let first = |who: &str| lines.iter().position(|l| l.starts_with(who));
        let last = |who: &str| lines.iter().rposition(|l| l.starts_with(who));
        let (a, b) = ("chatty a ", "chatty b ");
        assert!(
            first(a) < last(b) && first(b) < last(a),
            "the threads did not interleave"
        );
        // Across cores: each logged from a core the other never logged from (on one core, the
        // two would share it).
        let [ca, cb] = CHATTY_CORES.each_ref().map(|c| c.load(Ordering::SeqCst));
        if smp::cores() > 1 {
            assert!(
                ca & !cb != 0 && cb & !ca != 0,
                "the threads logged from cores {ca:#b} and {cb:#b}"
            );
        }
    });

    fn recurse(depth: u64) -> u64 {
        let mut frame = [0u8; 256];
        frame[0] = depth as u8;
        black_box(&mut frame);
        if black_box(depth) == u64::MAX {
            return 0;
        }
        // Using the result after the call prevents a tail call.
        recurse(depth + 1) + u64::from(black_box(&frame)[0])
    }

    fn overflow() {
        black_box(recurse(0));
    }

    /// The order the threads of `priority_runs_highest_first` ran in (1-based; 0: not yet).
    static NEXT_RUN: AtomicU64 = AtomicU64::new(1);
    static RAN_AS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    fn record_run(who: usize) {
        RAN_AS[who].store(NEXT_RUN.fetch_add(1, Ordering::SeqCst), Ordering::SeqCst);
    }

    ktest!(priority_runs_highest_first, {
        NEXT_RUN.store(1, Ordering::SeqCst);
        for r in &RAN_AS {
            r.store(0, Ordering::SeqCst);
        }
        // Both on this core (ruling S5): the others are kept busy at the kernel level, so none
        // goes idle to take A or B, and neither outranks what they run.
        let occupied = occupy_other_cores();
        let here = occupied.core();
        let (a, b) = {
            // Holds the CPU, so no tick runs A or B at the kernel level before they are lowered.
            let _irq = IrqOff::new();
            let a = spawn_kernel_on(here, || record_run(0), "prio-10").expect("a thread");
            let b = spawn_kernel_on(here, || record_run(1), "prio-20").expect("a thread");
            set_priority(&lookup(a).expect("A is registered"), 10);
            set_priority(&lookup(b).expect("B is registered"), 20);
            (a, b)
        };
        // This thread (kernel level) blocks; B, the higher, runs first.
        assert_eq!(join(a), ExitStatus::Exited(0));
        assert_eq!(join(b), ExitStatus::Exited(0));
        drop(occupied);
        let [a, b] = RAN_AS.each_ref().map(|r| r.load(Ordering::SeqCst));
        assert!(b != 0 && b < a, "B (20) ran as {b}, A (10) as {a}");
    });

    static ROUNDS_LOG: IrqSpinLock<Vec<u8>> = IrqSpinLock::new(Vec::new());

    /// Records `who`, then yields, three times.
    fn record_and_yield(who: u8) {
        for _ in 0..3 {
            ROUNDS_LOG.lock().push(who);
            yield_now();
        }
    }

    ktest!(same_level_round_robin, {
        // All three on this core (ruling S5, as in `priority_runs_highest_first`), and only
        // yields switch (as in `yield_interleaves`): a slice ending between a record and the
        // yield after it would let the next thread record twice in a row.
        let occupied = occupy_other_cores();
        let paused = time::pause_tick_hook_here();
        assert_eq!(paused.core(), occupied.core());
        let here = occupied.core();
        {
            let mut log = ROUNDS_LOG.lock();
            log.clear();
            log.reserve(9);
        }
        let ids = {
            let _irq = IrqOff::new();
            let ids = [
                spawn_kernel_on(here, || record_and_yield(b'a'), "rr-a"),
                spawn_kernel_on(here, || record_and_yield(b'b'), "rr-b"),
                spawn_kernel_on(here, || record_and_yield(b'c'), "rr-c"),
            ]
            .map(|id| id.expect("a thread"));
            for id in ids {
                set_priority(&lookup(id).expect("registered"), 16);
            }
            ids
        };
        // This thread (kernel level) blocks; the three take turns at level 16.
        for id in ids {
            assert_eq!(join(id), ExitStatus::Exited(0));
        }
        drop(paused);
        drop(occupied);
        assert_eq!(ROUNDS_LOG.lock().as_slice(), b"abcabcabc");
    });

    /// Of the sleeper's waits: the most ticks between the tick its deadline woke it in and
    /// the tick it ran in, and how many waits its deadline ended.
    static WORST_LATENESS: AtomicU64 = AtomicU64::new(0);
    static DEADLINE_WAKES: AtomicU64 = AtomicU64::new(0);
    const SLEEPS: u64 = 5;

    /// The running core and its tick count, read with interrupts off.
    fn core_ticks() -> (u32, u64) {
        interrupts::without_interrupts(|| {
            let cpu = percpu::current();
            (cpu.index(), cpu.ticks())
        })
    }

    /// Waits [`SLEEPS`] times for a deadline mid-slice of the thread running meanwhile on its
    /// core; records how late it ran after its deadline woke it, in that core's ticks.
    fn sleeper() {
        let period = 1_000_000_000 / u64::from(TIMER_HZ);
        let me = current();
        for _ in 0..SLEEPS {
            // Start just after a tick T of this core. Blocking resets the slice, so the
            // spinner's slices end at ticks T+2, T+4, ...; a deadline half a period after T+2
            // is first seen at T+3, mid-slice, where only a preemption for the higher level
            // runs this thread at once (without it, it would run at T+4).
            let (now, start) = (core_ticks(), time::nanos_since_boot());
            while core_ticks() == now
                && time::nanos_since_boot().saturating_sub(start) < 100_000_000
            {
                core::hint::spin_loop();
            }
            let deadline = time::nanos_since_boot() + 2 * period + period / 2;
            me.deadline_woken_at.store(0, Ordering::SeqCst);
            // Interrupts stay off from the wake-up to the tick count read here, so no later
            // tick can slip in between.
            let (ran_on, ran_at) = interrupts::without_interrupts(|| {
                let _ = block_on(&[], Some(deadline), || None::<()>);
                core_ticks()
            });
            let woken_at = me.deadline_woken_at.load(Ordering::SeqCst);
            if woken_at != 0 {
                // Woken by the tick of the core it blocked on, and run there (its core stays
                // busy, the others are occupied): the two tick counts are the same core's.
                let woken_on = me.deadline_woken_on.load(Ordering::SeqCst);
                assert_eq!(
                    ran_on, woken_on,
                    "woken on core {woken_on}, ran on {ran_on}"
                );
                DEADLINE_WAKES.fetch_add(1, Ordering::SeqCst);
                WORST_LATENESS.fetch_max(ran_at - woken_at, Ordering::SeqCst);
            }
        }
    }

    ktest!(kernel_level_preempts_user_level, {
        use alloc::vec;
        use sumi_abi::JobLimits;

        use crate::user::TEST_SPIN_ELF;
        use crate::user::identity::Identity;
        use crate::user::process;

        WORST_LATENESS.store(0, Ordering::SeqCst);
        DEADLINE_WAKES.store(0, Ordering::SeqCst);
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        // The spinner and the sleeper share this core: the others are kept busy, so the new
        // spinner comes here (as few ready threads as anywhere, and this core is looked at
        // first), and nothing moves either afterwards.
        let occupied = occupy_other_cores();
        // Runs at the default user level, and only a tick takes the CPU from it.
        let (_, spinner) = process::spawn(&job, TEST_SPIN_ELF, "spin", Identity::ROOT, vec![], b"")
            .expect("spin loads");
        let sleeper = spawn_kernel_on(occupied.core(), sleeper, "sleeper").expect("a thread");
        // This thread blocks: the spinner runs whenever the sleeper waits.
        assert_eq!(join(sleeper), ExitStatus::Exited(0));
        spinner.kill();
        assert_eq!(
            spinner.wait_exit(),
            ExitStatus::Killed {
                vector: KILL_BY_MANAGE
            }
        );
        drop(spinner);
        drop(occupied);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(DEADLINE_WAKES.load(Ordering::SeqCst), SLEEPS);
        let late = WORST_LATENESS.load(Ordering::SeqCst);
        assert_eq!(
            late, 0,
            "the kernel thread ran {late} ticks after the tick its deadline woke it in"
        );
    });

    /// The list `stolen_thread_keeps_deadline`'s waiter first waits on.
    static RF4_LIST: WaiterList = WaiterList::new();
    /// The waiter's two deadlines, the times it ran again after each wait, and the cores it
    /// blocked on and ran on: `[blocked 1, ran after 1, blocked 2, ran after 2]`.
    static RF4_DEADLINE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static RF4_RAN_AT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static RF4_CORE: [AtomicU32; 4] = [const { AtomicU32::new(u32::MAX) }; 4];
    /// The tick count of the core its second deadline woke it on, read as it ran again.
    static RF4_WOKEN_AT: AtomicU64 = AtomicU64::new(0);

    /// Waits on [`RF4_LIST`] with a deadline 50 ms ahead, then for a deadline 50 ms ahead
    /// alone, recording each wait (see the statics above). Each wait must end by a wakeup.
    fn rf4_waiter() {
        for wait in 0..2 {
            let deadline = time::nanos_since_boot() + 50_000_000;
            RF4_DEADLINE[wait].store(deadline, Ordering::SeqCst);
            let lists: &[&WaiterList] = if wait == 0 { &[&RF4_LIST] } else { &[] };
            // Interrupts stay off from reading the core to blocking on it, and from the
            // wake-up to reading the core it runs on: nothing moves the thread in between.
            let woke = interrupts::without_interrupts(|| {
                RF4_CORE[2 * wait].store(percpu::index(), Ordering::SeqCst);
                let woke = block_on(lists, Some(deadline), || None::<()>);
                RF4_CORE[2 * wait + 1].store(percpu::index(), Ordering::SeqCst);
                if wait == 1 {
                    RF4_WOKEN_AT.store(percpu::current().ticks(), Ordering::SeqCst);
                }
                woke
            });
            RF4_RAN_AT[wait].store(time::nanos_since_boot(), Ordering::SeqCst);
            assert!(matches!(woke, Wake::Woken), "wait {wait} did not block");
        }
    }

    ktest!(stolen_thread_keeps_deadline, {
        // Review Focus 4. The waiter W blocks on core V with a deadline; its list wakes it
        // early while V is busy and no core is idle, so it is queued on V; then this core (T)
        // goes idle and steals it. It blocks again on T with a new deadline, which T's tick
        // expires. Its first node must leave V's timer queue (the queue recorded in the node,
        // not the core it runs on then), and it must wake exactly once per wait.
        for x in RF4_DEADLINE.iter().chain(&RF4_RAN_AT) {
            x.store(0, Ordering::SeqCst);
        }
        for c in &RF4_CORE {
            c.store(u32::MAX, Ordering::SeqCst);
        }
        if smp::cores() < 2 {
            kinfo!(tag: "sched", "one core: nothing to steal from");
            return;
        }
        // Every other core runs an occupier at the kernel level; V is one of them, so W (at
        // the kernel level too) takes turns with it there.
        let occupied = occupy_other_cores();
        let here = occupied.core();
        let v = (here + 1) % smp::cores();
        let steals = STEALS.load(Ordering::SeqCst);
        let w = spawn_kernel_on(v, rf4_waiter, "rf4-waiter").expect("a thread");
        let t = lookup(w).expect("W is registered");
        // Spinning, not sleeping, until W blocks: an idle T would steal W from V's queue
        // before it ever ran there.
        let start = time::nanos_since_boot();
        while !(t.sched.lock().state == ThreadState::Blocked
            && RF4_CORE[0].load(Ordering::SeqCst) != u32::MAX)
        {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 10_000_000_000,
                "W did not block"
            );
            core::hint::spin_loop();
        }
        assert_eq!(RF4_CORE[0].load(Ordering::SeqCst), v, "W blocked on core V");
        // Below V's occupier: woken, it waits in V's queue rather than preempting it.
        set_priority(&t, 20);
        t.deadline_woken_at.store(0, Ordering::SeqCst);
        // About 10 ms in (40 ms before its deadline), its list wakes it, from this busy core.
        let d1 = RF4_DEADLINE[0].load(Ordering::SeqCst);
        while time::nanos_since_boot() < d1.saturating_sub(40_000_000) {
            core::hint::spin_loop();
        }
        interrupts::without_interrupts(|| {
            RF4_LIST.wake_all();
            let s = t.sched.lock();
            assert_eq!(
                (s.state, s.last_cpu),
                (ThreadState::Ready, v),
                "woken while no core is idle, W waits in V's queue"
            );
        });
        // This core goes idle (this thread joins) and steals W.
        assert_eq!(join_within(w, 10_000_000_000), ExitStatus::Exited(0));
        let cores = RF4_CORE.each_ref().map(|c| c.load(Ordering::SeqCst));
        let [ran1, ran2] = RF4_RAN_AT.each_ref().map(|r| r.load(Ordering::SeqCst));
        let d2 = RF4_DEADLINE[1].load(Ordering::SeqCst);
        assert_eq!(
            cores,
            [v, here, here, here],
            "W's cores: blocked, ran, blocked, ran"
        );
        assert!(
            STEALS.load(Ordering::SeqCst) > steals,
            "no thread was stolen"
        );
        assert!(
            ran1 < d1,
            "the first wait ended at {ran1}, after its deadline {d1}"
        );
        assert!(
            ran2 >= d2,
            "the second wait ended at {ran2}, before its deadline {d2}"
        );
        // Exactly once per wait: by its list, then by T's tick (not V's).
        assert_eq!(t.wakes.load(Ordering::SeqCst), 2, "W's wakeups");
        assert_eq!(t.deadline_woken_on.load(Ordering::SeqCst), here);
        assert_ne!(t.deadline_woken_at.load(Ordering::SeqCst), 0);
        assert!(
            t.deadline_woken_at.load(Ordering::SeqCst) <= RF4_WOKEN_AT.load(Ordering::SeqCst),
            "woken by a later tick than the one it ran after"
        );
        drop(t);
        // Both cores' timer queues end empty (this thread is running, so its own sleeps have
        // left T's; the occupiers never wait).
        for cpu in [v, here] {
            let cpu = percpu::get(cpu).expect("a core that is up");
            assert!(
                cpu.timer_queue().lock().is_empty(),
                "a node was left in core {}'s timer queue",
                cpu.index()
            );
        }
        drop(occupied);
    });

    /// The levels [`ceiling_killed`] saw: raised, then after its ceiling was dropped
    /// (`u32::MAX`: not yet).
    static CEILING_RAISED: AtomicU32 = AtomicU32::new(u32::MAX);
    static CEILING_AFTER: AtomicU32 = AtomicU32::new(u32::MAX);
    /// Set once the thread has been killed.
    static CEILING_GO: AtomicBool = AtomicBool::new(false);

    /// Lowers itself to 10, raises its ceiling, waits until it has been killed (at most 5 s),
    /// drops the ceiling and records its level.
    fn ceiling_killed() {
        let me = current();
        set_priority(&me, 10);
        let ceiling = raise_ceiling();
        CEILING_RAISED.store(u32::from(priority(&me)), Ordering::SeqCst);
        let start = time::nanos_since_boot();
        while !CEILING_GO.load(Ordering::SeqCst)
            && time::nanos_since_boot().saturating_sub(start) < 5_000_000_000
        {
            // Once killed, the sleep returns at once (no wait blocks a killed thread).
            sleep(1_000_000);
        }
        drop(ceiling);
        CEILING_AFTER.store(u32::from(priority(&me)), Ordering::SeqCst);
    }

    ktest!(ceiling_keeps_kill_and_set_priority, {
        // Ruling S21: a raised thread runs at the kernel's level; a `set_priority` meanwhile
        // takes effect once the ceiling is dropped, and a kill meanwhile keeps it raised.
        let me = current();
        set_priority(&me, 10);
        let ceiling = raise_ceiling();
        let raised = priority(&me);
        set_priority(&me, 20);
        let after_set = priority(&me);
        // Not nested: a second raise does nothing, and dropping it changes nothing.
        drop(raise_ceiling());
        let after_inner = priority(&me);
        drop(ceiling);
        let restored = priority(&me);
        set_priority(&me, KERNEL_PRIORITY);
        assert_eq!(raised, KERNEL_PRIORITY, "raised");
        assert_eq!(after_set, KERNEL_PRIORITY, "a set_priority while raised");
        assert_eq!(after_inner, KERNEL_PRIORITY, "a nested raise");
        assert_eq!(restored, 20, "the level set while raised, once dropped");
        assert!(me.sched.lock().ceiling.is_none());

        CEILING_RAISED.store(u32::MAX, Ordering::SeqCst);
        CEILING_AFTER.store(u32::MAX, Ordering::SeqCst);
        CEILING_GO.store(false, Ordering::SeqCst);
        let id = spawn_kernel(ceiling_killed, "ceiling-killed").expect("a thread");
        let start = time::nanos_since_boot();
        while CEILING_RAISED.load(Ordering::SeqCst) == u32::MAX {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 5_000_000_000,
                "the thread never raised itself"
            );
            sleep(1_000_000);
        }
        let t = lookup(id).expect("registered");
        kill(&t);
        // Killed while raised: kept at the kernel level, and not given a level to go back to.
        let killed_level = priority(&t);
        drop(t);
        CEILING_GO.store(true, Ordering::SeqCst);
        join_within(id, 10_000_000_000);
        assert_eq!(
            CEILING_RAISED.load(Ordering::SeqCst),
            u32::from(KERNEL_PRIORITY)
        );
        assert_eq!(killed_level, KERNEL_PRIORITY);
        assert_eq!(
            CEILING_AFTER.load(Ordering::SeqCst),
            u32::from(KERNEL_PRIORITY),
            "a thread killed while raised went back to its level"
        );
    });

    ktest!(set_priority_skips_an_exiting_thread, {
        // Minor 1 of the final review: a thread that has called `end` stays `Running` until
        // the next thread's `finish_switch` makes it `Exited`; a `set_priority` meanwhile must
        // not publish a level for it on its core. Modelled on the running test thread: marked
        // exiting (as `end` does) under its lock, then given a level, then unmarked.
        let me = current();
        let running = || {
            percpu::current()
                .core_sched()
                .running
                .load(Ordering::Relaxed)
        };
        // Interrupts stay off throughout, so no switch can find the mark and end this thread.
        let (before, running_before, level, running_after) = {
            let _irq = IrqOff::new();
            let before = priority(&me);
            let running_before = running();
            me.sched.lock().exiting = Some(ExitStatus::Exited(0));
            set_priority(&me, 3);
            let level = priority(&me);
            let running_after = running();
            me.sched.lock().exiting = None;
            (before, running_before, level, running_after)
        };
        drop(me);
        assert_eq!(level, before, "the level of an exiting thread changed");
        assert_eq!(
            running_after, running_before,
            "its core published a new level"
        );
    });

    /// The deadline of [`tick_sleeper`]'s wait.
    static TICK_DEADLINE: AtomicU64 = AtomicU64::new(0);

    /// Waits once for [`TICK_DEADLINE`]; exits 1 if its deadline woke it.
    fn tick_sleeper() {
        let deadline = TICK_DEADLINE.load(Ordering::SeqCst);
        let woke = block_on(&[], Some(deadline), || None::<()>);
        exit(i64::from(
            matches!(woke, Wake::Woken) && time::nanos_since_boot() >= deadline,
        ))
    }

    /// Calls the tick on this core, as its timer interrupt would (interrupts off; this core's
    /// tick hook is paused), and returns what its deadline check did: kicks, wakes, fires.
    fn traced_tick() -> [u64; 3] {
        // Each measured tick starts a fresh slice, so the tick never switches away.
        yield_now();
        interrupts::without_interrupts(|| {
            let here = percpu::index();
            let before = tick_trace::counts(here);
            tick();
            let after = tick_trace::counts(here);
            [0, 1, 2].map(|i| after[i] - before[i])
        })
    }

    ktest!(tick_only_kicks, {
        use sumi_abi::{JobLimits, SIG_SIGNALED};

        use crate::object::timer::Timer;
        use crate::object::wait::{self, Waitable};

        // On this core only: the others are kept busy (nothing moves the threads here, and no
        // core steals the deferred-work thread), and this core's tick hook is paused, so the
        // only ticks here are the ones this test calls.
        let occupied = occupy_other_cores();
        let here = occupied.core();
        let paused = time::pause_tick_hook_here();
        assert_eq!(paused.core(), here);
        // Nothing due: the tick neither kicks nor wakes nor fires.
        assert_eq!(
            traced_tick(),
            [0, 0, 0],
            "a tick with nothing due did something"
        );
        // A thread blocked here and a timer armed here, both due by now.
        let deadline = time::nanos_since_boot() + 50_000_000;
        TICK_DEADLINE.store(deadline, Ordering::SeqCst);
        let id = spawn_kernel_on(here, tick_sleeper, "tick-sleeper").expect("a thread");
        let start = time::nanos_since_boot();
        while thread_state(id) != Some(ThreadState::Blocked) {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 1_000_000_000,
                "the sleeper did not block"
            );
            yield_now();
        }
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        let timer =
            Timer::new(&job, &crate::object::timer::TimerCount::new()).expect("room for a timer");
        timer.set(deadline);
        assert_eq!(timer.queued_on(), Some(here), "armed on this core");
        while time::nanos_since_boot() <= deadline {
            core::hint::spin_loop();
        }
        // The tick that finds them due kicks the deferred-work thread, once, and does nothing
        // else: the thread is still blocked and the timer has not fired.
        let did = traced_tick();
        assert_eq!(
            did,
            [1, 0, 0],
            "a due tick did [kicks, wakes, fires] {did:?}"
        );
        assert_eq!(thread_state(id), Some(ThreadState::Blocked));
        assert_eq!(timer.signals(), 0, "the tick fired the timer");
        // The deferred-work thread (queued here) does it once this thread blocks.
        assert_eq!(join(id), ExitStatus::Exited(1), "its deadline woke it");
        let woke = wait::wait_one(
            &Waitable::Timer(timer.clone()),
            SIG_SIGNALED,
            Some(time::nanos_since_boot() + 2_000_000_000),
        );
        assert_eq!(woke, Ok(SIG_SIGNALED));
        // Nothing due again.
        assert_eq!(
            traced_tick(),
            [0, 0, 0],
            "a tick with nothing due did something"
        );
        drop(paused);
        drop(occupied);
        drop(timer);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(current_without_global_lock, {
        let id = current().id;
        let (me, process) = {
            // Interrupts are off while THREADS is held, so nothing on this core can release
            // it: a `current` or `current_process` that took it would spin here forever.
            let threads = THREADS.lock();
            assert!(THREADS.try_lock().is_none(), "THREADS is held");
            let found = (current(), current_process());
            drop(threads);
            found
        };
        assert_eq!(me.id, id);
        assert!(process.is_none(), "a kernel thread has no process");
    });

    #[cfg(target_arch = "aarch64")]
    ktest!(should_panic(expected = "kernel stack guard fault") kernel_stack_overflow, {
        let t=spawn_kernel(overflow,"overflow").expect("a thread");
        join(t);
    });

    #[cfg(target_arch = "x86_64")]
    ktest!(should_panic(expected = "double fault") kernel_stack_overflow, {
        // Running into the guard page faults (#PF); the CPU cannot push the #PF frame onto the
        // same stack and raises #DF, whose gate switches to IST1, so the handler panics.
        let t = spawn_kernel(overflow, "overflow").expect("a thread");
        join(t);
    });
}
