//! The small file beside a thing in the Trash that says where it was, and when it went.
//!
//! `docs/reference/files/trash-format.md` has the format. What is read here can be damaged, or made
//! by anybody. So a record is good as a whole or not at all, and there is one way to write each.
use crate::place::Place;
use sumi_proto::PATH_MAX;

/// The first line. The number is that of the format.
const FIRST: &str = "sumi-trash 1\n";

/// The longest record: every byte of the path can take two, and a time has at most 20 digits.
pub const MOST: usize = FIRST.len() + 20 + 1 + 2 * PATH_MAX + 1;

/// A machine that does not know the date counts from 1970 when it starts. None runs for a year
/// without a date, so a time before 1971 is none.
const DATE_KNOWN: u64 = 365 * 24 * 60 * 60 * 1_000_000_000;

/// The record of what was at `from` until the time `when_ns`.
pub fn write(from: &Place, when_ns: u64) -> String {
    let when = if when_ns < DATE_KNOWN { 0 } else { when_ns };
    let mut text = format!("{FIRST}{when}\n");
    for letter in from.as_str().chars() {
        match letter {
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            letter => text.push(letter),
        }
    }
    text.push('\n');
    text
}

/// Where the thing was, and when it went, if that is known. `None`: this is not a good record.
pub fn read(bytes: &[u8]) -> Option<(Place, Option<u64>)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let (when, path) = text.strip_prefix(FIRST)?.split_once('\n')?;
    let time: u64 = when.parse().ok()?;
    let mut plain = String::new();
    let mut letters = path.strip_suffix('\n')?.chars();
    while let Some(letter) = letters.next() {
        plain.push(match letter {
            '\\' => match letters.next()? {
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                _ => return None,
            },
            letter => letter,
        });
    }
    let from = Place::parse(&plain, &Place::root(), &Place::root()).ok()?;
    // Whatever is not written like this is damaged: a zero before the number, `..` in the path.
    (write(&from, time) == text).then_some((from, (time != 0).then_some(time)))
}
