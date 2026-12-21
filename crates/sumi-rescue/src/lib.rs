//! The recovery console's startup, storage and menu decisions (K-R3 through K-R5).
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
//! (6J-6) and the `rescue` menu program (6J-7) call these. A readable pool
//! permits public health and a redacted check. For a report, retained
//! states or a preview, `kurafsd` must authorize each request separately.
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
    Effect, Install, Item, Key, LOCAL_ONLY, Menu, NOT_IN_THIS_VERSION, gate, preview_gate,
};
pub use startup::{SecondStage, Shift, Startup, Storage, decide};

/// The exit status with which the menu program (`rescue`, started by `rescued` with the
/// console's cause and access) asks for the recovery shell (KuraFS 6J-6). The menu holds the
/// console's handles and cannot pass them on; `rescued` starts the shell when the console hands
/// its session over again, so only `rescued` starts programs on the console, with the shell's
/// view and gates.
pub const MENU_EXIT_SHELL: u8 = 10;

/// Private between the boot menu and its supervisor. Only a normal exit
/// from the supervised menu on the local console can request these actions.
/// No shell exit, signal, panic, closed input or missing terminal qualifies.
pub const MENU_EXIT_RESCAN: u8 = 11;
pub const MENU_EXIT_RESTART: u8 = 12;
pub const MENU_EXIT_SHUTDOWN: u8 = 13;
