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

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Search installed commands after the sealed system commands. This is the
/// child's environment. The privilege broker resolves its initial program separately.
pub const COMMAND_PATH: &str = "/bin:/usr/local/bin:/usr/bin";

/// The variable by which the programs in a terminal know which one it is. `logind` and Suzuri each
/// give their shell a new [`terminal_id`]. `SUMI_TTY_JOB` is no such number: a later terminal gets
/// the same one again.
///
/// It is no secret and gives no right. It can be missing, and a program can change it.
pub const TERMINAL_ID: &str = "SUMI_TERMINAL_ID";

/// The value of [`TERMINAL_ID`] for a new terminal, from bytes of the kernel's generator.
pub fn terminal_id(random: [u8; 8]) -> String {
    format!("{:016x}", u64::from_be_bytes(random))
}

/// Whether [`terminal_id`] can have made `value`. Such a value can be part of a file's name.
pub fn is_terminal_id(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The paths a session's view keeps. `/sys` and `/bin` are the system image, read-only
/// (phase 7.7): the libraries a session's programs are linked to, and the image's programs.
/// `/usr` and `/applications` are `kurafsd`'s volumes (phase 10 stage 4): what admins add after
/// install, and the graphical programs for everyone.
/// `/etc` and `/var` are `kurafsd`'s (phase 10 stage 3): the settings and the accounts' public
/// copies, and the logs and state (`/var/private` shows empty: each service's storage is a
/// volume of its own, added only to that service's view).
/// `/svc/net` is `netd`'s (phase 11): every session may open sockets (spec §5.4); kept when
/// bound, as `/svc/privilege` is. `/svc/dns` is `dnsd`'s (phase 11 milestone 3): every session
/// may resolve names (spec §5.5); kept when bound, as `/svc/net` is. `/svc/llm` is `llmd`'s
/// (assistant design §4.1), for `ask`; kept when bound, too.
/// Nothing of `/dev`: a session reads the date from the kernel, with no path for it (phase 12
/// part A).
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
    "/svc/llm",
    "/tmp",
    "/home",
    "/etc",
    "/var",
];

/// What the view `privd` derives for a program it starts as root keeps besides [`KEEP`]
/// (shutdown spec §5.4): the power node, which no session's view keeps, so `sudo` then
/// `shutdown` works. `logind` does not keep it; only `privd`'s own view does.
pub const ROOT_EXTRA: &[&str] = &[crate::POWER_NODE];

/// What `appd`'s view keeps, which `init` derives when `logind` starts a graphical session.
/// Each terminal's view is derived from it (`appd::terminal::VIEW`). As [`KEEP`] does, it has
/// the two network services: every session may open sockets and resolve names. It has the model
/// service to pass on to a terminal. What of it is not bound is left out ([`bound`]). The two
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
    "/svc/llm",
    "/admin/window/admission",
    "/admin/display/consent",
];

/// The ones looked up in `/svc` first (name, path): they may not be bound yet.
pub const OPTIONAL: &[(&str, &str)] = &[
    ("privilege", "/svc/privilege"),
    ("devices", "/svc/devices"),
    ("log", "/svc/log"),
    ("net", "/svc/net"),
    ("dns", "/svc/dns"),
    ("llm", "/svc/llm"),
];

/// The deposit a view takes, in pages (`nsd` refuses a view larger than 16 pages): the quota
/// `logind` and `privd` each make in their own job for a view they derive, so the deriver pays.
pub const VIEW_QUOTA_PAGES: u64 = 16;

/// Which of `paths` a view can keep now, and which of [`OPTIONAL`] it cannot: those whose name
/// is not in `bound`, the names in `/svc`. A view keeps only what is bound when it is made, and
/// `nsd` refuses the whole view for one path that is not. So a service that is missing or down
/// costs a session that service and no more. A path that is not optional is always kept.
pub fn bound<'a>(paths: &[&'a str], bound: &[String]) -> (Vec<&'a str>, Vec<&'static str>) {
    let missing: Vec<&'static str> = OPTIONAL
        .iter()
        .filter(|&&(name, path)| paths.contains(&path) && !bound.iter().any(|n| n == name))
        .map(|&(_, path)| path)
        .collect();
    let kept = paths
        .iter()
        .copied()
        .filter(|p| !missing.contains(p))
        .collect();
    (kept, missing)
}

/// [`bound`] for a session's view, [`KEEP`].
pub fn keeps(names: &[String]) -> (Vec<&'static str>, Vec<&'static str>) {
    bound(KEEP, names)
}

/// [`bound`] where looking can fail. Then all of `paths` are kept and none is missing, and the
/// caller gets the error to tell: a service is not left out because nobody could look for it. If one
/// is not bound the derive fails, and says so.
pub fn bound_or_all<'a, E>(
    paths: &[&'a str],
    names_in: impl Fn(&str) -> Result<Vec<String>, E>,
) -> (Vec<&'a str>, Vec<&'static str>, Option<E>) {
    match names_in("/svc") {
        Ok(names) => {
            let (kept, missing) = bound(paths, &names);
            (kept, missing, None)
        }
        Err(e) => (paths.to_vec(), Vec::new(), Some(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look-up that fails leaves nothing out, and is told; one that finds nothing does.
    #[test]
    fn a_failed_look_up_leaves_no_service_out() {
        let (kept, missing, failed) = bound_or_all(DESKTOP_VIEW, |dir| {
            assert_eq!(dir, "/svc");
            Err(-9)
        });
        assert_eq!((kept.as_slice(), failed), (DESKTOP_VIEW, Some(-9)));
        assert!(missing.is_empty());

        let some = |_: &str| Ok::<_, i32>(Vec::from(["net", "dns"].map(String::from)));
        let (kept, missing, failed) = bound_or_all(DESKTOP_VIEW, some);
        assert_eq!(missing, ["/svc/privilege", "/svc/llm"]);
        assert!(kept.contains(&"/svc/net") && !kept.contains(&"/svc/llm"));
        assert_eq!(failed, None);
    }
}
