//! The accounts files (consoles spec §16.2): `etc/passwd` (`name:uid:gid:full name:home:shell`)
//! and `etc/group` (`name:gid:member,member`), readable by anyone as the pool's `/etc` copies
//! (never under `/boot` since KuraFS 6M-2), and the hash file (`name:phc`), `accountd`'s
//! private file, and since phase 10 stage 3 the retired numbers (`retired`, one per line),
//! which `accountd` keeps in its storage beside the other three. One
//! record per line; blank lines and lines starting with `#` are skipped. A file that breaks a
//! rule is refused whole, with the number of the first line that breaks it ([`Line`]).
//!
//! The parsers read text that only xtask and `accountd` write, but nothing here leans on that:
//! no input panics, every loop is bounded by the lines and fields it consumes, and the counts
//! are capped ([`USERS_MAX`], [`GROUPS_MAX`], [`MEMBERS_MAX`], and the retired numbers by the
//! persons' range).

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};

/// Maximum combined size of the four private inputs for recovery.
/// Check the total before reserving any payload buffers.
pub const RECORD_BYTES_MAX: u64 = 16 << 20;

/// Names in accountd's private volume, in wire order.
/// Recovery admits only these four files at a settled save boundary.
pub const RECORD_FILES: [&str; 4] = ["passwd", "group", "hashes", "retired"];
/// Presence means the normal writer must finish its save before this
/// record can supply any recovery evidence.
pub const SAVE_MARKER: &str = "new.ready";

/// The longest user or group name: `[a-z_][a-z0-9_-]{0,31}`.
pub const NAME_LEN_MAX: usize = 32;
/// The longest full name.
pub const FULL_NAME_MAX: usize = 255;
/// The longest home or shell path.
pub const PATH_LEN_MAX: usize = 1024;
/// The longest PHC string a hash file holds.
pub const PHC_LEN_MAX: usize = 256;
/// The most users a passwd file holds.
pub const USERS_MAX: usize = 4096;
/// The most groups a group file holds.
pub const GROUPS_MAX: usize = 4096;
/// The most members a group lists.
pub const MEMBERS_MAX: usize = 1024;
/// Upper bound across all groups when each member names a real account.
/// Includes the primary group when the record lists it explicitly.
pub const MEMBERSHIPS_MAX: usize = USERS_MAX * sumi_abi::MAX_GROUPS;

/// A user, as `etc/passwd` has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    /// Its primary group.
    pub gid: u32,
    pub full_name: String,
    pub home: String,
    pub shell: String,
}

/// A group, as `etc/group` has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub gid: u32,
    /// The users it lists (a user's primary group need not list it).
    pub members: Vec<String>,
}

/// The first line of a file that breaks a rule (1-based), and the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub line: u32,
    pub why: &'static str,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.line, self.why)
    }
}

/// Whether `name` is a user or group name: `[a-z_][a-z0-9_-]{0,31}`.
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.split_first() {
        Some((&first, rest)) => {
            bytes.len() <= NAME_LEN_MAX
                && (first.is_ascii_lowercase() || first == b'_')
                && rest.iter().all(|&b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                })
        }
        None => false,
    }
}

/// A full name as `etc/passwd` holds it: at most [`FULL_NAME_MAX`] bytes, no `:` and no
/// control character (a line break would end the record; phase 7.6 Task 2b, review I2).
pub fn valid_full_name(text: &str) -> bool {
    valid_text(text, FULL_NAME_MAX)
}

/// A free-text field: at most `max` bytes, no control characters (and so no line break) and no
/// `:` (the field separator).
fn valid_text(text: &str, max: usize) -> bool {
    text.len() <= max && !text.chars().any(|c| c.is_control() || c == ':')
}

/// A home or shell: an absolute path of at most [`PATH_LEN_MAX`] bytes.
fn valid_path(path: &str) -> bool {
    path.starts_with('/') && valid_text(path, PATH_LEN_MAX)
}

/// Why a record with the recovery console's number is refused.
const RESERVED: &str = "the recovery console's number";

/// Whether `n` is the recovery console's uid or gid (KuraFS 6J-6b,
/// `sumi_proto::rescue::RESCUE_UID` and `RESCUE_GID`), which no user may have as its uid or
/// primary gid and no group as its gid: the console reads without a password as that
/// identity, so an account or group holding the number would open its files to anyone at the
/// console. Both parsers refuse such a record, so neither xtask's first accounts nor anything
/// `accountd` loads or writes holds it.
pub const fn reserved(n: u32) -> bool {
    n == RESCUE_UID || n == RESCUE_GID
}

/// A decimal id: digits only, at most ten, within `u32`.
fn id(field: &str) -> Option<u32> {
    if field.is_empty() || field.len() > 10 || !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

/// The records of `text`: `(line number, line)` for each line that is not blank or a comment.
/// Fails on the first line past `max` records.
fn records(text: &str, max: usize) -> Result<Vec<(u32, &str)>, Line> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let number = u32::try_from(i + 1).unwrap_or(u32::MAX);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if out.len() == max {
            return Err(Line {
                line: number,
                why: "too many records",
            });
        }
        out.push((number, line));
    }
    Ok(out)
}

/// The line number of each record of `text` (lines that are not blank or a comment), in order:
/// the i-th entry is the line of the i-th thing a parser returned.
pub(crate) fn record_lines(text: &str) -> Vec<u32> {
    records(text, usize::MAX).map_or_else(|_| Vec::new(), |r| r.iter().map(|(n, _)| *n).collect())
}

/// The `n` fields of `line`, split at `:`; the last takes the rest.
fn fields<const N: usize>(line: &str) -> Option<[&str; N]> {
    let mut split = line.splitn(N, ':');
    let mut out = [""; N];
    for slot in &mut out {
        *slot = split.next()?;
    }
    Some(out)
}

/// `etc/passwd`'s users, in file order. Refused: a line without six fields, a bad name, id,
/// full name, home or shell, a name or uid given twice, and the recovery console's uid or gid
/// ([`reserved`]).
pub fn parse_passwd(text: &str) -> Result<Vec<User>, Line> {
    let mut users: Vec<User> = Vec::new();
    let (mut names, mut uids) = (BTreeSet::new(), BTreeSet::new());
    for (line, record) in records(text, USERS_MAX)? {
        let at = |why| Line { line, why };
        let [name, uid, gid, full_name, home, shell] =
            fields::<6>(record).ok_or(at("not six fields"))?;
        if shell.contains(':') {
            return Err(at("not six fields"));
        }
        if !valid_name(name) {
            return Err(at("bad user name"));
        }
        let uid = id(uid).ok_or(at("bad uid"))?;
        let gid = id(gid).ok_or(at("bad gid"))?;
        if reserved(uid) || reserved(gid) {
            return Err(at(RESERVED));
        }
        if !valid_text(full_name, FULL_NAME_MAX) {
            return Err(at("bad full name"));
        }
        if !valid_path(home) {
            return Err(at("bad home"));
        }
        if !valid_path(shell) {
            return Err(at("bad shell"));
        }
        if !names.insert(name) {
            return Err(at("duplicate user name"));
        }
        if !uids.insert(uid) {
            return Err(at("duplicate uid"));
        }
        users.push(User {
            name: name.to_string(),
            uid,
            gid,
            full_name: full_name.to_string(),
            home: home.to_string(),
            shell: shell.to_string(),
        });
    }
    Ok(users)
}

/// The accounts that get a home in `/home` (`ramfsd`, final review M5): `root`, and every person
/// ([`crate::FIRST_PERSON`] and up, spec §16.2), in the file's order; system accounts get none.
pub fn with_homes(users: &[User]) -> impl Iterator<Item = &User> {
    users
        .iter()
        .filter(|u| u.name == "root" || u.uid >= crate::FIRST_PERSON)
}

/// Bound recovery's member allocations before [`parse_group`] copies any
/// names. Even a record within [`RECORD_BYTES_MAX`] can contain millions
/// of short names. Count every listed membership, including names with
/// no account. Stop at the first one beyond [`MEMBERSHIPS_MAX`].
/// This check alone says nothing about the validity of the group file.
pub fn recovery_memberships_fit(text: &str) -> bool {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(fields::<3>)
        .map(|[_, _, members]| members)
        .filter(|members| !members.is_empty())
        .flat_map(|members| members.split(','))
        .nth(MEMBERSHIPS_MAX)
        .is_none()
}

/// `etc/group`'s groups, in file order. Refused: a line without three fields, a bad name, gid
/// or member, a member listed twice, more than [`MEMBERS_MAX`] members, a name or gid given
/// twice, and the recovery console's gid ([`reserved`]).
pub fn parse_group(text: &str) -> Result<Vec<Group>, Line> {
    let mut groups: Vec<Group> = Vec::new();
    let (mut names, mut gids) = (BTreeSet::new(), BTreeSet::new());
    for (line, record) in records(text, GROUPS_MAX)? {
        let at = |why| Line { line, why };
        let [name, gid, members] = fields::<3>(record).ok_or(at("not three fields"))?;
        if !valid_name(name) {
            return Err(at("bad group name"));
        }
        let gid = id(gid).ok_or(at("bad gid"))?;
        if reserved(gid) {
            return Err(at(RESERVED));
        }
        let mut list: Vec<String> = Vec::new();
        if !members.is_empty() {
            for member in members.split(',') {
                if list.len() == MEMBERS_MAX {
                    return Err(at("too many members"));
                }
                if !valid_name(member) {
                    return Err(at("bad member"));
                }
                if list.iter().any(|m| m == member) {
                    return Err(at("duplicate member"));
                }
                list.push(member.to_string());
            }
        }
        if !names.insert(name) {
            return Err(at("duplicate group name"));
        }
        if !gids.insert(gid) {
            return Err(at("duplicate gid"));
        }
        groups.push(Group {
            name: name.to_string(),
            gid,
            members: list,
        });
    }
    Ok(groups)
}

/// The hash file's `(name, PHC string)` pairs, in file order; an empty PHC string is an
/// account that cannot log in (root's, spec §16.3). Refused: a line without two fields, a bad
/// name, a PHC string that does not start with `$` or is too long, a name given twice.
pub fn parse_hashes(text: &str) -> Result<Vec<(String, String)>, Line> {
    // Validate borrowed fields to the end before allocating any PHC
    // strings. Otherwise a malformed late record drops earlier copies
    // before Accounts::load can place them in zeroizing storage.
    let mut hashes = Vec::new();
    let mut names = BTreeSet::new();
    for (line, record) in records(text, USERS_MAX)? {
        let at = |why| Line { line, why };
        let [name, phc] = fields::<2>(record).ok_or(at("not two fields"))?;
        if !valid_name(name) {
            return Err(at("bad user name"));
        }
        if !phc.is_empty() && (!phc.starts_with('$') || !valid_text(phc, PHC_LEN_MAX)) {
            return Err(at("bad hash"));
        }
        if !names.insert(name) {
            return Err(at("duplicate user name"));
        }
        hashes.push((name, phc));
    }
    Ok(hashes
        .into_iter()
        .map(|(name, phc)| (name.to_string(), phc.to_string()))
        .collect())
}

/// `users` as `etc/passwd` holds them.
pub fn write_passwd(users: &[User]) -> String {
    let mut out = String::new();
    for u in users {
        out.push_str(&alloc::format!(
            "{}:{}:{}:{}:{}:{}\n",
            u.name,
            u.uid,
            u.gid,
            u.full_name,
            u.home,
            u.shell
        ));
    }
    out
}

/// `groups` as `etc/group` holds them.
pub fn write_group(groups: &[Group]) -> String {
    let mut out = String::new();
    for g in groups {
        out.push_str(&alloc::format!(
            "{}:{}:{}\n",
            g.name,
            g.gid,
            g.members.join(",")
        ));
    }
    out
}

/// `(name, PHC string)` pairs as the hash file holds them. The text is made in one buffer of
/// exactly its size, with no other copy of a hash along the way (final review M1): `accountd`
/// keeps it in a `Zeroizing` ([`crate::Record`]), so nothing it held is left in freed memory.
pub fn write_hashes<S: AsRef<str>>(hashes: &[(String, S)]) -> String {
    let len = hashes
        .iter()
        .map(|(name, phc)| name.len() + 1 + phc.as_ref().len() + 1)
        .sum();
    let mut out = String::with_capacity(len);
    for (name, phc) in hashes {
        out.push_str(name);
        out.push(':');
        out.push_str(phc.as_ref());
        out.push('\n');
    }
    out
}

/// The retired numbers' file (phase 10 stage 3, decision C5; `accountd`'s storage `retired`):
/// the uids and gids never given again ([`crate::Accounts::retired`]), one decimal number per
/// line, ascending. Refused: a line that is no number, or not above the one before.
pub fn parse_retired(text: &str) -> Result<BTreeSet<u32>, Line> {
    let mut set = BTreeSet::new();
    let mut last: Option<u32> = None;
    // Each number is in a person's range: at most this many.
    let max = (crate::NOBODY - crate::FIRST_PERSON) as usize;
    for (line, record) in records(text, max)? {
        let at = |why| Line { line, why };
        let n = id(record).ok_or(at("bad number"))?;
        if last.is_some_and(|l| n <= l) {
            return Err(at("not ascending"));
        }
        last = Some(n);
        set.insert(n);
    }
    Ok(set)
}

/// `set` as the retired numbers' file holds it ([`parse_retired`]).
pub fn write_retired(set: &BTreeSet<u32>) -> String {
    let mut out = String::new();
    for n in set {
        out.push_str(&alloc::format!("{n}\n"));
    }
    out
}

/// Header, row count and at most one 13-byte row per retained login.
/// Readers should check for an extra byte so they never accept a prefix.
pub const HISTORY_BYTES_MAX: usize = 5 + 13 * sumi_proto::accounts::HISTORY_LIMIT;

/// Decode accountd's optional `last-login` file. Recovery and the service
/// must agree on which history formats are usable without migration.
/// A row can outlive its account. Only the normal service may filter it.
pub fn parse_login_history(bytes: &[u8]) -> Option<Vec<sumi_proto::accounts::RecordLogin>> {
    use sumi_proto::accounts::{HISTORY_LIMIT, RecordLogin};
    let [b'S', b'L', b'H', b'1', count, body @ ..] = bytes else {
        return None;
    };
    let count = usize::from(*count);
    if count > HISTORY_LIMIT || body.len() != 13 * count {
        return None;
    }
    let mut rows = Vec::with_capacity(count);
    for row in body.as_chunks::<13>().0 {
        let entry = RecordLogin {
            uid: u32::from_le_bytes(row[..4].try_into().ok()?),
            seconds: u64::from_le_bytes(row[4..12].try_into().ok()?),
            console: row[12],
        };
        if !entry.valid() || rows.iter().any(|old: &RecordLogin| old.uid == entry.uid) {
            return None;
        }
        rows.push(entry);
    }
    Some(rows)
}

#[test]
fn login_history_rejects_unknown_incomplete_and_duplicate_rows() {
    let mut b = b"SLH1\x01".to_vec();
    b.extend(1000u32.to_le_bytes());
    b.extend(1234u64.to_le_bytes());
    b.push(5);
    assert_eq!(parse_login_history(&b).unwrap()[0].uid, 1000);
    for prefix in 0..b.len() {
        assert!(parse_login_history(&b[..prefix]).is_none());
    }
    b[3] = b'2';
    assert!(parse_login_history(&b).is_none());
    b[3] = b'1';
    b.extend_from_within(5..);
    assert!(parse_login_history(&b).is_none());
    b[4] = 2;
    assert!(parse_login_history(&b).is_none());
}
