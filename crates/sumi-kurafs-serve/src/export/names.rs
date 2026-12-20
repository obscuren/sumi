//! Names the engine makes: numbered collision-free names, the partial pair, and the engine's
//! own staging and record names on the disk.

use alloc::format;
use alloc::string::String;

use super::dest::Destination;

/// The part from the last dot when it is not the first character and at most 16 bytes long
/// (as `sumi-fat` keeps an extension when it numbers or cuts a name).
pub(crate) fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => name.split_at(i),
        _ => (name, ""),
    }
}

/// How long a name may be on a destination: [`Fidelity::max_name`] UTF-16 units (FAT) or
/// UTF-8 bytes (Kura, [`Fidelity::name_bytes`]).
///
/// [`Fidelity::max_name`]: super::Fidelity::max_name
/// [`Fidelity::name_bytes`]: super::Fidelity::name_bytes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limit {
    pub(crate) max: usize,
    pub(crate) bytes: bool,
}

impl Limit {
    pub(crate) fn of(f: &super::Fidelity) -> Self {
        Limit {
            max: f.max_name,
            bytes: f.name_bytes,
        }
    }

    /// How much of the limit `s` takes.
    fn len(&self, s: &str) -> usize {
        if self.bytes {
            s.len()
        } else {
            s.encode_utf16().count()
        }
    }

    fn char_len(&self, c: char) -> usize {
        if self.bytes {
            c.len_utf8()
        } else {
            c.len_utf16()
        }
    }

    /// The limit with room left for `s` after the name.
    pub(crate) fn less(self, s: &str) -> Self {
        Limit {
            max: self.max.saturating_sub(self.len(s)),
            ..self
        }
    }
}

/// `s` cut to at most `limit`, on a character boundary.
pub(crate) fn cut(s: &str, limit: Limit) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + limit.char_len(c) > limit.max {
            break;
        }
        used += limit.char_len(c);
        out.push(c);
    }
    out
}

/// `name` with ` (n)` before its extension, the stem cut so the whole fits `limit`, or
/// `None` when the result is not a valid name.
pub(crate) fn numbered<D: Destination>(d: &D, name: &str, n: u32, limit: Limit) -> Option<String> {
    let (stem, ext) = split_ext(name);
    let suffix = format!(" ({n})");
    let room = limit.max.checked_sub(limit.len(&suffix) + limit.len(ext))?;
    let mut c = cut(stem, Limit { max: room, ..limit });
    c.push_str(&suffix);
    c.push_str(ext);
    d.valid(&c).then_some(c)
}

/// The base of a partial pair: `name` cut so `<base>.damage.txt` fits `limit`.
pub(crate) fn pair_base(name: &str, limit: Limit) -> String {
    cut(name, limit.less(DAMAGE_SUFFIX))
}

pub(crate) const PARTIAL_SUFFIX: &str = ".partial";
pub(crate) const DAMAGE_SUFFIX: &str = ".damage.txt";
const STAGING_EXT: &str = ".TMP";
const RECORD_EXT: &str = ".REC";
const FOLDER_EXT: &str = ".KEX";
/// Staging and record numbers have eight decimal digits.
pub(crate) const MAX_NUMBER: u64 = 99_999_999;
/// The entries one FAT directory holds (65 536 slots less `.` and `..`); the job folder's
/// names take one slot each.
pub(crate) const FOLDER_SLOTS: usize = 65_534;

/// The number of a staging name (`<8 digits>.TMP`, without ASCII case).
pub(crate) fn staging_number(name: &str) -> Option<u64> {
    number(name, STAGING_EXT)
}

/// The staging file numbered `n` in a job folder.
pub(crate) fn staging_name(n: u64) -> String {
    format!("{n:08}{STAGING_EXT}")
}

/// The record of generation `generation` in a job folder.
pub(crate) fn record_name(generation: u64) -> String {
    format!("{generation:08}{RECORD_EXT}")
}

/// The generation of a record named `name` (in the job folder).
pub(crate) fn record_generation(name: &str) -> Option<u64> {
    number(name, RECORD_EXT)
}

/// The engine's own names for one job. Every one is an uppercase 8.3 name, which FAT stores
/// in one directory slot with no long-name entries: a cut leaves it whole or absent, never as
/// a short name alone that a checker kept after dropping its long name.
pub(crate) struct Own {
    folder: String,
}

impl Own {
    pub(crate) fn new(job: &[u8; 16]) -> Self {
        let [a, b, c, d, ..] = *job;
        Own {
            folder: format!("{a:02X}{b:02X}{c:02X}{d:02X}{FOLDER_EXT}"),
        }
    }

    /// The job folder in the target: the first four bytes of the job id in hex, `.KEX`.
    pub(crate) fn folder(&self) -> String {
        self.folder.clone()
    }

    /// A name a source file or directory may not take in the target: the job folder's.
    pub(crate) fn reserved(&self, name: &str) -> bool {
        name.eq_ignore_ascii_case(&self.folder)
    }
}

/// `name` as eight digits and `ext` (without ASCII case).
fn number(name: &str, ext: &str) -> Option<u64> {
    let (n, e) = name.split_at_checked(8)?;
    if !e.eq_ignore_ascii_case(ext) || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}
