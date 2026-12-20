//! The console settings, `/boot/etc/console.conf` (plan 7c, decided: desktop spec §8.1's
//! "built into the image"): one parser, which `dispd` and `consoled` both call (ruling H22).
//!
//! ```text
//! # A comment: a line whose first non-blank character is `#`.
//! hostname = sumi
//! keyboard = us
//! timezone = CET-1CEST,M3.5.0,M10.5.0/3
//! ```
//!
//! Keys: `hostname` (1–32 bytes of `[A-Za-z0-9-]`), `keyboard` (a layout's name, 1–16 bytes
//! of `[a-z0-9-]`; the consoles look it up), `timezone` (a POSIX `TZ` rule such as
//! `CET-1CEST,M3.5.0,M10.5.0/3`, or `UTC`: [`sumi_tz::Rule::parse`]; there is no time-zone
//! database. The shipped file says `timezone = host`, which xtask replaces with the build
//! machine's rule ([`resolve_host`]) before the file goes into an image: **`host` is read at
//! build time only**, and is refused here like any bad rule. The old `UTC+HH:MM` and
//! `UTC-HH:MM` are refused with a message naming the POSIX rule, whose sign is the opposite), `scrollback` (the bytes a console's
//! history may take: a number with `K` or `M`, or plain bytes, from 1 MiB to 256 MiB; default
//! 8 MiB, which `consoled` checks fits its memory at start), `dialog_row` (`bottom`, the
//! default, or `top`: where `dispd` draws its status row while one of its dialogs, the admin
//! box or the consent sheet, is up on F6, so `top` leaves the desktop's own bottom panel
//! visible behind it; phase 9.11 K1e, [`DialogRow`]), and in test images only
//! `test_log_frames` (`yes` or `no`) and `test_crash_key` (`f11` or `none`). Spaces around
//! words and `=` do not matter; blank lines are ignored.
//!
//! [`parse`] never fails as a whole: an unknown key, a bad value, a key given twice or a line
//! that is not `key = value` is a [`ConfigError`] naming its line (the program logs each once,
//! at start), and that setting keeps its default (or, for a key given twice, its first value).
//! The text is untrusted: no input panics, and every loop walks it once.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sumi_tz::Rule;

use crate::ConfigError;

/// Where the image carries the file, in the programs' views (read when [`ETC_PATH`] is not).
pub const PATH: &str = "/boot/etc/console.conf";
/// Where the programs read it first: `kurafsd`'s `/etc` (phase 10 stage 3; xtask seeds a copy
/// of the image's).
pub const ETC_PATH: &str = "/etc/console.conf";
/// The most bytes of it the programs read.
pub const FILE_MAX: usize = 4096;
/// The longest host name, in bytes.
pub const HOSTNAME_MAX: usize = 32;
/// The longest layout name, in bytes.
pub const KEYBOARD_MAX: usize = 16;
/// The bytes a console's history may take (`scrollback`): by default, and the bounds of the key.
/// Raising it needs the consoles' `frames` caps raised with it (`services.conf` says how).
pub const SCROLLBACK_DEFAULT: usize = 8 << 20;
pub const SCROLLBACK_MIN: usize = 1 << 20;
pub const SCROLLBACK_MAX: usize = 256 << 20;

/// The key that crashes `dispd` on purpose with Ctrl+Alt (test images only; ruling H7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashKey {
    F11,
}

/// Where `dispd`'s status row goes while one of its dialogs is up on F6 (`dialog_row`, phase
/// 9.11 K1e). Consoles, the greeter and the lock screen always have it at the bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogRow {
    /// At the bottom, over the desktop's panel (the default).
    #[default]
    Bottom,
    /// At the top, leaving the desktop's bottom panel visible behind the dialog.
    Top,
}

/// The settings, each its default unless the file gave a good value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Default `sumi`.
    pub hostname: String,
    /// Default `us`.
    pub keyboard: String,
    /// Default UTC (`UTC0`).
    pub timezone: Rule,
    /// Default off.
    pub test_log_frames: bool,
    /// Default none.
    pub test_crash_key: Option<CrashKey>,
    /// Bytes; default [`SCROLLBACK_DEFAULT`].
    pub scrollback: usize,
    /// Default [`DialogRow::Bottom`].
    pub dialog_row: DialogRow,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hostname: "sumi".to_string(),
            keyboard: "us".to_string(),
            timezone: Rule::UTC,
            test_log_frames: false,
            test_crash_key: None,
            scrollback: SCROLLBACK_DEFAULT,
            dialog_row: DialogRow::Bottom,
        }
    }
}

/// The keys, in the order [`parse`] notes which it has seen.
const KEYS: [&str; 7] = [
    "hostname",
    "keyboard",
    "timezone",
    "test_log_frames",
    "test_crash_key",
    "scrollback",
    "dialog_row",
];

/// The file's bytes through `read` (a program's read of a path): [`ETC_PATH`]'s, or on any error
/// [`PATH`]'s (the image's, before `/etc` has one), whose error is then the one given.
pub fn read_conf(read: impl Fn(&str) -> Result<Vec<u8>, String>) -> Result<Vec<u8>, String> {
    read(ETC_PATH).or_else(|_| read(PATH))
}

/// The settings in the file's bytes (or why it could not be read), and the lines to log: one
/// per line that could not be used (`console.conf:<line>: <reason>`), or one saying the
/// defaults stand when the file is missing, longer than [`FILE_MAX`] or not UTF-8. `dispd` and
/// `consoled` both read the file this way (ruling H22).
pub fn load(read: Result<Vec<u8>, String>) -> (Settings, Vec<String>) {
    let text = read.and_then(|bytes| {
        if bytes.len() > FILE_MAX {
            return Err(format!("longer than {FILE_MAX} bytes"));
        }
        String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())
    });
    match text {
        Ok(text) => {
            let (settings, errors) = parse(&text);
            let lines = errors.iter().map(|e| format!("console.conf:{e}")).collect();
            (settings, lines)
        }
        Err(why) => (
            Settings::default(),
            alloc::vec![format!("{PATH}: {why}; the defaults stand")],
        ),
    }
}

/// The settings in `text`, and an error for each line that could not be used (see the module
/// docs).
pub fn parse(text: &str) -> (Settings, Vec<ConfigError>) {
    let mut settings = Settings::default();
    let mut errors = Vec::new();
    let mut seen = [false; KEYS.len()];
    for (i, raw) in text.lines().enumerate() {
        let line = u32::try_from(i + 1).unwrap_or(u32::MAX);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fail = |reason: String| errors.push(ConfigError { line, reason });
        let Some((key, value)) = trimmed.split_once('=') else {
            fail("not a `key = value` line".to_string());
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() {
            fail("not a `key = value` line".to_string());
            continue;
        }
        let Some(k) = KEYS.iter().position(|&known| known == key) else {
            fail(format!("unknown key `{key}`"));
            continue;
        };
        if seen[k] {
            fail(format!("`{key}` given twice; the first stands"));
            continue;
        }
        seen[k] = true;
        if value.is_empty() {
            fail(format!("`{key}` has no value"));
            continue;
        }
        if key == "timezone" {
            match timezone(value) {
                Ok(rule) => settings.timezone = rule,
                Err(reason) => fail(format!("{reason}; the default stands")),
            }
            continue;
        }
        let result = match key {
            "hostname" => hostname(value).map(|v| settings.hostname = v),
            "keyboard" => keyboard(value).map(|v| settings.keyboard = v),
            "scrollback" => scrollback(value).map(|v| settings.scrollback = v),
            "dialog_row" => match value {
                "bottom" => Ok(DialogRow::Bottom),
                "top" => Ok(DialogRow::Top),
                _ => Err("dialog_row is `bottom` or `top`"),
            }
            .map(|v| settings.dialog_row = v),
            "test_log_frames" => match value {
                "yes" => Ok(true),
                "no" => Ok(false),
                _ => Err("test_log_frames is `yes` or `no`"),
            }
            .map(|v| settings.test_log_frames = v),
            _ => match value {
                "f11" => Ok(Some(CrashKey::F11)),
                "none" => Ok(None),
                _ => Err("test_crash_key is `f11` or `none`"),
            }
            .map(|v| settings.test_crash_key = v),
        };
        if let Err(reason) = result {
            fail(format!("{reason}, not `{value}`; the default stands"));
        }
    }
    (settings, errors)
}

/// A host name: 1–[`HOSTNAME_MAX`] bytes of `[A-Za-z0-9-]`.
fn hostname(value: &str) -> Result<String, &'static str> {
    let ok = value.len() <= HOSTNAME_MAX
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if ok {
        Ok(value.to_string())
    } else {
        Err("a hostname is 1 to 32 letters, digits and `-`")
    }
}

/// A layout name: 1–[`KEYBOARD_MAX`] bytes of `[a-z0-9-]`.
fn keyboard(value: &str) -> Result<String, &'static str> {
    let ok = value.len() <= KEYBOARD_MAX
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(value.to_string())
    } else {
        Err("a keyboard layout is 1 to 16 lower-case letters, digits and `-`")
    }
}

/// A size of history: decimal digits, then `K` (KiB), `M` (MiB) or nothing (bytes), within
/// [`SCROLLBACK_MIN`] … [`SCROLLBACK_MAX`].
fn scrollback(value: &str) -> Result<usize, &'static str> {
    const BAD: &str = "scrollback is 1M to 256M (digits, then `K`, `M` or nothing for bytes)";
    let (digits, shift) = match value.as_bytes().last() {
        Some(b'K') => (&value[..value.len() - 1], 10),
        Some(b'M') => (&value[..value.len() - 1], 20),
        _ => (value, 0),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BAD);
    }
    let n: usize = digits.parse().map_err(|_| BAD)?;
    let bytes = n.checked_mul(1 << shift).ok_or(BAD)?;
    if !(SCROLLBACK_MIN..=SCROLLBACK_MAX).contains(&bytes) {
        return Err(BAD);
    }
    Ok(bytes)
}

/// A POSIX rule ([`Rule::parse`]). `host` is the build's word (see [`resolve_host`]) and the
/// old `UTC+HH:MM` and `UTC-HH:MM` are refused with the rule that means the same, since POSIX
/// reads `UTC+05:30` as five and a half hours *west*. The error is the whole reason.
pub fn timezone(value: &str) -> Result<Rule, String> {
    if value == "host" {
        return Err(
            "timezone: `host` is replaced when the image is built, never read on the system \
             (write a POSIX rule such as CET-1CEST,M3.5.0,M10.5.0/3)"
                .to_string(),
        );
    }
    if let Some(new) = old_form(value) {
        return Err(format!(
            "timezone: {value} is no longer read; write a POSIX rule such as {new}"
        ));
    }
    let rule = Rule::parse(value).map_err(|e| {
        format!(
            "a timezone is a POSIX rule such as `CET-1CEST,M3.5.0,M10.5.0/3` or `UTC` ({e}), not `{value}`"
        )
    })?;
    // `UTC+5` is a good POSIX rule: five hours *behind* UTC, under the name UTC. Nobody writes
    // that on purpose, and the clock would show a time that is not UTC labelled `UTC`: refused
    // in this file (a `TZ` stays POSIX). `UTC0` and `GMT0` are the only offsets of these names.
    let name = rule.standard_name();
    if (name == "UTC" || name == "GMT") && rule.standard_offset() != 0 {
        return Err(format!(
            "timezone: {value} is {} UTC under the name {name} (POSIX's sign: `UTC+5` is five \
             hours behind); write a POSIX rule such as {}",
            if rule.standard_offset() < 0 {
                "behind"
            } else {
                "ahead of"
            },
            east_rule(-rule.standard_offset()),
        ));
    }
    Ok(rule)
}

/// The POSIX rule for `east` seconds east of UTC under a name that says the offset
/// (`<+0530>-5:30`; `UTC0` for none).
fn east_rule(east: i32) -> String {
    if east == 0 {
        return "UTC0".to_string();
    }
    let (sign, posix) = if east > 0 { ('+', "-") } else { ('-', "") };
    let s = east.unsigned_abs();
    let (h, m) = (s / 3600, s % 3600 / 60);
    let minutes = if m == 0 {
        String::new()
    } else {
        format!(":{m:02}")
    };
    let name = if m == 0 {
        format!("{sign}{h:02}")
    } else {
        format!("{sign}{h:02}{m:02}")
    };
    format!("<{name}>{posix}{h}{minutes}")
}

/// The POSIX rule that means what `UTC+HH:MM` or `UTC-HH:MM` meant (`UTC0` for no offset):
/// the sign is flipped, and the name is the offset in angle brackets (`UTC+05:30` is
/// `<+0530>-5:30`). `None` for any other text.
fn old_form(value: &str) -> Option<String> {
    let rest = value.strip_prefix("UTC")?.as_bytes();
    let digit = |i: usize| rest.get(i).filter(|d| d.is_ascii_digit()).map(|d| d - b'0');
    if rest.len() != 6 || rest[3] != b':' {
        return None;
    }
    let sign = match rest[0] {
        b'+' => '+',
        b'-' => '-',
        _ => return None,
    };
    let hours = digit(1)? * 10 + digit(2)?;
    let minutes = digit(4)? * 10 + digit(5)?;
    if hours == 0 && minutes == 0 {
        return Some("UTC0".to_string());
    }
    // East is POSIX's minus.
    let posix = if sign == '+' { '-' } else { '+' };
    let posix = if posix == '+' { "" } else { "-" };
    let minutes_text = if minutes == 0 {
        String::new()
    } else {
        format!(":{minutes:02}")
    };
    Some(format!(
        "<{sign}{hours:02}{minutes:02}>{posix}{hours}{minutes_text}"
    ))
}

/// `text` (a `console.conf`) with the value of its `timezone = host` line replaced by `rule`:
/// the one place `host` is turned into a rule, at build time (xtask, and the tests that parse
/// the shipped file). Every other line, and a `timezone` line that does not say `host`, is
/// kept as it is.
#[must_use]
pub fn resolve_host(text: &str, rule: &str) -> String {
    let mut out = String::with_capacity(text.len() + rule.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let ending = &line[body.len()..];
        let is_host = body
            .trim_start()
            .strip_prefix("timezone")
            .is_some_and(|rest| {
                rest.trim_start()
                    .strip_prefix('=')
                    .is_some_and(|value| value.trim() == "host")
            });
        if is_host {
            out.push_str("timezone = ");
            out.push_str(rule);
            out.push_str(ending);
        } else {
            out.push_str(line);
        }
    }
    out
}
