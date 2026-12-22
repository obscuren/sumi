//! Sumi's platform layer (`third_party/rust-std-sumi`, consoles spec §15): the items every
//! part of `std` shares (`init`, `cleanup`, `abort_internal`, `unsupported`), the process
//! entry ([`start`]), the start-up message ([`startup`]), owned handles ([`handle`]), futexes
//! ([`futex`]), static thread-local storage ([`tls`]), the namespace and file protocol client
//! ([`ns`]), reading and writing streams ([`stream`]) and the console terminal ([`terminal`]).
//!
//! The per-feature files beside this one (`alloc.rs`, `args.rs`, `env.rs`, `error.rs`,
//! `fs.rs`, `net.rs`, `paths.rs`, `pipe.rs`, `process.rs`, `random.rs`, `stdio.rs`, `thread.rs`,
//! `time.rs`) are not modules of this one: each `sys/<feature>/mod.rs` mounts its file with
//! `#[path]` (patch `0001-sumi-target.patch`), so the file is that feature's module, as
//! upstream's `sys/<feature>/<os>.rs` is, and reaches its siblings (`super::common`).
//!
//! System calls go through `sumi-sys`, the same wrappers `sumi-rt` uses. A kernel error
//! becomes an `io::Error` whose raw OS error is its (negative) code ([`error`]).

#![deny(unsafe_op_in_unsafe_fn)]
#![allow(missing_docs, nonstandard_style)]

use crate::io;

pub mod futex;
pub mod handle;
pub mod ns;
mod start;
pub mod startup;
pub mod stream;
pub mod terminal;
pub mod tls;

/// The exit code of a process whose `std` ran out of memory before `main`: its thread-local
/// block, or the bootstrap message it was started with (which then cannot be read, so it has
/// none of its handles, not even `debug_log`, to say so; whoever started it sees the code).
/// Only those two allocations give this code: the ones after the read (the handle table, the
/// arguments and environment) cannot fail, so a nearly full job aborts there with [`EXIT_ABORT`].
pub const EXIT_NO_MEMORY_AT_START: i64 = 102;

/// The exit code of a process whose write to its `fd:1` stream found the reader gone (plan 7b
/// Review Focus 3): it ends at once and logs nothing, as a Unix program ends on `SIGPIPE`
/// (128 + 13), so `yes | head -1` ends quietly.
pub const EXIT_PIPE_CLOSED: i64 = 141;

/// The exit code of an abort (`abort_internal`): a panic, an allocation failure, `rtabort!`.
/// The same as a `no_std` program's panic (`sumi-rt`).
pub const EXIT_ABORT: i64 = 101;

pub fn unsupported<T>() -> io::Result<T> {
    Err(unsupported_err())
}

pub fn unsupported_err() -> io::Error {
    io::Error::UNSUPPORTED_PLATFORM
}

/// The `io::Error` of a kernel error: its raw OS error is the error's code (−1 to −12;
/// `sys::io::decode_error_kind` gives its kind).
pub(crate) fn error(e: sumi_sys::Error) -> io::Error {
    io::Error::from_raw_os_error(e as i32)
}

// SAFETY: must be called only once during runtime initialization.
// NOTE: `start` has already read the start-up message and set up the main thread.
pub unsafe fn init(_argc: isize, _argv: *const *const u8, _sigpipe: u8) {}

// SAFETY: must be called only once during runtime cleanup.
// NOTE: this is not guaranteed to run, for example when the program aborts.
pub unsafe fn cleanup() {}

/// Ends the process with [`EXIT_ABORT`], after sending what stdout and stderr still hold for
/// the log (a panic's message is written before it aborts).
pub fn abort_internal() -> ! {
    crate::sys::stdio::flush_log_lines();
    sumi_sys::exit(EXIT_ABORT)
}

/// `std::process::exit`: ends the process with `code` after sending what stdout and stderr
/// still hold for the log (`rt::cleanup` has moved the standard streams' buffers there; a
/// last line with no newline would otherwise be lost).
pub fn exit(code: i64) -> ! {
    crate::sys::stdio::flush_log_lines();
    sumi_sys::exit(code)
}
