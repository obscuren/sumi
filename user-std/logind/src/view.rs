//! What a session's view keeps of `logind`'s (decided; ruling K15; phase 7.7 Task 3), with
//! no system calls: the list, which of it can be kept now, and the deposit a view takes.
//!
//! The list has one owner since phase 7.6 Task 1 (ruling 76-D1): `sumi_config::session_view`,
//! which `privd` derives the view of every program it starts as root with too. Its test,
//! `session_keeps_sys_and_bin`, moved there with it (and `privd_view_covers_the_session_keep_list`
//! beside it checks `privd`'s own view).

pub use sumi_config::session_view::{KEEP, OPTIONAL, VIEW_QUOTA_PAGES, keeps};
