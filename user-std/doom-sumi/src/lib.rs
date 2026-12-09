//! `doom-sumi`: Doom's platform functions on Sumi (consoles spec §18.4, plan 7.5 Task 3).
//!
//! doomgeneric asks a port for six functions and a `main`; here they are in Rust, over
//! `sumi-posix` (C's start, the Linux calls musl makes) and the console's screen borrow (spec
//! §9, plan 7c):
//!
//! - `main`: `doomgeneric_Create(argc, argv)`, then `doomgeneric_Tick()` for ever (Doom exits
//!   through `exit`).
//! - `DG_Init`: borrows the whole screen on the job connection (`tty`) `sumi-posix` kept:
//!   320×200, 32-bit, square pixels (`SUMI_DOOM_ASPECT=4:3` asks for 4:3), its buffers paid by a
//!   quota of Doom's own job.
//! - `DG_DrawFrame`: copies `DG_ScreenBuffer` into the free buffer of the two (Doom draws
//!   `0x00RRGGBB`, the framebuffer's order: no swizzle), waits for the `PRESENTED` of the one
//!   before, and presents it.
//! - `DG_SleepMs` (`nanosleep`), `DG_GetTicksMs` (the monotonic clock), `DG_SetWindowTitle`
//!   (nothing).
//! - `DG_GetKey`: the input channel's keys as Doom's ([`keys`]); on `LOST` every key held is
//!   reported released (Review Focus 5).
//!
//! When either borrow channel closes (the screen was taken back, the console went away) Doom
//! says `doom: the screen was taken back` on stderr and exits 1 (ruling 75-L21); Ctrl+Alt+
//! Backspace's interrupt usually kills its job first (Doom does not take interrupts), which is
//! as good. For the boot test: `SUMI_DOOM_CRASH_AFTER=N` crashes in the frame after frame `N`,
//! half drawn (a write through a null pointer); `SUMI_DOOM_MARK=<file>` writes `frame 70` to
//! `<file>` at frame 70 (the title screen is up).
//!
//! The host build has only [`keys`], for the host tests.
#![cfg_attr(target_os = "sumi", no_std)]

extern crate alloc;

pub mod keys;
#[cfg(target_os = "sumi")]
mod sys;
