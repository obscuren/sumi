//! `dispd`, the display manager (consoles spec §6.2; plan 7c Task 4): the parts with no
//! system calls, tested on the host. The program (`main.rs`) runs them on Sumi.

pub mod access;
pub mod adminbox;
pub mod copy;
pub mod dialog;
pub mod keys;
pub mod login;
pub mod outbox;
mod paint;
pub mod pointer;
pub mod room;
pub mod scanout;
pub mod seat;
pub mod settings;
pub mod shift;
pub mod state;
pub mod status;
