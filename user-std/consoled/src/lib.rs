//! `consoled`, the terminal of a console (consoles spec §12; plan 7c Task 5): the parts with
//! no system calls, tested on the host. The program (`main.rs`) runs them on Sumi.
//!
//! - [`heap`]: the program's allocator, counting the bytes live; [`history`]: the terminal
//!   held to its memory budget by that count.
//! - [`jobs`]: the session's jobs, which one is in front, their modes, and where each key
//!   goes (the line discipline's output routed: invariant D9), and the restore when the
//!   foreground job ends (D10).
//! - [`logview`]: the F12 log screen's records, their table, the level filter, the count of
//!   unseen warnings, and what `/svc/log` serves from them.
//! - [`screen`]: when the console may draw into its one buffer (only between `Shown` and its
//!   next `Damage`: plan 7c Review Focus 2), the damage collected meanwhile, the cursor's
//!   blink, and the cell grid a screen holds.

pub mod heap;
pub mod history;
pub mod jobs;
pub mod logview;
pub mod screen;

#[cfg(target_os = "sumi")]
pub mod session;
