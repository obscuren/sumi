//! The system image's file format (phase 7.7 spec §4.1): the read-only image the boot loader
//! loads as a second module, which the kernel copies into one memory object and `sysfsd`
//! serves at `/sys`. Only user space reads the format; the kernel never does (invariant B1).
//!
//! Everything is little-endian. An image is, in order:
//!
//! - a **header**, 32 bytes: the magic `SUMISYS1`, `version: u32` (1), `entries: u32`,
//!   `table_len: u64` (header, entry table and names, in bytes) and `total_len: u64` (the
//!   whole image, a multiple of 4096);
//! - the **entry table**, 32 bytes an entry: `name_off: u32` (from the image's start),
//!   `name_len: u16`, `kind: u16` (1 a file, 2 a directory), `offset: u64` (from the image's
//!   start), `len: u64`, `mode: u16`, and six zero bytes;
//! - the **names**, up to `table_len`;
//! - the **files' bytes**: each file starts on a page boundary at or after `table_len`
//!   rounded up, and is padded with zeros to the next boundary. An empty file has no bytes
//!   and `offset` 0.
//!
//! A name is the full path without a leading slash (`bin/fude`). Entries are sorted by name,
//! bytewise and strictly ascending, so no name comes twice and a directory stands before
//! what is in it. The root is implicit; every other directory has its own entry. Two entries
//! may name the same bytes (the same `offset` and `len`): one file under two names, as
//! `lib/libc.so` and `lib/ld-musl-x86_64.so.1` are. They then have the same
//! [`Entry::file_id`], so a program that tells files apart by their ids sees one file.
//!
//! [`Image::parse`] reads a table. Its bytes are untrusted: every field is checked, and a
//! malformed table is a [`Bad`], never a panic, an index out of bounds or an unbounded loop.
//! It reads only the first `table_len` bytes, and [`Header::parse`] says how many those are
//! from the first 32, so a reader can map just the table. It allocates nothing. What it
//! cannot check is the files' bytes themselves (it never sees them): that a file's padding is
//! zero is the writer's promise.
//!
//! [`write`] (feature `alloc`) builds an image, for xtask on the host.
#![no_std]

#[cfg(any(test, feature = "alloc"))]
extern crate alloc;

/// The first eight bytes of an image.
pub const MAGIC: [u8; 8] = *b"SUMISYS1";
/// The one version of the format.
pub const VERSION: u32 = 1;
/// The size of the header.
pub const HEADER_LEN: usize = 32;
/// The size of one entry of the table.
pub const ENTRY_LEN: usize = 32;
/// The unit a file's bytes are aligned and padded to.
pub const PAGE: u64 = 4096;
/// The most entries an image has.
pub const ENTRIES_MAX: u32 = 4096;
/// The longest name (a full path), in bytes.
pub const NAME_MAX: usize = 255;
/// The largest image: 256 MiB.
pub const IMAGE_MAX: u64 = 256 << 20;

/// An entry's `kind` field for a file.
const KIND_FILE: u16 = 1;
/// An entry's `kind` field for a directory.
const KIND_DIRECTORY: u16 = 2;
/// The mode bits an entry may set: the permission bits and set-uid, set-gid and sticky.
const MODE_MASK: u16 = 0o7777;

/// Why a table is not an image (or, for the writer, why its sources cannot make one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// Fewer than 32 bytes: no header.
    ShortHeader,
    /// The magic is not `SUMISYS1`.
    BadMagic,
    /// A version other than 1.
    BadVersion,
    /// More than [`ENTRIES_MAX`] entries.
    TooManyEntries,
    /// `table_len` is less than the header and the entry table take.
    TableTooShort,
    /// `table_len` is more than `total_len`.
    TablePastImage,
    /// `table_len` is more than the bytes given.
    TableTruncated,
    /// `total_len` is not a multiple of 4096.
    TotalNotPages,
    /// `total_len` is more than [`IMAGE_MAX`].
    ImageTooLarge,
    /// A name does not lie in the names region (after the entry table, before `table_len`).
    NameOutside,
    /// An empty name.
    NameEmpty,
    /// A name of more than [`NAME_MAX`] bytes.
    NameTooLong,
    /// A name that is not UTF-8.
    NameNotUtf8,
    /// A name with a NUL byte.
    NameNul,
    /// A name that starts or ends with `/`.
    NameEdgeSlash,
    /// A name with an empty part (`//`).
    NameEmptyPart,
    /// A name with a part that is `.` or `..`.
    NameDot,
    /// A name that is not above the one before it (the writer: a path given twice).
    NotAscending,
    /// An entry whose parent directory is missing, or is a file.
    NoParent,
    /// A kind other than 1 (file) or 2 (directory).
    BadKind,
    /// A directory with an `offset` or a `len`.
    DirectoryWithBytes,
    /// A reserved byte that is not zero.
    ReservedNotZero,
    /// Mode bits above `0o7777`.
    BadMode,
    /// A file whose bytes do not start on a page boundary.
    OffsetUnaligned,
    /// A file whose bytes start inside the table (before `table_len` rounded up).
    OffsetInTable,
    /// A file whose bytes, padded to a page, end past `total_len`.
    FilePastImage,
    /// A file whose pages overlap an earlier file's without being the same `(offset, len)`.
    Overlap,
    /// An empty file with an `offset`.
    EmptyWithOffset,
    /// The writer only: a [`Data::SameAs`] that does not name a source with bytes of its
    /// own.
    BadAlias,
}

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A file.
    File,
    /// A directory.
    Directory,
}

/// An image's header, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// How many entries the table has: at most [`ENTRIES_MAX`].
    pub entries: u32,
    /// The bytes the header, the entry table and the names take: what [`Image::parse`]
    /// reads. At least the header and the entry table, at most `total_len`.
    pub table_len: u64,
    /// The whole image's size: a multiple of 4096, at most [`IMAGE_MAX`].
    pub total_len: u64,
}

impl Header {
    /// Reads and checks a header.
    pub fn parse(bytes: &[u8; HEADER_LEN]) -> Result<Header, Bad> {
        if bytes[..8] != MAGIC {
            return Err(Bad::BadMagic);
        }
        if u32_at(bytes, 8) != VERSION {
            return Err(Bad::BadVersion);
        }
        let entries = u32_at(bytes, 12);
        if entries > ENTRIES_MAX {
            return Err(Bad::TooManyEntries);
        }
        let (table_len, total_len) = (u64_at(bytes, 16), u64_at(bytes, 24));
        if !total_len.is_multiple_of(PAGE) {
            return Err(Bad::TotalNotPages);
        }
        if total_len > IMAGE_MAX {
            return Err(Bad::ImageTooLarge);
        }
        // At most 32 + 32 * 4096: no overflow.
        if table_len < names_start(entries) as u64 {
            return Err(Bad::TableTooShort);
        }
        if table_len > total_len {
            return Err(Bad::TablePastImage);
        }
        Ok(Header {
            entries,
            table_len,
            total_len,
        })
    }

    /// Where the first file's bytes may start: `table_len` rounded up to a page.
    pub fn data_start(&self) -> u64 {
        // `table_len <= total_len <= IMAGE_MAX`: no overflow.
        self.table_len.next_multiple_of(PAGE)
    }
}

/// One entry of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Its full path, without a leading slash (`bin/fude`).
    pub path: &'a str,
    /// A file or a directory.
    pub kind: Kind,
    /// Where a file's bytes start in the image: a multiple of 4096. 0 for a directory and
    /// for an empty file.
    pub offset: u64,
    /// How many bytes a file has; 0 for a directory.
    pub len: u64,
    /// Its permission bits, at most `0o7777`.
    pub mode: u16,
    /// Which entry of the table it is.
    index: u32,
}

impl Entry<'_> {
    /// Which entry of the table it is, from 0.
    pub fn index(&self) -> u32 {
        self.index
    }

    /// A number that names the file behind the entry within its image, never 0: the same
    /// for two entries that name the same bytes, different for any two others. For a file
    /// with bytes it says where they are (`offset / 4096 + 1`; two files never share a
    /// page); for a directory or an empty file, which entry it is, with the top bit set
    /// (`1 << 63 | index + 1`).
    pub fn file_id(&self) -> u64 {
        if self.kind == Kind::File && self.len > 0 {
            self.offset / PAGE + 1
        } else {
            1 << 63 | (self.index as u64 + 1)
        }
    }
}

/// An image's table, checked ([`Image::parse`]).
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    /// The first `table_len` bytes of the image.
    table: &'a [u8],
    header: Header,
}

impl<'a> Image<'a> {
    /// Reads and checks the table at the start of `table`: the header, then every entry.
    /// Only the first `table_len` bytes are read; `table` may hold more (the whole image)
    /// but not less.
    ///
    /// Besides what [`Header::parse`] refuses it refuses, for any entry: a name outside the
    /// names region, empty, over [`NAME_MAX`], not UTF-8, with a NUL, with a leading or
    /// trailing `/`, an empty part, or a part `.` or `..`; a name not above the one before
    /// it; a parent directory that is missing or is a file; a kind other than 1 or 2; a
    /// directory with an offset or a length; a reserved byte that is not zero; mode bits
    /// above `0o7777`; a file whose offset is not page aligned, lies in the table, or whose
    /// bytes padded to a page end past `total_len`; a file whose pages overlap an earlier
    /// file's without being the same `(offset, len)`; an empty file with an offset.
    ///
    /// The work is bounded by the entry count: each entry is compared with the files before
    /// it (the overlap check), so at most `ENTRIES_MAX²/2` steps of a few instructions.
    pub fn parse(table: &'a [u8]) -> Result<Image<'a>, Bad> {
        let head = table.first_chunk().ok_or(Bad::ShortHeader)?;
        let header = Header::parse(head)?;
        if header.table_len > table.len() as u64 {
            return Err(Bad::TableTruncated);
        }
        let image = Image {
            // Within `table`, checked above.
            table: &table[..header.table_len as usize],
            header,
        };
        let mut before: Option<&[u8]> = None;
        for index in 0..header.entries {
            let name = image.check(index, before)?;
            before = Some(name);
        }
        Ok(image)
    }

    /// The image's header.
    pub fn header(&self) -> Header {
        self.header
    }

    /// The entries, in the table's order: sorted by path, a directory before what is in it.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'a>> + use<'a> {
        let image = *self;
        (0..self.header.entries).map(move |index| image.entry(index))
    }

    /// The entry named `path` (a full path without a leading slash), if there is one.
    pub fn find(&self, path: &str) -> Option<Entry<'a>> {
        self.position(self.header.entries, path.as_bytes())
            .map(|index| self.entry(index))
    }

    /// Checks entry `index`, given the name of the one before it; returns its name. Every
    /// entry before it has been checked.
    fn check(&self, index: u32, before: Option<&'a [u8]>) -> Result<&'a [u8], Bad> {
        let raw = self.raw(index);
        let name = self.name(&raw)?;
        check_name(name)?;
        if before.is_some_and(|before| before >= name) {
            return Err(Bad::NotAscending);
        }
        if raw.kind != KIND_FILE && raw.kind != KIND_DIRECTORY {
            return Err(Bad::BadKind);
        }
        if raw.reserved != [0; 6] {
            return Err(Bad::ReservedNotZero);
        }
        if raw.mode & !MODE_MASK != 0 {
            return Err(Bad::BadMode);
        }
        // Its parent: the name up to the last `/`, a directory among the entries before it
        // (they are sorted, and a directory's name is below every name it starts).
        if let Some(slash) = name.iter().rposition(|&b| b == b'/') {
            let parent = self.position(index, &name[..slash]);
            if !parent.is_some_and(|parent| self.raw(parent).kind == KIND_DIRECTORY) {
                return Err(Bad::NoParent);
            }
        }
        if raw.kind == KIND_DIRECTORY {
            if raw.offset != 0 || raw.len != 0 {
                return Err(Bad::DirectoryWithBytes);
            }
            return Ok(name);
        }
        if raw.len == 0 {
            if raw.offset != 0 {
                return Err(Bad::EmptyWithOffset);
            }
            return Ok(name);
        }
        if !raw.offset.is_multiple_of(PAGE) {
            return Err(Bad::OffsetUnaligned);
        }
        if raw.offset < self.header.data_start() {
            return Err(Bad::OffsetInTable);
        }
        // `total_len` is a multiple of a page, so an end at or below it is one when padded.
        match raw.offset.checked_add(raw.len) {
            Some(end) if end <= self.header.total_len => {}
            _ => return Err(Bad::FilePastImage),
        }
        // Against every file with bytes before it: the same bytes, or no page in common.
        // Both ends are within `total_len` (checked above, and for `other` when it was
        // checked), so rounding them up cannot overflow.
        let end = (raw.offset + raw.len).next_multiple_of(PAGE);
        for other in 0..index {
            let other = self.raw(other);
            if other.kind != KIND_FILE || other.len == 0 {
                continue;
            }
            if (other.offset, other.len) == (raw.offset, raw.len) {
                continue;
            }
            let other_end = (other.offset + other.len).next_multiple_of(PAGE);
            if other.offset < end && raw.offset < other_end {
                return Err(Bad::Overlap);
            }
        }
        Ok(name)
    }

    /// The fields of entry `index` (< `entries`), as they are in the table.
    fn raw(&self, index: u32) -> Raw {
        // Inside the table: `table_len` is at least the header and `entries` records.
        let at = HEADER_LEN + index as usize * ENTRY_LEN;
        let bytes = &self.table[at..at + ENTRY_LEN];
        Raw {
            name_off: u32_at(bytes, 0),
            name_len: u16_at(bytes, 4),
            kind: u16_at(bytes, 6),
            offset: u64_at(bytes, 8),
            len: u64_at(bytes, 16),
            mode: u16_at(bytes, 24),
            reserved: [
                bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31],
            ],
        }
    }

    /// The bytes of an entry's name: `NameEmpty`, `NameTooLong`, or `NameOutside` if they
    /// do not lie in the names region.
    fn name(&self, raw: &Raw) -> Result<&'a [u8], Bad> {
        let len = raw.name_len as usize;
        if len == 0 {
            return Err(Bad::NameEmpty);
        }
        if len > NAME_MAX {
            return Err(Bad::NameTooLong);
        }
        let start = raw.name_off as usize;
        if start < names_start(self.header.entries) {
            return Err(Bad::NameOutside);
        }
        // `start` is a `u32` and `len` at most 255: no overflow in 64 bits.
        self.table.get(start..start + len).ok_or(Bad::NameOutside)
    }

    /// Which of the first `count` entries (all checked) is named `name`, if one is: a binary
    /// search, as they are sorted.
    fn position(&self, count: u32, name: &[u8]) -> Option<u32> {
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = low + (high - low) / 2;
            match self.checked_name(mid).cmp(name) {
                core::cmp::Ordering::Less => low = mid + 1,
                core::cmp::Ordering::Greater => high = mid,
                core::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// The name of entry `index`, which has been checked.
    fn checked_name(&self, index: u32) -> &'a [u8] {
        let raw = self.raw(index);
        let start = raw.name_off as usize;
        // In range for a checked entry; an empty name otherwise, never a panic.
        self.table
            .get(start..start + raw.name_len as usize)
            .unwrap_or(&[])
    }

    /// Entry `index`, which has been checked.
    fn entry(&self, index: u32) -> Entry<'a> {
        let raw = self.raw(index);
        Entry {
            // UTF-8 for a checked entry.
            path: core::str::from_utf8(self.checked_name(index)).unwrap_or(""),
            kind: if raw.kind == KIND_DIRECTORY {
                Kind::Directory
            } else {
                Kind::File
            },
            offset: raw.offset,
            len: raw.len,
            mode: raw.mode,
            index,
        }
    }
}

/// An entry's fields, unchecked.
struct Raw {
    name_off: u32,
    name_len: u16,
    kind: u16,
    offset: u64,
    len: u64,
    mode: u16,
    reserved: [u8; 6],
}

/// Where the names region starts in an image of `entries` entries: after the header and the
/// entry table.
fn names_start(entries: u32) -> usize {
    HEADER_LEN + entries as usize * ENTRY_LEN
}

/// Checks a name that is not empty and at most [`NAME_MAX`] bytes: UTF-8, no NUL, no leading
/// or trailing `/`, no empty part, no part `.` or `..`.
fn check_name(name: &[u8]) -> Result<(), Bad> {
    if core::str::from_utf8(name).is_err() {
        return Err(Bad::NameNotUtf8);
    }
    if name.contains(&0) {
        return Err(Bad::NameNul);
    }
    if name.first() == Some(&b'/') || name.last() == Some(&b'/') {
        return Err(Bad::NameEdgeSlash);
    }
    for part in name.split(|&b| b == b'/') {
        if part.is_empty() {
            return Err(Bad::NameEmptyPart);
        }
        if part == b"." || part == b".." {
            return Err(Bad::NameDot);
        }
    }
    Ok(())
}

/// The little-endian `u16` at `at` in `bytes` (in range: every caller reads a fixed field of
/// a header or a record it holds whole).
fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// As [`u16_at`], a `u32`.
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// As [`u16_at`], a `u64`.
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u32_at(bytes, at) as u64 | (u32_at(bytes, at + 4) as u64) << 32
}

#[cfg(any(test, feature = "alloc"))]
mod writer {
    use alloc::collections::BTreeMap;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{
        Bad, ENTRIES_MAX, ENTRY_LEN, HEADER_LEN, IMAGE_MAX, Image, KIND_DIRECTORY, KIND_FILE,
        MAGIC, MODE_MASK, NAME_MAX, PAGE, VERSION, check_name,
    };

    /// One thing [`write`] puts in an image.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Source {
        /// Its full path, without a leading slash (`bin/fude`).
        pub path: String,
        /// Its permission bits, at most `0o7777`.
        pub mode: u16,
        /// What it is.
        pub data: Data,
    }

    /// What a [`Source`] is.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Data {
        /// A file of these bytes.
        Bytes(Vec<u8>),
        /// A second name of the file `files[i]`, which must be a [`Data::Bytes`]: both
        /// entries name the same bytes, stored once.
        SameAs(usize),
        /// A directory. Only one that would otherwise be missing from the image (an empty
        /// one) or that needs a mode other than `0o755` has to be given: the directories a
        /// path lies in are added.
        Directory,
    }

    /// The mode of a directory [`write`] adds because a path lies in it.
    const ADDED_DIRECTORY_MODE: u16 = 0o755;

    /// What an entry of the image being written is.
    enum Item {
        Directory,
        /// The bytes of `files[i]`.
        File(usize),
    }

    /// Builds an image of `files`: sorts them by path, adds every directory a path lies in
    /// that is not given (mode `0o755`), stores each [`Data::Bytes`] once (page aligned, in
    /// path order, zero padded) and makes a [`Data::SameAs`] entry name the bytes of its
    /// source. The result always passes [`Image::parse`].
    ///
    /// Refuses, with the reader's reasons: a path that is no name (`NameEmpty`,
    /// `NameTooLong`, `NameNul`, `NameEdgeSlash`, `NameEmptyPart`, `NameDot`), a path given
    /// twice (`NotAscending`), a file where a directory is needed (`NoParent`), mode bits
    /// above `0o7777` (`BadMode`), more than [`ENTRIES_MAX`] entries with the added
    /// directories (`TooManyEntries`), an image over [`IMAGE_MAX`] (`ImageTooLarge`); and a
    /// `SameAs` that names no source with bytes of its own (`BadAlias`).
    pub fn write(files: &[Source]) -> Result<Vec<u8>, Bad> {
        // By path: a `BTreeMap` of byte strings sorts as the format asks.
        let mut entries: BTreeMap<&[u8], (u16, Item)> = BTreeMap::new();
        for (i, source) in files.iter().enumerate() {
            let path = source.path.as_bytes();
            if path.is_empty() {
                return Err(Bad::NameEmpty);
            }
            if path.len() > NAME_MAX {
                return Err(Bad::NameTooLong);
            }
            check_name(path)?;
            if source.mode & !MODE_MASK != 0 {
                return Err(Bad::BadMode);
            }
            let item = match &source.data {
                Data::Bytes(_) => Item::File(i),
                Data::SameAs(of) => match files.get(*of).map(|f| &f.data) {
                    Some(Data::Bytes(_)) => Item::File(*of),
                    _ => return Err(Bad::BadAlias),
                },
                Data::Directory => Item::Directory,
            };
            if entries.insert(path, (source.mode, item)).is_some() {
                return Err(Bad::NotAscending);
            }
        }
        // The directories each path lies in: added if missing, refused if a file.
        for source in files {
            let path = source.path.as_bytes();
            for (slash, _) in path.iter().enumerate().filter(|&(_, &b)| b == b'/') {
                match entries.get(&path[..slash]) {
                    Some((_, Item::Directory)) => {}
                    Some((_, Item::File(_))) => return Err(Bad::NoParent),
                    None => {
                        entries.insert(&path[..slash], (ADDED_DIRECTORY_MODE, Item::Directory));
                    }
                }
            }
        }
        if entries.len() > ENTRIES_MAX as usize {
            return Err(Bad::TooManyEntries);
        }

        let names: usize = entries.keys().map(|name| name.len()).sum();
        let table_len = HEADER_LEN + entries.len() * ENTRY_LEN + names;
        // Where each source's bytes go, in path order of their first name; a source with no
        // bytes gets no place.
        let mut placed: Vec<Option<u64>> = vec![None; files.len()];
        let mut end = (table_len as u64).next_multiple_of(PAGE);
        for (_, item) in entries.values() {
            let Item::File(i) = *item else { continue };
            let Data::Bytes(bytes) = &files[i].data else {
                unreachable!("an item names a source with bytes");
            };
            if bytes.is_empty() || placed[i].is_some() {
                continue;
            }
            placed[i] = Some(end);
            end = (end + bytes.len() as u64).next_multiple_of(PAGE);
            if end > IMAGE_MAX {
                return Err(Bad::ImageTooLarge);
            }
        }

        let mut image = vec![0u8; end as usize];
        image[..8].copy_from_slice(&MAGIC);
        image[8..12].copy_from_slice(&VERSION.to_le_bytes());
        image[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        image[16..24].copy_from_slice(&(table_len as u64).to_le_bytes());
        image[24..32].copy_from_slice(&end.to_le_bytes());
        let mut name_at = HEADER_LEN + entries.len() * ENTRY_LEN;
        for (index, (name, (mode, item))) in entries.iter().enumerate() {
            let (kind, offset, len) = match *item {
                Item::Directory => (KIND_DIRECTORY, 0, 0),
                Item::File(i) => {
                    let Data::Bytes(bytes) = &files[i].data else {
                        unreachable!("an item names a source with bytes");
                    };
                    let offset = placed[i].unwrap_or(0);
                    if let Some(at) = placed[i] {
                        image[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
                    }
                    (KIND_FILE, offset, bytes.len() as u64)
                }
            };
            let record = &mut image[HEADER_LEN + index * ENTRY_LEN..][..ENTRY_LEN];
            record[0..4].copy_from_slice(&(name_at as u32).to_le_bytes());
            record[4..6].copy_from_slice(&(name.len() as u16).to_le_bytes());
            record[6..8].copy_from_slice(&kind.to_le_bytes());
            record[8..16].copy_from_slice(&offset.to_le_bytes());
            record[16..24].copy_from_slice(&len.to_le_bytes());
            record[24..26].copy_from_slice(&mode.to_le_bytes());
            image[name_at..name_at + name.len()].copy_from_slice(name);
            name_at += name.len();
        }
        // What was built is what a reader accepts: any difference is a refusal here, never
        // an image that boots and is then refused.
        Image::parse(&image)?;
        Ok(image)
    }
}

#[cfg(any(test, feature = "alloc"))]
pub use writer::{Data, Source, write};

#[cfg(test)]
mod tests;
