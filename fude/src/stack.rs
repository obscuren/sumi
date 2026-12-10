//! Handing back the stack a deep command touched (phase 7.5b Task 9).
//!
//! On Sumi a thread's stack is fill-on-touch: a page is charged to the session when the
//! thread first reaches it, and stays charged though the thread has long come back up. The
//! shell's two long-lived threads, the interpreter's and the background runtime's
//! (`fude-jobs`), are never joined, so one deep recursion on either (a function nested to
//! the depth cap reaches 5.4 MiB down, and one with compound commands around its call
//! nearly the whole 16) would stay charged to the session for its life. Each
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
//! **When it hands back:** where the thread is shallow again, the command is over, and
//! nothing that may still be deep will run on the thread again (below): the interpreter's
//! thread at each prompt ([`settle`]), the background runtime's as the last of its live
//! tasks ends ([`counted`]). If the mark is more than [`DEEP_BYTES`] below the stack
//! pointer there, everything below [`KEEP_BYTES`] under the stack pointer goes back.
//!
//! **Never under a task that waits.** Only what lies below a thread's stack pointer is ever
//! given back, so no data can be lost. But a task that waits (for a program it started,
//! say) deep in a recursion holds no stack while it waits (its state is in its future, on
//! the heap), and when it runs again it is polled down to the depth it had, touching every
//! page on the way, with no function entered anew: so no room check
//! (`crate::tasks::room_for_call`) stands before those touches. While the pages are still
//! there that costs nothing. Had they been handed back meanwhile, the task would charge its
//! whole depth again, 1 400 frames and more at the depth cap, against a session that may have
//! no such room left: the touch that kills the shell (review I-1 of Task 9). So every
//! future that runs in turns with others on one of the two threads is *counted* on it from
//! its first turn to its end ([`counted`], [`counted_beside`], [`live_tasks`]), and **a
//! thread hands nothing back while a counted task is live on it**; the mark is kept, and
//! the hand-back comes when the last one has ended. The cost: a background task that lives
//! long delays its thread's hand-back until it ends, which is never worse than before Task 9,
//! when no stack ever went back.
//!
//! - The background runtime's thread runs nothing but counted tasks (`ThreadSpawner::spawn`
//!   wraps each in [`counted`]; its own future waits for ever, shallow): the end of the last
//!   live one is where it hands back.
//! - The interpreter's thread runs the shell's one main future, which reads a line and runs
//!   it, one after the other: at the prompt nothing of the last line is left (a foreground
//!   program stopped with Ctrl+Z does not keep its function waiting: brush's wait returns
//!   `Stopped` and the function runs on; `fg` waits for the program anew, from the top).
//!   A function that is a stage of a pipeline runs on a task thread of its own. The one
//!   other kind of future on its runtime is a run of `crate::capture` (the user's `prompt`
//!   function, a peek), which can outlive the capture it was started for: cut short, it is
//!   dropped only at the runtime's next turn, and one that closed its output early runs on.
//!   It is counted with [`counted_beside`], whose end hands nothing back (the main future
//!   may be deep in a command just then); the next prompt does.
//!
//! The session's room is larger afterwards, which is all the two checks of a function call
//! see (the room check and the depth cap, `crate::tasks`): both hold as before.

use std::cell::Cell;
use std::pin::Pin;
use std::task::{Context, Poll};

/// How far below where a thread settles a function call must have been entered for the
/// thread to hand its stack back: 256 KiB, 64 pages. A level of function nesting takes
/// 14 to 44 KiB of stack by its body (`crate::tasks::STACK_HEADROOM` has the measurements), so
/// this is a recursion of 6 to 19 levels; the calls of an ordinary command stay well above
/// it, and cost nothing.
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
    /// now, since the last time this was asked. The mark starts again from nothing.
    #[must_use]
    pub fn take_deep(&self, sp: usize) -> bool {
        let low = self.low.replace(usize::MAX);
        low != usize::MAX && sp.saturating_sub(low) > DEEP_BYTES
    }
}

impl Default for LowWater {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    /// How deep this thread's function calls went since it last handed its stack back (or
    /// found it shallow, with no counted task live).
    static MARK: LowWater = const { LowWater::new() };
    /// The counted tasks that have begun on this thread and not ended ([`live_tasks`]).
    static LIVE: Cell<usize> = const { Cell::new(0) };
    /// How often this thread handed its stack back ([`handed_back`]).
    static HANDED: Cell<usize> = const { Cell::new(0) };
}

/// The calling thread's stack pointer, near enough: the address of a local of this call.
#[inline(never)]
#[must_use]
pub fn stack_pointer() -> usize {
    let here = 0u8;
    std::ptr::from_ref(std::hint::black_box(&here)).addr()
}

/// How much of the calling thread's stack lies below its stack pointer, in bytes: what the
/// thread may still grow into before it reaches the guard page under its stack. From the
/// stack's real bounds, as `std` knows them for every thread it started and for the main
/// thread (`std::os::sumi::thread::stack_bounds`, what `sumi_rt::stack::give_back_below`
/// goes by). `None` if the bounds are not known.
#[cfg(target_os = "sumi")]
#[must_use]
pub fn left() -> Option<usize> {
    let (low, top) = std::os::sumi::thread::stack_bounds()?;
    let sp = stack_pointer();
    (low < sp && sp <= top).then(|| sp - low)
}

/// On the host a thread's stack is the system's own business: unknown.
#[cfg(not(target_os = "sumi"))]
#[must_use]
pub const fn left() -> Option<usize> {
    None
}

/// Notes that a shell function is being entered on the calling thread, at the depth its
/// stack has now. Cheap: a thread-local compare.
pub fn note_call() {
    let sp = stack_pointer();
    MARK.with(|mark| mark.note(sp));
}

/// Called on a thread that is shallow, with its command over: the interpreter's, at the
/// prompt. If no counted task is live on the thread and a function call went deep since the
/// mark started, hands the stack below [`KEEP_BYTES`] under the stack pointer back to the
/// system ([`settle_with`]); whether it did. On the host nothing goes back, but the answer
/// is the same.
pub fn settle() -> bool {
    let sp = stack_pointer();
    let live = live_tasks();
    MARK.with(|mark| settle_with(mark, live, sp, hand_back))
}

/// The rule of [`settle`] and of a counted task's end, with its parts given: `live` counted
/// tasks are live on the thread, its stack pointer is at `sp`, and `give_back` is called
/// (and `true` returned) if nothing is live and a call went deep since `mark` started.
/// With a task live nothing is given back and the mark is kept: that task may wait as deep
/// as the mark, and would touch its depth again with no room check (the module docs).
pub fn settle_with(mark: &LowWater, live: usize, sp: usize, give_back: impl FnOnce()) -> bool {
    let deep = live == 0 && mark.take_deep(sp);
    if deep {
        give_back();
    }
    deep
}

/// How many counted tasks have begun on the calling thread and not ended ([`counted`],
/// [`counted_beside`]).
#[must_use]
pub fn live_tasks() -> usize {
    LIVE.with(Cell::get)
}

/// How often the calling thread has handed its stack back (on the host: would have).
#[must_use]
pub fn handed_back() -> usize {
    HANDED.with(Cell::get)
}

/// `future`, counted as a task of the thread that runs it, **the background runtime's**:
/// from its first turn to its end the thread hands nothing back, and if it was the last
/// counted task live there when it ends (done, or dropped half-way), the thread hands its
/// stack back if a call went deep ([`settle_with`]). For a thread that runs nothing but
/// counted tasks.
pub fn counted<F: Future>(future: F) -> Counted<F> {
    Counted::new(future, true)
}

/// `future`, counted as a task that runs **beside its thread's own work** (the `prompt`
/// function's run, on the interpreter's runtime): from its first turn to its end the thread
/// hands nothing back. Its end hands nothing back either, for the thread's own work may be
/// deep in a command at that moment; the thread's next [`settle`] does.
pub fn counted_beside<F: Future>(future: F) -> Counted<F> {
    Counted::new(future, false)
}

/// A future counted on the thread that runs it ([`counted`], [`counted_beside`]). The
/// count is the thread's own: it means what it says on a runtime of one thread, as both of
/// Fude's are on Sumi.
#[derive(Debug)]
#[must_use = "futures do nothing unless polled"]
pub struct Counted<F> {
    // The order of these two fields is their order of dropping: the future first, its
    // nested state unwound, and only then the count, when nothing of the task is on the
    // stack any more.
    /// The future itself.
    future: Pin<Box<F>>,
    /// The task's count on its thread, from its first turn to its end.
    live: Option<Live>,
    /// Whether its end hands the thread's stack back, if it was the last one live.
    settles: bool,
}

impl<F> Counted<F> {
    fn new(future: F, settles: bool) -> Self {
        Self {
            future: Box::pin(future),
            live: None,
            settles,
        }
    }
}

impl<F: Future> Future for Counted<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // `Counted` is `Unpin`: the future is pinned in its own box.
        let this = &mut *self;
        if this.live.is_none() {
            this.live = Some(Live::begin(this.settles));
        }
        let output = std::task::ready!(this.future.as_mut().poll(cx));
        // Done: the nested calls have returned, so nothing of the task is below here.
        this.live = None;
        Poll::Ready(output)
    }
}

/// One counted task, live on the thread it began on.
#[derive(Debug)]
struct Live {
    /// See [`Counted`]'s `settles`.
    settles: bool,
}

impl Live {
    fn begin(settles: bool) -> Self {
        LIVE.with(|live| live.set(live.get() + 1));
        Self { settles }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // Saturating: a task that ends on another thread than the one it began on (a
        // runtime of several threads, which Fude's on Sumi are not) must not wrap that
        // thread's count.
        let left = LIVE.with(|live| {
            let left = live.get().saturating_sub(1);
            live.set(left);
            left
        });
        if self.settles {
            let sp = stack_pointer();
            MARK.with(|mark| settle_with(mark, left, sp, hand_back));
        }
    }
}

/// Hands the calling thread's stack back, and counts it.
fn hand_back() {
    HANDED.with(|handed| handed.set(handed.get() + 1));
    give_back();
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
