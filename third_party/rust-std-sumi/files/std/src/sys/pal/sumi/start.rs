//! The process entry point. The kernel enters `_start` with a 16-byte-aligned stack (64 KiB,
//! the kernel's `USER_STACK_SIZE`) and no return address, `Handle(1)` holding the bootstrap
//! message.

use crate::sys::pal::{EXIT_NO_MEMORY_AT_START, startup, tls};

/// Clears `rbp` (it ends frame-pointer walks) and calls [`start`], which gets the ABI's
/// alignment from the `call`.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[cfg(not(test))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn _start() -> ! {
    core::arch::naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

/// Sets up the main thread's thread-local block (before anything can touch a thread-local),
/// reads the start-up message, runs the C `main` rustc generates (which runs `std`'s runtime
/// set-up, the program's `main` and the runtime's clean-up), runs the main thread's
/// thread-local destructors as hermit does, and exits with `main`'s result. Without the
/// memory for either step it exits with [`EXIT_NO_MEMORY_AT_START`]: it never starts without
/// its handles.
#[cfg(not(test))]
extern "C" fn start() -> ! {
    // SAFETY: rustc generates this `main` for the program's binary crate, with this
    // signature; nothing else defines it.
    unsafe extern "C" {
        fn main(argc: isize, argv: *const *const u8) -> i32;
    }
    // SAFETY: the first thing the process does, on its only thread.
    if unsafe { tls::init_main() }.is_err() {
        sumi_sys::exit(EXIT_NO_MEMORY_AT_START);
    }
    if startup::init().is_err() {
        sumi_sys::exit(EXIT_NO_MEMORY_AT_START);
    }
    // SAFETY: `main` is the C entry rustc generates for the binary; it ignores its arguments
    // here (`sys::init` does nothing with them: the start-up message is read).
    let code = unsafe { main(0, crate::ptr::null()) };
    // SAFETY: the main thread is done with its thread-locals.
    unsafe { crate::sys::thread_local::destructors::run() };
    crate::rt::thread_cleanup();
    crate::sys::stdio::flush_log_lines();
    sumi_sys::exit(i64::from(code))
}
