//! `rescued`, the recovery console's login piece (KuraFS 6J-6; recovery contract "Entry and
//! trust"; owner ruling Q2): the parts with no system calls, tested on the host. The program
//! (`main.rs`) runs them on Sumi.
//!
//! - [`handoff`]: what `init` tells it, the cause and access of the rescue
//!   (`sumi_proto::rescue::RescueBoot` on its bootstrap handle `rescue`).
//! - [`screen`]: the banner each console shows: `boot: rescue for <cause>, access <access>`,
//!   the explanations, what anyone at the console can read, and the prompt.
//! - [`gate`]: what each console does, step by step: the banner, Enter, the menu or the
//!   recovery shell, and the hang-up when the program ends.
//! - [`view`]: what the recovery shell's view keeps: the boot module, `/tmp`, the clock, and
//!   the read-only pool only when the access allows reads; never a raw device.
//! - [`session`]: the programs' paths, arguments and environment.
//!
//! **Authentication** (contract "Entry and trust": "Physical console access at boot gives
//! passwordless access to all safely readable volumes"): none. The console is a local screen
//! and keyboard of `dispd`; `rescued` holds no identity authority, reads no account, and every
//! program it starts runs as `rescued` itself: the recovery console's own unprivileged
//! identity (KuraFS 6J-6b, owner ruling of 2026-12-19; `sumi_proto::rescue::RESCUE_UID`),
//! which `init` spawns it as and which no account has, never root. So the file services'
//! owner, group and mode checks give the console files open to everyone and nothing more.
//! Before the shell or the menu starts, the banner says so (`sumi_rescue::CONSOLE_ACCESS`, or
//! that nothing on the disk is read when the program gets no part of the pool), and Enter
//! starts it.

pub mod gate;
pub mod handoff;
pub mod screen;
pub mod session;
pub mod view;
