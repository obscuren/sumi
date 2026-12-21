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
//! - [`view`] checks which read-only pool directories open before announcing public
//!   access and again when starting a program. The view always keeps the boot module
//!   and can also keep `/tmp` and the clock. It excludes both raw disks.
//! - [`session`]: the programs' paths, arguments and environment.
//!
//! **Public access** (K-R4). The local console asks for no password. `init`
//! starts `rescued` as `sumi_proto::rescue::RESCUE_UID`, reserved from
//! account creation. Before serving, it checks its own kernel stamp for the reserved
//! uid and gid and zero supplementary groups. The service reads no accounts and holds no identity
//! authority, so each child runs as the same unprivileged identity.
//! The recovery file service also checks the rights of others along the
//! whole path. An owner or group match alone cannot expose a private file.
//! Before the shell or the menu starts, the banner says so (`sumi_rescue::CONSOLE_ACCESS`, or
//! that nothing on the disk is read when the program gets no part of the pool), and Enter
//! starts it.

pub mod gate;
pub mod handoff;
pub mod screen;
pub mod session;
pub mod view;
