//! `sumi-posix`: the Rust layer under musl (consoles spec §18.3, plan 7.5 Task 2). C programs
//! link musl's `libc.a` and this library; musl's one system call hook, `__sumi_syscall`, lands
//! in [`calls`], which answers Linux's calls in Sumi's terms in user space: the kernel knows
//! nothing of Linux numbers (invariant P4).
//!
//! - [`start`]: the C start file, `_start` (spec §18.2): the start-up message to `argc`,
//!   `argv`, `envp` and the auxiliary vector, descriptors 0–2 from `fd:0–2`, a stack of its
//!   own, then musl's `__libc_start_main`.
//! - [`fd`]: the descriptor table over Sumi handles (invariant P5).
//! - [`mem`]: anonymous mappings over memory objects.
//! - [`calls`]: the Linux system calls ([`calls::Os`] is what they need of Sumi).
//! - [`errno`]: Linux's errno values.
//!
//! On Sumi it is `no_std` on `sumi-rt` (its heap and panic handler, without its entry point:
//! ruling 75-L5), built for `x86_64-unknown-sumi` so C and Rust agree on SSE; on the Mac the
//! same modules build with `std` for the host tests, without the Sumi side (`sys.rs`, `_start`).
//!
//! **Intermediate** (owner, 2026-12-09): C programs are linked static and non-PIE
//! (`third_party/musl/sumi/c.ld`, which maps the program headers so `AT_PHDR` can point at
//! them; rulings 75-L1, 75-L2). A dynamic loader (PIE, `ET_DYN`, relocations) replaces both
//! before 7.6.
#![cfg_attr(target_os = "sumi", no_std)]

extern crate alloc;

pub mod calls;
pub mod errno;
pub mod fd;
pub mod mem;
pub mod start;
#[cfg(target_os = "sumi")]
mod sys;

#[cfg(target_os = "sumi")]
pub use sys::tty;
