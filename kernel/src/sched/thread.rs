//! The kernel thread object, shared as `Arc<Thread>`.

use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::runqueue::Link;
use super::timer::TimerRef;
use crate::arch::x86_64::context::{self, UserContext};
use crate::mm::heap::ChargeContext;
use crate::mm::kstack::{self, KernelStack};
use crate::object::job::Charge;
use crate::object::wait::{ExitSignal, Linked};
use crate::sync::IrqSpinLock;
use crate::user::process::Process;

pub type ThreadId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// In a run queue, or just taken from one to run (the idle thread is Ready whenever it is
    /// not running, but never queued).
    Ready,
    Running,
    /// Waiting to be woken (in `block_on`).
    Blocked,
    /// Finished with this status and off its stack; waiting to be reaped (by `join`, or by
    /// the reaper for a detached thread).
    Exited(ExitStatus),
}

/// How a thread ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExitStatus {
    /// It called `exit` with this code.
    Exited(i64),
    /// The kernel killed it: for exception `vector` (a user exception, or the fault `sysret`
    /// would have raised), or through a process handle (`vector` is `KILL_BY_MANAGE`).
    Killed { vector: u32 },
}

/// A thread's part in a wait (`sched::block_on`); the default outside one.
#[derive(Default)]
pub struct WaitState {
    /// The nodes it has linked into waiter lists, which are on its stack: unlinked when the
    /// wait ends, or when the thread exits while linked.
    pub linked: Option<Linked>,
    /// While it is blocked with a deadline: its node in the timer queue of the core it blocked
    /// on (on its stack, in `block_on`), which it removes when the wait ends unless the tick
    /// expired it first (see `sched::timer`).
    pub timer: Option<TimerRef>,
    /// It is Blocked in the wait (not checking its condition).
    pub blocked: bool,
    /// A wakeup arrived while it was linked but not blocked: it checks again instead of
    /// blocking.
    pub pending: bool,
}

/// A thread's scheduling state, under its own lock (see the lock order in `sched`).
pub struct SchedState {
    pub state: ThreadState,
    /// Its level: 0 to 31 for a user thread, `KERNEL_PRIORITY` for a kernel thread.
    pub priority: u8,
    /// The core it last ran on. While it is Ready and queued, the core whose run queue holds it.
    pub last_cpu: u32,
    pub wait: WaitState,
    /// While it is raised to `KERNEL_PRIORITY` for holding another process's address-space
    /// lock (`sched::raise_ceiling`): the level it goes back to then. A `set_priority`
    /// meanwhile changes this instead of `priority`.
    pub ceiling: Option<u8>,
    /// Its process was killed: it ends at its next kernel entry or exit, and no wait blocks it.
    pub kill: bool,
    /// Reaped by the reaper thread once it has exited, never joined.
    pub detached: bool,
    /// The thread waiting in `join` for this one to exit.
    pub joiner: Option<Arc<Thread>>,
    /// Set by the thread's last switch (`sched::end`): `finish_switch`, on the next thread,
    /// makes it `Exited` with this status once it is off its stack.
    pub exiting: Option<ExitStatus>,
    /// The reference that keeps a started thread alive until it is reaped: taken (and the
    /// cycle broken) by the reaper or `join`. `None` before it starts.
    pub own: Option<Arc<Thread>>,
}

/// What a user thread is charged to its process's job while it lives (see
/// `sched::new_user_thread`): its unit of `Threads`, its kernel stack's `Frames`, and its
/// share of the kernel's table of threads in `KernelBytes` (`sched::THREAD_TABLE_SHARE`: the
/// table's pages are the kernel's, paid for by these shares). Released once it is reaped. Its
/// heap objects are allocated for the job in its charging scope, and held by it until freed.
pub type LiveCharges = [Charge; 3];

/// The kernel stack of a thread, and where `context::switch` saved its stack pointer.
struct Stack {
    saved_rsp: u64,
    /// Owned by the thread; taken by whoever reaps it, never while the thread runs on it.
    kstack: Option<KernelStack>,
    /// For a user thread: what it is charged while it lives. Released once the stack is freed.
    charge: Option<LiveCharges>,
}

/// Ids start at 1.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    /// The user process this thread runs in (`None` for kernel threads). The scheduler
    /// activates its address space whenever the thread is switched in.
    pub process: Option<Arc<Process>>,
    /// How it ended, raised once it has been reaped (`SIG_EXITED` on a thread handle); shared,
    /// so that the reaper can let go of the thread first (see `sched::reap`).
    exit: Arc<ExitSignal>,
    /// A core's idle thread: runs below every level, never queued, never exits.
    pub idle: bool,
    pub sched: IrqSpinLock<SchedState>,
    /// Set while a core runs the thread or is still switching away from it: from the switch to
    /// it until the next thread on that core has finished switching in (`sched`'s
    /// "Switching"). No core switches to a thread while it is set.
    pub on_cpu: AtomicBool,
    kstack_top: u64,
    /// Written by `context::switch` on the core switching the thread out, read by the core
    /// switching it in after the `on_cpu` hand-off, and taken by whoever reaps it.
    stack: UnsafeCell<Stack>,
    /// Its place in a run queue (see `runqueue`).
    link: UnsafeCell<Link>,
    /// A user thread's FPU/SSE state and FS/GS base (`None` for a kernel thread): saved by the
    /// core switching it out, restored by the core switching it in after the `on_cpu`
    /// hand-off, like `stack`, and changed only by the thread itself (`set_fs_base`).
    user: UnsafeCell<Option<UserContext>>,
    /// The charging scope its allocations are in, if any (`mm::heap::charging`).
    pub charging: ChargeContext,
    /// How many sleeping locks (`sync::Mutex`) it holds now: counted by the lock as the
    /// thread takes and releases each, so that a user copy knows whether it may take the
    /// address-space lock to fill a page (`sched::current_holds_mutex`). Only the thread
    /// itself reads or writes it.
    pub mutexes_held: AtomicU32,
    /// The CPU time it has run, in nanoseconds (phase 7.6): added by the core running it at
    /// each switch away from it and at each timer tick, from the clock the scheduler reads
    /// (`sched::account`), so the stretch it is in now counts at the next of those. Its
    /// process's own sum grows with it (`Process::cpu_ns`). 0 for an idle thread, whose time
    /// is not counted.
    pub run_ns: AtomicU64,
    /// The address of a user copy of the system call under way that faulted where it could
    /// not fill a page, plus one; 0 for none (ktest builds: `usercopy::settle_miss`). Only
    /// the thread itself reads or writes it.
    #[cfg(feature = "ktest")]
    pub missed_fill: AtomicU64,
    /// In a system call body (ktest builds: see `sched::syscall_preemptions`).
    #[cfg(feature = "ktest")]
    pub in_syscall: AtomicBool,
    /// Times the timer preempted it in a system call body.
    #[cfg(feature = "ktest")]
    pub syscall_preemptions: AtomicU32,
    /// When its deadline last woke it (`sched::wake_deadline`, the deferred-work thread of a
    /// core whose timer queue held it): that core's tick count, and the core.
    #[cfg(feature = "ktest")]
    pub deadline_woken_at: AtomicU64,
    #[cfg(feature = "ktest")]
    pub deadline_woken_on: AtomicU32,
    /// Times it was woken from a wait (through a list, a kill or its deadline).
    #[cfg(feature = "ktest")]
    pub wakes: AtomicU32,
    /// The cores it has been switched in on, by bit.
    #[cfg(feature = "ktest")]
    pub ran_on: AtomicU64,
    /// The core it was last switched in on (`u32::MAX`: never). Unlike `last_cpu`, which
    /// placement and stealing set to the core that will run it next.
    #[cfg(feature = "ktest")]
    pub ran_last: AtomicU32,
}

// SAFETY: every field but the three cells is `Sync` (a lock or an atomic) or never changes. The
// cells are never touched by two cores at once: `stack` and `user` belong to the core running
// the thread (which writes them on its way out: `context::switch`, `save_user_context`), then
// to the core switching it in, which waits for `on_cpu` to clear (Acquire, paired with the
// Release that clears it after the writes), and finally to the reaper, which takes the stack
// only once the thread has `Exited`, which happens after `on_cpu` is cleared; `link` is only
// touched under the lock of the run queue that holds the thread, and a thread is in at most
// one.
unsafe impl Sync for Thread {}
// SAFETY: as for `Sync`; the cells' contents (a stack, a charge, a raw link, a user context)
// are owned data, valid on any core.
unsafe impl Send for Thread {}

impl fmt::Debug for Thread {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Thread")
            .field("id", &self.id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What [`Thread::new_user`] makes a user thread from.
pub struct UserParts {
    pub process: Arc<Process>,
    /// Released when it is reaped.
    pub live: LiveCharges,
    pub context: UserContext,
}

impl Thread {
    /// A new, Ready kernel thread at `priority` with its own guarded kernel stack; its first
    /// switch-in enters `start(arg)`. `None` if there is no memory for the kernel stack.
    pub fn new(
        name: &'static str,
        start: extern "C" fn(usize) -> !,
        arg: usize,
        priority: u8,
    ) -> Option<Arc<Thread>> {
        Self::make(name, start, arg, priority, None, false)
    }

    /// A new, Ready user thread of `parts.process`, like [`Thread::new`], with the user
    /// registers `parts.context` and its charges. `None` if there is no memory for the kernel
    /// stack (everything passed in is dropped then); `ExitSignal::new()` cannot fail.
    pub fn new_user(
        start: extern "C" fn(usize) -> !,
        arg: usize,
        priority: u8,
        parts: UserParts,
    ) -> Option<Arc<Thread>> {
        Self::make("user", start, arg, priority, Some(parts), false)
    }

    /// A core's idle thread, entering `start(arg)` on its first switch-in.
    pub fn new_idle(start: extern "C" fn(usize) -> !, arg: usize) -> Option<Arc<Thread>> {
        Self::make("idle", start, arg, 0, None, true)
    }

    fn make(
        name: &'static str,
        start: extern "C" fn(usize) -> !,
        arg: usize,
        priority: u8,
        user: Option<UserParts>,
        idle: bool,
    ) -> Option<Arc<Thread>> {
        let (process, charge, context) = match user {
            Some(UserParts {
                process,
                live,
                context,
            }) => (Some(process), Some(live), Some(context)),
            None => (None, None, None),
        };
        let exit = ExitSignal::new();
        let kstack = kstack::alloc()?;
        let top = kstack.top();
        // SAFETY: the stack was just allocated and mapped, and nothing else uses it.
        let saved_rsp = unsafe { context::init_stack(top, start, arg) };
        Some(Arc::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name,
            process,
            exit,
            idle,
            sched: IrqSpinLock::new(SchedState {
                state: ThreadState::Ready,
                priority,
                last_cpu: 0,
                wait: WaitState::default(),
                kill: false,
                detached: false,
                joiner: None,
                exiting: None,
                ceiling: None,
                own: None,
            }),
            on_cpu: AtomicBool::new(false),
            kstack_top: top.as_u64(),
            stack: UnsafeCell::new(Stack {
                saved_rsp,
                kstack: Some(kstack),
                charge,
            }),
            link: UnsafeCell::new(Link::new()),
            user: UnsafeCell::new(context),
            charging: ChargeContext::new(),
            mutexes_held: AtomicU32::new(0),
            run_ns: AtomicU64::new(0),
            #[cfg(feature = "ktest")]
            missed_fill: AtomicU64::new(0),
            #[cfg(feature = "ktest")]
            in_syscall: AtomicBool::new(false),
            #[cfg(feature = "ktest")]
            syscall_preemptions: AtomicU32::new(0),
            #[cfg(feature = "ktest")]
            deadline_woken_at: AtomicU64::new(0),
            #[cfg(feature = "ktest")]
            deadline_woken_on: AtomicU32::new(u32::MAX),
            #[cfg(feature = "ktest")]
            wakes: AtomicU32::new(0),
            #[cfg(feature = "ktest")]
            ran_on: AtomicU64::new(0),
            #[cfg(feature = "ktest")]
            ran_last: AtomicU32::new(u32::MAX),
        }))
    }

    /// Another reference to this thread. Every `Thread` lives in an `Arc` ([`Thread::new`]
    /// makes only those), so one can be made from any reference to it.
    pub fn arc(&self) -> Arc<Thread> {
        let p: *const Thread = self;
        // SAFETY: `p` points into a live `Arc<Thread>` allocation (see above), so its strong
        // count is at least 1 while `self` is borrowed, and the new count is owned by the
        // result.
        unsafe {
            Arc::increment_strong_count(p);
            Arc::from_raw(p)
        }
    }

    /// How it ended, once reaped, and the threads waiting for that.
    pub fn exit_signal(&self) -> &Arc<ExitSignal> {
        &self.exit
    }

    pub fn kstack_top(&self) -> u64 {
        self.kstack_top
    }

    /// Where `context::switch` saves this thread's stack pointer.
    ///
    /// # Safety
    ///
    /// Only for the core switching the thread out, which is running it (`on_cpu` is set).
    pub unsafe fn saved_rsp_slot(&self) -> *mut u64 {
        // SAFETY: no reference into the cell is formed; the caller has the thread's stack.
        unsafe { &raw mut (*self.stack.get()).saved_rsp }
    }

    /// The stack pointer to switch to.
    ///
    /// # Safety
    ///
    /// Only for the core switching the thread in, once its `on_cpu` was seen clear (Acquire).
    pub unsafe fn saved_rsp(&self) -> u64 {
        // SAFETY: the last write (the switch away from it) happened before `on_cpu` cleared.
        unsafe { (*self.stack.get()).saved_rsp }
    }

    /// Saves the running core's user registers into this thread's [`UserContext`], if it is a
    /// user thread; nothing for a kernel thread.
    ///
    /// # Safety
    ///
    /// Only for the core switching the thread out, which is running it (`on_cpu` is set), with
    /// interrupts disabled.
    pub unsafe fn save_user_context(&self) {
        // SAFETY: the caller's core owns the cell while it runs the thread (see `Sync`).
        if let Some(context) = unsafe { &mut *self.user.get() } {
            context.save();
        }
    }

    /// Loads this thread's [`UserContext`] into the running core's registers, if it is a user
    /// thread; nothing for a kernel thread.
    ///
    /// # Safety
    ///
    /// Only for the core switching the thread in, once its `on_cpu` was seen clear (Acquire),
    /// with interrupts disabled.
    pub unsafe fn restore_user_context(&self) {
        // SAFETY: the last save (the switch away from it) happened before `on_cpu` cleared;
        // nothing writes the cell until this core runs the thread.
        if let Some(context) = unsafe { &*self.user.get() } {
            context.restore();
        }
    }

    /// Sets this thread's FS base to `base` (a user address) and loads it. `false` for a kernel
    /// thread, which has none.
    ///
    /// # Safety
    ///
    /// Only for the thread itself, running, with interrupts disabled (so it is not switched
    /// out, and its context not saved, meanwhile).
    pub unsafe fn set_fs_base(&self, base: u64) -> bool {
        // SAFETY: the running core owns the cell (see `Sync`), and nothing else on it runs.
        match unsafe { &mut *self.user.get() } {
            Some(context) => {
                context.set_fs_base(base);
                true
            }
            None => false,
        }
    }

    /// Takes the kernel stack and the charges released with it, to free them, and frees the
    /// user context (its FPU save area), which the charges cover too.
    ///
    /// # Safety
    ///
    /// The thread has `Exited` (it is off its stack and no core will switch to it), or it
    /// never started; and this is called once.
    pub unsafe fn take_stack(&self) -> (KernelStack, Option<LiveCharges>) {
        // SAFETY: nothing else touches the cells any more (the caller's contract): no core
        // runs the thread, saves or restores its context, or switches to it.
        let (stack, user) = unsafe { (&mut *self.stack.get(), &mut *self.user.get()) };
        drop(user.take());
        let kstack = stack
            .kstack
            .take()
            .expect("sched: a thread's stack freed twice");
        (kstack, stack.charge.take())
    }

    /// The thread's run-queue link.
    ///
    /// # Safety
    ///
    /// The pointer is only used under the lock of the run queue that holds the thread, or
    /// that is about to queue it (see `runqueue`).
    pub(super) unsafe fn link(&self) -> *mut Link {
        self.link.get()
    }
}

/// The last reference to a thread that still owns its stack (one that never started) is
/// dropped with interrupts on, outside every `IrqSpinLock`: freeing the stack shoots it down
/// on every core (`kstack::free`), which waits with interrupts on (asserted).
impl Drop for Thread {
    /// A thread that never started (or was never reaped, which only a test does) still owns
    /// its stack: it is freed, then its charge released, before the other fields (its process
    /// among them) are dropped.
    fn drop(&mut self) {
        // A reaper still raising its `SIG_EXITED` lets go of the signal first, so this drop,
        // not the reaper's, frees it (see `ExitSignal`'s "The raiser's reference").
        ExitSignal::wait_for_raiser(&self.exit);
        let stack = self.stack.get_mut();
        if let Some(kstack) = stack.kstack.take() {
            kstack::free(kstack);
        }
        drop(stack.charge.take());
    }
}
