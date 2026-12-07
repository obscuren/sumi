//! The initial ramdisk: a POSIX ustar archive (design spec §4, §8.1).
//!
//! [`Archive`] reads one. Its bytes are untrusted: every header's checksum is verified and
//! every field and length checked, and malformed input is an [`InitrdError`], never a panic, an
//! index out of bounds or an unbounded loop (each step of a walk moves at least one 512-byte
//! block on). It allocates nothing, so the kernel and programs without a heap can use it.
//!
//! [`Writer`] (feature `std`) packs one, for xtask on the host.
//!
//! Only regular files and directories are read; other entry types (links, devices, GNU long
//! names) are skipped. A path is the header's `prefix`, a `/`, and its `name` (the prefix
//! empty: the name alone); a directory's trailing `/` is dropped.
#![no_std]

#[cfg(any(test, feature = "std"))]
extern crate std;

/// The size of a header and the unit data is padded to.
pub const BLOCK: usize = 512;

/// The longest path a header can hold: a 155-byte prefix, `/`, and a 100-byte name.
pub const PATH_MAX: usize = PREFIX_LEN + 1 + NAME_LEN;

const NAME_LEN: usize = 100;
const PREFIX_LEN: usize = 155;

/// Header fields: `(offset, length)`.
const NAME: (usize, usize) = (0, NAME_LEN);
#[cfg(any(test, feature = "std"))]
const MODE: (usize, usize) = (100, 8);
#[cfg(any(test, feature = "std"))]
const UID: (usize, usize) = (108, 8);
#[cfg(any(test, feature = "std"))]
const GID: (usize, usize) = (116, 8);
const SIZE: (usize, usize) = (124, 12);
#[cfg(any(test, feature = "std"))]
const MTIME: (usize, usize) = (136, 12);
const CHECKSUM: (usize, usize) = (148, 8);
const TYPEFLAG: usize = 156;
const MAGIC: (usize, usize) = (257, 6);
#[cfg(any(test, feature = "std"))]
const VERSION: (usize, usize) = (263, 2);
const PREFIX: (usize, usize) = (345, PREFIX_LEN);

/// Why an archive could not be read (or, for the writer, a path could not be stored).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitrdError {
    /// A header, or an entry's data, runs past the end of the bytes.
    Truncated,
    /// A header's bytes do not add up to its checksum.
    BadChecksum,
    /// A header is not ustar, or a numeric field is not octal or out of range.
    BadHeader,
    /// A path is empty or not UTF-8 (reader); empty, too long, unsplittable, ending in `/`
    /// or holding a NUL byte (writer).
    BadPath,
    /// A zero block that is followed by something other than a second one.
    BadEnd,
}

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

/// One file or directory of an archive.
pub struct Entry<'a> {
    path: Path,
    pub kind: EntryKind,
    /// The entry's data, borrowed from the archive (empty for a directory, as a rule).
    pub data: &'a [u8],
}

impl Entry<'_> {
    /// The entry's path: `prefix/name`, without a trailing `/`.
    pub fn path(&self) -> &str {
        self.path.as_str()
    }
}

/// A path joined from a header's prefix and name. A fixed buffer, as nothing here allocates.
struct Path {
    bytes: [u8; PATH_MAX],
    len: usize,
}

impl Path {
    /// Joins `prefix` and `name` (each up to its first NUL) and drops trailing `/`s. Empty or
    /// non-UTF-8 is `BadPath`.
    fn join(prefix: &[u8], name: &[u8]) -> Result<Path, InitrdError> {
        let (prefix, name) = (until_nul(prefix), until_nul(name));
        let mut path = Path {
            bytes: [0; PATH_MAX],
            len: 0,
        };
        // Both fit: prefix ≤ 155, name ≤ 100, PATH_MAX = 256.
        for part in [prefix, if prefix.is_empty() { &[][..] } else { b"/" }, name] {
            let end = path.len + part.len();
            let Some(dst) = path.bytes.get_mut(path.len..end) else {
                return Err(InitrdError::BadPath);
            };
            dst.copy_from_slice(part);
            path.len = end;
        }
        while path.len > 0 && path.bytes[path.len - 1] == b'/' {
            path.len -= 1;
        }
        if path.len == 0 || core::str::from_utf8(&path.bytes[..path.len]).is_err() {
            return Err(InitrdError::BadPath);
        }
        Ok(path)
    }

    fn as_str(&self) -> &str {
        // Checked to be UTF-8 in `join`.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// `field` up to its first NUL byte.
fn until_nul(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

/// `header[field]`; every field lies inside a 512-byte header.
fn field(header: &[u8; BLOCK], (at, len): (usize, usize)) -> &[u8] {
    &header[at..at + len]
}

/// Parses an octal numeric field: optional leading spaces, at least one digit `0`–`7`, and
/// then a NUL, a space or the end of the field. `None` for anything else (base-256 included)
/// or a value past `u64`.
fn octal(field: &[u8]) -> Option<u64> {
    let start = field.iter().position(|&b| b != b' ')?;
    let mut value: u64 = 0;
    let mut digits = 0;
    for &b in &field[start..] {
        match b {
            b'0'..=b'7' => {
                value = value.checked_mul(8)?.checked_add(u64::from(b - b'0'))?;
                digits += 1;
            }
            0 | b' ' => break,
            _ => return None,
        }
    }
    (digits > 0).then_some(value)
}

/// The header's checksum: the sum of its bytes, the checksum field counted as spaces.
fn checksum(header: &[u8; BLOCK]) -> u64 {
    header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            let in_field = (CHECKSUM.0..CHECKSUM.0 + CHECKSUM.1).contains(&i);
            u64::from(if in_field { b' ' } else { b })
        })
        .sum()
}

/// A ustar archive over borrowed bytes.
#[derive(Clone, Copy)]
pub struct Archive<'a> {
    bytes: &'a [u8],
}

impl<'a> Archive<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    /// The archive's bytes.
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// The files and directories, in order. The walk ends at two zero blocks (or one at the
    /// very end, or the end of the bytes on a block boundary); the first error ends it too.
    pub fn entries(&self) -> Entries<'a> {
        Entries {
            bytes: self.bytes,
            at: 0,
            done: false,
        }
    }

    /// The data of the regular file at `path` (exactly as stored, no `/` in front); `None` if
    /// there is none, or if the walk fails before reaching it.
    pub fn find(&self, path: &str) -> Option<&'a [u8]> {
        self.entries()
            .map_while(Result::ok)
            .find(|e| e.kind == EntryKind::File && e.path() == path)
            .map(|e| e.data)
    }
}

/// The length of an archive that is not mapped yet (`mizu` sizes the ramdisk with it): from its
/// start through the two zero blocks that end it, walking only its headers. `read(offset, block)`
/// fills `block` with the 512 bytes at `offset` and returns `false` if they lie past the end of
/// the bytes; no offset at or past `limit` is read.
///
/// Every header's checksum, magic and size are checked as [`Archive::entries`] checks them;
/// anything else is the same [`InitrdError`]. A walk that reaches the end of the bytes (or
/// `limit`) without its zero blocks is `Truncated`; a lone zero block followed by a header is
/// `BadEnd`. Each step moves on by at least one block, so it reads at most `limit / 512 + 1`
/// blocks.
pub fn archive_len(
    mut read: impl FnMut(usize, &mut [u8; BLOCK]) -> bool,
    limit: usize,
) -> Result<usize, InitrdError> {
    let mut at = 0usize;
    let mut header = [0u8; BLOCK];
    loop {
        let fits = |offset: usize| offset.checked_add(BLOCK).is_some_and(|end| end <= limit);
        if !fits(at) || !read(at, &mut header) {
            return Err(InitrdError::Truncated);
        }
        if header.iter().all(|&b| b == 0) {
            let second = at + BLOCK;
            if !fits(second) || !read(second, &mut header) {
                return Err(InitrdError::Truncated);
            }
            return if header.iter().all(|&b| b == 0) {
                Ok(second + BLOCK)
            } else {
                Err(InitrdError::BadEnd)
            };
        }
        if octal(field(&header, CHECKSUM)) != Some(checksum(&header)) {
            return Err(InitrdError::BadChecksum);
        }
        if &field(&header, MAGIC)[..5] != b"ustar" {
            return Err(InitrdError::BadHeader);
        }
        let size = octal(field(&header, SIZE))
            .and_then(|s| usize::try_from(s).ok())
            .ok_or(InitrdError::BadHeader)?;
        at = size
            .div_ceil(BLOCK)
            .checked_mul(BLOCK)
            .and_then(|padded| (at + BLOCK).checked_add(padded))
            .ok_or(InitrdError::Truncated)?;
    }
}

/// The walk over an archive's entries ([`Archive::entries`]).
pub struct Entries<'a> {
    bytes: &'a [u8],
    /// Where the next header starts.
    at: usize,
    /// The walk has ended (at the end, or after an error).
    done: bool,
}

impl<'a> Entries<'a> {
    /// The next item, or `None` at the end. Each turn of the loop moves `at` on by at least
    /// one block, so it runs at most `len / 512 + 1` times.
    fn step(&mut self) -> Option<Result<Entry<'a>, InitrdError>> {
        loop {
            let Some(header) = self
                .bytes
                .get(self.at..)
                .and_then(|rest| rest.first_chunk::<BLOCK>())
            else {
                // The end of the bytes on a block boundary ends the archive (without its zero
                // blocks); anything less than a header is truncated.
                return (self.at != self.bytes.len()).then_some(Err(InitrdError::Truncated));
            };
            if header.iter().all(|&b| b == 0) {
                let next = self.at + BLOCK;
                let second = &self.bytes[next..(next + BLOCK).min(self.bytes.len())];
                return second
                    .iter()
                    .any(|&b| b != 0)
                    .then_some(Err(InitrdError::BadEnd));
            }
            if octal(field(header, CHECKSUM)) != Some(checksum(header)) {
                return Some(Err(InitrdError::BadChecksum));
            }
            if &field(header, MAGIC)[..5] != b"ustar" {
                return Some(Err(InitrdError::BadHeader));
            }
            let Some(size) = octal(field(header, SIZE)).and_then(|s| usize::try_from(s).ok())
            else {
                return Some(Err(InitrdError::BadHeader));
            };
            let start = self.at + BLOCK;
            let (Some(data), Some(next)) = (
                start
                    .checked_add(size)
                    .and_then(|end| self.bytes.get(start..end)),
                size.div_ceil(BLOCK)
                    .checked_mul(BLOCK)
                    .and_then(|padded| start.checked_add(padded)),
            ) else {
                return Some(Err(InitrdError::Truncated));
            };
            self.at = next;
            let kind = match header[TYPEFLAG] {
                b'0' | 0 | b'7' => EntryKind::File,
                b'5' => EntryKind::Dir,
                _ => continue,
            };
            return Some(
                Path::join(field(header, PREFIX), field(header, NAME)).map(|path| Entry {
                    path,
                    kind,
                    data,
                }),
            );
        }
    }
}

impl<'a> Iterator for Entries<'a> {
    type Item = Result<Entry<'a>, InitrdError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let item = self.step();
        if !matches!(item, Some(Ok(_))) {
            self.done = true;
        }
        item
    }
}

/// Packs a ustar archive (feature `std`).
#[cfg(any(test, feature = "std"))]
#[derive(Default)]
pub struct Writer {
    out: std::vec::Vec<u8>,
}

#[cfg(any(test, feature = "std"))]
impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the directory `path` (no trailing `/`), mode 0755.
    pub fn add_dir(&mut self, path: &str) -> Result<(), InitrdError> {
        check_path(path)?;
        let stored = std::format!("{path}/");
        self.add(&stored, b'5', 0o755, &[])
    }

    /// Adds the regular file `path` holding `data`, mode 0644.
    pub fn add_file(&mut self, path: &str, data: &[u8]) -> Result<(), InitrdError> {
        check_path(path)?;
        self.add(path, b'0', 0o644, data)
    }

    /// The archive: the entries, then two zero blocks.
    pub fn finish(mut self) -> std::vec::Vec<u8> {
        self.out.resize(self.out.len() + 2 * BLOCK, 0);
        self.out
    }

    fn add(&mut self, stored: &str, kind: u8, mode: u64, data: &[u8]) -> Result<(), InitrdError> {
        let (prefix, name) = split(stored).ok_or(InitrdError::BadPath)?;
        let size = data.len() as u64;
        // The size field holds 11 octal digits.
        if size >= 1 << 33 {
            return Err(InitrdError::BadHeader);
        }
        let mut header = [0u8; BLOCK];
        let mut put = |(at, len): (usize, usize), bytes: &[u8]| {
            header[at..at + bytes.len().min(len)].copy_from_slice(&bytes[..bytes.len().min(len)]);
        };
        put(NAME, name.as_bytes());
        put(MODE, std::format!("{mode:07o}\0").as_bytes());
        put(UID, b"0000000\0");
        put(GID, b"0000000\0");
        put(SIZE, std::format!("{size:011o}\0").as_bytes());
        put(MTIME, b"00000000000\0");
        put(MAGIC, b"ustar\0");
        put(VERSION, b"00");
        put(PREFIX, prefix.as_bytes());
        header[TYPEFLAG] = kind;
        let sum = checksum(&header);
        header[CHECKSUM.0..CHECKSUM.0 + CHECKSUM.1]
            .copy_from_slice(std::format!("{sum:06o}\0 ").as_bytes());
        self.out.extend_from_slice(&header);
        self.out.extend_from_slice(data);
        self.out.resize(self.out.len().next_multiple_of(BLOCK), 0);
        Ok(())
    }
}

/// A path the writer accepts: 1 to 255 bytes, no NUL, no trailing `/`.
#[cfg(any(test, feature = "std"))]
fn check_path(path: &str) -> Result<(), InitrdError> {
    if path.is_empty() || path.len() > PATH_MAX - 1 || path.contains('\0') || path.ends_with('/') {
        return Err(InitrdError::BadPath);
    }
    Ok(())
}

/// Splits a stored path into a header's `(prefix, name)`: the name alone if it fits, else at
/// the first `/` that leaves a prefix of at most 155 bytes and a non-empty name of at most 100.
#[cfg(any(test, feature = "std"))]
fn split(stored: &str) -> Option<(&str, &str)> {
    if stored.len() <= NAME_LEN {
        return Some(("", stored));
    }
    stored
        .match_indices('/')
        .map(|(i, _)| (&stored[..i], &stored[i + 1..]))
        .find(|(prefix, name)| {
            prefix.len() <= PREFIX_LEN && !name.is_empty() && name.len() <= NAME_LEN
        })
}

#[cfg(test)]
mod tests;
