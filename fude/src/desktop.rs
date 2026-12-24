//! Which programs the shell in a Suzuri window connects to the desktop.
use std::path::Path;

/// Whether `program` gets a connection of its own to `appd`: only `open`,
/// `tell` and `security`, from the system image, and never one narrowed with
/// `only` (`session` is false then). `program` is the path that starts, after
/// the search in `PATH`. `appd` does not rely on this. It checks the code.
pub fn wants_apps(program: &Path, session: bool) -> bool {
    // The text as it is: a `Path` drops a slash at the end.
    let six = [
        "/bin/open",
        "/bin/tell",
        "/bin/security",
        "/sys/bin/open",
        "/sys/bin/tell",
        "/sys/bin/security",
    ];
    session && program.to_str().is_some_and(|p| six.contains(&p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_the_desktop_to_three_programs_only() {
        let wants_apps = |p: &str, session| wants_apps(Path::new(p), session);
        for name in ["open", "tell", "security"] {
            for folder in ["/bin", "/sys/bin"] {
                let path = format!("{folder}/{name}");
                assert!(wants_apps(&path, true), "{path}");
                assert!(!wants_apps(&path, false), "{path} narrowed");
            }
            for folder in [
                "/home/jeff",
                "/usr/bin",
                "/usr/local/bin",
                "/tmp/bin",
                "/sys",
                "/boot/bin",
            ] {
                let path = format!("{folder}/{name}");
                assert!(!wants_apps(&path, true), "{path}");
            }
            assert!(!wants_apps(name, true), "{name} without a folder");
        }
        for path in [
            "/bin/ls",
            "/bin/ask",
            "/bin/sudo",
            "/bin/fude",
            "/bin/../bin/open",
            "/bin/open/",
            "/bin/openx",
            "/bin/Open",
            "bin/open",
            "./open",
            "/bin/",
            "",
        ] {
            assert!(!wants_apps(path, true), "{path}");
        }
    }
}
