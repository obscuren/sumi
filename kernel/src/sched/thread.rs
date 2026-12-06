//! The kernel thread object.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::x86_64::context;
use crate::mm::kstack::{self, KernelStack};
use crate::object::job::Charge;
use crate::object::wait::Linked;
use crate::user::Process;

pub type ThreadId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// In a run queue (the idle thread is Ready whenever it is not running, but never queued).
    Ready,
    Running,
    /// Waiting to be woken (in `join` or `block_on`).
    Blocked,
    /// Finished with this status and off its stack; waiting to be reaped by `join`.
    Exited(ExitStatus),
}

/// How a thread ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExitStatus {
    /// It called `exit` with this code.
    Exited(i64),
    /// The kernel killed it for exception `vector` (a user exception, or the fault `sysret`
    /// would have raised).
    Killed { vector: u32 },
}

/// A thread's part in a wait (`sched::block_on`); the default outside one.
#[derive(Default)]
pub struct WaitState {
    /// The nodes it has linked into waiter lists, which are on its stack: unlinked when the
    /// wait ends, or when the thread exits while linked.
    pub linked: Option<Linked>,
    /// When the timer tick wakes it, in nanoseconds since boot; `None` for never.
    pub deadline: Option<u64>,
    /// It is Blocked in the wait (not checking its condition).
    pub blocked: bool,
    /// A wakeup arrived while it was linked but not blocked: it checks again instead of
    /// blocking.
    pub pending: bool,
}

/// Ids start at 1; 0 means "no thread" in per-CPU fields.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: ThreadState,
    /// Stack pointer saved by `context::switch` while the thread is not running.
    pub saved_rsp: u64,
    /// The thread waiting in `join` for this one to exit.
    pub joiner: Option<ThreadId>,
    pub wait: WaitState,
    /// The user process this thread runs in (`None` for kernel threads). The scheduler
    /// activates its address space whenever the thread is switched in; the reference is
    /// dropped only when the thread is reaped, after it has `Exited`.
    pub process: Option<Arc<Process>>,
    /// Owned by the thread; freed by the reaper (`join`), never while the thread runs on it.
    kstack: KernelStack,
    /// For a user thread: `kstack`'s frames, charged to its process's job. Released by the
    /// reaper once it has freed the stack.
    pub kstack_charge: Option<Charge>,
}

impl Thread {
    /// A new, Ready thread with its own guarded kernel stack; its first switch-in enters
    /// `start(arg)`. `None` if there is no memory for the kernel stack.
    pub fn new(
        name: &'static str,
        start: extern "C" fn(usize) -> !,
        arg: usize,
    ) -> Option<Box<Thread>> {
        let kstack = kstack::alloc()?;
        // SAFETY: the stack was just allocated and mapped, and nothing else uses it.
        let saved_rsp = unsafe { context::init_stack(kstack.top(), start, arg) };
        Some(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name,
            state: ThreadState::Ready,
            saved_rsp,
            joiner: None,
            wait: WaitState::default(),
            process: None,
            kstack,
            kstack_charge: None,
        }))
    }

    pub fn kstack_top(&self) -> u64 {
        self.kstack.top().as_u64()
    }

    /// Consumes an exited thread, handing back its kernel stack to free and the charge for it
    /// (to drop once it is freed). Its process reference is dropped here (freeing the process
    /// if this was the last one).
    pub fn into_kstack(self) -> (KernelStack, Option<Charge>) {
        assert!(
            matches!(self.state, ThreadState::Exited(_)),
            "thread {} ({}) reaped while {:?}",
            self.id,
            self.name,
            self.state
        );
        (self.kstack, self.kstack_charge)
    }
}
