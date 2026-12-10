//! Threads: starting, joining, sleeping and yielding, over the kernel's `thread_create`,
//! `thread_exit` and `wait_one` (`SIG_EXITED`).
//!
//! A new thread's stack and thread-local area are one fill-on-touch memory object in the
//! port's own zone (`tls::ThreadArea`, plan 7b ruling G11; fill-on-touch since phase 7.5b Task
//! 3): its stack is 2 MiB unless the program asks otherwise (as on Linux), at least 64 KiB and
//! at most 256 MiB (`sumi_abi::layout::STACK_MIN`, `STACK_MAX`: a smaller request is raised, a
//! larger one refused), and each page is taken only when the thread first touches it. The thread sets its FS base, runs `std`'s start
//! and the closure, then its thread-local destructors and `rt::thread_cleanup` (as hermit
//! does), and ends with `thread_exit(0)`. `join` waits for `SIG_EXITED`, after which nothing
//! runs on the stack, and unmaps the object; its range is mapped again by a later thread
//! (`tls::map_in_region`).
//!
//! A thread whose `Thread` is dropped unjoined (a dropped `JoinHandle`, and every scoped
//! thread: `thread::scope` waits for its threads' results, never joins them here) is
//! detached: it runs on, and its handle and memory go on [`DETACHED`]. Each `Thread::new` and
//! each `join` first reaps the listed threads that have ended (a wait with deadline 0, which
//! never blocks): unmaps their memory and closes their handles (plan 7b Task 5 fix round, I1).
//! Their thread-local destructors already ran, on the thread itself before it ended. So a
//! program holds the memory of at most its live threads and of those that ended since its
//! last `Thread::new` or `join`; what is still listed at exit goes with the process.
//!
//! Lock order: [`DETACHED`]'s lock, then the region's free list (`tls::FREE`), then the heap;
//! none is taken under a later one.

use sumi_sys::{SIG_EXITED, WAIT_FOREVER};

use crate::io;
use crate::num::NonZero;
use crate::ptr;
use crate::sync::atomic::{Atomic, AtomicU32};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::tls::{Locked, ThreadArea, set_stack, unmap_in_region};
use crate::sys::pal::{abort_internal, error};
use crate::thread::ThreadInit;
use crate::time::Duration;

/// A thread this process started; dropping it unjoined detaches it (see [`DETACHED`]).
pub struct Thread(Option<Started>);

/// A started thread's handle and memory.
struct Started {
    /// The kernel's handle to the thread, closed on drop.
    handle: OwnedHandle,
    /// Its object's address (`ThreadArea::base`) and size.
    base: u64,
    bytes: u64,
}

impl Started {
    /// Whether the thread has ended: a wait with deadline 0 checks once, never blocking.
    fn has_ended(&self) -> bool {
        sumi_sys::wait_one(self.handle.sys(), SIG_EXITED, 0).is_ok()
    }

    /// Gives back the memory of a thread that has ended (nothing runs on its stack), and
    /// closes its handle.
    fn release(self) {
        unmap_in_region(self.bytes, self.base);
    }
}

/// Threads dropped unjoined that may not have ended yet.
static DETACHED: Locked<Vec<Started>> = Locked::new(Vec::new());

/// Releases every listed thread that has ended. One wait per listed thread.
fn reap() {
    DETACHED.with(|list| {
        let mut i = 0;
        while i < list.len() {
            if list[i].has_ended() {
                list.swap_remove(i).release();
            } else {
                i += 1;
            }
        }
    });
}

/// A thread's stack unless the program asks otherwise: 2 MiB, as on Linux. Fill-on-touch, so
/// a thread pays only for what it touches.
pub const DEFAULT_MIN_STACK_SIZE: usize = 2 << 20;

/// A thread's stack in whole pages: `stack` raised to [`STACK_MIN`] and rounded up to a page;
/// `InvalidInput` over [`STACK_MAX`] (spec §3: a stack is never clamped down).
///
/// [`STACK_MIN`]: sumi_abi::layout::STACK_MIN
/// [`STACK_MAX`]: sumi_abi::layout::STACK_MAX
fn stack_size(stack: usize) -> io::Result<u64> {
    use sumi_abi::layout::{STACK_MAX, STACK_MIN};
    match u64::try_from(stack) {
        Ok(stack) if stack <= STACK_MAX => Ok(stack.max(STACK_MIN).next_multiple_of(4096)),
        _ => Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "a thread's stack may be at most 256 MiB"
        )),
    }
}

/// What a new thread is given: `std`'s start of it, its thread pointer, and where its stack
/// lies (its lowest address and its top).
struct Start {
    init: Box<ThreadInit>,
    tp: u64,
    stack: (u64, u64),
}

impl Thread {
    /// Starts a thread with a stack of at least `stack` bytes running `init`, after reaping
    /// the detached threads that have ended. `InvalidInput` for a stack over 256 MiB;
    /// `OutOfMemory` when the job has no room for the thread's start.
    ///
    /// # Safety
    ///
    /// `std`'s interface: see `thread::Builder::spawn_unchecked`. Nothing `init` refers to is
    /// used after `join` returns: the thread has ended by then.
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        let stack = stack_size(stack)?;
        reap();
        let area = ThreadArea::map(stack).map_err(error)?;
        let start = Box::into_raw(Box::new(Start {
            init,
            tp: area.tp,
            stack: (area.base, area.base + stack),
        }));
        match sumi_sys::thread_create(thread_start, area.stack_top, start.expose_provenance()) {
            Ok(thread) => Ok(Thread(Some(Started {
                handle: OwnedHandle::from_raw(thread.handle().0),
                base: area.base,
                bytes: area.bytes,
            }))),
            Err(e) => {
                // SAFETY: no thread started (on an error nothing does), so `start` is still
                // this thread's alone, from the `Box::into_raw` above.
                drop(unsafe { Box::from_raw(start) });
                // Nothing runs on it.
                unmap_in_region(area.bytes, area.base);
                Err(error(e))
            }
        }
    }

    /// Reaps the detached threads that have ended, waits until this one has ended, then
    /// gives back its stack and thread-local area.
    pub fn join(mut self) {
        reap();
        let Some(started) = self.0.take() else {
            return;
        };
        match sumi_sys::wait_one(started.handle.sys(), SIG_EXITED, WAIT_FOREVER) {
            // `SIG_EXITED`: the thread has ended and been cleaned up; nothing uses the area
            // now.
            Ok(_) => started.release(),
            // Only a handle that is not this thread's, which `new` rules out: `std` must not
            // go on to read what the thread may still be writing.
            Err(e) => rtabort!("cannot join a thread: {e:?}"),
        }
    }
}

impl Drop for Thread {
    /// Detaches an unjoined thread: lists it for a later reap. Without the memory to list it,
    /// its handle is closed and its memory stays mapped for the process's life.
    fn drop(&mut self) {
        if let Some(started) = self.0.take() {
            DETACHED.with(move |list| {
                if list.try_reserve(1).is_ok() {
                    list.push(started);
                }
            });
        }
    }
}

/// A new thread's entry: `arg` is its `Start`. Sets the FS base before anything can touch a
/// thread-local, notes the thread's stack (`std::os::sumi::thread::stack_bounds`), runs
/// `std`'s start and the closure, runs the thread-local destructors and `rt::thread_cleanup`
/// (as hermit's `thread_start` does), and ends the thread.
extern "C" fn thread_start(arg: usize) -> ! {
    let start = ptr::with_exposed_provenance_mut::<Start>(arg);
    // SAFETY: `Thread::new` made `start` for this thread and gave it up when the thread
    // started; reading a field touches no thread-local.
    let (tp, (low, top)) = unsafe { ((*start).tp, (*start).stack) };
    if sumi_sys::set_fs_base(tp).is_err() {
        // `tp` is in the port's region, a user address: not reached. No thread-local may be
        // touched without it, so no `rtabort!` (its message names the thread).
        abort_internal();
    }
    set_stack(low, top);
    // The box is freed at the end of this block: a local still alive at `thread_exit` (which
    // does not return) would never be dropped, and so never freed. And only after `init`,
    // which must set the current thread before the allocator is called (upstream's
    // `ThreadInit::init`).
    let rust_start = {
        // SAFETY: as above; the box is taken back once, here.
        let start = unsafe { Box::from_raw(start) };
        let Start { init, .. } = *start;
        init.init()
    };
    rust_start();
    // SAFETY: the thread is done with its thread-locals: nothing of it runs after this but
    // the clean-up and the exit.
    unsafe { crate::sys::thread_local::destructors::run() };
    crate::rt::thread_cleanup();
    sumi_sys::thread_exit(0)
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    // No system call reports how many cores run user threads: unsupported, as SUMI.md says.
    crate::sys::pal::unsupported()
}

pub fn yield_now() {
    sumi_sys::yield_now();
}

/// Sleeps at least `dur`: waits on a futex word of its own, which nothing wakes, until the
/// deadline (a spurious return before it waits again).
pub fn sleep(dur: Duration) {
    let word: Atomic<u32> = AtomicU32::new(0);
    // Saturates: a sleep too long to count is forever.
    let ns = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    let deadline = sumi_sys::deadline_after(ns);
    while sumi_sys::clock_get() < deadline {
        let _ = sumi_sys::futex_wait(&word, 0, deadline);
    }
}
