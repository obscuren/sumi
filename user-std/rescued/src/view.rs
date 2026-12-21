//! What the view of a program `rescued` starts keeps of `rescued`'s (KuraFS 6J-6; contract
//! "Entry and trust": expose `/boot`, volatile `/tmp` and authorized read-only mounts under
//! `/pool`; "A shell must have no unrestricted writable block handle"; invariant K-R4).
//!
//! - always the boot module, `/boot`, where every program of rescue lies;
//! - `/tmp` (`ramfsd`, volatile) and the clock `/dev/rtc0` when they are bound;
//! - the pool's tree below `/pool` (`kurafsd rescue`, read-only) only when the access allows
//!   reads (`Access::no_read` is `None`: `ReadOnly` or `Admitted`; the caller passes the access
//!   after the menu's hold, `crate::handoff::usable`, so a cause that stops the disk reads
//!   nothing), so the shell passes the menu's gate for browsing; with the access not known,
//!   none of it. A mounted tree has to open as a directory. The namespace can still
//!   list a dead mount after its server exits;
//! - never a raw device: no path at, below or above `/dev/blk0`. `rescued`'s own view keeps
//!   none either (`sumi_config`'s K10 rule), so this list is the second fence.
//! - never a path at or below `/admin`: `rescued`'s own view keeps none (`sumi_config`'s
//!   `check_rescue_node`, 6J-6b), so the programs reach the login node only through the
//!   console's session, which `rescued`'s publish took.

use sumi_config::{EXPORT_DISK, RAW_DISK, RESCUE_NODES, RESCUE_POOL, STORAGE_NODE_NAME};
use sumi_rescue::Access;

/// The boot module: kept always.
pub const BOOT: &str = "/boot";
/// The volatile files, when `ramfsd` serves them.
pub const TMP: &str = "/tmp";
/// The clock, when its driver is bound.
pub const CLOCK: &str = "/dev/rtc0";

/// The pool's tree below `/pool`: `kurafsd rescue`'s nodes but the storage node.
pub fn pool_paths() -> Vec<String> {
    RESCUE_NODES
        .iter()
        .filter(|&&n| n != STORAGE_NODE_NAME)
        .map(|n| format!("{RESCUE_POOL}/{n}"))
        .collect()
}

/// The parent directory and the name of an absolute path below `/`.
fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((dir, name)) => (dir, name),
        None => ("/", path),
    }
}

/// Probe only the allowlisted tree roots and only after the cause and access
/// permit public reads. The banner can stop at the first successful open.
pub fn readable_paths(
    access: Option<Access>,
    mut opens: impl FnMut(&str) -> bool,
) -> impl Iterator<Item = String> {
    let reads = access.is_some_and(|a| a.no_read().is_none());
    pool_paths().into_iter().filter(move |p| reads && opens(p))
}

/// Keep the boot module, listed optional devices and directories, and the
/// permitted pool roots that still open at handover. `None` withholds the pool.
pub fn keeps(
    access: Option<Access>,
    names_in: impl Fn(&str) -> Vec<String>,
    opens: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut kept = vec![BOOT.to_string()];
    for path in [TMP, CLOCK] {
        let (dir, name) = split(path);
        if names_in(dir).iter().any(|n| n == name) {
            kept.push(path.to_string());
        }
    }
    kept.extend(readable_paths(access, opens));
    // Never the raw disk, by construction; kept as an assertion of the list's shape.
    kept.retain(|p| !touches_raw_disk(p));
    kept
}

/// Whether keeping `path` would reach a raw disk, the pool's or the export disk (KuraFS 6K-1,
/// invariant K10): it is the disk, lies below it, or holds it.
pub fn touches_raw_disk(path: &str) -> bool {
    let inside = |p: &str, scope: &str| {
        scope == "/" || p == scope || p.strip_prefix(scope).is_some_and(|r| r.starts_with('/'))
    };
    [RAW_DISK, EXPORT_DISK]
        .iter()
        .any(|&disk| inside(path, disk) || inside(disk, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view where everything is listed, including mounts that could be dead.
    fn all(dir: &str) -> Vec<String> {
        let names: &[&str] = match dir {
            "/" => &["boot", "tmp", "dev", "pool", "svc", "admin"],
            "/dev" => &["rtc0", "blk0", "blk1", "kbd0"],
            "/pool" => &["sys", "bin", "usr", "applications", "home", "etc", "var"],
            _ => &[],
        };
        names.iter().map(|s| s.to_string()).collect()
    }

    /// The pool is kept exactly when the access allows reads.
    #[test]
    fn the_pool_only_where_the_access_reads() {
        assert_eq!(
            pool_paths(),
            [
                "/pool/sys",
                "/pool/bin",
                "/pool/usr",
                "/pool/applications",
                "/pool/home",
                "/pool/etc",
                "/pool/var"
            ]
        );
        for access in Access::ALL {
            let kept = keeps(Some(access), all, |_| true);
            let pool = kept.iter().any(|p| p.starts_with("/pool/"));
            assert_eq!(pool, access.no_read().is_none(), "{access:?}");
            if pool {
                assert_eq!(kept.len(), 3 + 7, "{kept:?}");
            }
        }
        assert_eq!(
            keeps(None, all, |_| panic!("no report")),
            ["/boot", "/tmp", "/dev/rtc0"]
        );
        assert_eq!(
            keeps(Some(Access::Admitted), all, |_| true)[..3],
            ["/boot", "/tmp", "/dev/rtc0"]
        );
    }

    /// What is not bound is left out, but `/boot`.
    #[test]
    fn only_what_is_bound() {
        assert_eq!(
            keeps(Some(Access::Admitted), |_| Vec::new(), |_| false),
            ["/boot"]
        );
        assert_eq!(
            keeps(Some(Access::Admitted), all, |_| false),
            ["/boot", "/tmp", "/dev/rtc0"]
        );
        let some = |dir: &str| match dir {
            "/" => vec!["tmp".to_string()],
            "/pool" => vec!["home".to_string(), "storage".to_string()],
            _ => Vec::new(),
        };
        assert_eq!(
            keeps(Some(Access::ReadOnly), some, |path| path == "/pool/home"),
            ["/boot", "/tmp", "/pool/home"]
        );
    }

    /// No list, for any access and anything bound, keeps the raw disk, a path below it or one
    /// above it; the storage node is never kept.
    #[test]
    fn never_a_raw_device() {
        assert!(touches_raw_disk("/dev/blk0"));
        assert!(touches_raw_disk("/dev/blk0/p1"));
        assert!(touches_raw_disk("/dev"));
        assert!(touches_raw_disk("/"));
        assert!(!touches_raw_disk("/dev/rtc0"));
        assert!(!touches_raw_disk("/dev/blk01"));
        // The export disk too (KuraFS 6K-1).
        assert!(touches_raw_disk("/dev/blk1"));
        assert!(touches_raw_disk("/dev/blk1/p1"));
        assert!(!touches_raw_disk("/dev/blk10"));
        for access in Access::ALL.map(Some).into_iter().chain([None]) {
            for p in keeps(access, all, |_| true) {
                assert!(!touches_raw_disk(&p), "{p}");
                assert!(!p.contains("storage") && !p.starts_with("/admin"), "{p}");
            }
        }
        assert_eq!(split("/tmp"), ("/", "tmp"));
        assert_eq!(split("/pool/home"), ("/pool", "home"));
    }
}
