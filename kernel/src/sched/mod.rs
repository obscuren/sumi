//! Kernel threads and the preemptive priority scheduler.
//!
//! Every thread is an `Arc<Thread>` with its own guarded kernel stack (`mm::kstack`) and its
//! own small lock for its scheduling state. Each core has a [`RunQueue`] of ready threads in
//! its `PerCpu`, one FIFO per level, plus an idle thread that is never queued. A registry of
//! threads by id ([`THREADS`], weak references) serves lookups by id; switching, waking and
//! finding the current thread never take it.
//!
//! The bootstrap core starts the scheduler with [`init`]; every other core with [`init_ap`]
//! and [`run_ap`] (see `arch::x86_64::smp`), and then runs the same loop on its own queue. A
//! new or woken thread is queued on the core that makes it ready, so a kernel thread spawned on
//! another core (say, in a function `smp::call_on` runs there) runs there. (Placing threads on
//! other cores, and stealing, come later.)
//!
//! # Priorities
//!
//! User threads run at levels 0 (lowest) to 31; a process's first thread starts at
//! [`PRIORITY_DEFAULT`]. Every kernel thread (the reaper, `kmain`, kernel threads that tests
//! start) runs at [`KERNEL_PRIORITY`] (32), above every user level, so no user thread can
//! starve the kernel's own threads. The idle thread runs below every level.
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
//! [`finish_switch`], once the switch has saved everything (a Release store). A core about to
//! switch to a thread waits while its `on_cpu` is set (an Acquire load), a wait bounded by the
//! few instructions left of the other core's switch; a core stealing work skips such threads.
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
//! thread is reaped once it has `Exited`: its kernel stack is freed, it leaves the registry,
//! and for a user thread its process is told how it ended (`Process::ended`, which releases
//! everything the process held and then raises its `SIG_EXITED`). A joinable thread is reaped
//! by [`join`]; a detached one (every process started by `user::process::spawn`) by the reaper,
//! a kernel thread that [`init`] starts and that waits for detached threads to exit.
//!
//! # Killing
//!
//! [`kill_thread`] marks a user thread killed and wakes it if it is blocked in [`block_on`],
//! which never blocks a killed thread (it returns [`Wake::Killed`], and the system call
//! returns). The one wait a kill does not end is [`block_on_unkillable`], a kernel
//! `sync::Mutex` waiting for its turn: the kill only wakes it, it blocks again, and the system
//! call returns once it has had the lock. The thread ends with
//! `Killed { vector: KILL_BY_MANAGE }` at its next kernel exit or entry ([`exit_if_killed`]):
//! returning from a system call, or a timer interrupt in ring 3, so within one tick even if it
//! never makes a system call. It never ends from inside a system call body, where references
//! it holds on its stack would never be dropped.
//!
//! # Waiting
//!
//! [`block_on`] blocks the running thread on waiter lists (`object::wait`) until a check
//! passes, with an optional deadline: an absolute time in nanoseconds since boot
//! (`time::nanos_since_boot`, the clock `clock_get` returns). [`WaiterList::wake_all`] wakes
//! the threads on a list through [`wake_waiter`]. A thread that blocks with a deadline also
//! goes into its core's timer queue ([`timer`]), whose head [`tick`] checks; a thread woken
//! before its deadline takes itself out of that queue again. A thread that exits while linked
//! into lists is unlinked in [`end`], before its stack can be freed. The waiter and the waker
//! may be on different cores; a woken thread is queued on the waker's core.
//!
//! The kernel's sleeping lock (`sync::Mutex`, the address-space lock) blocks through
//! [`block_on_unkillable`]; every lock here spins (with interrupts off) and is held only for a
//! few steps.
//!
//! # Locks
//!
//! Order: waiter lists, then a core's timer queue, then a thread's own lock (`Thread::sched`),
//! then a core's run queue (and the reaper's queue). Never two threads' locks at once, never
//! two timer-queue locks, and never two run-queue locks (but by a core stealing, in core-index
//! order). The registry ([`THREADS`]) is taken alone. All are `IrqSpinLock`s, so a timer tick
//! can never interrupt a holder (on the same CPU) and deadlock against it. No last reference
//! to a thread is dropped under any of them.

mod runqueue;
mod thread;
mod timer;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use sumi_abi::KILL_BY_MANAGE;
use x86_64::instructions::interrupts;

use crate::arch::x86_64::apic::TIMER_HZ;
use crate::arch::x86_64::percpu::{self, PerCpu};
use crate::arch::x86_64::{context, gdt, syscall};
use crate::klog::kok;
use crate::mm::{kstack, vmm};
use crate::object::job::{ChargeKind, Job};
use crate::object::wait::{self, WaitNodes, WaiterList};
use crate::sync::{IrqOff, IrqSpinLock};
use crate::time;
use crate::user::process::Process;
pub use runqueue::{KERNEL_PRIORITY, RunQueue};
pub use thread::{ExitStatus, Thread, ThreadId, ThreadState};
use thread::{SchedState, WaitState};
pub use timer::TimerQueue;
use timer::{TimerNode, TimerRef};

/// Time slice in timer ticks (8 ms at 250 Hz).
pub const SLICE_TICKS: u32 = 2;

/// The level a process's first thread starts at.
pub const PRIORITY_DEFAULT: u8 = 16;

/// Kernel heap a user thread takes besides its kernel stack: the thread in its `Arc` and its
/// entry record, plus an estimate of its share of a [`THREADS`] tree node. Charged to its
/// process's job as part of the process.
pub const USER_THREAD_BYTES: u64 =
    (size_of::<Thread>() + 2 * size_of::<usize>() + size_of::<UserEntry>()) as u64
        + THREAD_TABLE_SHARE;
/// A B-tree node holds up to 11 threads and at least 5 (but for the root); 96 bytes per thread
/// covers a node's ~200 bytes and the tree's inner nodes.
const THREAD_TABLE_SHARE: u64 = 96;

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

/// A core's own scheduling state (in its `PerCpu`). Touched only by that core, with interrupts
/// disabled: the atomics are Relaxed.
pub struct CoreSched {
    /// The core's idle thread (null before the scheduler starts on it).
    idle: AtomicPtr<Thread>,
    /// Ticks the running thread has used of its slice.
    slice_ticks: AtomicU32,
    /// The thread this core just switched away from, for [`finish_switch`] (null otherwise).
    prev: AtomicPtr<Thread>,
    /// A reschedule IPI asked this core to look at its run queue now; [`preempt`] does, and
    /// clears it.
    check_now: AtomicBool,
}

impl CoreSched {
    pub const fn new() -> CoreSched {
        CoreSched {
            idle: AtomicPtr::new(ptr::null_mut()),
            slice_ticks: AtomicU32::new(0),
            prev: AtomicPtr::new(ptr::null_mut()),
            check_now: AtomicBool::new(false),
        }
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

/// The running thread. Takes no global lock.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later syscalls)
pub fn current() -> Arc<Thread> {
    me().arc()
}

/// The process of the running thread (`None` for a kernel thread). Takes no global lock.
pub fn current_process() -> Option<Arc<Process>> {
    me().process.clone()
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
        Thread::new(
            name,
            thread_start,
            entry as usize,
            KERNEL_PRIORITY,
            None,
            None,
        )
        .unwrap_or_else(|| panic!("sched: no memory for the {name} thread"))
    };
    let reaper = new_kernel("reaper", reaper_loop);
    let first = new_kernel("kmain", main);
    enqueue_new(reaper);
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
    gdt::set_kernel_stack(top);
    cpu.set_kernel_rsp(top);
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
/// so the timer tick (which needs one) may start on it; [`run_ap`] then switches to it.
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
    gdt::set_kernel_stack(top);
    cpu.set_kernel_rsp(top);
}

/// Enters the idle thread [`init_ap`] made the running core's current thread, which enables
/// interrupts and runs the idle loop: the core takes interrupts and runs whatever is queued on
/// it. The boot stack is abandoned. Never returns.
pub fn run_ap() -> ! {
    assert!(
        !interrupts::are_enabled(),
        "sched::run_ap with interrupts on"
    );
    let idle = me();
    assert!(idle.idle, "sched::run_ap without init_ap");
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

/// The idle thread: runs whenever nothing else is ready. Never queued, never exits.
fn idle_loop() {
    loop {
        interrupts::disable();
        let has_work = percpu::current().run_queue().lock().highest().is_some();
        if has_work {
            schedule(Switch::Yield);
        } else {
            // `sti; hlt`: `sti` takes effect after the next instruction, so no interrupt (and no
            // wake-up it causes) can slip in between the check above and `hlt`.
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

/// Frees an exited thread's kernel stack, takes it out of the registry, then tells its process
/// (if any) how it ended, and returns that. Runs in a kernel thread, with interrupts enabled
/// and no lock held: the process's teardown drops its objects and its address space.
fn reap(t: Arc<Thread>) -> ExitStatus {
    let (status, own) = {
        let mut s = t.sched.lock();
        let ThreadState::Exited(status) = s.state else {
            panic!("thread {} ({}) reaped while {:?}", t.id, t.name, s.state);
        };
        (status, s.own.take())
    };
    let entry = THREADS.lock().remove(&t.id);
    drop(entry);
    // SAFETY: it has exited: it is off its stack for good (see `finish_switch`), no core
    // switches to it again, and only its reaper gets here. It was switched out, so no CR3
    // refers to its address space any more.
    let (stack, charge) = unsafe { t.take_stack() };
    kstack::free(stack);
    drop(charge);
    if let Some(process) = &t.process {
        process.ended(status);
    }
    drop(own);
    status
}

/// The timer tick hook (interrupt context, IF clear): wakes waiters whose deadline has passed,
/// and preempts the running thread once its slice is used up or a higher level is ready.
fn tick() {
    wake_expired();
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

/// Reschedule IPIs each core has taken (ktest builds).
#[cfg(feature = "ktest")]
pub static RESCHEDULE_IPIS: [core::sync::atomic::AtomicU64; percpu::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; percpu::MAX_CPUS];

/// The reschedule IPI's handler (interrupt context, IF clear, after EOI): another core asks
/// this one to look at its run queue now. Marks it, then preempts the running thread through
/// the tick's own path if a higher level is ready.
pub fn reschedule_interrupt() {
    let cpu = percpu::current();
    #[cfg(feature = "ktest")]
    RESCHEDULE_IPIS[cpu.index() as usize].fetch_add(1, Ordering::Relaxed);
    cpu.core_sched().check_now.store(true, Ordering::Relaxed);
    preempt(false);
}

/// The preemption point of an interrupt (interrupt context, IF clear): switches away from the
/// running thread if `slice_used`, or if a higher level than its own is ready on this core.
fn preempt(slice_used: bool) {
    let cpu = percpu::current();
    cpu.core_sched().check_now.store(false, Ordering::Relaxed);
    let cur = me();
    // The idle thread is not preempted: it checks the queue after every interrupt itself.
    if cur.idle {
        return;
    }
    let priority = cur.sched.lock().priority;
    let outranked = cpu
        .run_queue()
        .lock()
        .highest()
        .is_some_and(|h| h > priority);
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
            let mut rq = cpu.run_queue().lock();
            match rq.highest() {
                Some(h) if cur.idle || h >= s.priority => {}
                // Nothing of its level or higher is ready: it keeps the CPU.
                _ => return,
            }
            s.state = ThreadState::Ready;
            if !cur.idle {
                s.last_cpu = cpu.index();
                rq.push(cur.arc(), s.priority);
            }
            // Not `cur`: something of its level or higher was queued before it.
            rq.pop_highest().expect("a ready thread")
        }
        Switch::Block => {
            let next = cpu.run_queue().lock().pop_highest();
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
    // The hand-off: wait until no core is still switching away from `next` (Acquire, paired
    // with the Release in `finish_switch`, so its saved stack pointer is visible).
    while next.on_cpu.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    // Relaxed: until `next` is queued again (under a run-queue lock, which orders this store
    // before anyone reads it there), only this core looks at it.
    next.on_cpu.store(true, Ordering::Relaxed);
    {
        let mut s = next.sched.lock();
        s.state = ThreadState::Running;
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
    gdt::set_kernel_stack(top);
    cpu.set_kernel_rsp(top);
    cpu.core_sched()
        .prev
        .store(ptr::from_ref(cur).cast_mut(), Ordering::Relaxed);
    cpu.set_current_thread(Arc::as_ptr(&next));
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

/// Wakes the threads that blocked on this core with a deadline that has passed: only the head
/// of this core's timer queue is looked at (see [`timer`]). Interrupts disabled.
fn wake_expired() {
    let now = time::nanos_since_boot();
    // Lock order: the timer queue, then each thread's lock, then this core's run queue.
    percpu::current().timer_queue().lock().expire(now, |t| {
        let mut s = t.sched.lock();
        // Not blocked: woken through a list (or killed) meanwhile; it is on its way out of the
        // wait and will find its node gone.
        if s.wait.blocked {
            s.wait.blocked = false;
            make_ready(t, &mut s);
            #[cfg(feature = "ktest")]
            t.deadline_woken_at.store(time::ticks(), Ordering::Relaxed);
        }
    });
}

/// Makes thread `t`, whose locked state `s` is, Ready and queues it on this core. (Interrupts
/// are off: `s` is held.)
fn make_ready(t: &Thread, s: &mut SchedState) {
    let cpu = percpu::current();
    s.state = ThreadState::Ready;
    s.last_cpu = cpu.index();
    cpu.run_queue().lock().push(t.arc(), s.priority);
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
/// something first: links the running thread into every list, then calls `ready`, then
/// blocks only if it returned `None` and no wakeup has arrived since the thread linked. So a
/// change that `ready` would see is never missed, as long as whoever makes it calls
/// [`WaiterList::wake_all`] on one of `lists` afterwards (see `object::wait`).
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
    // SAFETY: `nodes` stays in this frame, untouched, until `unlink` below, and `lists` is
    // borrowed for this whole call. If the thread exits in between (from inside `ready`),
    // `end` unlinks the nodes first, using the record made here; the lists are still alive
    // then, since nothing on the stack of a thread that exits is dropped.
    let linked = unsafe { nodes.link(me, lists) };
    // Its place in this core's timer queue, should it block with a deadline. Only reached
    // through raw pointers once queued, and not moved: it stays in this frame until `remove`
    // below has taken it out.
    let mut timer_node = deadline.map(|d| TimerNode::new(me, d));
    let killed = {
        let mut s = me.sched.lock();
        s.wait = WaitState {
            linked: Some(linked),
            ..WaitState::default()
        };
        killable && s.kill
    };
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
            // Woken by `wake_waiter`, `kill_thread` or `wake_expired`.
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
    wake_if_waiting(t, &mut t.sched.lock());
}

/// [`wake_waiter`] for thread `t`, whose locked state `s` is.
fn wake_if_waiting(t: &Thread, s: &mut SchedState) {
    if s.wait.blocked {
        assert_eq!(s.state, ThreadState::Blocked, "sched: a waiter not blocked");
        s.wait.blocked = false;
        make_ready(t, s);
    } else if s.wait.linked.is_some() {
        s.wait.pending = true;
    }
}

/// Marks user thread `id` killed (see the module docs) and wakes it if it is waiting. Does
/// nothing to a thread that is exiting, has exited, or is gone.
pub fn kill_thread(id: ThreadId) {
    let Some(t) = lookup(id) else {
        return;
    };
    {
        let mut s = t.sched.lock();
        if s.exiting.is_none() && !matches!(s.state, ThreadState::Exited(_)) {
            s.kill = true;
            wake_if_waiting(&t, &mut s);
        }
    }
    drop(t);
}

/// Ends the calling thread with `Killed { vector: KILL_BY_MANAGE }` if it was killed;
/// otherwise returns. Call only where the thread holds no reference that must be dropped (at
/// a system call's return, or on an interrupt from ring 3), with interrupts disabled.
pub fn exit_if_killed() {
    if me().sched.lock().kill {
        exit_killed(KILL_BY_MANAGE);
    }
}

/// Sets thread `t`'s level (at most [`KERNEL_PRIORITY`]). A ready thread moves to the back of
/// its new level's queue. If the calling thread lowered itself below the highest ready level,
/// it gives up the CPU.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later syscalls)
pub fn set_priority(t: &Arc<Thread>, priority: u8) {
    assert!(
        priority <= KERNEL_PRIORITY,
        "sched: no priority level {priority}"
    );
    assert!(!t.idle, "sched: the idle thread has no level");
    let _irq = IrqOff::new();
    {
        let mut s = t.sched.lock();
        s.priority = priority;
        if s.state == ThreadState::Ready
            && let Some(cpu) = percpu::get(s.last_cpu)
        {
            let mut rq = cpu.run_queue().lock();
            // Not there: a core has just taken it to run it.
            if let Some(queued) = rq.remove(t) {
                rq.push(queued, priority);
            }
        }
    }
    let outranked = || {
        percpu::current()
            .run_queue()
            .lock()
            .highest()
            .is_some_and(|h| h > priority)
    };
    if ptr::eq(&**t, me()) && outranked() {
        schedule(Switch::Yield);
    }
}

/// Creates a kernel thread running `entry` at [`KERNEL_PRIORITY`] and queues it on this CPU.
/// Returning from `entry` is `exit(0)`. The thread stays registered until someone [`join`]s
/// it. `None` if there is no memory for its stack.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn spawn_kernel(entry: fn(), name: &'static str) -> Option<ThreadId> {
    let t = Thread::new(
        name,
        thread_start,
        entry as usize,
        KERNEL_PRIORITY,
        None,
        None,
    )?;
    Some(enqueue_new(t))
}

/// Gives thread `t` its own reference and adds it to the registry.
fn register(t: &Arc<Thread>) {
    t.sched.lock().own = Some(t.clone());
    let old = THREADS.lock().insert(t.id, Arc::downgrade(t));
    assert!(old.is_none(), "sched: thread {} registered twice", t.id);
}

/// Registers the new thread `t` and queues it on this CPU.
fn enqueue_new(t: Arc<Thread>) -> ThreadId {
    register(&t);
    make_ready(&t, &mut t.sched.lock());
    t.id
}

/// Where a new user thread enters ring 3.
struct UserEntry {
    rip: u64,
    rsp: u64,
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
}

// SAFETY: `entry` is only dereferenced by whoever ends up owning it: the thread once started,
// or the `UserThread` dropped unstarted.
unsafe impl Send for UserThread {}

impl UserThread {
    pub fn id(&self) -> ThreadId {
        self.thread.as_ref().expect("an unstarted thread").id
    }

    /// Marks it killed before it starts: once started, it ends as
    /// `Killed { vector: KILL_BY_MANAGE }` without entering ring 3 ([`user_thread_start`]).
    pub fn kill_before_start(&mut self) {
        let t = self.thread.as_ref().expect("an unstarted thread");
        t.sched.lock().kill = true;
    }
}

impl Drop for UserThread {
    fn drop(&mut self) {
        let Some(t) = self.thread.take() else {
            return;
        };
        // The only reference (it never started): dropping it frees its stack, then releases
        // the stack's charge and its process.
        drop(t);
        // SAFETY: `entry` came from `Box::into_raw` in `new_user_thread`, and the thread never
        // ran, so nothing else took it back.
        drop(unsafe { Box::from_raw(self.entry) });
    }
}

/// Makes a thread that will run in `process` at [`PRIORITY_DEFAULT`], entering ring 3 at `rip`
/// with stack pointer `rsp`, without starting it. Its kernel stack is charged to the process's
/// job first (its heap is part of the process's charge). `None` if there is no memory or no
/// room in the job for its stack.
///
/// The kernel's own page tables for the kernel-stack window are not charged: they are shared,
/// never freed, and bounded by the number of stacks in use at once.
pub fn new_user_thread(process: Arc<Process>, rip: u64, rsp: u64) -> Option<UserThread> {
    let charge = Job::charge(&process.job, ChargeKind::Frames, KSTACK_FRAMES).ok()?;
    let entry = Box::into_raw(Box::new(UserEntry { rip, rsp }));
    let Some(thread) = Thread::new(
        "user",
        user_thread_start,
        entry as usize,
        PRIORITY_DEFAULT,
        Some(process),
        Some(charge),
    ) else {
        // SAFETY: `entry` came from `Box::into_raw` just above and no thread will run it.
        drop(unsafe { Box::from_raw(entry) });
        return None;
    };
    Some(UserThread {
        thread: Some(thread),
        entry,
    })
}

/// Queues `t` on this CPU. A `detached` thread is reaped by the reaper once it exits; any
/// other stays registered until someone [`join`]s it.
pub fn start(mut t: UserThread, detached: bool) -> ThreadId {
    let thread = t.thread.take().expect("an unstarted thread");
    thread.sched.lock().detached = detached;
    enqueue_new(thread)
}

/// Entry of every user thread (interrupts disabled, its process's address space active).
/// `entry` is the `Box<UserEntry>` leaked by [`new_user_thread`].
extern "C" fn user_thread_start(entry: usize) -> ! {
    finish_switch();
    // SAFETY: `new_user_thread` passes a pointer from `Box::into_raw`, and this runs once per
    // thread (which `start` consumed, so its `UserThread` will not free it).
    let UserEntry { rip, rsp } = *unsafe { Box::from_raw(entry as *mut UserEntry) };
    // Killed before it ever ran: it ends without entering ring 3.
    exit_if_killed();
    // SAFETY: interrupts are disabled and the GS base is the kernel's (we are in the kernel,
    // switched in by `schedule`), which also activated this thread's address space and set the
    // kernel stack top in the TSS and per-CPU data. The loader chose `rip`/`rsp` in that space.
    unsafe { syscall::enter_user(rip, rsp) }
}

/// Gives the CPU to the next ready thread of the caller's level or higher, if any; the caller
/// goes to the back of its level's queue.
pub fn yield_now() {
    let _irq = IrqOff::new();
    schedule(Switch::Yield);
}

/// Ends the calling thread with `code`, which its joiner receives as `Exited(code)`.
pub fn exit(code: i64) -> ! {
    end(ExitStatus::Exited(code))
}

/// Ends the calling thread, killed for exception `vector` (or `KILL_BY_MANAGE`); its joiner
/// or process receives `Killed { vector }`. It kills only the caller: other threads are killed
/// through [`kill_thread`].
pub fn exit_killed(vector: u32) -> ! {
    end(ExitStatus::Killed { vector })
}

/// Ends the calling thread with `status`. No reference may be live on its stack: nothing there
/// is ever dropped.
fn end(status: ExitStatus) -> ! {
    interrupts::disable();
    let me = me();
    assert!(!me.idle, "the idle thread cannot exit");
    // Exiting from inside a wait: its nodes are on this stack, which the reaper frees, so
    // they leave their lists now.
    let WaitState { linked, timer, .. } = {
        let mut s = me.sched.lock();
        s.exiting = Some(status);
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
#[cfg(feature = "ktest")]
pub fn sleep(nanos: u64) {
    let deadline = time::nanos_since_boot().saturating_add(nanos);
    while let Wake::Woken = block_on(&[], Some(deadline), || None::<()>) {}
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::hint::black_box;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use super::*;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::sync::IrqSpinLock;
    use crate::time;

    fn no_tick() {}

    static LOG: IrqSpinLock<Vec<u8>> = IrqSpinLock::new(Vec::new());
    const ROUNDS: usize = 4;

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
        // Timer preemption between an append and the following yield would let the other thread
        // append twice in a row, so the tick hook is a no-op for this test: only `yield_now`
        // switches, which makes the order deterministic.
        time::on_tick(no_tick);
        LOG.lock().clear();
        let a = spawn_kernel(append_a, "append-a").expect("a thread");
        let b = spawn_kernel(append_b, "append-b").expect("a thread");
        assert_eq!(join(a), ExitStatus::Exited(0));
        assert_eq!(join(b), ExitStatus::Exited(0));
        time::on_tick(tick);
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
        // `hog` is queued first and never yields: `counter` (and this thread, to set STOP) only
        // run if the timer preempts it.
        let h = spawn_kernel(hog, "hog").expect("a thread");
        let c = spawn_kernel(counter, "counter").expect("a thread");
        assert_eq!(join(c), ExitStatus::Exited(0));
        assert_eq!(COUNT.load(Ordering::Relaxed), 1000);
        STOP.store(true, Ordering::Relaxed);
        assert_eq!(join(h), ExitStatus::Exited(0));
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

    /// Logs at least 200 lines as chatty thread `me` (0 or 1), and goes on until the other
    /// one has logged a line too (bounded by a deadline), so that the two interleave even if
    /// one would finish its 200 lines within a time slice.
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
            i += 1;
        }
    }

    ktest!(logging_under_preemption, {
        // Both threads hold the log lock (interrupts off) for each line and get preempted
        // between lines; a tick while the lock is held must not deadlock.
        for n in &CHATTY_LINES {
            n.store(0, Ordering::SeqCst);
        }
        let start = time::nanos_since_boot();
        let log = crate::klog::capture(|| {
            let a = spawn_kernel(|| chatty(0), "chatty-a").expect("a thread");
            let b = spawn_kernel(|| chatty(1), "chatty-b").expect("a thread");
            assert_eq!(join(a), ExitStatus::Exited(0));
            assert_eq!(join(b), ExitStatus::Exited(0));
        });
        let secs = (time::nanos_since_boot() - start) / 1_000_000_000;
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
        let (a, b) = {
            // Holds the CPU, so no tick runs A or B at the kernel level before they are lowered.
            let _irq = IrqOff::new();
            let a = spawn_kernel(|| record_run(0), "prio-10").expect("a thread");
            let b = spawn_kernel(|| record_run(1), "prio-20").expect("a thread");
            set_priority(&lookup(a).expect("A is registered"), 10);
            set_priority(&lookup(b).expect("B is registered"), 20);
            (a, b)
        };
        // This thread (kernel level) blocks; B, the higher, runs first.
        assert_eq!(join(a), ExitStatus::Exited(0));
        assert_eq!(join(b), ExitStatus::Exited(0));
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
        // Only yields switch (as in `yield_interleaves`): a slice ending between a record and
        // the yield after it would let the next thread record twice in a row.
        time::on_tick(no_tick);
        {
            let mut log = ROUNDS_LOG.lock();
            log.clear();
            log.reserve(9);
        }
        let ids = {
            let _irq = IrqOff::new();
            let ids = [
                spawn_kernel(|| record_and_yield(b'a'), "rr-a"),
                spawn_kernel(|| record_and_yield(b'b'), "rr-b"),
                spawn_kernel(|| record_and_yield(b'c'), "rr-c"),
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
        time::on_tick(tick);
        assert_eq!(ROUNDS_LOG.lock().as_slice(), b"abcabcabc");
    });

    /// Of the sleeper's waits: the most ticks between the tick its deadline woke it in and
    /// the tick it ran in, and how many waits its deadline ended.
    static WORST_LATENESS: AtomicU64 = AtomicU64::new(0);
    static DEADLINE_WAKES: AtomicU64 = AtomicU64::new(0);
    const SLEEPS: u64 = 5;

    /// Waits [`SLEEPS`] times for a deadline mid-slice of the thread running meanwhile;
    /// records how late it ran after its deadline woke it.
    fn sleeper() {
        let period = 1_000_000_000 / u64::from(TIMER_HZ);
        let me = current();
        for _ in 0..SLEEPS {
            // Start just after a tick T. Blocking resets the slice, so the spinner's slices
            // end at ticks T+2, T+4, ...; a deadline half a period after T+2 is first seen at
            // T+3, mid-slice, where only a preemption for the higher level runs this thread at
            // once (without it, it would run at T+4).
            let (t, start) = (time::ticks(), time::nanos_since_boot());
            while time::ticks() == t && time::nanos_since_boot() - start < 100_000_000 {
                core::hint::spin_loop();
            }
            let deadline = time::nanos_since_boot() + 2 * period + period / 2;
            me.deadline_woken_at.store(0, Ordering::SeqCst);
            // Interrupts stay off from the wake-up to the tick count read here, so no later
            // tick can slip in between.
            let ran_at = interrupts::without_interrupts(|| {
                let _ = block_on(&[], Some(deadline), || None::<()>);
                time::ticks()
            });
            let woken_at = me.deadline_woken_at.load(Ordering::SeqCst);
            if woken_at != 0 {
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
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED).expect("room for a job");
        // Runs at the default user level, and only a tick takes the CPU from it.
        let (_, spinner) = process::spawn(&job, TEST_SPIN_ELF, "spin", Identity::ROOT, vec![], b"")
            .expect("spin loads");
        let sleeper = spawn_kernel(sleeper, "sleeper").expect("a thread");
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
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(DEADLINE_WAKES.load(Ordering::SeqCst), SLEEPS);
        let late = WORST_LATENESS.load(Ordering::SeqCst);
        assert_eq!(
            late, 0,
            "the kernel thread ran {late} ticks after the tick its deadline woke it in"
        );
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

    ktest!(should_panic(expected = "double fault") kernel_stack_overflow, {
        // Running into the guard page faults (#PF); the CPU cannot push the #PF frame onto the
        // same stack and raises #DF, whose gate switches to IST1, so the handler panics.
        let t = spawn_kernel(overflow, "overflow").expect("a thread");
        join(t);
    });
}
