//! Names: what a FAT32 long name may hold, mapping any byte string to one, short (8.3) names
//! and the long-name (VFAT) entries.
//!
//! A long name is 1 to 255 UTF-16 units. It may not hold a control character (below 0x20, or
//! DEL), any of `" * / : < > ? \ |`, end in a dot or a space, be `.` or `..`, or be one of the
//! names Windows reserves for devices (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`,
//! `LPT1`–`LPT9`, with or without an extension). Names are compared without case: two names
//! that differ only in case are the same name, as on every FAT reader.

use alloc::string::String;
use alloc::vec::Vec;

use crate::MAX_NAME_UNITS;

/// Why a name cannot be a FAT32 long name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFault {
    Empty,
    /// `.` or `..`.
    Dot,
    /// A control character or one of `" * / : < > ? \ |`.
    Character,
    /// Ends in a dot or a space (Windows drops them, so the name would change).
    Trailing,
    /// A Windows device name (`CON`, `NUL`, `COM1`, ...).
    Reserved,
}

/// The name is a valid long name: `Ok`, [`crate::Error::NameTooLong`] or
/// [`crate::Error::InvalidName`].
pub fn validate(name: &str) -> Result<(), crate::Error> {
    use crate::Error::{InvalidName, NameTooLong};
    if name.is_empty() {
        return Err(InvalidName(NameFault::Empty));
    }
    if name == "." || name == ".." {
        return Err(InvalidName(NameFault::Dot));
    }
    if name.encode_utf16().count() > MAX_NAME_UNITS {
        return Err(NameTooLong);
    }
    if name.chars().any(illegal) {
        return Err(InvalidName(NameFault::Character));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(InvalidName(NameFault::Trailing));
    }
    if reserved(name) {
        return Err(InvalidName(NameFault::Reserved));
    }
    Ok(())
}

fn illegal(c: char) -> bool {
    (c as u32) < 0x20
        || c == '\u{7F}'
        || matches!(c, '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|')
}

/// The part before the first dot, without trailing spaces, is a device name.
fn reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let up: Vec<u8> = base.bytes().map(|b| b.to_ascii_uppercase()).collect();
    match up.as_slice() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', d] | [b'L', b'P', b'T', d] => (b'1'..=b'9').contains(d),
        _ => false,
    }
}

/// What [`map`] changed. Each is a bit of [`Mapped::changes`].
pub mod change {
    /// Bytes that are not UTF-8 became `_`.
    pub const INVALID_UTF8: u8 = 1;
    /// Control or reserved characters became `_`.
    pub const CHARACTER: u8 = 2;
    /// Trailing dots or spaces became `_`.
    pub const TRAILING: u8 = 4;
    /// A device name got a `_` after it.
    pub const RESERVED: u8 = 8;
    /// An empty name, `.` or `..` became underscores.
    pub const EMPTY_OR_DOT: u8 = 16;
    /// The name was cut to 255 UTF-16 units, keeping a short extension.
    pub const SHORTENED: u8 = 32;
}

/// A valid long name made from a byte string, and what changed ([`change`] bits; 0 when the
/// bytes already were a valid name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    pub name: String,
    pub changes: u8,
}

/// Makes a valid long name from any byte string (a KuraFS name is bytes). It does not look at
/// a directory: two different inputs can map to the same name, which
/// [`crate::Volume::free_name`] resolves.
pub fn map(bytes: &[u8]) -> Mapped {
    let mut changes = 0u8;
    let mut name = String::new();
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if illegal(c) {
                changes |= change::CHARACTER;
                name.push('_');
            } else {
                name.push(c);
            }
        }
        if !chunk.invalid().is_empty() {
            changes |= change::INVALID_UTF8;
            name.push('_');
        }
    }
    if name.is_empty() || name == "." || name == ".." {
        changes |= change::EMPTY_OR_DOT;
        name = "_".repeat(name.len().max(1));
    }
    fit(&mut name, &mut changes);
    if reserved(&name) {
        changes |= change::RESERVED;
        let at = name.find('.').unwrap_or(name.len());
        let at = name.get(..at).map_or(at, |b| b.trim_end_matches(' ').len());
        name.insert(at, '_');
        // The `_` may take the name past 255 units, and a second cut may end in a dot or a
        // space. The `_` itself stays: it sits within the first 5 units, and a cut keeps at
        // least 239 (`split_ext` keeps at most 16 bytes of extension).
        fit(&mut name, &mut changes);
    }
    Mapped { name, changes }
}

/// Cuts `name` to 255 units, then turns trailing dots and spaces into `_`, noting each.
fn fit(name: &mut String, changes: &mut u8) {
    if name.encode_utf16().count() > MAX_NAME_UNITS {
        *changes |= change::SHORTENED;
        *name = shorten(name, MAX_NAME_UNITS);
    }
    let trimmed = name.trim_end_matches(['.', ' ']).len();
    if trimmed < name.len() {
        *changes |= change::TRAILING;
        let n = name.len() - trimmed;
        name.truncate(trimmed);
        name.extend(core::iter::repeat_n('_', n));
    }
}

/// The extension kept when a name is cut or numbered: the part from the last dot, when that is
/// not the first character and is at most 16 bytes.
pub(crate) fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => name.split_at(i),
        _ => (name, ""),
    }
}

/// Cuts `name` to at most `units` UTF-16 units, keeping its extension.
pub(crate) fn shorten(name: &str, units: usize) -> String {
    let (stem, ext) = split_ext(name);
    let room = units.saturating_sub(ext.encode_utf16().count());
    let mut out = String::new();
    let mut used = 0;
    for c in stem.chars() {
        if used + c.len_utf16() > room {
            break;
        }
        used += c.len_utf16();
        out.push(c);
    }
    out.push_str(ext);
    out
}

/// The comparison key: every character upper-cased (Unicode's mapping from `core`, close to
/// the table Windows uses). Two names with the same key are the same name to this crate (the
/// export engine, 6K-4, plans collision-free names with it before it writes).
pub fn fold(name: &str) -> Vec<char> {
    name.chars().flat_map(char::to_uppercase).collect()
}

/// A short (8.3) name as stored: 8 base and 3 extension bytes, space padded.
pub(crate) type Short = [u8; 11];

/// The long-name checksum of a short name.
pub(crate) fn checksum(short: &Short) -> u8 {
    short.iter().fold(0u8, |sum, &b| {
        (sum >> 1).wrapping_add(sum << 7).wrapping_add(b)
    })
}

/// A character a short name may hold as is (uppercase ASCII).
fn short_char(b: u8) -> bool {
    b.is_ascii_uppercase()
        || b.is_ascii_digit()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'-'
                | b'@'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'}'
                | b'~'
        )
}

/// The name as a short name with no change at all (already uppercase 8.3), if it is one.
pub(crate) fn exact_short(name: &str) -> Option<Short> {
    let (base, ext) = match name.find('.') {
        Some(i) => (name.get(..i)?, name.get(i + 1..)?),
        None => (name, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || ext.contains('.') {
        return None;
    }
    if !base.bytes().chain(ext.bytes()).all(short_char) {
        return None;
    }
    let mut s = [b' '; 11];
    for (d, b) in s.iter_mut().zip(base.bytes()) {
        *d = b;
    }
    for (d, b) in s.iter_mut().skip(8).zip(ext.bytes()) {
        *d = b;
    }
    Some(s)
}

/// The basis of a generated short name (Microsoft's algorithm): uppercase, spaces and leading
/// dots dropped, other characters a short name cannot hold become `_`, the base before the
/// last dot (at most 8) and the extension after it (at most 3).
pub(crate) fn basis(name: &str) -> (Vec<u8>, Vec<u8>) {
    let trimmed = name.trim_start_matches('.');
    let (base, ext) = match trimmed.rfind('.') {
        Some(i) => (
            trimmed.get(..i).unwrap_or(""),
            trimmed.get(i + 1..).unwrap_or(""),
        ),
        None => (trimmed, ""),
    };
    let conv = |s: &str, max: usize| -> Vec<u8> {
        s.chars()
            .filter(|&c| c != ' ' && c != '.')
            .map(|c| {
                let u = c.to_ascii_uppercase();
                if u.is_ascii() && short_char(u as u8) {
                    u as u8
                } else {
                    b'_'
                }
            })
            .take(max)
            .collect()
    };
    let mut b = conv(base, 8);
    if b.is_empty() {
        b.push(b'_');
    }
    (b, conv(ext, 3))
}

/// The short name `base~n.ext`, the base cut so the tail fits in 8 bytes.
pub(crate) fn with_tail(base: &[u8], ext: &[u8], n: u32) -> Short {
    let mut tail = [0u8; 8];
    let mut digits = 0;
    let mut v = n;
    loop {
        digits += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let tail_len = digits + 1;
    if let Some(t) = tail.get_mut(0) {
        *t = b'~';
    }
    let mut v = n;
    for i in (1..tail_len).rev() {
        if let Some(t) = tail.get_mut(i) {
            *t = b'0' + (v % 10) as u8;
        }
        v /= 10;
    }
    let keep = base.len().min(8usize.saturating_sub(tail_len));
    let mut s = [b' '; 11];
    for (d, b) in s
        .iter_mut()
        .zip(base.iter().take(keep).chain(tail.iter().take(tail_len)))
    {
        *d = *b;
    }
    for (d, b) in s.iter_mut().skip(8).zip(ext.iter()) {
        *d = *b;
    }
    s
}

/// A short name as a reader shows it: `BASE.EXT`, with the NT lowercase flags applied and a
/// stored 0x05 read as 0xE5. Bytes above 0x7F are read as Latin-1 (the code page is unknown).
pub(crate) fn short_display(s: &Short, nt_flags: u8) -> String {
    let conv = |b: u8, lower: bool| -> char {
        let c = char::from(b);
        if lower { c.to_ascii_lowercase() } else { c }
    };
    let mut out = String::new();
    let base = s.get(..8).unwrap_or(&[]);
    let ext = s.get(8..).unwrap_or(&[]);
    let blen = base.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    for (i, &b) in base.iter().take(blen).enumerate() {
        let b = if i == 0 && b == 0x05 { 0xE5 } else { b };
        out.push(conv(b, nt_flags & 0x08 != 0));
    }
    let elen = ext.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    if elen > 0 {
        out.push('.');
        for &b in ext.iter().take(elen) {
            out.push(conv(b, nt_flags & 0x10 != 0));
        }
    }
    out
}

/// The long-name entries of `name` for `short`, in on-disk order (the last part first, flagged
/// 0x40), each 32 bytes.
pub(crate) fn lfn_entries(name: &str, short: &Short) -> Vec<[u8; 32]> {
    let units: Vec<u16> = name.encode_utf16().collect();
    let count = units.len().div_ceil(13);
    let sum = checksum(short);
    let mut out = Vec::with_capacity(count);
    for ord in (1..=count).rev() {
        let mut e = [0u8; 32];
        let mut chars = [0xFFFFu16; 13];
        for (i, c) in chars.iter_mut().enumerate() {
            let at = (ord - 1) * 13 + i;
            match units.get(at) {
                Some(&u) => *c = u,
                None if at == units.len() => *c = 0,
                None => {}
            }
        }
        e[0] = ord as u8 | if ord == count { 0x40 } else { 0 };
        e[11] = 0x0F;
        e[13] = sum;
        for (i, &c) in chars.iter().enumerate() {
            let off = LFN_OFFSETS.get(i).copied().unwrap_or(1);
            crate::le::put16(&mut e, off, c);
        }
        out.push(e);
    }
    out
}

/// Where the 13 characters of a long-name entry sit.
pub(crate) const LFN_OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    #[test]
    fn validation() {
        assert_eq!(validate("hello.txt"), Ok(()));
        assert_eq!(validate(" leading space"), Ok(()));
        assert_eq!(validate("日本語のファイル"), Ok(()));
        assert_eq!(validate("CONSOLE"), Ok(()));
        assert_eq!(validate("COM10"), Ok(()));
        assert_eq!(validate(""), Err(Error::InvalidName(NameFault::Empty)));
        assert_eq!(validate(".."), Err(Error::InvalidName(NameFault::Dot)));
        assert_eq!(
            validate("a:b"),
            Err(Error::InvalidName(NameFault::Character))
        );
        assert_eq!(
            validate("a\u{1}b"),
            Err(Error::InvalidName(NameFault::Character))
        );
        assert_eq!(
            validate("a\u{7F}"),
            Err(Error::InvalidName(NameFault::Character))
        );
        assert_eq!(validate("a."), Err(Error::InvalidName(NameFault::Trailing)));
        assert_eq!(validate("a "), Err(Error::InvalidName(NameFault::Trailing)));
        assert_eq!(
            validate("con"),
            Err(Error::InvalidName(NameFault::Reserved))
        );
        assert_eq!(
            validate("Lpt3.txt"),
            Err(Error::InvalidName(NameFault::Reserved))
        );
        assert_eq!(
            validate("nul .x"),
            Err(Error::InvalidName(NameFault::Reserved))
        );
        assert_eq!(validate(&"x".repeat(255)), Ok(()));
        assert_eq!(validate(&"x".repeat(256)), Err(Error::NameTooLong));
        // A character outside the BMP counts two units.
        assert_eq!(validate(&"😀".repeat(127)), Ok(()));
        assert_eq!(validate(&"😀".repeat(128)), Err(Error::NameTooLong));
    }

    #[test]
    fn mapping_reports_each_change() {
        let m = map(b"ok.txt");
        assert_eq!((m.name.as_str(), m.changes), ("ok.txt", 0));
        let m = map(b"a:b?c");
        assert_eq!((m.name.as_str(), m.changes), ("a_b_c", change::CHARACTER));
        let m = map(b"bad\xFF\xFEname");
        assert_eq!(m.changes, change::INVALID_UTF8);
        assert_eq!(validate(&m.name), Ok(()));
        let m = map(b"dots...");
        assert_eq!((m.name.as_str(), m.changes), ("dots___", change::TRAILING));
        let m = map(b"CON.txt");
        assert_eq!((m.name.as_str(), m.changes), ("CON_.txt", change::RESERVED));
        let m = map(b"aux");
        assert_eq!((m.name.as_str(), m.changes), ("aux_", change::RESERVED));
        let m = map(b"");
        assert_eq!((m.name.as_str(), m.changes), ("_", change::EMPTY_OR_DOT));
        let m = map(b"..");
        assert_eq!((m.name.as_str(), m.changes), ("__", change::EMPTY_OR_DOT));
        let long = [b'y'; 300];
        let mut with_ext = long.to_vec();
        with_ext.extend_from_slice(b".tar.gz");
        let m = map(&with_ext);
        assert_eq!(m.changes, change::SHORTENED);
        assert!(m.name.ends_with(".gz"));
        assert_eq!(m.name.encode_utf16().count(), 255);
        // A cut that ends in a space is then fixed.
        let mut spaced = [b'z'; 254].to_vec();
        spaced.extend_from_slice(b"  tail");
        let m = map(&spaced);
        assert_eq!(validate(&m.name), Ok(()), "{:?}", m.name);
        assert_eq!(m.changes, change::SHORTENED | change::TRAILING);
    }

    #[test]
    fn checksum_matches_the_specification_example() {
        // Computed by hand from the specification's rotate-right-and-add.
        let s = *b"FOO     BAR";
        let mut sum = 0u8;
        for b in s {
            sum = (if sum & 1 != 0 { 0x80u8 } else { 0 })
                .wrapping_add(sum >> 1)
                .wrapping_add(b);
        }
        assert_eq!(checksum(&s), sum);
    }

    #[test]
    fn short_names() {
        assert_eq!(exact_short("README.TXT"), Some(*b"README  TXT"));
        assert_eq!(exact_short("A"), Some(*b"A          "));
        assert_eq!(exact_short("readme.txt"), None);
        assert_eq!(exact_short("LONGNAME1.TXT"), None);
        assert_eq!(exact_short("A.B.C"), None);
        assert_eq!(exact_short("A B"), None);
        assert_eq!(
            basis("My Document.final.docx"),
            (b"MYDOCUME".to_vec(), b"DOC".to_vec())
        );
        assert_eq!(basis(".bashrc"), (b"BASHRC".to_vec(), b"".to_vec()));
        assert_eq!(basis("日本.txt"), (b"__".to_vec(), b"TXT".to_vec()));
        assert_eq!(basis("a+b,c;d=e[f]"), (b"A_B_C_D_".to_vec(), b"".to_vec()));
        assert_eq!(with_tail(b"MYDOCUME", b"DOC", 1), *b"MYDOCU~1DOC");
        assert_eq!(with_tail(b"AB", b"", 7), *b"AB~7       ");
        assert_eq!(with_tail(b"MYDOCUME", b"DOC", 123_456), *b"M~123456DOC");
        assert_eq!(short_display(b"README  TXT", 0), "README.TXT");
        assert_eq!(short_display(b"README  TXT", 0x18), "readme.txt");
        assert_eq!(short_display(b"NOEXT      ", 0), "NOEXT");
        assert_eq!(short_display(b"\x05BC     D  ", 0), "\u{E5}BC.D");
    }

    #[test]
    fn long_name_entries() {
        let short = *b"HELLOW~1TXT";
        let e = lfn_entries("Hello world.txt", &short);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0][0], 0x42);
        assert_eq!(e[1][0], 0x01);
        assert!(e.iter().all(|x| x[11] == 0x0F && x[13] == checksum(&short)));
        // 15 units: the second entry holds "xt", a terminator, then 0xFFFF padding.
        assert_eq!(crate::le::u16(&e[0], 1), u16::from(b'x'));
        assert_eq!(crate::le::u16(&e[0], 3), u16::from(b't'));
        assert_eq!(crate::le::u16(&e[0], 5), 0);
        assert_eq!(crate::le::u16(&e[0], 7), 0xFFFF);
        // Exactly 13 units: no terminator.
        let e = lfn_entries("abcdefghijklm", &short);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0][0], 0x41);
        assert_eq!(crate::le::u16(&e[0], 30), u16::from(b'm'));
    }
}
