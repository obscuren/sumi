//! What a session's view keeps of the view it is derived from (decided; ruling K15; phase 7.7
//! Task 3), with no system calls: the list, and which of it can be kept now; and what `appd`'s
//! view keeps.
//!
//! One owner for three users. [`KEEP`] (phase 7.6 Task 1; ruling 76-D1): `logind` derives each
//! session's view with it, and `privd` derives the view of every program it starts as root with
//! it, so a root program's files and its children's are the system's as a session sees them
//! (invariant A8). Both services' own views hold every path of [`KEEP`] in the shipped
//! configurations (the tests `session_keeps_sys_and_bin` and
//! `privd_view_covers_the_session_keep_list`). [`DESKTOP_VIEW`] (phase 11 milestone 4): `init`
//! derives `appd`'s view with it.

use alloc::string::String;
use alloc::vec::Vec;

/// Search installed commands after the sealed system commands. This is the
/// child's environment. The privilege broker resolves its initial program separately.
pub const COMMAND_PATH: &str = "/bin:/usr/local/bin:/usr/bin";

/// The paths a session's view keeps. `/sys` and `/bin` are the system image, read-only
/// (phase 7.7): the libraries a session's programs are linked to, and the image's programs.
/// `/usr` and `/applications` are `kurafsd`'s volumes (phase 10 stage 4): what admins add after
/// install, and the graphical programs for everyone.
/// `/etc` and `/var` are `kurafsd`'s (phase 10 stage 3): the settings and the accounts' public
/// copies, and the logs and state (`/var/private` shows empty: each service's storage is a
/// volume of its own, added only to that service's view).
/// `/svc/net` is `netd`'s (phase 11): every session may open sockets (spec §5.4); kept when
/// bound, as `/svc/privilege` is. `/svc/dns` is `dnsd`'s (phase 11 milestone 3): every session
/// may resolve names (spec §5.5); kept when bound, as `/svc/net` is.
pub const KEEP: &[&str] = &[
    "/boot",
    "/sys",
    "/bin",
    "/usr",
    "/applications",
    crate::ACCOUNTS_NODE,
    "/svc/privilege",
    "/svc/devices",
    "/svc/log",
    "/svc/net",
    "/svc/dns",
    "/tmp",
    "/home",
    "/etc",
    "/var",
    "/dev/rtc0",
];

/// What the view `privd` derives for a program it starts as root keeps besides [`KEEP`]
/// (shutdown spec §5.4): the power node, which no session's view keeps, so `sudo` then
/// `shutdown` works. `logind` does not keep it; only `privd`'s own view does.
pub const ROOT_EXTRA: &[&str] = &[crate::POWER_NODE];

/// What `appd`'s view keeps, which `init` derives when `logind` starts a graphical session.
/// Each terminal's view is derived from it (`appd::terminal::VIEW`). As [`KEEP`] does, it has
/// the two network services: every session may open sockets and resolve names. The two
/// `/admin` nodes are `appd`'s alone; no program it starts gets them.
pub const DESKTOP_VIEW: &[&str] = &[
    "/boot",
    "/bin",
    "/usr",
    "/applications",
    "/sys",
    "/tmp",
    "/etc",
    "/home",
    crate::ACCOUNTS_NODE,
    "/svc/privilege",
    "/svc/net",
    "/svc/dns",
    "/admin/window/admission",
    "/admin/display/consent",
];

/// The ones looked up first (directory, name, path): they may not be bound yet.
pub const OPTIONAL: &[(&str, &str, &str)] = &[
    ("/svc", "privilege", "/svc/privilege"),
    ("/svc", "devices", "/svc/devices"),
    ("/svc", "log", "/svc/log"),
    ("/svc", "net", "/svc/net"),
    ("/svc", "dns", "/svc/dns"),
    ("/dev", "rtc0", "/dev/rtc0"),
];

/// The deposit a view takes, in pages (`nsd` refuses a view larger than 16 pages): the quota
/// `logind` and `privd` each make in their own job for a view they derive, so the deriver pays.
pub const VIEW_QUOTA_PAGES: u64 = 16;

/// The paths a session's view can keep now, and the optional ones it cannot: [`KEEP`]
/// without each of [`OPTIONAL`] whose name `names_in` does not list in its directory. A view
/// keeps only what is bound when it is made.
pub fn keeps(names_in: impl Fn(&str) -> Vec<String>) -> (Vec<&'static str>, Vec<&'static str>) {
    let (svc, dev) = (names_in("/svc"), names_in("/dev"));
    let missing: Vec<&'static str> = OPTIONAL
        .iter()
        .filter(|&&(dir, name, _)| {
            let names = if dir == "/svc" { &svc } else { &dev };
            !names.iter().any(|n| n == name)
        })
        .map(|&(_, _, path)| path)
        .collect();
    let kept = KEEP
        .iter()
        .copied()
        .filter(|p| !missing.contains(p))
        .collect();
    (kept, missing)
}
