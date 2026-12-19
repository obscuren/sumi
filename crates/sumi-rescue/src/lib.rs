//! The rescue model of KuraFS Stage 6 (6J-2): the pure decisions behind the recovery console of
//! the recovery contract, `docs/superpowers/specs/2026-12-17-sumi-kura-stage6-recovery.md`.
//!
//! - [`decide`]: whether a start is [`Startup::Normal`] or goes to [`Startup::Rescue`], and the
//!   [`Cause`], from the held Shift key, the [`Storage`] report and the [`SecondStage`] outcome.
//! - [`Access`]: what rescue may do to the disk, from the same [`Storage`] report.
//! - [`Menu`]: the four groups of actions, each enabled or disabled with a plain reason, moved
//!   through with up, down, enter and escape; a key returns an [`Effect`].
//! - [`Confirm`]: the confirmation of an action that writes, an affirmative answer or a typed
//!   phrase such as `ERASE 7C42-A891`, bound to a [`Target`] (device, pool and media
//!   generation) so that a replug or a changed disk refuses it.
//!
//! `no_std` + `alloc`, no I/O and no system calls. `init`, the `rescue` menu program and
//! `kurafsd` will observe, call these, and apply what they return; nothing calls them yet.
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
pub use menu::{Effect, Install, Item, Key, Menu, NOT_IN_THIS_VERSION, gate};
pub use startup::{SecondStage, Shift, Startup, Storage, decide};
