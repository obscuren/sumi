//! Threads: starting, joining, sleeping and yielding, over the kernel's `thread_create`,
//! `thread_exit` and `wait_one` (`SIG_EXITED`).
//!
//! A new thread's stack and thread-local area are one memory object in the port's own region
//! (`tls::ThreadArea`, plan 7b ruling G11). The thread sets its FS base, runs `std`'s start
//! and the closure, then its thread-local destructors and `rt::thread_cleanup` (as hermit
//! does), and ends with `thread_exit(0)`. `join` waits for `SIG_EXITED`, after which nothing
//! runs on the stack, and unmaps the object. A thread that is never joined (its `JoinHandle`
//! dropped) runs on, detached, and its stack and area stay mapped for the process's life.

use sumi_sys::{SIG_EXITED, WAIT_FOREVER};

use crate::io;
use crate::num::NonZero;
use crate::ptr;
use crate::sync::atomic::{Atomic, AtomicU32};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::tls::ThreadArea;
use crate::sys::pal::{abort_internal, error};
use crate::thread::ThreadInit;
use crate::time::Duration;

/// A thread this process started; dropping it closes its handle and leaves it running.
pub struct Thread {
    /// The kernel's handle to the thread, closed on drop.
    handle: OwnedHandle,
    /// Where its stack and thread-local area are mapped (`ThreadArea::base`).
    area: u64,
}

pub const DEFAULT_MIN_STACK_SIZE: usize = 64 * 1024;

/// What a new thread is given: `std`'s start of it and its thread pointer.
struct Start {
    init: Box<ThreadInit>,
    tp: u64,
}

impl Thread {
    /// Starts a thread with a stack of at least `stack` bytes running `init`.
    ///
    /// # Safety
    ///
    /// `std`'s interface: see `thread::Builder::spawn_unchecked`. Nothing `init` refers to is
    /// used after `join` returns: the thread has ended by then.
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        let area = ThreadArea::map(stack).map_err(error)?;
        let start = Box::into_raw(Box::new(Start { init, tp: area.tp }));
        match sumi_sys::thread_create(thread_start, area.stack_top, start.expose_provenance()) {
            Ok(thread) => Ok(Thread {
                handle: OwnedHandle::from_raw(thread.handle().0),
                area: area.base,
            }),
            Err(e) => {
                // SAFETY: no thread started (on an error nothing does), so `start` is still
                // this thread's alone, from the `Box::into_raw` above.
                drop(unsafe { Box::from_raw(start) });
                // Nothing runs on it. An unmap fails only for an address not mapped.
                let _ = sumi_sys::vmo_unmap(area.base);
                Err(error(e))
            }
        }
    }

    /// Waits until the thread has ended, then unmaps its stack and thread-local area.
    pub fn join(self) {
        match sumi_sys::wait_one(self.handle.sys(), SIG_EXITED, WAIT_FOREVER) {
            // `SIG_EXITED`: the thread has ended and been cleaned up; nothing uses the area
            // now. An unmap fails only for an address not mapped.
            Ok(_) => {
                let _ = sumi_sys::vmo_unmap(self.area);
            }
            // Only a handle that is not this thread's, which `new` rules out: `std` must not
            // go on to read what the thread may still be writing.
            Err(e) => rtabort!("cannot join a thread: {e:?}"),
        }
    }
}

/// A new thread's entry: `arg` is its `Start`. Sets the FS base before anything can touch a
/// thread-local, runs `std`'s start and the closure, runs the thread-local destructors and
/// `rt::thread_cleanup` (as hermit's `thread_start` does), and ends the thread.
extern "C" fn thread_start(arg: usize) -> ! {
    let start = ptr::with_exposed_provenance_mut::<Start>(arg);
    // SAFETY: `Thread::new` made `start` for this thread and gave it up when the thread
    // started; reading a field touches no thread-local.
    let tp = unsafe { (*start).tp };
    if sumi_sys::set_fs_base(tp).is_err() {
        // `tp` is in the port's region, a user address: not reached. No thread-local may be
        // touched without it, so no `rtabort!` (its message names the thread).
        abort_internal();
    }
    // SAFETY: as above; the box is taken back once, here.
    let start = unsafe { Box::from_raw(start) };
    let Start { init, .. } = *start;
    let rust_start = init.init();
    rust_start();
    // SAFETY: the thread is done with its thread-locals: nothing of it runs after this but
    // the clean-up and the exit.
    unsafe { crate::sys::thread_local::destructors::run() };
    crate::rt::thread_cleanup();
    sumi_sys::thread_exit(0)
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    // The kernel does not say how many cores run user threads; `std` then uses one.
    Err(io::Error::UNKNOWN_THREAD_COUNT)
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
