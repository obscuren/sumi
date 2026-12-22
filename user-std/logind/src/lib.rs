//! `logind`, the login service (consoles spec §16.4, §17; plan 7d Task 4): the parts with no
//! system calls, tested on the host. The program (`main.rs`) runs them on Sumi.
//!
//! - [`dialogue`]: the login dialogue of one console: its prompts, the screen's mark while it
//!   holds the input, the delay after a wrong password, and the sessions each user may have.
//! - [`setup`]: the first administrator's dialogue of one console, before the login dialogue
//!   while `accountd` is in its setup mode (KuraFS 6M-3b-2).
//! - [`budget`]: what each session's job may take of `logind`'s (ruling T4-I3).
//! - [`stage`]: the desktop session's stage, and what a shutdown may do in it.
//! - [`stop`]: which sessions' jobs a `STOP` kills (shutdown spec §6.5).
//! - [`view`]: what a session's view keeps of `logind`'s.

pub mod budget;
pub mod dialogue;
pub mod logout;
pub mod setup;
pub mod stage;
pub mod stop;
pub mod view;
