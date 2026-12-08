//! `/boot/etc`'s files, which everyone may read (Sumi patch 2): the accounts
//! (`/boot/etc/passwd`, `name:uid:gid:full name:home:shell`), the groups (`/boot/etc/group`,
//! `name:gid:member,member`) and the console's settings (`/boot/etc/console.conf`, `key =
//! value` lines). Read with `std::fs` only; a line that breaks the form is skipped. Accounts
//! made while the system runs are not in them until the next build.

/// The accounts file.
pub(crate) const PASSWD: &str = "/boot/etc/passwd";
/// The groups file.
pub(crate) const GROUP: &str = "/boot/etc/group";
/// The console's settings.
pub(crate) const CONSOLE_CONF: &str = "/boot/etc/console.conf";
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

/// Reads one of the files; empty if it cannot be read.
pub(crate) fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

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
