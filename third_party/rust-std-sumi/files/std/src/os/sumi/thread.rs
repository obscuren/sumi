//! The calling thread's stack (phase 7.5b Task 9; invariants M8, M10).
//!
//! A stack on Sumi is a fill-on-touch mapping: a page is charged to the program's job when
//! the thread first touches it, and stays charged until the thread hands it back
//! (`sumi_sys::vm_give_back`; `sumi_rt::stack::give_back_below` does it for the part below
//! the stack pointer). To hand pages back a thread must know where its stack lies, and only
//! `std` does: it made the thread, or was entered as the main one.

/// Where the calling thread's stack lies: its lowest address and its top (the end of its
/// mapping; the stack grows down from there). The page below the lowest address is never
/// mapped.
///
/// `Some` for the main thread (the stack the kernel gave the program, as large as the
/// program's file asks) and for every thread `std` started (`std::thread`: the size asked
/// with `Builder::stack_size`, raised to 64 KiB and rounded up to a page). `None` for a
/// thread `std` did not start (one made with the `thread_create` system call directly).
pub fn stack_bounds() -> Option<(usize, usize)> {
    crate::sys::tls::stack().map(|(low, top)| (low as usize, top as usize))
}
