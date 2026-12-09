//! Fude's task spawner (plan 7e Task 2 fix round 1, rulings T2-I1 and T2-I2): where brush runs
//! the tasks it starts, on Sumi.
//!
//! - **Blocking tasks** (each command substitution; builtin, function and compound pipeline
//!   stages; the reader of a substitution's pipe): a `std` thread of their own with a
//!   [`THREAD_STACK`] stack, which drives the task on the caller's runtime and ends with it. A
//!   thread that cannot start (a session out of memory: a thread's stack is taken when it
//!   starts) fails the command with an error (`cannot start: no memory`), where tokio's blocking
//!   pool would panic and end the shell.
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
//! On the host Fude keeps brush's own spawner (tokio's multi-thread runtime hides neither
//! problem); the tests run this one there too, with [`Threads`] standing in for threads that
//! cannot start.

use std::cell::Cell;
use std::io;
use std::marker::PhantomData;
use std::sync::{Mutex, PoisonError};

use brush_core::extensions::TaskSpawner;
use brush_core::tasks::TaskHandle;

/// The stack of each thread the spawner starts, where brush runs every command substitution,
/// every builtin, function or compound pipeline stage, and the background tasks: about three
/// threads a level of nested substitutions. A thread's stack is memory taken when the thread
/// starts (on Sumi a memory object, committed, with a guard page): 256 frames each. Measured in
/// the fude boot: a function call level takes about 27 KiB, so 1 MiB runs a function recursing
/// 30 deep (40 overflow); a session's memory holds about 14 levels of nested substitutions, and
/// a deeper one is refused (`cannot start: no memory`), the shell living on.
pub const THREAD_STACK: usize = 1 << 20;

/// The frames a new thread must leave free beside its stack (1 MiB): the shell's heap, and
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

/// Whether a thread with a stack of `stack` bytes may start with `room` left: if after its
/// stack [`HEAP_HEADROOM`] frames and [`KERNEL_HEADROOM`] kernel bytes stay free.
#[must_use]
pub fn room_for(stack: usize, room: Room) -> bool {
    let stack_frames = (stack as u64).div_ceil(4096);
    room.frames >= stack_frames.saturating_add(HEAP_HEADROOM)
        && room.kernel_bytes >= KERNEL_HEADROOM
}

thread_local! {
    /// Whether this thread runs background tasks (see [`in_background`]).
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
}

/// Whether the calling thread runs background work: the background runtime's thread, or a
/// blocking thread started from it (or from one of those).
#[must_use]
pub fn in_background() -> bool {
    BACKGROUND.with(Cell::get)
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
}

/// `std`'s threads.
#[derive(Clone, Copy, Default)]
pub struct StdThreads;

impl Threads for StdThreads {
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        // On Sumi a thread that would leave the session's memory too low for the shell's own
        // is refused as one the system had no memory for.
        #[cfg(target_os = "sumi")]
        if let Some(room) = crate::sumi::room()
            && !room_for(stack, room)
        {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn(body)
            .map(drop)
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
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
                let join = runtime.spawn(future);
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
    let (tx, rx) = tokio::sync::oneshot::channel();
    let background = in_background();
    let body: Box<dyn FnOnce() + Send> = Box::new(move || {
        BACKGROUND.with(|b| b.set(background));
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
