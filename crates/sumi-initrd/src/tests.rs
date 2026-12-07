//! Host tests of the ustar reader and writer: round trips, every truncation and bad field,
//! the archive length, and random bytes and mutations that must not panic.

use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use super::*;

/// An entry as the tests compare it: its path, kind and data.
type Owned = (String, EntryKind, Vec<u8>);

/// The archive the round-trip tests use: directories, and files whose paths are 1, 99, 100
/// and 200 bytes long (the last split into prefix and name).
fn sample() -> (Vec<u8>, Vec<Owned>) {
    let long = format!("{}/{}", "d".repeat(99), "n".repeat(100));
    assert_eq!(long.len(), 200);
    let expected: Vec<Owned> = vec![
        ("bin".into(), EntryKind::Dir, vec![]),
        ("a".into(), EntryKind::File, b"one".to_vec()),
        ("b".repeat(99), EntryKind::File, vec![7u8; 512]),
        (
            "c".repeat(100),
            EntryKind::File,
            (0..1000u32).map(|i| i as u8).collect(),
        ),
        ("etc".into(), EntryKind::Dir, vec![]),
        (long, EntryKind::File, vec![]),
        (
            "etc/services.conf".into(),
            EntryKind::File,
            b"# empty\n".to_vec(),
        ),
    ];
    let mut w = Writer::new();
    for (path, kind, data) in &expected {
        match kind {
            EntryKind::Dir => w.add_dir(path).expect("dir"),
            EntryKind::File => w.add_file(path, data).expect("file"),
        }
    }
    (w.finish(), expected)
}

/// Every entry of `bytes`, `Ok` or the error it stopped at; checks the walk is bounded.
fn walk(bytes: &[u8]) -> Vec<Result<Owned, InitrdError>> {
    let out: Vec<_> = Archive::new(bytes)
        .entries()
        .map(|e| e.map(|e| (String::from(e.path()), e.kind, e.data.to_vec())))
        .collect();
    assert!(
        out.len() <= bytes.len() / BLOCK + 1,
        "{} entries from {} bytes",
        out.len(),
        bytes.len()
    );
    // At most one error, and only as the last item.
    if let Some(at) = out.iter().position(Result::is_err) {
        assert_eq!(at, out.len() - 1, "an error ends the walk");
    }
    out
}

#[test]
fn round_trip() {
    let (bytes, expected) = sample();
    assert_eq!(bytes.len() % BLOCK, 0);
    let got: Vec<_> = walk(&bytes).into_iter().map(Result::unwrap).collect();
    assert_eq!(got, expected);
}

#[test]
fn find_hits_and_misses() {
    let (bytes, expected) = sample();
    let archive = Archive::new(&bytes);
    for (path, kind, data) in &expected {
        match kind {
            EntryKind::File => assert_eq!(archive.find(path), Some(&data[..]), "{path}"),
            EntryKind::Dir => assert_eq!(archive.find(path), None, "a directory: {path}"),
        }
    }
    for miss in [
        "",
        "b",
        "bin/",
        "etc/services",
        "etc/services.conf/",
        "/a",
        "aa",
    ] {
        assert_eq!(archive.find(miss), None, "{miss:?}");
    }
}

#[test]
fn empty_archive() {
    let bytes = Writer::new().finish();
    assert_eq!(bytes.len(), 2 * BLOCK);
    assert!(walk(&bytes).is_empty());
    assert!(walk(&[]).is_empty());
}

#[test]
fn wrong_checksum_is_an_error() {
    let (mut bytes, _) = sample();
    // The second entry's name: its header no longer sums to its checksum.
    bytes[BLOCK] ^= 1;
    let got = walk(&bytes);
    assert_eq!(got.len(), 2);
    assert!(got[0].is_ok());
    assert_eq!(got[1], Err(InitrdError::BadChecksum));
    assert_eq!(Archive::new(&bytes).find("a"), None);
}

/// Writes `size` (11 octal digits) into the header at `at` and fixes its checksum.
fn set_size(bytes: &mut [u8], at: usize, size: u64) {
    let field = format!("{size:011o}\0");
    bytes[at + 124..at + 136].copy_from_slice(field.as_bytes());
    fix_checksum(&mut bytes[at..at + BLOCK]);
}

fn fix_checksum(header: &mut [u8]) {
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

#[test]
fn size_past_the_end_is_an_error() {
    let mut w = Writer::new();
    w.add_file("f", b"data").unwrap();
    let mut bytes = w.finish();
    set_size(&mut bytes, 0, 4 * BLOCK as u64);
    assert_eq!(walk(&bytes), vec![Err(InitrdError::Truncated)]);
    set_size(&mut bytes, 0, 0o77_777_777_777);
    assert_eq!(walk(&bytes), vec![Err(InitrdError::Truncated)]);
    // The whole archive, data and the end blocks, is still in bounds.
    set_size(&mut bytes, 0, BLOCK as u64);
    assert!(walk(&bytes)[0].is_ok());
}

#[test]
fn bad_fields_are_errors() {
    let mut w = Writer::new();
    w.add_file("f", b"data").unwrap();
    let good = w.finish();
    for (at, byte) in [(124, b'8'), (125, b'x'), (257, b'X')] {
        let mut bytes = good.clone();
        bytes[at] = byte;
        fix_checksum(&mut bytes[..BLOCK]);
        assert_eq!(walk(&bytes), vec![Err(InitrdError::BadHeader)], "byte {at}");
    }
    // An empty size field.
    let mut bytes = good.clone();
    bytes[124..136].fill(0);
    fix_checksum(&mut bytes[..BLOCK]);
    assert_eq!(walk(&bytes), vec![Err(InitrdError::BadHeader)]);
    // A name that is not UTF-8, and an empty one.
    for name in [&[0xffu8, 0xfe][..], &[0][..]] {
        let mut bytes = good.clone();
        bytes[..2].fill(0);
        bytes[..name.len()].copy_from_slice(name);
        fix_checksum(&mut bytes[..BLOCK]);
        assert_eq!(walk(&bytes), vec![Err(InitrdError::BadPath)], "{name:?}");
    }
}

#[test]
fn octal_fields_allow_spaces_and_nul() {
    assert_eq!(octal(b"   17 \0\0"), Some(15));
    assert_eq!(octal(b"00000000017\0"), Some(15));
    assert_eq!(octal(b"0000000001 7"), Some(1), "a space ends the number");
    assert_eq!(octal(b"        "), None);
    assert_eq!(octal(b"1x"), None);
    assert_eq!(
        octal(b"\x80\0\0\0\0\0\0\x01"),
        None,
        "base-256 is not supported"
    );
    assert_eq!(octal(b"7777777777777777777777"), None, "overflow");
}

#[test]
fn other_entry_types_are_skipped() {
    let mut w = Writer::new();
    w.add_file("first", b"1").unwrap();
    w.add_file("link", b"symlink target!").unwrap();
    w.add_file("last", b"2").unwrap();
    let mut bytes = w.finish();
    // Make the second entry a symbolic link (type '2'), keeping its data blocks.
    bytes[2 * BLOCK + 156] = b'2';
    fix_checksum(&mut bytes[2 * BLOCK..3 * BLOCK]);
    let paths: Vec<_> = walk(&bytes).into_iter().map(|e| e.unwrap().0).collect();
    assert_eq!(paths, ["first", "last"]);
    assert_eq!(Archive::new(&bytes).find("last"), Some(&b"2"[..]));
    assert_eq!(Archive::new(&bytes).find("link"), None);
}

#[test]
fn a_lone_zero_block_before_more_headers_is_an_error() {
    let mut w = Writer::new();
    w.add_file("f", b"x").unwrap();
    let file = w.finish();
    let mut bytes = vec![0u8; BLOCK];
    bytes.extend_from_slice(&file);
    assert_eq!(walk(&bytes), vec![Err(InitrdError::BadEnd)]);
    // One zero block at the very end is a (short) end.
    let mut bytes = file[..2 * BLOCK].to_vec();
    bytes.extend_from_slice(&[0u8; BLOCK]);
    assert_eq!(walk(&bytes).len(), 1);
}

#[test]
fn every_truncation_is_bounded_and_a_prefix() {
    let (bytes, expected) = sample();
    for len in 0..=bytes.len() {
        let got = walk(&bytes[..len]);
        for (i, entry) in got.iter().enumerate() {
            match entry {
                Ok(e) => assert_eq!(e, &expected[i], "truncated to {len}"),
                Err(e) => assert_eq!(*e, InitrdError::Truncated, "truncated to {len}"),
            }
        }
        // Cut inside a header or the data of an entry: that entry is an error, not a
        // shorter file.
        if len < bytes.len() - 2 * BLOCK && len % BLOCK != 0 {
            assert!(got.last().is_some_and(Result::is_err), "truncated to {len}");
        }
    }
}

/// [`archive_len`] over `bytes`, as `mizu` reads its ramdisk object (block by block).
fn len_of(bytes: &[u8], limit: usize) -> Result<usize, InitrdError> {
    archive_len(
        |at, block| match bytes.get(at..at + BLOCK) {
            Some(b) => {
                block.copy_from_slice(b);
                true
            }
            None => false,
        },
        limit,
    )
}

#[test]
fn archive_len_is_the_writers_length() {
    let (bytes, _) = sample();
    assert_eq!(len_of(&bytes, usize::MAX), Ok(bytes.len()));
    // Padding after the end (a ramdisk object rounded up to pages) is not counted.
    let mut padded = bytes.clone();
    padded.resize(bytes.len().next_multiple_of(4096) + 4096, 0);
    assert_eq!(len_of(&padded, usize::MAX), Ok(bytes.len()));
    let empty = Writer::new().finish();
    assert_eq!(len_of(&empty, usize::MAX), Ok(2 * BLOCK));
}

#[test]
fn archive_len_refuses_what_entries_refuses() {
    let (bytes, _) = sample();
    // Cut anywhere before the second zero block: never a length.
    for cut in (0..bytes.len()).step_by(BLOCK) {
        assert_eq!(
            len_of(&bytes[..cut], usize::MAX),
            Err(InitrdError::Truncated),
            "cut at {cut}"
        );
    }
    // The limit is never read past.
    assert_eq!(len_of(&bytes, bytes.len() - 1), Err(InitrdError::Truncated));
    assert_eq!(len_of(&bytes, bytes.len()), Ok(bytes.len()));
    let mut bad = bytes.clone();
    bad[0] ^= 1;
    assert_eq!(len_of(&bad, usize::MAX), Err(InitrdError::BadChecksum));
    // A size running past the end.
    let mut big = bytes.clone();
    set_size(&mut big, 0, 1 << 30);
    assert_eq!(len_of(&big, usize::MAX), Err(InitrdError::Truncated));
    // A lone zero block followed by a header.
    let mut lone = vec![0u8; BLOCK];
    lone.extend_from_slice(&bytes);
    assert_eq!(len_of(&lone, usize::MAX), Err(InitrdError::BadEnd));
}

#[test]
fn archive_len_of_random_bytes_is_bounded() {
    let mut rng = Rng(0x5eed_1e57);
    for _ in 0..2000 {
        let len = rng.below(8 * BLOCK);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let mut reads = 0;
        let result = archive_len(
            |at, block| {
                reads += 1;
                match bytes.get(at..at + BLOCK) {
                    Some(b) => {
                        block.copy_from_slice(b);
                        true
                    }
                    None => false,
                }
            },
            usize::MAX,
        );
        assert!(reads <= len / BLOCK + 2, "{reads} reads of {len} bytes");
        if let Ok(n) = result {
            assert!(n <= len);
        }
    }
}

#[test]
fn writer_refuses_bad_paths() {
    let mut w = Writer::new();
    let too_long = format!("{}/{}", "d".repeat(155), "n".repeat(100));
    assert_eq!(too_long.len(), 256);
    for path in [
        String::new(),
        "x".repeat(101),
        format!("{}/{}", "d".repeat(156), "n".repeat(10)),
        format!("{}/{}", "d".repeat(10), "n".repeat(101)),
        too_long,
        "trailing/".into(),
        "nul\0".into(),
    ] {
        assert_eq!(
            w.add_file(&path, b""),
            Err(InitrdError::BadPath),
            "{path:?}"
        );
        assert_eq!(w.add_dir(&path), Err(InitrdError::BadPath), "{path:?}");
    }
    // 255 bytes split at the last slash that leaves a short enough name.
    let longest = format!("{}/{}/{}", "d".repeat(100), "e".repeat(54), "n".repeat(99));
    assert_eq!(longest.len(), 255);
    w.add_file(&longest, b"ok").unwrap();
    // The directory's stored name ends in '/', which must fit too.
    w.add_dir(&format!("{}/{}", "d".repeat(150), "e".repeat(98)))
        .unwrap();
    let bytes = w.finish();
    assert_eq!(Archive::new(&bytes).find(&longest), Some(&b"ok"[..]));
    assert_eq!(walk(&bytes).len(), 2);
}

#[test]
fn writer_sets_ustar_fields() {
    let mut w = Writer::new();
    w.add_dir("bin").unwrap();
    w.add_file("bin/x", &[1; 600]).unwrap();
    let bytes = w.finish();
    assert_eq!(bytes.len(), BLOCK + BLOCK + 2 * BLOCK + 2 * BLOCK);
    let (dir, file) = (&bytes[..BLOCK], &bytes[BLOCK..2 * BLOCK]);
    assert_eq!(&dir[..4], b"bin/");
    assert_eq!(dir[156], b'5');
    assert_eq!(&dir[100..108], b"0000755\0");
    assert_eq!(&file[..6], b"bin/x\0");
    assert_eq!(file[156], b'0');
    assert_eq!(&file[100..108], b"0000644\0");
    assert_eq!(&file[124..136], b"00000001130\0");
    assert_eq!(&file[257..265], b"ustar\x0000");
    assert!(bytes[2 * BLOCK + 600..].iter().all(|&b| b == 0));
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

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0x5EED_1A17);
    for _ in 0..10_000 {
        let len = rng.below(4 * BLOCK);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = walk(&bytes);
        let _ = Archive::new(&bytes).find("bin/mizu");
    }
}

#[test]
fn random_mutations_never_panic() {
    let (good, _) = sample();
    let mut rng = Rng(0x5EED_1A18);
    let (mut ok, mut failed) = (0, 0);
    for _ in 0..10_000 {
        let mut bytes = good.clone();
        let headers: Vec<usize> = (0..bytes.len() / BLOCK).map(|b| b * BLOCK).collect();
        for _ in 0..1 + rng.below(6) {
            // Mostly inside headers' fields: name, size, checksum, type, magic, prefix.
            let header = headers[rng.below(headers.len())];
            let at = match rng.below(4) {
                0 => header + [0, 99, 124, 130, 135, 148, 156, 257, 345, 499][rng.below(10)],
                1 => header + rng.below(BLOCK),
                _ => rng.below(bytes.len()),
            };
            bytes[at] = match rng.below(3) {
                0 => b'0' + rng.below(10) as u8,
                1 => 0,
                _ => rng.next() as u8,
            };
        }
        // Half the time with the checksums made right, so the walk gets past them.
        if rng.below(2) == 0 {
            for &h in &headers {
                if bytes[h..h + BLOCK].iter().any(|&b| b != 0) {
                    fix_checksum(&mut bytes[h..h + BLOCK]);
                }
            }
        }
        let len = if rng.below(4) == 0 {
            rng.below(bytes.len() + 1)
        } else {
            bytes.len()
        };
        let got = walk(&bytes[..len]);
        if got.iter().all(Result::is_ok) {
            ok += 1;
        } else if got.len() > 1 {
            failed += 1;
        }
        let _ = Archive::new(&bytes[..len]).find("etc/services.conf");
    }
    // The fuzzing reached past the first header both to good archives and to errors.
    assert!(ok > 100 && failed > 100, "ok {ok}, failed {failed}");
}
