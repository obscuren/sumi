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
//!   none of it;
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

/// The paths the view keeps for `access` (`None`: not known), `names_in` listing a directory
/// of `rescued`'s view (an empty list when it cannot be read): each one but `/boot` only when
/// its directory lists it (a view keeps only what is bound when it is made).
pub fn keeps(access: Option<Access>, names_in: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    let reads = access.is_some_and(|a| a.no_read().is_none());
    let mut wanted = vec![TMP.to_string(), CLOCK.to_string()];
    if reads {
        wanted.extend(pool_paths());
    }
    let mut kept = vec![BOOT.to_string()];
    kept.extend(wanted.into_iter().filter(|p| {
        let (dir, name) = split(p);
        names_in(dir).iter().any(|n| n == name)
    }));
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

    /// A view where everything is bound.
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
            let kept = keeps(Some(access), all);
            let pool = kept.iter().any(|p| p.starts_with("/pool/"));
            assert_eq!(pool, access.no_read().is_none(), "{access:?}");
            if pool {
                assert_eq!(kept.len(), 3 + 7, "{kept:?}");
            }
        }
        assert_eq!(keeps(None, all), ["/boot", "/tmp", "/dev/rtc0"]);
        assert_eq!(
            keeps(Some(Access::Admitted), all)[..3],
            ["/boot", "/tmp", "/dev/rtc0"]
        );
    }

    /// What is not bound is left out, but `/boot`.
    #[test]
    fn only_what_is_bound() {
        assert_eq!(keeps(Some(Access::Admitted), |_| Vec::new()), ["/boot"]);
        let some = |dir: &str| match dir {
            "/" => vec!["tmp".to_string()],
            "/pool" => vec!["home".to_string(), "storage".to_string()],
            _ => Vec::new(),
        };
        assert_eq!(
            keeps(Some(Access::ReadOnly), some),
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
            for p in keeps(access, all) {
                assert!(!touches_raw_disk(&p), "{p}");
                assert!(!p.contains("storage") && !p.starts_with("/admin"), "{p}");
            }
        }
        assert_eq!(split("/tmp"), ("/", "tmp"));
        assert_eq!(split("/pool/home"), ("/pool", "home"));
    }
}
