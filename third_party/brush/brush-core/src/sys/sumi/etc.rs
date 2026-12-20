//! `/etc`'s files, which everyone may read (Sumi patches 2 and 21): the accounts
//! (`/etc/passwd`, `name:uid:gid:full name:home:shell`), the groups (`/etc/group`,
//! `name:gid:member,member`) and the console's settings (`/etc/console.conf`, `key = value`
//! lines). `/etc` is `kurafsd`'s (accounts rewrites its copies of the first two at every
//! start). The image's `/boot/etc/console.conf` is the fallback when `/etc`'s cannot be read
//! (patch 21); the accounts and groups have none since `KuraFS 6M-2` (patch 22: no boot module
//! holds them), so without `/etc` (the recovery console's view has none) no name is known.
//! Read with `std::fs` only; a line that breaks the form is skipped.

/// A file, and where it is when `/etc` has none to give: (`/etc`'s, `/boot/etc`'s if any).
pub(crate) type File = (&'static str, Option<&'static str>);

/// The accounts file: `/etc`'s only (patch 22).
pub(crate) const PASSWD: File = ("/etc/passwd", None);
/// The groups file: `/etc`'s only (patch 22).
pub(crate) const GROUP: File = ("/etc/group", None);
/// The console's settings.
pub(crate) const CONSOLE_CONF: File = ("/etc/console.conf", Some("/boot/etc/console.conf"));
/// The host name when the settings name none (theirs too).
const DEFAULT_HOSTNAME: &str = "sumi";
/// The longest host name the settings accept.
const HOSTNAME_MAX: usize = 32;

/// One line of the accounts file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Account<'a> {
    pub name: &'a str,
    pub uid: u32,
    pub gid: u32,
    pub home: &'a str,
    pub shell: &'a str,
}

/// The accounts of `passwd` (the accounts file's text), in order.
pub(crate) fn accounts(passwd: &str) -> impl Iterator<Item = Account<'_>> {
    passwd.lines().filter_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next().filter(|n| !n.is_empty())?;
        let uid = fields.next()?.parse().ok()?;
        let gid = fields.next()?.parse().ok()?;
        let _full_name = fields.next()?;
        let home = fields.next()?;
        let shell = fields.next()?;
        fields.next().is_none().then_some(Account {
            name,
            uid,
            gid,
            home,
            shell,
        })
    })
}

/// One line of the groups file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group<'a> {
    pub name: &'a str,
    pub gid: u32,
    pub members: Vec<&'a str>,
}

/// The groups of `group` (the groups file's text), in order.
pub(crate) fn groups(group: &str) -> impl Iterator<Item = Group<'_>> {
    group.lines().filter_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next().filter(|n| !n.is_empty())?;
        let gid = fields.next()?.parse().ok()?;
        let members = fields.next()?;
        fields.next().is_none().then(|| Group {
            name,
            gid,
            members: members.split(',').filter(|m| !m.is_empty()).collect(),
        })
    })
}

/// The host name `console_conf` (the settings' text) gives: its first `hostname` line's, if
/// that is 1–32 letters, digits and `-` (as the settings' own parser says), else `sumi`.
pub(crate) fn hostname(console_conf: &str) -> &str {
    let value = console_conf.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        (key.trim() == "hostname").then(|| value.trim())
    });
    match value {
        Some(v)
            if (1..=HOSTNAME_MAX).contains(&v.len())
                && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
        {
            v
        }
        _ => DEFAULT_HOSTNAME,
    }
}

/// The text of `first`, or on any error that of `second` if there is one.
fn read_first(first: &str, second: Option<&str>) -> std::io::Result<String> {
    std::fs::read_to_string(first).or_else(|e| match second {
        Some(second) => std::fs::read_to_string(second),
        None => Err(e),
    })
}

/// Reads one of the files, `/etc`'s and then `/boot/etc`'s if it has one; the error of the
/// last read.
pub(crate) fn try_read(file: File) -> std::io::Result<String> {
    read_first(file.0, file.1)
}

/// Reads one of the files; empty if neither can be read.
pub(crate) fn read(file: File) -> String {
    try_read(file).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Patch 21: `/etc`'s copy is read when it can be, the image's `/boot/etc` one when it
    /// cannot (any error), and nothing is empty when neither can. Patch 22 (`KuraFS 6M-2`): the
    /// accounts and groups have no `/boot/etc` file to fall back on, so with no `/etc` copy
    /// there is none, even when the image has one.
    #[test]
    fn users_reads_etc_first() {
        let dir = std::env::temp_dir().join(format!("sumi-etc-first-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (etc, boot) = (dir.join("etc-passwd"), dir.join("boot-passwd"));
        let (etc, boot) = (etc.to_str().unwrap(), boot.to_str().unwrap());
        std::fs::write(boot, "boot:1:1::/h:/s\n").unwrap();
        assert_eq!(read_first(etc, Some(boot)).unwrap(), "boot:1:1::/h:/s\n");
        assert!(read_first(etc, None).is_err());
        std::fs::write(etc, "etc:2:2::/h:/s\n").unwrap();
        assert_eq!(read_first(etc, Some(boot)).unwrap(), "etc:2:2::/h:/s\n");
        assert_eq!(read_first(etc, None).unwrap(), "etc:2:2::/h:/s\n");
        std::fs::remove_file(etc).unwrap();
        std::fs::remove_file(boot).unwrap();
        assert!(read_first(etc, Some(boot)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        // `/etc` first; only the console's settings have the image's file second.
        assert_eq!(PASSWD, ("/etc/passwd", None));
        assert_eq!(GROUP, ("/etc/group", None));
        assert_eq!(
            CONSOLE_CONF,
            ("/etc/console.conf", Some("/boot/etc/console.conf"))
        );
    }

    #[test]
    fn accounts_skip_broken_lines() {
        let passwd = "root:0:0:root:/home/root:/boot/bin/fude\n\
                      shelltest:1002:1002:Shell Test:/home/shelltest:/boot/bin/fude\n\
                      short:1:1\n\
                      :5:5::/home/x:/boot/bin/fude\n\
                      bad:x:1::/home/bad:/boot/bin/fude\n\
                      extra:7:7::/home/e:/boot/bin/fude:more\n";
        let found: Vec<Account<'_>> = accounts(passwd).collect();
        assert_eq!(
            found,
            [
                Account {
                    name: "root",
                    uid: 0,
                    gid: 0,
                    home: "/home/root",
                    shell: "/boot/bin/fude"
                },
                Account {
                    name: "shelltest",
                    uid: 1002,
                    gid: 1002,
                    home: "/home/shelltest",
                    shell: "/boot/bin/fude"
                },
            ]
        );
    }

    #[test]
    fn groups_and_members() {
        let group = "root:0:\nadmin:10:test,shelltest\nbroken:x:a\nshelltest:1002:\n";
        let found: Vec<Group<'_>> = groups(group).collect();
        assert_eq!(found.len(), 3);
        assert_eq!(found[1].name, "admin");
        assert_eq!(found[1].gid, 10);
        assert_eq!(found[1].members, ["test", "shelltest"]);
        assert!(found[0].members.is_empty());
    }

    #[test]
    fn hostname_from_the_settings() {
        assert_eq!(
            hostname("# a comment\nkeyboard = us\nhostname = box-1\n"),
            "box-1"
        );
        assert_eq!(hostname("hostname=a\nhostname = b\n"), "a");
        assert_eq!(hostname("keyboard = us\n"), "sumi");
        assert_eq!(hostname("hostname = not valid\n"), "sumi");
        assert_eq!(
            hostname(&format!("hostname = {}\n", "x".repeat(33))),
            "sumi"
        );
        assert_eq!(hostname("hostname =\n"), "sumi");
        assert_eq!(hostname(""), "sumi");
    }
}
