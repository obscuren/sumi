//! What a session's view keeps of `logind`'s (decided; ruling K15; phase 7.7 Task 3), with
//! no system calls: the list, and which of it can be kept now.

/// The paths a session's view keeps. `/sys` and `/bin` are the system image, read-only
/// (phase 7.7): the libraries a session's programs are linked to, and the image's programs.
pub const KEEP: &[&str] = &[
    "/boot",
    "/sys",
    "/bin",
    "/svc/accounts",
    "/svc/privilege",
    "/svc/devices",
    "/svc/log",
    "/tmp",
    "/home",
    "/dev/rtc0",
];

/// The ones looked up first (directory, name, path): they may not be bound yet.
pub const OPTIONAL: &[(&str, &str, &str)] = &[
    ("/svc", "privilege", "/svc/privilege"),
    ("/svc", "devices", "/svc/devices"),
    ("/svc", "log", "/svc/log"),
    ("/dev", "rtc0", "/dev/rtc0"),
];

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Is `path` at or below `scope`?
    fn inside(path: &str, scope: &str) -> bool {
        path == scope || path.strip_prefix(scope).is_some_and(|r| r.starts_with('/'))
    }

    /// Phase 7.7 Task 3: every session's view keeps the system image: `/sys` (the libraries
    /// its programs are linked to, and the loader) and `/bin` (the image's programs),
    /// whatever else is bound. Both are in `logind`'s own view in the shipped configurations
    /// (a view keeps only what the one it is derived from has), and no two kept paths
    /// overlap (`nsd` refuses a derive whose keeps do).
    #[test]
    fn session_keeps_sys_and_bin() {
        assert!(KEEP.contains(&"/sys") && KEEP.contains(&"/bin"), "{KEEP:?}");
        // Neither is optional: with nothing bound in `/svc` and `/dev`, and with everything.
        let (bare, missing) = keeps(|_| Vec::new());
        assert_eq!(
            bare,
            ["/boot", "/sys", "/bin", "/svc/accounts", "/tmp", "/home"]
        );
        assert_eq!(
            missing,
            ["/svc/privilege", "/svc/devices", "/svc/log", "/dev/rtc0"]
        );
        let (all, missing) = keeps(|dir| {
            let names: &[&str] = if dir == "/svc" {
                &["accounts", "privilege", "devices", "log"]
            } else {
                &["rtc0", "fb0"]
            };
            names.iter().map(|n| n.to_string()).collect()
        });
        assert_eq!(all, KEEP);
        assert!(missing.is_empty());
        for (i, a) in KEEP.iter().enumerate() {
            for b in &KEEP[i + 1..] {
                assert!(!inside(a, b) && !inside(b, a), "{a} and {b} overlap");
            }
        }
        for &(_, _, path) in OPTIONAL {
            assert!(KEEP.contains(&path), "{path}");
        }
        for text in [
            include_str!("../../../user/conf/services.conf"),
            include_str!("../../../user/testconf/login.conf"),
        ] {
            let config = sumi_config::parse(text).unwrap();
            let logind = config.nodes.iter().find(|n| n.name == "logind").unwrap();
            for keep in KEEP {
                assert!(
                    logind.ns.iter().any(|scope| inside(keep, scope)),
                    "{keep} is not in logind's view: {:?}",
                    logind.ns
                );
            }
        }
    }
}
