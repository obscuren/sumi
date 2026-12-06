//! Kernel threads and the preemptive round-robin scheduler.
//!
//! Every thread has its own guarded kernel stack (`mm::kstack`). Threads live in one table
//! ([`THREADS`]); each CPU has a [`RunQueue`] of ready threads in its `PerCpu`, plus an idle
//! thread that is never queued. A thread runs until it yields, blocks, exits or uses up its
//! time slice of [`SLICE_TICKS`] timer ticks.
//!
//! # Switching
//!
//! All switching goes through [`schedule`], always with interrupts disabled. It picks the next
//! thread and updates the bookkeeping under the locks, *releases them*, and only then calls
//! `context::switch` — no lock is ever held across a switch. Interrupts stay disabled from the
//! decision until the switch completes, so on a single CPU nothing can observe the gap. (SMP,
//! phase 5, must additionally keep a thread that is still switching out from being picked up
//! by another CPU.)
//!
//! Preemption happens *inside* the timer interrupt: the tick hook runs on the interrupted
//! thread's kernel stack with IF clear and calls `schedule`. The preempted thread later resumes
//! there, returns through the interrupt handler and `iretq` restores its interrupt flag. A
//! thread that switched away in `yield_now`/`join` resumes in `schedule` and restores IF itself.
//! A new thread's first switch "returns" into `context`'s trampoline, which calls
//! [`thread_start`].
//!
//! # Address spaces
//!
//! `schedule` activates the incoming thread's address space before switching: its process's
//! for a user thread, the kernel's for a kernel thread (only when CR3 differs). So no thread
//! ever runs on another process's page tables, and once a user thread has switched out for the
//! last time no CPU's CR3 refers to its address space any more, which may then be freed.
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
//! `Exited` and its joiner woken: from that point nothing runs on its stack any more, so the
//! reaper in [`join`] may free it.
//!
//! # Waiting
//!
//! [`block_on`] blocks the running thread on waiter lists (`object::wait`) until a check
//! passes, with an optional deadline that [`tick`] enforces. [`WaiterList::wake_all`] wakes
//! the threads on a list through [`wake_waiter`]. A thread that exits while linked into lists
//! is unlinked in [`end`], before its stack can be freed.
//!
//! # Locks
//!
//! Order: waiter lists, then [`THREADS`], then a CPU's `run_queue`. All are `IrqSpinLock`s,
//! so a timer tick can never interrupt a holder (on the same CPU) and deadlock against it.

mod thread;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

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
use crate::user::Process;
use thread::Thread;
use thread::WaitState;
pub use thread::{ExitStatus, ThreadId, ThreadState};

/// Time slice in timer ticks (8 ms at 250 Hz).
pub const SLICE_TICKS: u32 = 2;

/// Kernel heap a user thread takes besides its kernel stack: the thread and its entry record,
/// plus an estimate of its share of a [`THREADS`] tree node and of its CPU's run queue.
/// Charged to its process's job as part of the process.
pub const USER_THREAD_BYTES: u64 =
    (size_of::<Thread>() + size_of::<UserEntry>()) as u64 + THREAD_TABLE_SHARE;
/// A B-tree node holds up to 11 threads and at least 5 (but for the root); 96 bytes per thread
/// covers a node's ~200 bytes, the tree's inner nodes and a run-queue slot.
const THREAD_TABLE_SHARE: u64 = 96;

/// Frames of a kernel stack, charged to the job of a user thread's process.
const KSTACK_FRAMES: u64 = kstack::STACK_SIZE / 4096;

/// Every thread that has not been reaped, by id. Boxed so a thread's `saved_rsp` stays put
/// while `context::switch` writes it outside the lock.
static THREADS: IrqSpinLock<BTreeMap<ThreadId, Box<Thread>>> = IrqSpinLock::new(BTreeMap::new());

/// No thread blocked in [`block_on`] has a deadline before this (nanoseconds since boot;
/// `u64::MAX`: none). It may be earlier than the true minimum (a thread woken before its
/// deadline does not raise it), which only costs [`tick`] a scan. Written under [`THREADS`].
static NEXT_DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Per-CPU scheduler state (lives in `PerCpu::run_queue`).
pub struct RunQueue {
    /// Ready threads, run in FIFO order.
    ready: VecDeque<ThreadId>,
    /// This CPU's idle thread (0 before `init`).
    idle: ThreadId,
    /// Ticks the running thread has used of its slice.
    slice_ticks: u32,
    /// Set by an exiting thread's last `schedule`; consumed by `finish_switch` on the next one.
    exited: Option<(ThreadId, ExitStatus)>,
}

impl RunQueue {
    pub const fn new() -> Self {
        RunQueue {
            ready: VecDeque::new(),
            idle: 0,
            slice_ticks: 0,
            exited: None,
        }
    }
}

/// Why the running thread gives up the CPU.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    /// Yield or preemption: stays Ready and goes to the back of the queue (unless nothing else
    /// is ready, in which case it keeps running).
    Yield,
    /// The caller already marked itself Blocked; someone else will wake it.
    Block,
    Exit(ExitStatus),
}

fn thread_mut(threads: &mut BTreeMap<ThreadId, Box<Thread>>, id: ThreadId) -> &mut Thread {
    threads
        .get_mut(&id)
        .unwrap_or_else(|| panic!("sched: no thread {id}"))
}

/// Makes the boot flow's continuation (`main`) the first thread, starts the idle thread and
/// preemption, and switches to `main`. The boot stack is abandoned. Call once, after
/// `percpu::init_bsp` and `apic::init`.
pub fn init(main: fn()) -> ! {
    interrupts::disable();
    let cpu = percpu::current();
    let idle = Thread::new("idle", thread_start, idle_loop as fn() as usize)
        .expect("sched: no memory for the idle thread");
    let mut first = Thread::new("kmain", thread_start, main as usize)
        .expect("sched: no memory for the first thread");
    first.state = ThreadState::Running;
    let (top, rsp) = (first.kstack_top(), first.saved_rsp);
    {
        let mut rq = cpu.run_queue.lock();
        assert_eq!(rq.idle, 0, "sched::init called twice");
        rq.idle = idle.id;
    }
    cpu.current.store(first.id, Ordering::Relaxed);
    {
        let mut threads = THREADS.lock();
        threads.insert(idle.id, idle);
        threads.insert(first.id, first);
    }
    gdt::set_kernel_stack(top);
    cpu.set_kernel_rsp(top);
    time::on_tick(tick);
    kok!(tag: "sched", "preemptive, {} ms slice", SLICE_TICKS * 1000 / TIMER_HZ);
    let mut boot_rsp = 0u64;
    // SAFETY: interrupts are disabled; `rsp` was built by `init_stack` on a freshly allocated
    // stack; `boot_rsp` is a valid slot for the (never used) boot context.
    unsafe { context::switch(&mut boot_rsp, rsp) };
    unreachable!("the boot context is never resumed")
}

/// Entry of every thread, reached through `context`'s trampoline on its first switch-in (with
/// interrupts disabled). `entry` is the thread's `fn()`.
extern "C" fn thread_start(entry: usize) -> ! {
    finish_switch();
    // SAFETY: every `Thread::new(.., thread_start, arg)` in this module passes a `fn()` cast
    // to `usize` as `arg`.
    let entry = unsafe { core::mem::transmute::<usize, fn()>(entry) };
    interrupts::enable();
    entry();
    exit(0)
}

/// The idle thread: runs whenever nothing else is ready. Never queued, never exits.
fn idle_loop() {
    loop {
        interrupts::disable();
        let has_work = !percpu::current().run_queue.lock().ready.is_empty();
        if has_work {
            schedule(Switch::Yield);
        } else {
            // `sti; hlt`: `sti` takes effect after the next instruction, so no interrupt (and no
            // wake-up it causes) can slip in between the check above and `hlt`.
            interrupts::enable_and_hlt();
        }
    }
}

/// The timer tick hook (interrupt context, IF clear): wakes waiters whose deadline has passed,
/// and preempts the running thread once its slice is used up.
fn tick() {
    wake_expired();
    let cpu = percpu::current();
    let expired = {
        let mut rq = cpu.run_queue.lock();
        // The idle thread is not preempted: it checks the queue after every interrupt itself.
        if cpu.current_thread() == rq.idle {
            false
        } else {
            rq.slice_ticks += 1;
            rq.slice_ticks >= SLICE_TICKS
        }
    };
    if expired {
        schedule(Switch::Yield);
    }
}

/// Switches to the next ready thread (or the idle thread). Interrupts must be disabled. Returns
/// when the calling thread is switched back in (never, for `Switch::Exit`).
fn schedule(why: Switch) {
    debug_assert!(
        !interrupts::are_enabled(),
        "schedule with interrupts enabled"
    );
    let cpu = percpu::current();
    let cur = cpu.current_thread();
    let (old_rsp, new_rsp) = {
        let mut threads = THREADS.lock();
        let mut rq = cpu.run_queue.lock();
        rq.slice_ticks = 0;
        let next = match rq.ready.pop_front() {
            Some(next) => next,
            None if why == Switch::Yield => return,
            None => rq.idle,
        };
        match why {
            Switch::Yield => {
                thread_mut(&mut threads, cur).state = ThreadState::Ready;
                if cur != rq.idle {
                    rq.ready.push_back(cur);
                }
            }
            Switch::Block => {
                debug_assert_eq!(thread_mut(&mut threads, cur).state, ThreadState::Blocked)
            }
            Switch::Exit(status) => {
                assert!(rq.exited.is_none(), "sched: previous exit not finished");
                rq.exited = Some((cur, status));
            }
        }
        drop(rq);
        let n = thread_mut(&mut threads, next);
        n.state = ThreadState::Running;
        let (top, new_rsp) = (n.kstack_top(), n.saved_rsp);
        // `next`'s process outlives this activation: it is only dropped when `next` is reaped.
        vmm::switch_to(n.process.as_deref().map(|p| p.root()));
        cpu.current.store(next, Ordering::Relaxed);
        gdt::set_kernel_stack(top);
        cpu.set_kernel_rsp(top);
        (&raw mut thread_mut(&mut threads, cur).saved_rsp, new_rsp)
        // Both locks are released here, before the switch.
    };
    // SAFETY: interrupts are disabled. `old_rsp` points into the current thread's boxed
    // `Thread`, which cannot be reaped while it runs (it is not `Exited` until `finish_switch`
    // on the next thread). `new_rsp` was saved by `switch` or built by `init_stack` on the next
    // thread's stack, which stays mapped until that thread is reaped.
    unsafe { context::switch(old_rsp, new_rsp) };
    finish_switch();
}

/// Runs on the incoming thread right after every switch (interrupts disabled). Completes the
/// exit of the outgoing thread, if it exited: it is now off its stack, so it becomes `Exited`
/// and its joiner is woken.
fn finish_switch() {
    let cpu = percpu::current();
    let exited = cpu.run_queue.lock().exited.take();
    if let Some((id, status)) = exited {
        let mut threads = THREADS.lock();
        let t = thread_mut(&mut threads, id);
        t.state = ThreadState::Exited(status);
        if let Some(joiner) = t.joiner.take() {
            wake(&mut threads, cpu, joiner);
        }
    }
}

/// Wakes every thread blocked in [`block_on`] whose deadline has passed, and recomputes
/// [`NEXT_DEADLINE`]. Interrupts disabled.
fn wake_expired() {
    let now = time::nanos_since_boot();
    if now < NEXT_DEADLINE.load(Ordering::Relaxed) {
        return;
    }
    let cpu = percpu::current();
    let mut threads = THREADS.lock();
    let mut rq = cpu.run_queue.lock();
    let mut next = u64::MAX;
    for t in threads.values_mut() {
        match t.wait.deadline {
            Some(d) if t.wait.blocked && d <= now => {
                t.wait.blocked = false;
                t.state = ThreadState::Ready;
                rq.ready.push_back(t.id);
            }
            Some(d) if t.wait.blocked => next = next.min(d),
            _ => {}
        }
    }
    NEXT_DEADLINE.store(next, Ordering::Relaxed);
}

/// Makes a Blocked thread Ready and queues it on `cpu`.
fn wake(threads: &mut BTreeMap<ThreadId, Box<Thread>>, cpu: &PerCpu, id: ThreadId) {
    let t = thread_mut(threads, id);
    debug_assert_eq!(t.state, ThreadState::Blocked);
    t.state = ThreadState::Ready;
    cpu.run_queue.lock().ready.push_back(id);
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
}

/// Waits on `lists` (at most `wait::MAX_WAIT_LISTS`) until woken, unless `ready` returns
/// something first: links the running thread into every list, then calls `ready`, then
/// blocks only if it returned `None` and no wakeup has arrived since the thread linked. So a
/// change that `ready` would see is never missed, as long as whoever makes it calls
/// [`WaiterList::wake_all`] on one of `lists` afterwards (see `object::wait`).
///
/// `deadline` is in nanoseconds since boot; the timer tick wakes the thread once it has
/// passed. If it has passed already, `ready` is called once without linking or blocking.
/// `ready` runs with interrupts disabled, so it must not block.
pub fn block_on<R>(
    lists: &[&WaiterList],
    deadline: Option<u64>,
    ready: impl FnOnce() -> Option<R>,
) -> Wake<R> {
    let _irq = IrqOff::new();
    if deadline.is_some_and(|d| time::nanos_since_boot() >= d) {
        return ready().map_or(Wake::TimedOut, Wake::Ready);
    }
    let me = percpu::current().current_thread();
    let mut nodes = WaitNodes::new();
    // SAFETY: `nodes` stays in this frame, untouched, until `unlink` below, and `lists` is
    // borrowed for this whole call. If the thread exits in between (from inside `ready`),
    // `end` unlinks the nodes first, using the record made here; the lists are still alive
    // then, since nothing on the stack of a thread that exits is dropped.
    let linked = unsafe { nodes.link(me, lists) };
    thread_mut(&mut THREADS.lock(), me).wait = WaitState {
        linked: Some(linked),
        deadline,
        ..WaitState::default()
    };
    let woke = match ready() {
        Some(r) => Wake::Ready(r),
        None => {
            let mut threads = THREADS.lock();
            let t = thread_mut(&mut threads, me);
            if !t.wait.pending {
                t.state = ThreadState::Blocked;
                t.wait.blocked = true;
                if let Some(d) = deadline {
                    NEXT_DEADLINE.fetch_min(d, Ordering::Relaxed);
                }
                drop(threads);
                // Woken by `wake_waiter` or `wake_expired`.
                schedule(Switch::Block);
            }
            Wake::Woken
        }
    };
    let linked = core::mem::take(&mut thread_mut(&mut THREADS.lock(), me).wait).linked;
    // SAFETY: linked above and not unlinked since: only `end` would, and this thread has not
    // exited. `nodes` has not been touched.
    unsafe { wait::unlink(linked.expect("sched: the wait record was lost")) };
    woke
}

/// Wakes thread `id` if it is blocked in [`block_on`]. If it is in `block_on` but has not
/// blocked yet, it checks again instead of blocking. Does nothing to a thread that is not
/// waiting, or is gone.
pub fn wake_waiter(id: ThreadId) {
    let mut threads = THREADS.lock();
    let Some(t) = threads.get_mut(&id) else {
        return;
    };
    if t.wait.blocked {
        t.wait.blocked = false;
        wake(&mut threads, percpu::current(), id);
    } else if t.wait.linked.is_some() {
        t.wait.pending = true;
    }
}

/// Creates a kernel thread running `entry` and queues it on this CPU. Returning from `entry`
/// is `exit(0)`. The thread stays in the table until someone [`join`]s it. `None` if there is
/// no memory for its stack.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn spawn_kernel(entry: fn(), name: &'static str) -> Option<ThreadId> {
    Some(enqueue_new(Thread::new(
        name,
        thread_start,
        entry as usize,
    )?))
}

/// Adds the new thread `t` to the table and queues it on this CPU.
fn enqueue_new(t: Box<Thread>) -> ThreadId {
    let id = t.id;
    let cpu = percpu::current();
    let mut threads = THREADS.lock();
    threads.insert(id, t);
    cpu.run_queue.lock().ready.push_back(id);
    id
}

/// Where a new user thread enters ring 3.
struct UserEntry {
    rip: u64,
    rsp: u64,
}

/// Creates a thread that runs in `process`, entering ring 3 at `rip` with stack pointer `rsp`,
/// and queues it on this CPU. The thread stays in the table until someone [`join`]s it. Its
/// kernel stack is charged to the process's job first (its heap is part of the process's
/// charge). `None` if there is no memory or no room in the job for its stack; `process` is
/// then dropped, freeing its address space.
///
/// The kernel's own page tables for the kernel-stack window are not charged: they are shared,
/// never freed, and bounded by the number of stacks in use at once.
pub fn spawn_user(process: Arc<Process>, rip: u64, rsp: u64) -> Option<ThreadId> {
    let charge = Job::charge(&process.job, ChargeKind::Frames, KSTACK_FRAMES).ok()?;
    let entry = Box::into_raw(Box::new(UserEntry { rip, rsp }));
    let Some(mut t) = Thread::new(process.name, user_thread_start, entry as usize) else {
        // SAFETY: `entry` came from `Box::into_raw` just above and no thread will run it.
        drop(unsafe { Box::from_raw(entry) });
        return None;
    };
    t.process = Some(process);
    t.kstack_charge = Some(charge);
    Some(enqueue_new(t))
}

/// Entry of every user thread (interrupts disabled, its process's address space active).
/// `entry` is the `Box<UserEntry>` leaked by [`spawn_user`].
extern "C" fn user_thread_start(entry: usize) -> ! {
    finish_switch();
    // SAFETY: `spawn_user` passes a pointer from `Box::into_raw`, and this runs once per thread.
    let UserEntry { rip, rsp } = *unsafe { Box::from_raw(entry as *mut UserEntry) };
    // SAFETY: interrupts are disabled and the GS base is the kernel's (we are in the kernel,
    // switched in by `schedule`), which also activated this thread's address space and set the
    // kernel stack top in the TSS and per-CPU data. The loader chose `rip`/`rsp` in that space.
    unsafe { syscall::enter_user(rip, rsp) }
}

/// The process of the running thread (`None` for a kernel thread).
pub fn current_process() -> Option<Arc<Process>> {
    let id = percpu::current().current_thread();
    thread_mut(&mut THREADS.lock(), id).process.clone()
}

/// Gives the CPU to the next ready thread, if any; the caller goes to the back of the queue.
pub fn yield_now() {
    let _irq = IrqOff::new();
    schedule(Switch::Yield);
}

/// Ends the calling thread with `code`, which its joiner receives as `Exited(code)`.
pub fn exit(code: i64) -> ! {
    end(ExitStatus::Exited(code))
}

/// Ends the calling thread, killed for exception `vector`; its joiner receives
/// `Killed { vector }`.
pub fn kill(vector: u32) -> ! {
    end(ExitStatus::Killed { vector })
}

fn end(status: ExitStatus) -> ! {
    interrupts::disable();
    let cpu = percpu::current();
    let me = cpu.current_thread();
    assert_ne!(me, cpu.run_queue.lock().idle, "the idle thread cannot exit");
    // Exiting from inside a wait: its nodes are on this stack, which the reaper frees, so
    // they leave their lists now.
    let linked = core::mem::take(&mut thread_mut(&mut THREADS.lock(), me).wait).linked;
    if let Some(linked) = linked {
        // SAFETY: recorded by `block_on`, which linked these nodes and has not unlinked them;
        // they are on this stack, still in place, and their lists are alive (see `block_on`).
        unsafe { wait::unlink(linked) };
    }
    schedule(Switch::Exit(status));
    unreachable!("an exited thread was switched back in")
}

/// Blocks until thread `id` has exited, reaps it (freeing its kernel stack and dropping its
/// process reference) and returns how it ended. A thread can be joined once, by one thread.
pub fn join(id: ThreadId) -> ExitStatus {
    loop {
        let irq = IrqOff::new();
        let cpu = percpu::current();
        let me = cpu.current_thread();
        assert_ne!(id, me, "join: a thread cannot join itself");
        assert_ne!(
            id,
            cpu.run_queue.lock().idle,
            "join: the idle thread never exits"
        );
        let mut threads = THREADS.lock();
        let target = thread_mut(&mut threads, id);
        if let ThreadState::Exited(status) = target.state {
            let reaped = threads.remove(&id).expect("join: thread vanished");
            drop(threads);
            drop(irq);
            // It is off its stack for good (see `finish_switch`), so the stack can go; and it
            // was switched out, so no CR3 refers to its address space any more.
            let (stack, charge) = reaped.into_kstack();
            kstack::free(stack);
            drop(charge);
            return status;
        }
        match target.joiner {
            Some(other) if other != me => panic!(
                "join: thread {id} ({}) is already joined by {other}",
                target.name
            ),
            _ => target.joiner = Some(me),
        }
        thread_mut(&mut threads, me).state = ThreadState::Blocked;
        drop(threads);
        // Woken by `finish_switch` once the target has exited.
        schedule(Switch::Block);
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
    THREADS.lock().get(&id).map(|t| t.state)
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

    fn chatty() {
        for i in 0..200 {
            kinfo!(tag: "chatty", "line {i}");
        }
    }

    ktest!(logging_under_preemption, {
        // Both threads hold the log lock (interrupts off) for each line and get preempted
        // between lines; a tick while the lock is held must not deadlock.
        let start = time::nanos_since_boot();
        let a = spawn_kernel(chatty, "chatty-a").expect("a thread");
        let b = spawn_kernel(chatty, "chatty-b").expect("a thread");
        assert_eq!(join(a), ExitStatus::Exited(0));
        assert_eq!(join(b), ExitStatus::Exited(0));
        let secs = (time::nanos_since_boot() - start) / 1_000_000_000;
        assert!(secs < 30, "logging took {secs} s");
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

    ktest!(should_panic(expected = "double fault") kernel_stack_overflow, {
        // Running into the guard page faults (#PF); the CPU cannot push the #PF frame onto the
        // same stack and raises #DF, whose gate switches to IST1, so the handler panics.
        let t = spawn_kernel(overflow, "overflow").expect("a thread");
        join(t);
    });
}
