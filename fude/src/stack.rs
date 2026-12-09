//! Handing back the stack a deep command touched (phase 7.5b Task 9).
//!
//! On Sumi a thread's stack is fill-on-touch: a page is charged to the session when the
//! thread first reaches it, and stays charged though the thread has long come back up. The
//! shell's two long-lived threads, the interpreter's and the background runtime's
//! (`fude-jobs`), are never joined, so one deep recursion on either (a function nested to
//! the depth cap reaches about 12 MiB) would stay charged to the session for its life. Each
//! of the two therefore hands the pages below its stack pointer back to the system
//! (`sumi_rt::stack::give_back_below`, the `vm_give_back` system call) once a command that
//! went deep has ended. The other threads (a task's own, `fude-task`) end with their task,
//! and their stacks go when they are joined.
//!
//! **How a thread knows it went deep:** a low-water mark of its stack pointer
//! ([`LowWater`]), noted at every shell function call ([`note_call`], from the spawner's
//! `room_for_call`, which brush calls on the calling thread as a function is entered: brush
//! patch 13). Recursion through functions is what takes a shell's stack deep, and it is what
//! the depth cap bounds. No call, no mark, no system call.
//!
//! **When it hands back:** where the thread is shallow again and the command is over: the
//! interpreter's thread at each prompt ([`settle`]), the background runtime's as each of
//! its tasks ends ([`task`]). If the mark is more than [`DEEP_BYTES`] below the stack
//! pointer there, everything below [`KEEP_BYTES`] under the stack pointer goes back. Only
//! what lies below a thread's stack pointer is ever given back, so nothing a running
//! function uses can be lost, wherever this is called; calling it where the thread is
//! shallow is what makes it worth a system call.
//!
//! **Several tasks on one thread.** The background runtime runs its tasks in turns on its
//! one thread. A task that waits holds no stack (its state is in its future, on the heap),
//! but when it runs again its nested calls are polled down to the depth they had, with no
//! function entered anew, so nothing is noted. So while another task is live the mark is
//! kept when a task ends (the stack below is handed back all the same: it is dead, and a
//! task that goes down again touches fresh pages), and the mark starts again only when the
//! last live task ends: a deep task that outlives a shallow one still hands its stack back
//! at its own end.
//!
//! The session's room is larger afterwards, which is all the two checks of a function call
//! see (the room check and the depth cap, `crate::tasks`): both hold as before.

use std::cell::Cell;

/// How far below where a thread settles a function call must have been entered for the
/// thread to hand its stack back: 256 KiB, 64 pages. A level of function nesting takes
/// about 30 KiB of stack (a 400-deep run touched 3 043 frames), so this is a recursion of
/// eight levels or so; the calls of an ordinary command stay well above it, and cost nothing.
pub const DEEP_BYTES: usize = 256 << 10;

/// What a thread keeps below its stack pointer when it hands its stack back: 16 KiB, 4
/// pages, for the calls that follow at once (the hand-back's own return, the prompt); what
/// the next command reaches below that it touches again, a page fault a page. At least the
/// one page `give_back_below` asks for (the 128 bytes below the stack pointer are the
/// running function's), and less than [`DEEP_BYTES`], so a hand-back always frees pages.
pub const KEEP_BYTES: usize = 16 << 10;

/// The lowest stack pointer a thread's function calls were entered at since the thread last
/// settled: how deep its stack went.
#[derive(Debug)]
pub struct LowWater {
    /// The lowest stack pointer noted; `usize::MAX` for none.
    low: Cell<usize>,
}

impl LowWater {
    /// A mark with nothing noted.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            low: Cell::new(usize::MAX),
        }
    }

    /// Notes a function call entered with the stack pointer at `sp`.
    pub fn note(&self, sp: usize) {
        if sp < self.low.get() {
            self.low.set(sp);
        }
    }

    /// Whether a call was entered more than [`DEEP_BYTES`] below `sp`, where the thread is
    /// now, since the mark last started. The mark stays.
    #[must_use]
    pub fn deep(&self, sp: usize) -> bool {
        let low = self.low.get();
        low != usize::MAX && sp.saturating_sub(low) > DEEP_BYTES
    }

    /// [`deep`](Self::deep), and the mark starts again from nothing.
    #[must_use]
    pub fn take_deep(&self, sp: usize) -> bool {
        let deep = self.deep(sp);
        self.low.set(usize::MAX);
        deep
    }
}

impl Default for LowWater {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    /// How deep this thread's function calls went since it last settled.
    static MARK: LowWater = const { LowWater::new() };
    /// The background tasks that have begun on this thread and not ended ([`task`]).
    static LIVE: Cell<usize> = const { Cell::new(0) };
}

/// The calling thread's stack pointer, near enough: the address of a local of this call.
#[inline(never)]
#[must_use]
pub fn stack_pointer() -> usize {
    let here = 0u8;
    std::ptr::from_ref(std::hint::black_box(&here)).addr()
}

/// Notes that a shell function is being entered on the calling thread, at the depth its
/// stack has now. Cheap: a thread-local compare.
pub fn note_call() {
    let sp = stack_pointer();
    MARK.with(|mark| mark.note(sp));
}

/// Called where the calling thread is shallow and its command is over: if a function call
/// went deep since the last time ([`LowWater::take_deep`]), hands the stack below
/// [`KEEP_BYTES`] under the stack pointer back to the system. On the host nothing is handed
/// back.
pub fn settle() {
    let sp = stack_pointer();
    MARK.with(|mark| settle_with(mark, sp, give_back));
}

/// [`settle`], with its parts given: `mark`, the stack pointer `sp` where the thread is now,
/// and `give_back`, called if the thread went deep.
pub fn settle_with(mark: &LowWater, sp: usize, give_back: impl FnOnce()) {
    if mark.take_deep(sp) {
        give_back();
    }
}

/// A task of the background runtime, from where it first runs to its end ([`task`]).
#[derive(Debug)]
#[must_use = "the task ends when this is dropped"]
pub struct Task(());

/// Says that a task of the background runtime begins on the calling thread, the runtime's
/// own. When the returned value is dropped the task is over (it ended, or was dropped
/// half-way): if a function call went deep on this thread, the stack below is handed back
/// ([`settle_task_with`]). Keep it first in the task, so that it is dropped last, when
/// nothing of the task is on the stack any more.
pub fn task() -> Task {
    LIVE.with(|live| live.set(live.get() + 1));
    Task(())
}

/// How many tasks have begun on the calling thread and not ended.
#[must_use]
pub fn live_tasks() -> usize {
    LIVE.with(Cell::get)
}

impl Drop for Task {
    fn drop(&mut self) {
        // Saturating: a task dropped on another thread than the one it began on (the
        // runtime's own end, which Fude's never reaches) must not wrap that thread's count.
        let others = LIVE.with(|live| {
            let others = live.get().saturating_sub(1);
            live.set(others);
            others
        });
        let sp = stack_pointer();
        MARK.with(|mark| settle_task_with(mark, others, sp, give_back));
    }
}

/// A task has ended on a thread where `others` tasks are still live, with the stack pointer
/// at `sp`: `give_back` is called if a call went deep since `mark` started. The mark starts
/// again only with no other task live: one that waits may be as deep, and will go down
/// there again without entering a function (the module docs).
pub fn settle_task_with(mark: &LowWater, others: usize, sp: usize, give_back: impl FnOnce()) {
    let deep = if others == 0 {
        mark.take_deep(sp)
    } else {
        mark.deep(sp)
    };
    if deep {
        give_back();
    }
}

/// Hands the calling thread's stack below [`KEEP_BYTES`] under its stack pointer back to the
/// system. An error changes nothing and is not reported: the pages then stay charged, as
/// they were before there was a way to give them back.
#[cfg(target_os = "sumi")]
fn give_back() {
    let _ = sumi_rt::stack::give_back_below(KEEP_BYTES);
}

/// On the host a stack's pages are the system's own business.
#[cfg(not(target_os = "sumi"))]
const fn give_back() {}
