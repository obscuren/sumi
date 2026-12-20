//! The rescue model of KuraFS Stage 6 (6J-2): the pure decisions behind the recovery console of
//! the recovery contract, `docs/superpowers/specs/2026-12-17-sumi-kura-stage6-recovery.md`.
//!
//! - [`decide`]: whether a start is [`Startup::Normal`] or goes to [`Startup::Rescue`], and the
//!   [`Cause`], from the held Shift key, the [`Storage`] report and the [`SecondStage`] outcome.
//! - [`Access`]: what rescue may do to the disk, from the same [`Storage`] report.
//! - [`Menu`]: the four groups of actions, each enabled or disabled with a plain reason, moved
//!   through with up, down, enter and escape; a key returns an [`Effect`].
//! - [`Confirm`]: the confirmation of an action that writes, an affirmative answer or a typed
//!   phrase such as `ERASE 7C42-A891` (for a rewind, the engine's preview code), bound to a
//!   [`Target`] (device, pool and media generation) so that a replug or a changed disk refuses
//!   it.
//!
//! - [`MENU_EXIT_SHELL`]: how the menu program asks the recovery console (`rescued`, 6J-6) for
//!   the recovery shell.
//!
//! `no_std` + `alloc`, no I/O and no system calls. `init` (the boot decision, 6J-5), `rescued`
//! (6J-6) and the `rescue` menu program (6J-7) call these; `kurafsd` and `kura` follow
//! [`ADMIN_READS`] in rescue, and `kurafsd`'s tests check its storage classes against
//! [`Access`].
//! Nothing here grants authority by itself: a confirmed action still revalidates the target
//! before any write (contract, "Entry and trust").
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod access;
mod action;
mod cause;
mod confirm;
mod menu;
mod startup;

pub use access::Access;
pub use action::{Action, CONSOLE_ACCESS, Confirmation, Group};
pub use cause::Cause;
pub use confirm::{Answer, Confirm, Refusal, Target};
pub use menu::{
    ADMIN_READS, Effect, Install, Item, Key, Menu, NO_RECOVERY_READ, NOT_IN_THIS_VERSION, gate,
    preview_gate,
};
pub use startup::{SecondStage, Shift, Startup, Storage, decide};

/// The exit status with which the menu program (`rescue`, started by `rescued` with the
/// console's cause and access) asks for the recovery shell (KuraFS 6J-6). The menu holds the
/// console's handles and cannot pass them on; `rescued` starts the shell when the console hands
/// its session over again, so only `rescued` starts programs on the console, with the shell's
/// view and gates. Any other exit ends the session and shows the recovery banner again.
pub const MENU_EXIT_SHELL: u8 = 10;
