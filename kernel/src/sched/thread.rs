//! The kernel thread object.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::x86_64::context;
use crate::mm::kstack::{self, KernelStack};

pub type ThreadId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// In a run queue (the idle thread is Ready whenever it is not running, but never queued).
    Ready,
    Running,
    /// Waiting to be woken (e.g. in `join`).
    Blocked,
    /// Finished with this exit code and off its stack; waiting to be reaped by `join`.
    Exited(i64),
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
    /// Owned by the thread; freed by the reaper (`join`), never while the thread runs on it.
    kstack: KernelStack,
}

impl Thread {
    /// A new, Ready thread with its own guarded kernel stack; its first switch-in enters
    /// `start(arg)`.
    pub fn new(name: &'static str, start: extern "C" fn(usize) -> !, arg: usize) -> Box<Thread> {
        let kstack = kstack::alloc();
        // SAFETY: the stack was just allocated and mapped, and nothing else uses it.
        let saved_rsp = unsafe { context::init_stack(kstack.top(), start, arg) };
        Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name,
            state: ThreadState::Ready,
            saved_rsp,
            joiner: None,
            kstack,
        })
    }

    pub fn kstack_top(&self) -> u64 {
        self.kstack.top().as_u64()
    }

    /// Consumes an exited thread, handing back its kernel stack to free.
    pub fn into_kstack(self) -> KernelStack {
        assert!(
            matches!(self.state, ThreadState::Exited(_)),
            "thread {} ({}) reaped while {:?}",
            self.id,
            self.name,
            self.state
        );
        self.kstack
    }
}
