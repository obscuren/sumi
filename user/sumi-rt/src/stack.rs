//! A thread's own stack: handing back the pages it no longer needs.
//!
//! A stack is a fill-on-touch mapping (invariants M8, M10): a page is charged to the job
//! when the thread first touches it, and stays charged though the thread has long returned
//! from the calls that reached it. A thread that went deep once (a shell running a deeply
//! nested function) would keep paying for that depth for the rest of its life.
//! [`give_back_below`] hands the pages below the thread's stack pointer back to the system
//! (`vm_give_back`): they are freed, the job is charged less, and the stack is whole again
//! the moment the thread grows into it (a page is filled, zeroed, when it is next touched).
//!
//! Which range is the calling thread's stack is found from its stack pointer:
//!
//! - the main thread's is what the kernel gave the program: it ends at the stack pointer the
//!   program was entered with (`_start` keeps it) and is as large as the program's file asks
//!   (`sumi_elf::own_main_stack_size`, from the file's own headers in memory);
//! - a thread of `spawn_thread` has a record at the very top of its stack, written when the
//!   stack was made and linked into a list by the thread itself before its function runs;
//! - under feature `std`, `std` knows (`std::os::sumi::thread::stack_bounds`): it made the
//!   thread, or was entered as the main thread.
//!
//! A thread whose stack is not known (the main thread of a C program, which has an entry
//! point of its own; a thread started with `thread_create` directly) gets `Invalid` and
//! keeps its pages.
//!
//! The records are trusted, and only the program itself can break them: one that gives back
//! the top of another thread's stack with `vm_give_back` directly (the page its record is
//! on) leaves that record reading as zeros, which cuts the list there, and the threads
//! listed after it get `Invalid` from [`give_back_below`] from then on. Nothing worse: the
//! pages stay mapped and read as zeros (review of phase 7.5b Task 9, m-9).

use sumi_abi::layout::stack_give_back;
use sumi_sys::{Error, vm_give_back};

/// Hands the calling thread's stack back to the system from its lowest address up to
/// `margin` bytes below the stack pointer, rounded down to a whole page: every page there
/// that was touched is freed and no longer charged to the job, and is filled anew (zeroed,
/// charged again) when the thread next grows into it. With nothing to give (the thread is
/// within `margin` of its stack's end) it does nothing, and that is `Ok` too.
///
/// What lies below a thread's stack pointer is dead, so nothing the thread still uses is
/// lost. `margin` is what it keeps below the stack pointer all the same: at least one page
/// (`Invalid` for less), which holds this call's own frame and the 128 bytes below the
/// stack pointer that compiled code may use without moving it; more saves the faults of
/// the calls that follow. Call it from where the thread is shallow: what is above the
/// stack pointer is never given back.
///
/// `Invalid` if `margin` is under 4096 or the calling thread's stack is not known (see the
/// module docs); nothing is given back then.
#[inline(never)]
pub fn give_back_below(margin: usize) -> Result<(), Error> {
    let sp = stack_pointer();
    let (low, top) = bounds(sp).ok_or(Error::Invalid)?;
    match stack_give_back(low, top, sp, margin as u64)? {
        Some((addr, len)) => vm_give_back(addr, len),
        None => Ok(()),
    }
}

/// The calling thread's stack pointer, as it is in this function's caller once this is
/// inlined (always).
#[inline(always)]
fn stack_pointer() -> u64 {
    let sp: u64;
    // SAFETY: copies the stack pointer into a register; reads and writes no memory.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("mov {}, sp", out(reg) sp,options(nomem,nostack,preserves_flags));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!(
            "mov {}, rsp",
            out(reg) sp,
            options(nomem, nostack, preserves_flags),
        );
    }
    sp
}

/// The stack (`(lowest address, top)`) that holds the stack pointer `sp` of the calling
/// thread, if it is known.
#[cfg(feature = "std")]
fn bounds(sp: u64) -> Option<(u64, u64)> {
    let (low, top) = std::os::sumi::thread::stack_bounds()?;
    let (low, top) = (low as u64, top as u64);
    (low < sp && sp <= top).then_some((low, top))
}

/// The stack (`(lowest address, top)`) that holds the stack pointer `sp` of the calling
/// thread, if it is known: the main stack, or the stack of a thread of `spawn_thread`.
#[cfg(not(feature = "std"))]
fn bounds(sp: u64) -> Option<(u64, u64)> {
    known::main()
        .into_iter()
        .chain(known::threads())
        .find(|&(low, top)| low < sp && sp <= top)
}

/// The stacks this crate knows of (not under feature `std`, where `std` knows them).
#[cfg(not(feature = "std"))]
pub(crate) mod known {
    use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

    const PAGE: u64 = 4096;

    /// The main stack's lowest address and its top; both 0 while it is not known.
    static MAIN_LOW: AtomicU64 = AtomicU64::new(0);
    static MAIN_TOP: AtomicU64 = AtomicU64::new(0);

    /// Notes the main stack: `sp` is the stack pointer the kernel entered the program with
    /// (the stack's top, or within a page below it), `ehdr` where the program's file is
    /// loaded (null for a file without its headers in memory: the stack stays unknown).
    ///
    /// # Safety
    /// Called by the program's start code, once, before any other thread exists, with
    /// `ehdr` as `sumi_elf::own_main_stack_size` needs it.
    #[cfg_attr(feature = "no-entry", allow(dead_code))] // the C start file has the entry
    pub(crate) unsafe fn note_main(sp: u64, ehdr: *const u8) {
        // SAFETY: the caller's contract.
        let Some(size) = (unsafe { sumi_elf::own_main_stack_size(ehdr) }) else {
            return;
        };
        let Some(top) = sp.checked_next_multiple_of(PAGE) else {
            return;
        };
        let Some(low) = top.checked_sub(size) else {
            return;
        };
        // Relaxed: written here by the only thread there is; starting another thread is
        // what orders these writes before its reads.
        MAIN_LOW.store(low, Ordering::Relaxed);
        MAIN_TOP.store(top, Ordering::Relaxed);
    }

    /// The main stack, if [`note_main`] found it.
    pub(super) fn main() -> Option<(u64, u64)> {
        // Relaxed: see `note_main`.
        let (low, top) = (
            MAIN_LOW.load(Ordering::Relaxed),
            MAIN_TOP.load(Ordering::Relaxed),
        );
        (top != 0).then_some((low, top))
    }

    /// What `spawn_thread` leaves at the very top of a new thread's stack: where the stack
    /// lies, and what the thread is to run. The thread links it into [`THREADS`] before it
    /// runs `f`, and it stays there for the process's life, as the stack does.
    #[repr(C)]
    pub(crate) struct Record {
        /// The stack's lowest address.
        low: u64,
        /// Its top (the end of the mapping).
        top: u64,
        /// The record linked before this one.
        next: AtomicPtr<Record>,
        /// The function the thread runs (an `extern "C" fn(usize) -> !`), and its argument.
        f: usize,
        arg: usize,
    }

    /// The bytes a [`Record`] takes at the top of a stack: its size, kept a multiple of 16
    /// so that the stack below it starts aligned.
    pub(crate) const RECORD_BYTES: u64 = 48;
    const _: () = assert!(size_of::<Record>() <= RECORD_BYTES as usize);

    impl Record {
        /// The bytes of the record of a thread that runs `f(arg)` on the stack `low..top`,
        /// as they lie at `top - RECORD_BYTES`.
        pub(crate) fn image(
            low: u64,
            top: u64,
            f: extern "C" fn(usize) -> !,
            arg: usize,
        ) -> [u8; RECORD_BYTES as usize] {
            let mut image = [0; RECORD_BYTES as usize];
            let words = [low, top, 0, f as usize as u64, arg as u64];
            for (bytes, word) in image.chunks_exact_mut(8).zip(words) {
                bytes.copy_from_slice(&word.to_ne_bytes());
            }
            image
        }
    }

    /// The records of the threads `spawn_thread` started, newest first. A record is added
    /// by its own thread and never taken out.
    static THREADS: AtomicPtr<Record> = AtomicPtr::new(core::ptr::null_mut());

    /// Where a thread of `spawn_thread` starts: `record` is the address of its [`Record`].
    /// Links the record, then runs the thread's function.
    pub(crate) extern "C" fn entry(record: usize) -> ! {
        let record = record as *mut Record;
        // SAFETY: `spawn_thread` wrote a `Record` there (aligned: the top of a stack is
        // page aligned, and `RECORD_BYTES` a multiple of 16) and gave its address to this
        // thread alone; the page is the thread's own stack's, mapped for the process's
        // life. From the link on it is only read, but for `next`, an atomic.
        let record = unsafe { &*record };
        // Relaxed loads and the stores of `next`: the record is not shared until the
        // exchange succeeds. Release on success, with the Acquire in `threads`: who reads
        // the head sees the record's fields.
        let mut head = THREADS.load(Ordering::Relaxed);
        loop {
            record.next.store(head, Ordering::Relaxed);
            match THREADS.compare_exchange_weak(
                head,
                core::ptr::from_ref(record).cast_mut(),
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(now) => head = now,
            }
        }
        // SAFETY: `Record::image` stored an `extern "C" fn(usize) -> !` there as its
        // address; a function pointer and a `usize` have the same size and bits.
        let f = unsafe { core::mem::transmute::<usize, extern "C" fn(usize) -> !>(record.f) };
        f(record.arg)
    }

    /// The stacks of the threads `spawn_thread` started that have begun to run.
    pub(super) fn threads() -> impl Iterator<Item = (u64, u64)> {
        // Acquire: see `entry`.
        let mut at = THREADS.load(Ordering::Acquire).cast_const();
        core::iter::from_fn(move || {
            // SAFETY: a linked record is never unlinked, and its stack stays mapped for
            // the process's life (`spawn_thread`); `give_back_below` never reaches a
            // stack's top, where the record lies above every frame.
            let record = unsafe { at.as_ref() }?;
            // Relaxed: written before the record was linked, never after.
            at = record.next.load(Ordering::Relaxed).cast_const();
            Some((record.low, record.top))
        })
    }
}
