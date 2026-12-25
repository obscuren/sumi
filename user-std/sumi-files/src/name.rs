//! The name of a file or folder: how it is shown, which one a person may give, and the next free one.
use std::borrow::Cow;
use sumi_proto::NAME_MAX;

/// The longest ending, in bytes with its dot, that [`beside`] keeps behind the number.
const ENDING: usize = 16;

/// What is wrong with a name that a person gives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bad {
    Empty,
    /// `.` or `..`, which stand for a folder.
    Dots,
    Slash,
    Nul,
    /// More than [`NAME_MAX`] bytes. A letter outside ASCII takes two to four.
    TooLong,
    /// `.versions`, where Kura shows the earlier versions of a folder.
    Reserved,
}

/// A character that would break the line or turn the text around it, so that a name reads as
/// another one. The same ones that Kami does not draw.
fn is_odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `name` for the eyes only: `�` stands for each control character and each mark for the direction
/// of text. Two names can look the same, so nothing is ever looked up by what this gives.
pub fn shown(name: &str) -> Cow<'_, str> {
    if name.contains(is_odd) {
        name.replace(is_odd, "\u{fffd}").into()
    } else {
        name.into()
    }
}

/// Whether something on a disk can have this name.
pub(crate) fn possible(name: &str) -> Result<(), Bad> {
    match name {
        "" => Err(Bad::Empty),
        "." | ".." => Err(Bad::Dots),
        _ if name.contains('/') => Err(Bad::Slash),
        _ if name.contains('\0') => Err(Bad::Nul),
        _ if name.len() > NAME_MAX => Err(Bad::TooLong),
        _ => Ok(()),
    }
}

/// Whether a file service takes `name` for a new file or folder.
pub fn check(name: &str) -> Result<(), Bad> {
    possible(name)?;
    if name == ".versions" {
        return Err(Bad::Reserved);
    }
    Ok(())
}

/// What names are sorted by, before their bytes.
pub(crate) fn letters(name: &str) -> String {
    name.chars().flat_map(char::to_lowercase).collect()
}

/// `name` as its first part and its ending with the dot. After most dots in a text stands no
/// ending, so one that is long or has a space is none.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => {
            let (first, ending) = name.split_at(at);
            let is_one =
                (2..=ENDING).contains(&ending.len()) && !ending.contains(char::is_whitespace);
            if is_one { (first, ending) } else { (name, "") }
        }
        _ => (name, ""),
    }
}

/// A name for a second thing beside `name`: `report (2).txt`, or the next number that is not
/// `taken`. It has at most [`NAME_MAX`] bytes: the part before the number is cut if it must be,
/// between two letters.
///
/// `name` is one that a disk has, and `taken` says no at some point, as a folder has an end.
pub fn beside(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (first, ending) = split(name);
    let mut number = 2_u64;
    loop {
        let end = format!(" ({number}){ending}");
        let start = first.floor_char_boundary(NAME_MAX - end.len());
        let next = first[..start].to_owned() + &end;
        if !taken(&next) {
            return next;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests;
