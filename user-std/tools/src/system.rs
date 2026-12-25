//! The system tools' logic, without system calls (plan 7e Task 6): `sleep`'s times, `id`'s line,
//! `uptime`'s and `date`'s lines, `ls -l`'s time and the zone they show (phase 7.6 Task 3); and
//! `chmod`'s modes (phase 7.8 Task 5). Host-tested; the binaries bring what Sumi's services
//! answer.

use std::io;
use std::path::Path;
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
    let (y, m, d) = civil_signed(i64::try_from(days).unwrap_or(i64::MAX / 2));
    (y as u64, m, d)
}

/// [`civil`] for days before 1970-01-01 too (a zone west of UTC just after the epoch).
fn civil_signed(days: i64) -> (i64, u64, u64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe as i64 + era * 400 + i64::from(m <= 2), m, d)
}

/// A moment as a zone's clock shows it.
struct Clock {
    /// Index into `Sun`…`Sat` is `weekday`.
    weekday: usize,
    year: i64,
    month: u64,
    day: u64,
    hour: i64,
    minute: i64,
    second: i64,
    abbreviation: String,
}

/// `unix` (seconds since 1970) as `zone` shows it, summer time included.
fn clock(unix: i64, zone: &sumi_tz::Rule) -> Clock {
    let local = zone.local(unix);
    let t = unix.saturating_add(i64::from(local.offset_seconds));
    let days = t.div_euclid(86_400);
    let rest = t.rem_euclid(86_400);
    let (year, month, day) = civil_signed(days);
    Clock {
        // 1970-01-01 was a Thursday (4, Sunday being 0).
        weekday: (days.rem_euclid(7) as usize + 4) % 7,
        year,
        month,
        day,
        hour: rest / 3600,
        minute: rest % 3600 / 60,
        second: rest % 60,
        abbreviation: local.abbreviation.to_owned(),
    }
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `date`'s line for `unix` seconds since 1970 in `zone`: `Fri 11 Dec 2026 14:03:07 CET`.
#[must_use]
pub fn date_line(unix: i64, zone: &sumi_tz::Rule) -> String {
    let c = clock(unix, zone);
    format!(
        "{} {} {} {} {:02}:{:02}:{:02} {}",
        WEEKDAYS[c.weekday],
        c.day,
        MONTHS[(c.month - 1) as usize],
        c.year,
        c.hour,
        c.minute,
        c.second,
        c.abbreviation
    )
}

/// `ls -l`'s time: `2026-12-09 14:03` in `zone` for `ns` nanoseconds since 1970; `-` for 0
/// (none kept).
#[must_use]
pub fn ls_time(ns: u64, zone: &sumi_tz::Rule) -> String {
    if ns == 0 {
        return "-".into();
    }
    let c = clock(i64::try_from(ns / 1_000_000_000).unwrap_or(i64::MAX), zone);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// The zone the tools show times in, from `TZ` (`tz`, if set) and the system's `console.conf`
/// (`conf`: its bytes, or why they could not be read): `TZ` if it is a rule; UTC if it is set
/// and is not one, as musl does for C programs, so `date` and a C program's `localtime` agree
/// (a `TZ` naming a file or a zone of a database Sumi has none of); else the file's
/// `timezone`; else UTC (phase 7.6 Task 3, Review Focus 2).
#[must_use]
pub fn zone_of(tz: Option<&str>, conf: Result<Vec<u8>, String>) -> sumi_tz::Rule {
    match tz {
        Some(text) => sumi_tz::Rule::parse(text).unwrap_or(sumi_tz::Rule::UTC),
        None => sumi_config::console::load(conf).0.timezone,
    }
}

/// [`zone_of`] for this process: its `TZ`, and `/etc/console.conf` (`/boot/etc`'s if that
/// cannot be read).
#[must_use]
pub fn local_zone() -> sumi_tz::Rule {
    let tz = std::env::var("TZ").ok();
    // Only read when `TZ` is not set.
    let conf = if tz.is_some() {
        Err(String::new())
    } else {
        sumi_config::console::read_conf(|path| std::fs::read(path).map_err(|e| e.to_string()))
    };
    zone_of(tz.as_deref(), conf)
}

/// `uptime`'s line: the wall time `wall` (since 1970) in `zone`, then the time since boot
/// (`unknown` if there is none to read): `Mon 7 Dec 2026 14:03:07 CET, up 0:01:23`, or `up 2
/// days, 3:04:05`.
#[must_use]
pub fn uptime_line(wall: Duration, since_boot: Option<Duration>, zone: &sumi_tz::Rule) -> String {
    let unix = i64::try_from(wall.as_secs()).unwrap_or(i64::MAX);
    let mut line = format!("{}, up ", date_line(unix, zone));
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
    if is_octal(spec) {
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

/// Whether `spec` is a number, and so the whole mode whatever the old one is.
fn is_octal(spec: &str) -> bool {
    !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit())
}

/// `chmod`'s run: gives each of `files` the mode `spec` ([`chmod_mode`]) with `set`. What fails is
/// told to `failed`, and the others are done all the same.
///
/// Only clauses (`u+x`) need the `old` mode. A number is set without a look, as a node can have a
/// mode that lets not even its owner open it (`0000`), and on Sumi a look opens it. Its server
/// decides who may set a mode: the owner, whatever the old one is.
pub fn chmod(
    spec: &str,
    files: &[String],
    old: impl Fn(&Path) -> io::Result<u16>,
    set: impl Fn(&Path, u16) -> io::Result<()>,
    mut failed: impl FnMut(&str, &io::Error),
) {
    for file in files {
        let path = Path::new(file);
        let old = if is_octal(spec) { Ok(0) } else { old(path) };
        let new = old.and_then(|old| {
            chmod_mode(spec, old).map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))
        });
        if let Err(e) = new.and_then(|new| set(path, new)) {
            failed(file, &e);
        }
    }
}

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
