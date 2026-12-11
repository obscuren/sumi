//! The system tools' logic, without system calls (plan 7e Task 6): `sleep`'s times, `id`'s line
//! and `uptime`'s line; and `chmod`'s modes (phase 7.8 Task 5). Host-tested; the binaries bring
//! what Sumi's services answer.

use std::time::Duration;

/// `sleep`'s operand `N[s|m|h]`: a decimal number (`5`, `0.5`, `.5`) of seconds, or of
/// minutes or hours with `m` or `h` after it.
///
/// # Errors
///
/// `invalid time interval '<text>'` for anything else (a sign, an exponent, an unknown unit,
/// a time too long to hold).
pub fn duration(text: &str) -> Result<Duration, String> {
    let bad = || format!("invalid time interval '{text}'");
    let (number, unit) = match text.char_indices().last() {
        Some((i, c @ ('s' | 'm' | 'h'))) => (&text[..i], c),
        _ => (text, 's'),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return Err(bad());
    }
    let factor: u64 = match unit {
        'm' => 60,
        'h' => 3600,
        _ => 1,
    };
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| bad())?
    };
    let secs = whole.checked_mul(factor).ok_or_else(bad)?;
    // Nanoseconds of the fraction: its first nine digits (the rest is below a nanosecond).
    let mut nanos: u64 = 0;
    for i in 0..9 {
        let digit = fraction
            .as_bytes()
            .get(i)
            .map_or(0, |b| u64::from(b - b'0'));
        nanos = nanos * 10 + digit;
    }
    let extra = Duration::from_nanos(nanos)
        .checked_mul(u32::try_from(factor).map_err(|_| bad())?)
        .ok_or_else(bad)?;
    Duration::from_secs(secs).checked_add(extra).ok_or_else(bad)
}

/// A user's or a group's number, and its name if it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub id: u32,
    pub name: Option<String>,
}

impl Named {
    /// `1000(test)`, or `1000` without a name.
    fn text(&self) -> String {
        match &self.name {
            Some(name) => format!("{}({name})", self.id),
            None => self.id.to_string(),
        }
    }
}

/// `id`'s line: `uid=1000(test) gid=1000(test) groups=1000(test),1001(admin)`.
#[must_use]
pub fn id_line(user: &Named, group: &Named, groups: &[Named]) -> String {
    let groups: Vec<String> = groups.iter().map(Named::text).collect();
    format!(
        "uid={} gid={} groups={}",
        user.text(),
        group.text(),
        groups.join(",")
    )
}

/// The date `days` days after 1970-01-01 (Howard Hinnant's `civil_from_days`): year, month
/// (1–12), day (1–31).
#[must_use]
pub fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}

/// `uptime`'s line: the wall time `wall` (since 1970) in UTC, then the time since boot
/// (`unknown` if there is none to read): `Mon 7 Dec 2026 14:03:07 UTC, up 0:01:23`, or `up 2
/// days, 3:04:05`.
#[must_use]
pub fn uptime_line(wall: Duration, since_boot: Option<Duration>) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = wall.as_secs();
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil(days);
    // 1970-01-01 was a Thursday; `m` is 1–12.
    let mut line = format!(
        "{} {d} {} {y} {:02}:{:02}:{:02} UTC, up ",
        DAYS[(days % 7) as usize],
        MONTHS[(m - 1) as usize],
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    );
    match since_boot {
        None => line.push_str("unknown"),
        Some(up) => {
            let up = up.as_secs();
            let days = up / 86_400;
            match days {
                0 => {}
                1 => line.push_str("1 day, "),
                n => line.push_str(&format!("{n} days, ")),
            }
            let rest = up % 86_400;
            line.push_str(&format!(
                "{}:{:02}:{:02}",
                rest / 3600,
                rest % 3600 / 60,
                rest % 60
            ));
        }
    }
    line
}

/// The mode `chmod`'s `spec` gives a node whose mode is `old` (its `0o7777` bits): an octal
/// number of one to four digits, at most `7777` (`755`), or one or more comma-separated
/// clauses `[ugoa]*[+-=][rwx]*` (`+x`, `go-w`, `u=rwx,go=rx`), each applied to what the one
/// before it gave. A clause's classes are `u` (the owner), `g` (the group) and `o` (others);
/// none, or `a`, is all three. `+` adds the bits to each class, `-` takes them away, `=`
/// leaves each class exactly those bits. The bits above `rwx` (the sticky bit) are kept.
///
/// # Errors
///
/// `invalid mode: <spec>` for anything else (an empty string or clause, a digit past `7`,
/// more than `7777`, a letter that is not a class or a right, two operators in a clause).
pub fn chmod_mode(spec: &str, old: u16) -> Result<u16, String> {
    let bad = || format!("invalid mode: {spec}");
    if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit()) {
        if spec.len() > 4 || spec.bytes().any(|b| b > b'7') {
            return Err(bad());
        }
        return u16::from_str_radix(spec, 8).map_err(|_| bad());
    }
    let mut mode = old & 0o7777;
    for clause in spec.split(',') {
        let at = clause.find(['+', '-', '=']).ok_or_else(bad)?;
        let (who, rest) = clause.split_at(at);
        let (op, rights) = rest.split_at(1);
        // The classes' shifts: the owner's bits are the top three of `rwx`.
        let mut shifts: Vec<u32> = Vec::new();
        for c in who.chars() {
            match c {
                'u' => shifts.push(6),
                'g' => shifts.push(3),
                'o' => shifts.push(0),
                'a' => shifts.extend([6, 3, 0]),
                _ => return Err(bad()),
            }
        }
        if shifts.is_empty() {
            shifts.extend([6, 3, 0]);
        }
        let mut bits: u16 = 0;
        for c in rights.chars() {
            bits |= match c {
                'r' => 4,
                'w' => 2,
                'x' => 1,
                _ => return Err(bad()),
            };
        }
        for shift in shifts {
            let class = 0o7 << shift;
            mode = match op {
                "+" => mode | (bits << shift),
                "-" => mode & !(bits << shift),
                _ => (mode & !class) | (bits << shift),
            };
        }
    }
    Ok(mode)
}

/// The last line of every account tool and a sentence of its `--help` (phase 7.6 spec §5.2):
/// the accounts are in memory only until Kura keeps them.
pub const PERSISTENCE: &str = "(until the next start: accounts are kept in memory until Kura)";

/// The home `privd` gives every user it adds (`privd::home_of`; the grant checks it).
#[must_use]
pub fn home_of(name: &str) -> String {
    format!("/home/{name}")
}

/// The shell `privd` gives every user it adds (`privd::NEW_USER_SHELL`; the grant checks it).
pub const NEW_USER_SHELL: &str = "/bin/fude";

/// `tool`'s refusal of a name that is no user or group name (`[a-z_][a-z0-9_-]{0,31}`), before
/// anything is asked of `privd`.
#[must_use]
pub fn bad_name(tool: &str, name: &str, what: &str) -> Option<String> {
    (!sumi_accounts::files::valid_name(name))
        .then(|| format!("{tool}: invalid {what} name '{name}'"))
}

/// `useradd`'s refusals after the look-up on `/svc/accounts`: a user of the name, then a group
/// of it (a user gets a group of its own name).
#[must_use]
pub fn add_refusal(name: &str, user_exists: bool, group_exists: bool) -> Option<String> {
    if user_exists {
        Some(format!("useradd: {name} exists"))
    } else if group_exists {
        Some(format!("useradd: a group named {name} exists"))
    } else {
        None
    }
}

/// The refusal of an account that is not a person's (uid under 1000, or 65534): a property of
/// the target, never of who asks. `privd` and `accountd` refuse it too.
#[must_use]
pub fn system_refusal(tool: &str, name: &str, uid: u32) -> Option<String> {
    sumi_accounts::system_account(uid).then(|| format!("{tool}: {name} is a system account"))
}

/// The supplementary groups `usermod` sets: `current` (the user's supplementary groups, the
/// primary one left out) with `given` added (`-aG`), or `given` alone (`-G`); each group once,
/// in the order met.
#[must_use]
pub fn groups_after(current: &[&str], given: &[&str], append: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let from = if append { current } else { &[] };
    for g in from.iter().chain(given) {
        if !out.iter().any(|o| o == g) {
            out.push((*g).to_owned());
        }
    }
    out
}

/// The names of a user's primary group and of the groups besides it, from `GROUPS_OF`'s answer
/// (`gids`, the primary first and included, A6) and a look-up of a group's name: `None` if
/// `GROUPS_OF` or any look-up got no answer. A list short by a group nobody could name would
/// make `usermod -aG` take the user out of it, so the tool says so and asks nothing
/// (review of Task 2c, I1).
#[must_use]
pub fn current_groups(
    primary_gid: u32,
    gids: Option<&[u32]>,
    mut name_of: impl FnMut(u32) -> Option<String>,
) -> Option<(String, Vec<String>)> {
    let gids = gids?;
    let primary = name_of(primary_gid)?;
    let mut others = Vec::new();
    for &gid in gids.iter().filter(|&&g| g != primary_gid) {
        others.push(name_of(gid)?);
    }
    Some((primary, others))
}

/// `usermod`'s refusal of a 17th group: `supplementary` groups besides the primary one would
/// make `supplementary + 1`, and at most `MAX_GROUPS` (16) are held.
#[must_use]
pub fn too_many_groups(name: &str, supplementary: usize) -> Option<String> {
    let total = supplementary + 1;
    (total > sumi_abi::MAX_GROUPS).then(|| {
        format!(
            "usermod: {name} would be in {total} groups; at most {}, the primary group included",
            sumi_abi::MAX_GROUPS
        )
    })
}
