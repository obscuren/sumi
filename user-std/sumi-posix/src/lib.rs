//! `sumi-posix`: the Rust layer under musl (consoles spec §18.3, plan 7.5 Task 2). C programs
//! link musl's `libc.a` and this library; musl's one system call hook, `__sumi_syscall`, lands
//! in [`calls`], which answers Linux's calls in Sumi's terms in user space: the kernel knows
//! nothing of Linux numbers (invariant P4).
//!
//! - [`start`]: the C start file, `_start` (spec §18.2): the start-up message to `argc`,
//!   `argv`, `envp` and the auxiliary vector, descriptors 0–2 from `fd:0–2`, then musl's
//!   `__libc_start_main`, on the kernel's main stack, after relocating the program itself.
//! - [`fd`]: the descriptor table over Sumi handles (invariant P5).
//! - [`mem`]: anonymous mappings over memory objects.
//! - [`calls`]: the Linux system calls ([`calls::Os`] is what they need of Sumi).
//! - [`errno`]: Linux's errno values.
//!
//! On Sumi it is `no_std` on `sumi-rt` (its heap and panic handler, without its entry point:
//! ruling 75-L5), built for `x86_64-unknown-sumi` so C and Rust agree on SSE; on the Mac the
//! same modules build with `std` for the host tests, without the Sumi side (`sys.rs`, `_start`).
//!
//! A static C program is a static-pie, like every Rust program Sumi builds
//! (`third_party/musl/sumi/c.ld`, phase 7.5b Task 4; invariants P4, M9): the kernel places
//! the file at a random base and [`start`]'s `_start` applies its relocations first.
//!
//! A dynamic C program (phase 7.7 Task 6) links neither musl nor this library: both are in
//! `libc.so`, musl's run-time linker, which is this library built with the feature `dso`
//! and linked with musl's position-independent objects. There is no `_start` then; the
//! kernel enters `libc.so` at `_dlstart` (`dlstart.rs`), which does what `_start` does and
//! hands the vector, on the main stack, to musl's linker.
#![cfg_attr(target_os = "sumi", no_std)]

extern crate alloc;

#[cfg(any(test, target_os = "sumi"))]
mod activation;
pub mod calls;
#[cfg(all(target_os = "sumi", feature = "dso"))]
mod dlstart;
pub mod errno;
pub mod fd;
#[cfg(target_os = "sumi")]
mod gui;
pub mod mem;
pub mod start;
#[cfg(target_os = "sumi")]
mod sys;
pub mod termios;

#[cfg(target_os = "sumi")]
pub use sys::tty;
