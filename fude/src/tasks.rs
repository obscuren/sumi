//! Fude's task spawner (plan 7e Task 2 fix round 1, rulings T2-I1 and T2-I2): where brush runs
//! the tasks it starts, on Sumi.
//!
//! - **Blocking tasks** (each command substitution; builtin, function and compound pipeline
//!   stages; the reader of a substitution's pipe): a `std` thread of their own with a
//!   [`THREAD_STACK`] stack, which drives the task on the caller's runtime and ends with it
//!   (joined at the next thread start or prompt, which frees its stack: [`Started`]). A
//!   thread that cannot start (a session out of memory) fails the command with an error
//!   (`cannot start: no memory`), where tokio's blocking pool would panic and end the shell;
//!   so does one nested deeper than [`SUBSTITUTION_DEPTH_MAX`] (`cannot start: substitutions
//!   nested too deep`).
//! - **Concurrent tasks** (`cmd &`, coprocesses, process substitutions): a second
//!   `current_thread` runtime, on a thread of its own (started at the first such task), so they
//!   run while the interpreter's thread waits in the editor's read, which does not yield.
//!   Everything they wait for they wait for through the reactor (`tokio::sync`, whose wakers
//!   work across runtimes).
//!
//! A task knows whether it runs in the background ([`in_background`]): the background runtime's
//! thread says so, and so does every blocking thread a background task starts. Fude's Sumi
//! launcher puts only what runs outside the background in front (plan 7e Task 3: `cmd &` is
//! never the terminal's front job).
//!
//! Ended threads are joined (at the next thread start or prompt) only once they have finished,
//! with no deadline (a thread's tail is its trivial TLS destructors and the kernel's end), and
//! never under a lock a thread's tail may take (the first `&` task's start joins under the
//! background runtime's lock, which no tail takes).
//!
//! On the host Fude keeps brush's own spawner (tokio's multi-thread runtime hides neither
//! problem); the tests run this one there too, with [`Threads`] standing in for threads that
//! cannot start.

use std::cell::Cell;
use std::io;
use std::marker::PhantomData;
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;

use brush_core::extensions::TaskSpawner;
use brush_core::tasks::TaskHandle;

/// The stack of each thread the spawner starts, where brush runs every command substitution,
/// every builtin, function or compound pipeline stage, and the background tasks: about two
/// threads a level of nested substitutions (its own, and its pipe's reader). Since phase 7.5b
/// Task 3 a thread's stack is fill-on-touch (`std`'s thread object, invariant T3): a page is
/// taken when the thread first touches it, so 16 MiB costs only what a task's recursion
/// reaches, and the depth caps ([`SUBSTITUTION_DEPTH_MAX`], Sumi's `FUNCTION_DEPTH_MAX`)
/// keep the deepest run inside the session's budget (measured: `sumi/mod.rs`'s notes). Before,
/// a 1 MiB stack was taken whole at the thread's start (256 frames), which held a function
/// recursing 30 deep and 12 nested substitutions in a session's memory.
pub const THREAD_STACK: usize = 16 << 20;

/// The frames a thread takes as it starts, before its task runs (phase 7.5b Task 3): its
/// thread-local area and first stack pages (fill-on-touch, so the first few), the page tables
/// of a fresh range (at most three) and the shell's own heap for it; 32 as a bound
/// ([`room_for`]). What its task touches later is bounded by the depth caps.
pub const THREAD_START_FRAMES: u64 = 32;

/// The frames a new thread must leave free beside its start (1 MiB): the shell's heap, and
/// the messages it sends, as it reports the refused command and unwinds. Without it a thread
/// could take the session's last frames and the shell's next allocation abort it (plan 7e
/// Task 3: the fude boot's 24-deep substitutions ended the session).
pub const HEAP_HEADROOM: u64 = 256;

/// The kernel heap bytes a new thread must leave free (the shell's messages and handles).
pub const KERNEL_HEADROOM: u64 = 256 << 10;

/// What the shell's session has left: its caps in force less its use.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    /// Frames.
    pub frames: u64,
    /// Kernel heap bytes.
    pub kernel_bytes: u64,
}

/// Whether a thread may start with `room` left: if after its start ([`THREAD_START_FRAMES`])
/// [`HEAP_HEADROOM`] frames and [`KERNEL_HEADROOM`] kernel bytes stay free. Its stack is not
/// counted: fill-on-touch, it is paid as the thread's task goes deeper (phase 7.5b Task 3),
/// which the depth caps bound.
#[must_use]
pub fn room_for(room: Room) -> bool {
    room.frames >= THREAD_START_FRAMES + HEAP_HEADROOM && room.kernel_bytes >= KERNEL_HEADROOM
}

/// The frames a shell function call must leave free (2 MiB; phase 7.5b Task 3 fix round 1,
/// review I-1): [`HEAP_HEADROOM`] for the shell's heap as it reports the refused call and
/// unwinds, and 256 frames for the levels the shell's other threads may touch at the same time,
/// each of which passed the same check with the same room. That part rests on two measured
/// numbers, and holds only as far as they do: a level of `f() { f; }` touches about 8 frames,
/// stack and heap together (a 400-deep run touched 3 043; a body with compound commands
/// around its call touches more: 11 frames of stack alone in the heaviest measured,
/// [`STACK_HEADROOM`]), and the session's kernel heap holds about 30 threads (a thread takes
/// about 137 KiB of it, `SUBSTITUTION_DEPTH_MAX`'s notes). So 256 frames are 32 threads'
/// levels of the plain body, entered at the same moment, and fewer than 23 of the heaviest.
///
/// Each thread's stack is fill-on-touch, paid from the session's budget as it is touched, and
/// what a thread touched stays taken until the thread is joined (the interpreter's and the
/// background runtime's are never joined: each hands its stack back once a command that
/// went deep is over and no task is live on the thread, `crate::stack`, so it holds a deep
/// run's pages only while the command line runs, or its background tasks do):
/// `FUNCTION_DEPTH_MAX` bounds one chain of calls (its thread's
/// stack), not the sum over the shell's threads (several runaway pipeline stages at once
/// would pass the session's budget, six in the fude-start boot, and the touch with no room
/// kill the shell). So every call is measured against the session's room as it is entered
/// ([`ThreadSpawner`]'s `room_for_call`, brush patch 13) and refused, failing its command, once
/// the room is this low.
///
/// The check stands only where a function is entered. A task that waits deep in a recursion
/// and runs again is polled down to its old depth with no function entered, so with no
/// check: those touches must cost nothing, which is why a thread hands no stack back while
/// a task is live on it (`crate::stack`; Task 9 fix round 1, review I-1).
pub const CALL_HEADROOM: u64 = HEAP_HEADROOM + 256;

/// Whether a shell function call may be entered with `room` left: if [`CALL_HEADROOM`] frames
/// and [`KERNEL_HEADROOM`] kernel bytes are free.
#[must_use]
pub fn room_for_call(room: Room) -> bool {
    room.frames >= CALL_HEADROOM && room.kernel_bytes >= KERNEL_HEADROOM
}

/// The stack a shell function call must leave below it on the thread that makes it (1 MiB;
/// the final review's I-2). The depth cap (Sumi's `FUNCTION_DEPTH_MAX`, 400) counts calls, and
/// what a level takes of the stack depends on the function's body: every compound command
/// around the call (`for`, `while`, `if`, `case`, a group) is a layer of brush's nested
/// futures. Measured in the fude-start boot from the thread's own bounds, on the
/// interpreter's 16 MiB stack:
///
/// | the function's body | a level | 400 levels |
/// |---|---|---|
/// | `f() { f; }` | 13.7 KiB | 5.4 MiB |
/// | the call inside `for`, `if` and `case` | 35.9 KiB | 14.0 MiB (1.9 MiB left) |
/// | that with a `while`, two locals and an argument | 43.5 KiB | past the end (near level 376) |
///
/// The third (measured 100 deep; the levels in brackets here are reckoned from that) reached
/// the guard page under the stack before the cap, and the touch killed the shell (the kernel's
/// line: `fude: killed by #PF`). So a call is refused once its thread has less than this left
/// (the third body: near level 353), which fails the command and leaves the shell alive.
/// 1 MiB is 23 levels of the heaviest body measured, where only what one level touches below
/// its own entry lies between two checks; a body would need over a hundred compound commands
/// nested in one another to pass it in one level.
///
/// As the room check, this one stands only where a function is entered: a recursion that
/// enters none (a file that sources itself, a self-`eval`) is bounded by neither.
pub const STACK_HEADROOM: usize = 1 << 20;

/// Whether a shell function call may be entered with `left` bytes of the calling thread's
/// stack below it: if at least [`STACK_HEADROOM`] are.
#[must_use]
pub const fn stack_room_for_call(left: usize) -> bool {
    left >= STACK_HEADROOM
}

/// The deepest the spawner's threads nest (phase 7.5b Task 3): a thread started from a thread
/// at this depth is refused (`cannot start: substitutions nested too deep`). Each command
/// substitution is a thread started from the thread of the level around it (the interpreter's
/// is depth 0), so `$( )` nested this deep runs and one more is refused; a builtin, function or
/// compound pipeline stage inside one is a level too. A thread's stack is fill-on-touch, so its
/// start no longer stops a nesting that would pass the session's budget, where the touch that
/// has no room kills the shell. Brush's parser takes 32 nested in one word; deeper nesting
/// comes through a function (`n() { echo $(n …); }`), which Sumi's `FUNCTION_DEPTH_MAX` bounds
/// as well.
///
/// Measured (`sumi/mod.rs`, `INTERPRETER_STACK`'s notes): a level takes about 68 frames and
/// 137 KiB of kernel heap, and the session's kernel heap, not its frames, ends a nesting first:
/// 26 levels deep the 27th thread was refused for want of kernel heap ([`KERNEL_HEADROOM`]),
/// with 9 437 frames still free. So the cap is the largest multiple of 4 below that edge: 24
/// levels take about 2 650 frames (leaving the session over 9 000, far more than 2 MiB) and
/// leave about 400 KiB of kernel heap, three levels' worth, for whatever else the session holds.
/// A level takes about 0.19 s. (That margin was measured before Fude's own editor had a
/// thread, phase 7.5b Task 7: the editor's thread holds one thread's share of the same heap,
/// about 137 KiB, for the whole session, so about two levels' worth are left now. Reckoned,
/// not measured again; the fude boot's step at the cap passes with the editor running.)
pub const SUBSTITUTION_DEPTH_MAX: usize = 24;

thread_local! {
    /// Whether this thread runs background tasks (see [`in_background`]).
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
    /// How deep this thread is among the spawner's threads (see [`SUBSTITUTION_DEPTH_MAX`]).
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Whether the calling thread runs background work: the background runtime's thread, or a
/// blocking thread started from it (or from one of those).
#[must_use]
pub fn in_background() -> bool {
    BACKGROUND.with(Cell::get)
}

/// Makes the calling thread one that runs background work, for its life: the thread of Fude's
/// editor on Sumi (`crate::sumi::editor`), where a completion or a hint may start a program
/// while a line is being read. Such a program is never the terminal's front job, which stays
/// the shell's own: the editor reads the keys there.
pub fn set_background() {
    BACKGROUND.with(|b| b.set(true));
}

/// How the spawner starts threads: `std`'s ([`StdThreads`]); the tests' stand-ins for a
/// system that has no memory for another.
pub trait Threads: Clone + Default + Send + Sync + 'static {
    /// Starts `body` on a new thread named `name` with a stack of `stack` bytes.
    ///
    /// # Errors
    ///
    /// If the thread cannot start (`body` is dropped).
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()>;

    /// Where the background runtime's handle is kept once its thread runs (one a kind of
    /// threads).
    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>>;

    /// What the threads' budget has left (the session's room), `None` if unknown: then every
    /// shell function call has room ([`room_for_call`]).
    fn room() -> Option<Room> {
        None
    }

    /// How much of the calling thread's stack is left below its stack pointer, in bytes,
    /// `None` if unknown: then no shell function call is refused for its stack
    /// ([`stack_room_for_call`]).
    fn stack_left() -> Option<usize> {
        None
    }
}

/// `std`'s threads.
#[derive(Clone, Copy, Default)]
pub struct StdThreads;

impl Threads for StdThreads {
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        STARTED.start(name, stack, body, session_room)
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
    }

    fn room() -> Option<Room> {
        session_room()
    }

    fn stack_left() -> Option<usize> {
        crate::stack::left()
    }
}

/// The threads [`StdThreads`] started and has not joined.
static STARTED: Started = Started::new();

/// Joins the task threads that have ended (see [`Started::join_ended`]): how many. Fude's Sumi
/// launcher calls it at each prompt, so the memory of a command's threads is free once the
/// command is done.
pub fn join_ended() -> usize {
    STARTED.join_ended()
}

/// What the shell's session has left: its job's caps less its use.
#[cfg(target_os = "sumi")]
fn session_room() -> Option<Room> {
    crate::sumi::room()
}

/// On the host nothing is measured.
#[cfg(not(target_os = "sumi"))]
const fn session_room() -> Option<Room> {
    None
}

/// Task threads started and not yet joined (ruling T3c-C2, Task 2 re-review N1).
///
/// Sumi's `std` frees a detached thread's stack only when a later thread starts, and the room
/// check comes before that: the stacks of ended threads (then 257 frames each, taken whole;
/// since phase 7.5b what each touched) counted as used, so
/// after a command at the session's edge (the fude boot's 24-deep substitutions) a thread could
/// be refused with only dead threads in the way. A joined thread's stack is unmapped at once,
/// so the spawner keeps each thread's handle and joins the ended ones before it measures the
/// room for the next.
pub struct Started {
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl Started {
    /// No threads.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Starts `body` on a new thread named `name` with a stack of `stack` bytes, if `room` (the
    /// session's memory left, measured after the ended threads are joined; `None` if unknown)
    /// has room for it beside the shell's heap ([`room_for`]); keeps its handle.
    ///
    /// # Errors
    ///
    /// `OutOfMemory` if there is no room; the error of `std`'s spawn if the thread cannot start
    /// (`body` is dropped).
    pub fn start(
        &self,
        name: &str,
        stack: usize,
        body: Box<dyn FnOnce() + Send>,
        room: impl FnOnce() -> Option<Room>,
    ) -> io::Result<()> {
        // The ended threads' stacks are free once they are joined, before the room is
        // measured. A thread that would leave the session's memory too low for the shell's own
        // is refused as one the system had no memory for.
        self.join_ended();
        if let Some(room) = room()
            && !room_for(room)
        {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        let handle = std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn(body)?;
        self.handles().push(handle);
        Ok(())
    }

    /// Joins the threads that have ended (their stacks freed): how many.
    pub fn join_ended(&self) -> usize {
        let ended: Vec<_> = self.handles().extract_if(.., |h| h.is_finished()).collect();
        let count = ended.len();
        for handle in ended {
            // A task's panic has ended its thread already; joining only frees what it held.
            let _ = handle.join();
        }
        count
    }

    /// The threads started and not joined, running or ended.
    #[must_use]
    pub fn unjoined(&self) -> usize {
        self.handles().len()
    }

    /// The threads that have ended and are not joined.
    #[must_use]
    pub fn ended(&self) -> usize {
        self.handles().iter().filter(|h| h.is_finished()).count()
    }

    fn handles(&self) -> std::sync::MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for Started {
    fn default() -> Self {
        Self::new()
    }
}

/// Fude's task spawner (see the module docs).
#[derive(Clone, Copy, Default)]
pub struct ThreadSpawner<T: Threads = StdThreads> {
    _threads: PhantomData<T>,
}

impl<T: Threads> TaskSpawner for ThreadSpawner<T> {
    fn spawn<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match background::<T>() {
            Ok(runtime) => {
                // The background runtime's thread lives as long as the shell, and its tasks
                // run on it in turns: each is counted there, and when the last one live has
                // ended the thread hands back the stack a deep function call touched; never
                // while another task is live, which may wait as deep and would touch its
                // depth again unchecked (`crate::stack`, phase 7.5b Task 9, review I-1).
                let join = runtime.spawn(crate::stack::counted(future));
                TaskHandle::from_future(async move {
                    join.await
                        .map_err(|e| brush_core::ErrorKind::TaskError(Box::new(e)).into())
                })
            }
            Err(e) => failed(e),
        }
    }

    fn spawn_blocking<F>(
        &self,
        future: F,
    ) -> impl Future<Output = TaskHandle<F::Output>> + Send + use<T, F>
    where
        F: Future + Send + 'static,
        F::Output: Send + Sync + 'static,
    {
        std::future::ready(blocking::<T, F>(future))
    }

    fn room_for_call(&self) -> io::Result<()> {
        // How deep this thread's stack is as the function is entered: what tells the
        // thread, once the command is over, whether to hand its stack back.
        crate::stack::note_call();
        // The thread's own stack first (the final review's I-2): the session may have room
        // for pages this stack no longer has.
        if T::stack_left().is_some_and(|left| !stack_room_for_call(left)) {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "no room left on the stack",
            ));
        }
        match T::room() {
            Some(room) if !room_for_call(room) => Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "no room in the session's memory",
            )),
            _ => Ok(()),
        }
    }
}

/// `future` driven on the caller's runtime by a thread of its own: its handle, or an error if
/// the thread cannot start.
fn blocking<T: Threads, F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + Sync + 'static,
{
    let runtime = match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime,
        Err(e) => return failed(io::Error::other(e)),
    };
    let depth = DEPTH.with(Cell::get);
    if depth >= SUBSTITUTION_DEPTH_MAX {
        return failed(io::Error::other(
            "cannot start: substitutions nested too deep",
        ));
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let background = in_background();
    let body: Box<dyn FnOnce() + Send> = Box::new(move || {
        BACKGROUND.with(|b| b.set(background));
        DEPTH.with(|d| d.set(depth + 1));
        // The caller may have stopped waiting: then the output has no taker.
        let _ = tx.send(runtime.block_on(future));
    });
    match T::start("fude-task", THREAD_STACK, body) {
        Ok(()) => TaskHandle::from_future(async move {
            rx.await.map_err(|_| {
                brush_core::Error::from(io::Error::other(
                    "a task's thread ended without its result",
                ))
            })
        }),
        Err(e) => failed(cannot_start(e)),
    }
}

/// The handle of the background runtime, its thread started at the first call.
fn background<T: Threads>() -> io::Result<tokio::runtime::Handle> {
    let mut kept = T::background()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(runtime) = kept.as_ref() {
        return Ok(runtime.clone());
    }
    // The runtime is made on its own thread, so a thread that cannot start drops nothing but
    // the sender (a runtime dropped in an async context would panic).
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let body: Box<dyn FnOnce() + Send> = Box::new(move || {
        BACKGROUND.with(|b| b.set(true));
        match tokio::runtime::Builder::new_current_thread().build() {
            Ok(runtime) => {
                let _ = tx.send(Ok(runtime.handle().clone()));
                // Drives the tasks spawned on it, for the life of the shell.
                runtime.block_on(std::future::pending::<()>());
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
    });
    T::start("fude-jobs", THREAD_STACK, body).map_err(cannot_start)?;
    let runtime = rx
        .recv()
        .map_err(|_| io::Error::other("the background thread ended at its start"))??;
    *kept = Some(runtime.clone());
    Ok(runtime)
}

/// A task that did not start: its handle gives `error`.
fn failed<O: Send + 'static>(error: io::Error) -> TaskHandle<O> {
    TaskHandle::from_future(async move { Err(error.into()) })
}

/// A thread that could not start, as the command's error: `cannot start: no memory` when the
/// system had none for its stack.
fn cannot_start(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::OutOfMemory {
        io::Error::new(e.kind(), "cannot start: no memory")
    } else {
        io::Error::new(e.kind(), format!("cannot start: {e}"))
    }
}
