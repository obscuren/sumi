use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::*;

fn file(path: &str, mode: u16, bytes: &[u8]) -> Source {
    Source {
        path: path.to_string(),
        mode,
        data: Data::Bytes(bytes.to_vec()),
    }
}

fn dir(path: &str, mode: u16) -> Source {
    Source {
        path: path.to_string(),
        mode,
        data: Data::Directory,
    }
}

fn alias(path: &str, mode: u16, of: usize) -> Source {
    Source {
        path: path.to_string(),
        mode,
        data: Data::SameAs(of),
    }
}

/// Bytes that differ from page to page and from file to file.
fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| {
            seed.wrapping_add((i % 251) as u8)
                .wrapping_add((i / 4096) as u8)
        })
        .collect()
}

/// What an entry's bytes are in `image`.
fn bytes_of<'a>(image: &'a [u8], entry: &Entry) -> &'a [u8] {
    &image[entry.offset as usize..(entry.offset + entry.len) as usize]
}

/// The image the malformed cases patch. Its entries, in order: `bin` (0), `bin/fude` (1, two
/// pages), `etc` (2), `etc/image` (3), `lib` (4), `lib/ld-musl-x86_64.so.1` (5, the bytes of
/// 6), `lib/libc.so` (6).
fn good() -> Vec<u8> {
    write(&[
        file("lib/libc.so", 0o755, &pattern(3, 6000)),
        file("etc/image", 0o644, b"sumi system image 1\n"),
        alias("lib/ld-musl-x86_64.so.1", 0o755, 0),
        file("bin/fude", 0o755, &pattern(1, 5000)),
    ])
    .expect("a good image")
}

/// Where entry `index`'s record starts in an image.
fn record(index: usize) -> usize {
    HEADER_LEN + index * ENTRY_LEN
}

fn put_u16(image: &mut [u8], at: usize, value: u16) {
    image[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(image: &mut [u8], at: usize, value: u32) {
    image[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(image: &mut [u8], at: usize, value: u64) {
    image[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(image: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(image[at..at + 4].try_into().unwrap())
}

fn get_u64(image: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(image[at..at + 8].try_into().unwrap())
}

/// Where entry `index`'s name starts in an image.
fn name_at(image: &[u8], index: usize) -> usize {
    get_u32(image, record(index)) as usize
}

/// The offsets of an entry's fields within its record.
const NAME_OFF: usize = 0;
const NAME_LEN: usize = 4;
const KIND: usize = 6;
const OFFSET: usize = 8;
const LEN: usize = 16;
const MODE: usize = 24;
const RESERVED: usize = 26;

#[test]
fn round_trip() {
    let fude = pattern(1, 5000);
    let empty: &[u8] = b"";
    let image = write(&[
        file("bin/fude", 0o755, &fude),
        dir("share/doc", 0o750),
        file("etc/image", 0o644, b"sumi system image 1\n"),
        file("etc/empty", 0o600, empty),
    ])
    .expect("a good image");
    assert_eq!(image.len() % 4096, 0);

    let header = Header::parse(image.first_chunk().unwrap()).expect("a good header");
    assert_eq!(header.total_len, image.len() as u64);
    assert_eq!(header.entries, 7);
    // A reader may map just the table: nothing past `table_len` is read.
    let parsed = Image::parse(&image[..header.table_len as usize]).expect("the table alone");
    assert_eq!(parsed.header(), header);
    let whole = Image::parse(&image).expect("the whole image");
    assert_eq!(whole.header(), header);

    let got: Vec<(String, Kind, u16, u64)> = parsed
        .entries()
        .map(|e| (e.path.to_string(), e.kind, e.mode, e.len))
        .collect();
    // Sorted bytewise; `share` was missing and got mode 0o755; `share/doc` kept its own.
    assert_eq!(
        got,
        [
            ("bin".to_string(), Kind::Directory, 0o755, 0),
            ("bin/fude".to_string(), Kind::File, 0o755, 5000),
            ("etc".to_string(), Kind::Directory, 0o755, 0),
            ("etc/empty".to_string(), Kind::File, 0o600, 0),
            ("etc/image".to_string(), Kind::File, 0o644, 20),
            ("share".to_string(), Kind::Directory, 0o755, 0),
            ("share/doc".to_string(), Kind::Directory, 0o750, 0),
        ]
    );
    for entry in parsed.entries() {
        assert_eq!(parsed.find(entry.path), Some(entry));
    }
    assert_eq!(parsed.find("bin/fud"), None);
    assert_eq!(parsed.find(""), None);

    // Every file's bytes come back; a file starts on a page boundary at or after the table.
    let data_start = header.table_len.next_multiple_of(4096);
    let fude_entry = parsed.find("bin/fude").unwrap();
    assert_eq!(fude_entry.offset, data_start);
    assert_eq!(bytes_of(&image, &fude_entry), &fude[..]);
    let image_entry = parsed.find("etc/image").unwrap();
    assert_eq!(image_entry.offset, data_start + 8192);
    assert_eq!(bytes_of(&image, &image_entry), b"sumi system image 1\n");
    // An empty file and a directory hold no bytes: offset 0.
    let empty_entry = parsed.find("etc/empty").unwrap();
    assert_eq!((empty_entry.offset, empty_entry.len), (0, 0));
    assert_eq!(parsed.find("share/doc").unwrap().offset, 0);

    // The padding is zero: after the table, and after each file to the next page.
    let zero = |range: core::ops::Range<u64>| {
        image[range.start as usize..range.end as usize]
            .iter()
            .all(|&b| b == 0)
    };
    assert!(zero(header.table_len..data_start));
    assert!(zero(data_start + 5000..data_start + 8192));
    assert!(zero(data_start + 8192 + 20..header.total_len));
    assert_eq!(header.total_len, data_start + 3 * 4096);
}

#[test]
fn an_image_of_nothing_is_one_page() {
    let image = write(&[]).expect("an empty image");
    assert_eq!(image.len(), 4096);
    let parsed = Image::parse(&image).expect("it parses");
    assert_eq!(parsed.entries().count(), 0);
    assert_eq!(parsed.header().table_len, HEADER_LEN as u64);
}

#[test]
fn refuses_each_malformed_table() {
    let good = good();
    let header = Header::parse(good.first_chunk().unwrap()).unwrap();
    assert!(Image::parse(&good).is_ok());
    let data_start = header.table_len.next_multiple_of(4096);
    // What `parse` says of the good image after `patch`.
    let patched = |patch: &dyn Fn(&mut Vec<u8>)| {
        let mut image = good.clone();
        patch(&mut image);
        Image::parse(&image).err()
    };
    // The same, for a change to field `field` of entry `index`.
    let with_u64 = |index: usize, field: usize, value: u64| {
        patched(&|image| put_u64(image, record(index) + field, value))
    };
    let with_u16 = |index: usize, field: usize, value: u16| {
        patched(&|image| put_u16(image, record(index) + field, value))
    };
    // The same, with entry `index`'s name overwritten from its start by `name`.
    let renamed = |index: usize, name: &[u8]| {
        patched(&|image| {
            let at = name_at(image, index);
            image[at..at + name.len()].copy_from_slice(name);
        })
    };

    // The header.
    assert_eq!(Image::parse(&good[..31]).err(), Some(Bad::ShortHeader));
    assert_eq!(Image::parse(&[]).err(), Some(Bad::ShortHeader));
    assert_eq!(patched(&|image| image[7] = b'2'), Some(Bad::BadMagic));
    assert_eq!(
        patched(&|image| put_u32(image, 8, 2)),
        Some(Bad::BadVersion)
    );
    assert_eq!(
        patched(&|image| put_u32(image, 8, 0)),
        Some(Bad::BadVersion)
    );
    assert_eq!(
        patched(&|image| put_u32(image, 12, ENTRIES_MAX + 1)),
        Some(Bad::TooManyEntries)
    );
    // One byte short of the header and the entry table.
    assert_eq!(
        patched(&|image| put_u64(image, 16, (HEADER_LEN + 7 * ENTRY_LEN - 1) as u64)),
        Some(Bad::TableTooShort)
    );
    assert_eq!(
        patched(&|image| put_u64(image, 16, header.total_len + 1)),
        Some(Bad::TablePastImage)
    );
    // The table says it is longer than the bytes given.
    assert_eq!(
        Image::parse(&good[..header.table_len as usize - 1]).err(),
        Some(Bad::TableTruncated)
    );
    assert_eq!(
        patched(&|image| put_u64(image, 24, header.total_len + 1)),
        Some(Bad::TotalNotPages)
    );
    assert_eq!(
        patched(&|image| put_u64(image, 24, IMAGE_MAX + 4096)),
        Some(Bad::ImageTooLarge)
    );

    // Names.
    assert_eq!(
        patched(&|image| put_u32(image, record(1) + NAME_OFF, 8)),
        Some(Bad::NameOutside),
        "a name in the header"
    );
    assert_eq!(
        patched(&|image| put_u32(image, record(1) + NAME_OFF, record(2) as u32)),
        Some(Bad::NameOutside),
        "a name in the entry table"
    );
    assert_eq!(
        patched(&|image| put_u32(image, record(6) + NAME_OFF, header.table_len as u32 - 3)),
        Some(Bad::NameOutside),
        "a name that runs past the table"
    );
    assert_eq!(
        patched(&|image| put_u32(image, record(6) + NAME_OFF, u32::MAX)),
        Some(Bad::NameOutside)
    );
    assert_eq!(with_u16(1, NAME_LEN, 0), Some(Bad::NameEmpty));
    assert_eq!(
        with_u16(1, NAME_LEN, NAME_MAX as u16 + 1),
        Some(Bad::NameTooLong)
    );
    assert_eq!(renamed(1, b"bin/\xff"), Some(Bad::NameNotUtf8));
    assert_eq!(renamed(1, b"bin/f\0"), Some(Bad::NameNul));
    assert_eq!(renamed(0, b"/in"), Some(Bad::NameEdgeSlash));
    assert_eq!(renamed(0, b"bi/"), Some(Bad::NameEdgeSlash));
    assert_eq!(renamed(1, b"bin//"), Some(Bad::NameEmptyPart));
    assert_eq!(renamed(3, b"etc/./"), Some(Bad::NameDot));
    assert_eq!(renamed(3, b"etc/../"), Some(Bad::NameDot));
    assert_eq!(
        renamed(3, b"etc/.mage"),
        None,
        "a part that starts with a dot is a name"
    );
    assert_eq!(renamed(3, b"etc/...ge"), None, "three dots are a name");

    // Order: strictly ascending, so no name comes twice.
    assert_eq!(
        patched(&|image| {
            // `etc/image` takes `bin/fude`'s name: it then stands after `etc`.
            let (off, len) = (get_u32(image, record(1)), get_u32(image, record(1) + 4));
            put_u32(image, record(3), off);
            put_u32(image, record(3) + 4, len);
        }),
        Some(Bad::NotAscending)
    );
    assert_eq!(
        patched(&|image| {
            // `bin/fude` named `bin`, as the entry before it.
            let off = get_u32(image, record(0));
            put_u32(image, record(1), off);
            put_u16(image, record(1) + NAME_LEN, 3);
        }),
        Some(Bad::NotAscending)
    );

    // Parents: `etd/image` has none; `etc` as a file is none.
    assert_eq!(renamed(3, b"etd"), Some(Bad::NoParent));
    assert_eq!(with_u16(2, KIND, 1), Some(Bad::NoParent));

    // Kinds and the fields of each.
    assert_eq!(with_u16(1, KIND, 0), Some(Bad::BadKind));
    assert_eq!(with_u16(1, KIND, 3), Some(Bad::BadKind));
    assert_eq!(
        with_u64(4, OFFSET, data_start),
        Some(Bad::DirectoryWithBytes)
    );
    assert_eq!(with_u64(4, LEN, 1), Some(Bad::DirectoryWithBytes));
    for byte in 0..6 {
        assert_eq!(
            patched(&|image| image[record(3) + RESERVED + byte] = 1),
            Some(Bad::ReservedNotZero),
            "reserved byte {byte}"
        );
    }
    assert_eq!(with_u16(3, MODE, 0o10000), Some(Bad::BadMode));
    assert_eq!(with_u16(3, MODE, 0o7777), None);

    // Where a file's bytes are.
    let fude = get_u64(&good, record(1) + OFFSET);
    assert_eq!(fude, data_start);
    assert_eq!(with_u64(1, OFFSET, fude + 8), Some(Bad::OffsetUnaligned));
    assert_eq!(with_u64(1, OFFSET, 0), Some(Bad::OffsetInTable));
    assert_eq!(
        with_u64(1, OFFSET, data_start - 4096),
        Some(Bad::OffsetInTable)
    );
    assert_eq!(
        with_u64(3, OFFSET, header.total_len),
        Some(Bad::FilePastImage)
    );
    assert_eq!(with_u64(6, LEN, 3 * 4096), Some(Bad::FilePastImage));
    assert_eq!(
        with_u64(3, OFFSET, u64::MAX - 4095),
        Some(Bad::FilePastImage)
    );
    assert_eq!(with_u64(3, LEN, u64::MAX), Some(Bad::FilePastImage));
    // `etc/image` on `bin/fude`'s second page; then at its start with another length.
    assert_eq!(with_u64(3, OFFSET, fude + 4096), Some(Bad::Overlap));
    assert_eq!(with_u64(3, OFFSET, fude), Some(Bad::Overlap));
    // The alias with one byte less than the file it names: no longer the same bytes.
    assert_eq!(with_u64(6, LEN, 5999), Some(Bad::Overlap));
    // An empty file has no place.
    assert_eq!(
        patched(&|image| {
            put_u64(image, record(3) + LEN, 0);
        }),
        Some(Bad::EmptyWithOffset)
    );
}

#[test]
fn aliases_share_bytes() {
    let libc = pattern(3, 6000);
    let image = write(&[
        file("lib/libc.so", 0o755, &libc),
        alias("lib/ld-musl-x86_64.so.1", 0o755, 0),
        // A second alias, with a mode of its own, given before nothing it names.
        alias("bin/ldd", 0o700, 0),
    ])
    .expect("a good image");
    let parsed = Image::parse(&image).expect("it parses");
    let libc_entry = parsed.find("lib/libc.so").unwrap();
    let ld = parsed.find("lib/ld-musl-x86_64.so.1").unwrap();
    let ldd = parsed.find("bin/ldd").unwrap();
    for other in [&ld, &ldd] {
        assert_eq!(
            (other.offset, other.len),
            (libc_entry.offset, libc_entry.len)
        );
        assert_eq!(other.file_id(), libc_entry.file_id());
        assert_eq!(bytes_of(&image, other), &libc[..]);
    }
    assert_eq!(ldd.mode, 0o700);
    // The image holds the bytes once: its table's page and the file's two.
    assert_eq!(image.len(), 3 * 4096);
    let times = image
        .windows(libc.len())
        .filter(|w| *w == &libc[..])
        .count();
    assert_eq!(times, 1);
}

#[test]
fn ids_differ_between_files() {
    let image = write(&[
        file("bin/a", 0o755, b"a"),
        file("bin/b", 0o755, b"a"),
        file("bin/big", 0o755, &pattern(9, 9000)),
        file("bin/empty1", 0o644, b""),
        file("bin/empty2", 0o644, b""),
        alias("bin/a2", 0o755, 0),
        dir("lib", 0o755),
        dir("share", 0o755),
    ])
    .expect("a good image");
    let parsed = Image::parse(&image).expect("it parses");
    let mut ids: Vec<(u64, &str)> = parsed.entries().map(|e| (e.file_id(), e.path)).collect();
    assert_eq!(ids.len(), 9);
    ids.sort();
    for pair in ids.windows(2) {
        let same = pair[0].0 == pair[1].0;
        let alias = matches!(
            (pair[0].1, pair[1].1),
            ("bin/a", "bin/a2") | ("bin/a2", "bin/a")
        );
        // Two files of the same bytes are two files; only two names of one are one.
        assert_eq!(same, alias, "{pair:?}");
    }
    // A non-empty file's id says where it is; a directory's and an empty file's which entry
    // it is. Neither is 0.
    let a = parsed.find("bin/a").unwrap();
    assert_eq!(a.file_id(), a.offset / 4096 + 1);
    for path in ["bin", "bin/empty1", "bin/empty2", "lib", "share"] {
        let entry = parsed.find(path).unwrap();
        assert_eq!(
            entry.file_id(),
            1 << 63 | (entry.index() as u64 + 1),
            "{path}"
        );
    }
    assert!(ids.iter().all(|&(id, _)| id != 0));
}

#[test]
fn the_writer_refuses_what_parse_would() {
    let refused = |files: &[Source]| write(files).err();
    assert_eq!(refused(&[file("", 0o644, b"x")]), Some(Bad::NameEmpty));
    assert_eq!(
        refused(&[file("/bin/a", 0o644, b"x")]),
        Some(Bad::NameEdgeSlash)
    );
    assert_eq!(refused(&[dir("bin/", 0o755)]), Some(Bad::NameEdgeSlash));
    assert_eq!(
        refused(&[file("bin//a", 0o644, b"x")]),
        Some(Bad::NameEmptyPart)
    );
    assert_eq!(
        refused(&[file("bin/../a", 0o644, b"x")]),
        Some(Bad::NameDot)
    );
    assert_eq!(refused(&[file("./a", 0o644, b"x")]), Some(Bad::NameDot));
    assert_eq!(refused(&[file("a\0b", 0o644, b"x")]), Some(Bad::NameNul));
    let long = "n".repeat(NAME_MAX + 1);
    assert_eq!(refused(&[file(&long, 0o644, b"x")]), Some(Bad::NameTooLong));
    assert!(write(&[file(&long[1..], 0o644, b"x")]).is_ok());
    assert_eq!(refused(&[file("bin/a", 0o10000, b"x")]), Some(Bad::BadMode));
    // A path given twice, as two files or as a file and a directory.
    assert_eq!(
        refused(&[file("bin/a", 0o644, b"x"), file("bin/a", 0o644, b"y")]),
        Some(Bad::NotAscending)
    );
    assert_eq!(
        refused(&[file("bin", 0o644, b"x"), dir("bin", 0o755)]),
        Some(Bad::NotAscending)
    );
    // A file where a directory is needed.
    assert_eq!(
        refused(&[file("bin", 0o644, b"x"), file("bin/a", 0o644, b"y")]),
        Some(Bad::NoParent)
    );
    // An alias names a source with bytes of its own.
    assert_eq!(refused(&[alias("a", 0o644, 0)]), Some(Bad::BadAlias));
    assert_eq!(refused(&[alias("a", 0o644, 1)]), Some(Bad::BadAlias));
    assert_eq!(
        refused(&[dir("d", 0o755), alias("a", 0o644, 0)]),
        Some(Bad::BadAlias)
    );
    assert_eq!(
        refused(&[
            file("f", 0o644, b"x"),
            alias("a", 0o644, 0),
            alias("b", 0o644, 1)
        ]),
        Some(Bad::BadAlias)
    );
    // Too many entries; exactly the most is fine.
    let many = |n: usize| -> Vec<Source> {
        (0..n)
            .map(|i| file(&alloc::format!("f{i:04}"), 0o644, b""))
            .collect()
    };
    assert_eq!(
        refused(&many(ENTRIES_MAX as usize + 1)),
        Some(Bad::TooManyEntries)
    );
    let most = write(&many(ENTRIES_MAX as usize)).expect("the most entries");
    assert_eq!(
        Image::parse(&most).expect("it parses").entries().count(),
        ENTRIES_MAX as usize
    );
}

#[test]
fn truncations_never_panic() {
    let good = good();
    let table_len = Header::parse(good.first_chunk().unwrap())
        .unwrap()
        .table_len as usize;
    for len in 0..good.len().min(table_len + 64) {
        let result = Image::parse(&good[..len]);
        assert_eq!(result.is_ok(), len >= table_len, "{len} bytes");
    }
}

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Walks whatever `parse` accepted, as a reader would: nothing it hands out may lie outside
/// the image the header describes.
fn walk(bytes: &[u8]) -> bool {
    let Ok(image) = Image::parse(bytes) else {
        return false;
    };
    let header = image.header();
    let mut last: Option<&str> = None;
    for entry in image.entries() {
        assert!(last.is_none_or(|l| l.as_bytes() < entry.path.as_bytes()));
        last = Some(entry.path);
        assert!(!entry.path.is_empty() && entry.path.len() <= NAME_MAX);
        assert!(entry.offset.checked_add(entry.len).unwrap() <= header.total_len);
        assert!(entry.len == 0 || entry.offset >= header.table_len);
        assert_ne!(entry.file_id(), 0);
        assert_eq!(image.find(entry.path), Some(entry));
    }
    true
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0x5EED_5151);
    for _ in 0..10_000 {
        let len = rng.below(600);
        let mut bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        // Half of them get past the magic and the version.
        if len >= 12 && rng.below(2) == 0 {
            bytes[..8].copy_from_slice(&MAGIC);
            bytes[8..12].copy_from_slice(&VERSION.to_le_bytes());
        }
        let _ = walk(&bytes);
    }
}

#[test]
fn random_mutations_never_panic() {
    let good = good();
    let table_len = Header::parse(good.first_chunk().unwrap())
        .unwrap()
        .table_len as usize;
    let table = &good[..table_len];
    let mut rng = Rng(0x5EED_5152);
    let (mut ok, mut refused) = (0, 0);
    for _ in 0..10_000 {
        let mut bytes = table.to_vec();
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(bytes.len());
            match rng.below(4) {
                // A bit; a small number; a byte of anything; a large field.
                0 => bytes[at] ^= 1 << rng.below(8),
                1 => bytes[at] = rng.below(4) as u8,
                2 => bytes[at] = rng.next() as u8,
                _ => {
                    let at = at.min(bytes.len() - 8);
                    bytes[at..at + 8].copy_from_slice(&rng.next().to_le_bytes());
                }
            }
        }
        if walk(&bytes) {
            ok += 1;
        } else {
            refused += 1;
        }
    }
    // Both happen: a changed mode or name byte is still an image, most else is not.
    assert!(
        ok > 100 && refused > 1000,
        "{ok} accepted, {refused} refused"
    );
}

#[test]
fn every_refusal_has_its_own_name() {
    // `init` logs a refusal by its name (`system image: unusable (BadMagic)`).
    let all = [
        Bad::ShortHeader,
        Bad::BadMagic,
        Bad::BadVersion,
        Bad::TooManyEntries,
        Bad::TableTooShort,
        Bad::TablePastImage,
        Bad::TableTruncated,
        Bad::TotalNotPages,
        Bad::ImageTooLarge,
        Bad::NameOutside,
        Bad::NameEmpty,
        Bad::NameTooLong,
        Bad::NameNotUtf8,
        Bad::NameNul,
        Bad::NameEdgeSlash,
        Bad::NameEmptyPart,
        Bad::NameDot,
        Bad::NotAscending,
        Bad::NoParent,
        Bad::BadKind,
        Bad::DirectoryWithBytes,
        Bad::ReservedNotZero,
        Bad::BadMode,
        Bad::OffsetUnaligned,
        Bad::OffsetInTable,
        Bad::FilePastImage,
        Bad::Overlap,
        Bad::EmptyWithOffset,
        Bad::BadAlias,
    ];
    let names: Vec<String> = all.iter().map(|b| alloc::format!("{b:?}")).collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), all.len());
}
