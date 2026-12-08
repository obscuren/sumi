//! The console settings, `/boot/etc/console.conf` (plan 7c, decided: desktop spec §8.1's
//! "built into the image"): one parser, which `dispd` and `consoled` both call (ruling H22).
//!
//! ```text
//! # A comment: a line whose first non-blank character is `#`.
//! hostname = sumi
//! keyboard = us
//! timezone = UTC
//! ```
//!
//! Keys: `hostname` (1–32 bytes of `[A-Za-z0-9-]`), `keyboard` (a layout's name, 1–16 bytes
//! of `[a-z0-9-]`; the consoles look it up), `timezone` (`UTC`, `UTC+HH:MM` or `UTC-HH:MM`
//! from −12:00 to +14:00: there is no time-zone database), `scrollback` (the bytes a console's
//! history may take: a number with `K` or `M`, or plain bytes, from 1 MiB to 256 MiB; default
//! 20 MiB, which `consoled` checks fits its memory at start), and in test images only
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
use core::fmt;

use crate::ConfigError;

/// Where the programs read the file, in their views.
pub const PATH: &str = "/boot/etc/console.conf";
/// The most bytes of it the programs read.
pub const FILE_MAX: usize = 4096;
/// The longest host name, in bytes.
pub const HOSTNAME_MAX: usize = 32;
/// The longest layout name, in bytes.
pub const KEYBOARD_MAX: usize = 16;
/// The bytes a console's history may take (`scrollback`): by default, and the bounds of the key.
/// Raising it needs the consoles' `frames` caps raised with it (`services.conf` says how).
pub const SCROLLBACK_DEFAULT: usize = 20 << 20;
pub const SCROLLBACK_MIN: usize = 1 << 20;
pub const SCROLLBACK_MAX: usize = 256 << 20;
/// The furthest offsets from UTC there are: −12:00 and +14:00.
pub const OFFSET_MIN: i16 = -12 * 60;
pub const OFFSET_MAX: i16 = 14 * 60;

/// The key that crashes `dispd` on purpose with Ctrl+Alt (test images only; ruling H7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashKey {
    F11,
}

/// A fixed offset from UTC. Shown as `UTC` or `UTC±HH:MM`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timezone {
    /// Minutes east of UTC, from [`OFFSET_MIN`] to [`OFFSET_MAX`].
    pub offset_minutes: i16,
}

impl fmt::Display for Timezone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = self.offset_minutes;
        if m == 0 {
            return write!(f, "UTC");
        }
        let sign = if m < 0 { '-' } else { '+' };
        let m = m.unsigned_abs();
        write!(f, "UTC{sign}{:02}:{:02}", m / 60, m % 60)
    }
}

/// The settings, each its default unless the file gave a good value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Default `sumi`.
    pub hostname: String,
    /// Default `us`.
    pub keyboard: String,
    /// Default UTC.
    pub timezone: Timezone,
    /// Default off.
    pub test_log_frames: bool,
    /// Default none.
    pub test_crash_key: Option<CrashKey>,
    /// Bytes; default [`SCROLLBACK_DEFAULT`].
    pub scrollback: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hostname: "sumi".to_string(),
            keyboard: "us".to_string(),
            timezone: Timezone::default(),
            test_log_frames: false,
            test_crash_key: None,
            scrollback: SCROLLBACK_DEFAULT,
        }
    }
}

/// The keys, in the order [`parse`] notes which it has seen.
const KEYS: [&str; 6] = [
    "hostname",
    "keyboard",
    "timezone",
    "test_log_frames",
    "test_crash_key",
    "scrollback",
];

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
        let result = match key {
            "hostname" => hostname(value).map(|v| settings.hostname = v),
            "keyboard" => keyboard(value).map(|v| settings.keyboard = v),
            "timezone" => timezone(value).map(|v| settings.timezone = v),
            "scrollback" => scrollback(value).map(|v| settings.scrollback = v),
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

/// `UTC`, or `UTC+HH:MM` / `UTC-HH:MM` within [`OFFSET_MIN`] … [`OFFSET_MAX`].
fn timezone(value: &str) -> Result<Timezone, &'static str> {
    const BAD: &str = "a timezone is `UTC`, `UTC+HH:MM` or `UTC-HH:MM` (−12:00 to +14:00)";
    let rest = value.strip_prefix("UTC").ok_or(BAD)?;
    if rest.is_empty() {
        return Ok(Timezone::default());
    }
    let b = rest.as_bytes();
    let digit = |i: usize| match b.get(i) {
        Some(d) if d.is_ascii_digit() => Ok(i16::from(d - b'0')),
        _ => Err(BAD),
    };
    if b.len() != 6 || b[3] != b':' {
        return Err(BAD);
    }
    let sign = match b[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return Err(BAD),
    };
    let (hours, minutes) = (digit(1)? * 10 + digit(2)?, digit(4)? * 10 + digit(5)?);
    if minutes > 59 {
        return Err(BAD);
    }
    let offset = sign * (hours * 60 + minutes);
    if !(OFFSET_MIN..=OFFSET_MAX).contains(&offset) {
        return Err(BAD);
    }
    Ok(Timezone {
        offset_minutes: offset,
    })
}
