//! The manifest codec, its digest, the pin and verification (increment 6M-1).

use super::*;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;

fn identity(arch: Arch) -> Identity {
    Identity {
        arch,
        label: "sumi 1a2b3c4 19 Dec 2026".into(),
    }
}

/// A small `sys`: two names of one program, a header deep in a folder, a data file.
fn sample(arch: Arch) -> Manifest {
    Manifest::new(
        identity(arch),
        vec![
            Entry::of("etc/image", 0o644, b"sumi system image 1\n"),
            Entry::of("bin/tcc", 0o755, b"\x7fELF tcc"),
            Entry::of("bin/cc", 0o755, b"\x7fELF tcc"),
            Entry::of("include/sys/types.h", 0o644, b"typedef int x;\n"),
            Entry::of("share/empty", 0o644, b""),
        ],
    )
    .unwrap()
}

/// xorshift64*: deterministic, so a failure names its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Offsets into `sample`'s encoding: the header's fields and the first entry's.
const VERSION_AT: usize = 8;
const ARCH_AT: usize = 10;
const RESERVED_AT: usize = 11;
const LABEL_LEN_AT: usize = 12;
const LABEL_AT: usize = 14;

fn count_at(m: &Manifest) -> usize {
    LABEL_AT + m.identity().label.len()
}

/// Replace the entries of `bytes` (a valid encoding) with `entries` written raw, in the given
/// order and without any check: the forms the builder never makes.
fn raw(m: &Manifest, entries: &[(&str, u16, u64)]) -> Vec<u8> {
    let mut out = m.encode()[..count_at(m)].to_vec();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (path, mode, size) in entries {
        out.extend_from_slice(&(path.len() as u16).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&mode.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&[7; 32]);
    }
    out
}

#[test]
fn round_trip() {
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let m = sample(arch);
        let bytes = m.encode();
        assert_eq!(Manifest::decode(&bytes), Ok(m.clone()));
        assert_eq!(Manifest::decode(&bytes).unwrap().encode(), bytes);
        assert_eq!(identify(&bytes), Ok(identity(arch)));
    }
}

#[test]
fn the_byte_form_is_fixed() {
    let m = Manifest::new(
        Identity {
            arch: Arch::Aarch64,
            label: "b".into(),
        },
        vec![Entry {
            path: "a".into(),
            mode: 0o755,
            size: 3,
            digest: [9; 32],
        }],
    )
    .unwrap();
    let mut want = b"SUMIINST".to_vec();
    want.extend_from_slice(&[1, 0, 2, 0, 1, 0, b'b', 1, 0, 0, 0, 1, 0, b'a']);
    want.extend_from_slice(&0o755u16.to_le_bytes());
    want.extend_from_slice(&3u64.to_le_bytes());
    want.extend_from_slice(&[9; 32]);
    assert_eq!(m.encode(), want);
}

#[test]
fn entries_are_sorted_by_path_bytes() {
    let m = sample(Arch::X86_64);
    let paths: Vec<&str> = m.entries().iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "bin/cc",
            "bin/tcc",
            "etc/image",
            "include/sys/types.h",
            "share/empty"
        ]
    );
    // Byte order, not component order: `a.b` sorts before `a/b`.
    let m = Manifest::new(
        identity(Arch::X86_64),
        vec![Entry::of("a/b", 0o644, b""), Entry::of("a.b", 0o644, b"")],
    )
    .unwrap();
    assert_eq!(m.entries()[0].path, "a.b");
    assert_eq!(m.entry("a/b").unwrap().path, "a/b");
    assert!(m.entry("a").is_none());
}

#[test]
fn input_order_does_not_change_the_digest() {
    let a = sample(Arch::X86_64);
    let mut entries = a.entries().to_vec();
    entries.reverse();
    let b = Manifest::new(identity(Arch::X86_64), entries).unwrap();
    assert_eq!(a.encode(), b.encode());
    assert_eq!(a.digest(), b.digest());
    assert_eq!(a.digest(), manifest_digest(&a.encode()));
}

#[test]
fn canonical_order_is_enforced() {
    let m = sample(Arch::X86_64);
    let bytes = raw(&m, &[("b", 0o644, 0), ("a", 0o644, 0)]);
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::OutOfOrder(1)));
    let bytes = raw(&m, &[("a", 0o644, 0), ("c", 0o644, 0), ("b", 0o644, 0)]);
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::OutOfOrder(2)));
    let bytes = raw(&m, &[("a", 0o644, 0), ("b", 0o644, 0)]);
    assert!(Manifest::decode(&bytes).is_ok());
}

#[test]
fn duplicate_paths_are_refused() {
    let m = sample(Arch::X86_64);
    let bytes = raw(&m, &[("a", 0o644, 0), ("a", 0o755, 1)]);
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::Duplicate(1)));
    let built = Manifest::new(
        identity(Arch::X86_64),
        vec![
            Entry::of("x", 0o644, b"1"),
            Entry::of("bin/a", 0o644, b"1"),
            Entry::of("bin/a", 0o755, b"2"),
        ],
    );
    assert_eq!(built, Err(ManifestError::Duplicate(1)));
}

#[test]
fn a_file_cannot_hold_files() {
    let m = sample(Arch::X86_64);
    for (entries, at) in [
        (
            &[("a", 0o644, 0), ("a.c", 0o644, 0), ("a/b", 0o644, 0)][..],
            0,
        ),
        (&[("a/b", 0o644, 0), ("a/b/c/d", 0o644, 0)][..], 0),
        (
            &[("x/y/z", 0o644, 0), ("z", 0o644, 0), ("z/q", 0o644, 0)][..],
            1,
        ),
        // Names that sort between `a` and `a/...` (`-` and `.` are below `/`).
        (
            &[
                ("a", 0o644, 0),
                ("a-b", 0o644, 0),
                ("a.c", 0o644, 0),
                ("a/b", 0o644, 0),
            ][..],
            0,
        ),
        // Unrelated entries before the holding file: the search must move right past them.
        (
            &[
                ("a", 0o644, 0),
                ("b", 0o644, 0),
                ("c", 0o644, 0),
                ("g", 0o644, 0),
                ("g/x", 0o644, 0),
            ][..],
            3,
        ),
        // The holding file comes after another folder's files.
        (
            &[
                ("a/b/c", 0o644, 0),
                ("a/b0", 0o644, 0),
                ("b", 0o644, 0),
                ("b/c", 0o644, 0),
            ][..],
            2,
        ),
    ] {
        assert_eq!(
            Manifest::decode(&raw(&m, entries)),
            Err(ManifestError::FileHoldsFiles(at)),
            "{entries:?}"
        );
    }
    // Siblings and shared folders are fine, as are names that only start like a folder.
    for good in [
        &[("a/b", 0o644, 0), ("a/c/d", 0o644, 0), ("ab", 0o644, 0)][..],
        &[
            ("a", 0o644, 0),
            ("a-b/c", 0o644, 0),
            ("a0", 0o644, 0),
            ("a0b/c", 0o644, 0),
        ][..],
        &[("a/b/c", 0o644, 0), ("a/bc", 0o644, 0), ("a/b0", 0o644, 0)][..],
    ] {
        let mut sorted = good.to_vec();
        sorted.sort_by(|x, y| x.0.as_bytes().cmp(y.0.as_bytes()));
        assert!(Manifest::decode(&raw(&m, &sorted)).is_ok(), "{good:?}");
    }
}

/// Deep paths in disjoint folders (each its own top folder, the most folders a manifest
/// can name) still check, and a file that holds files is found among them.
#[test]
fn many_deep_folders_check() {
    let deep = |i: usize| {
        let mut path = format!("{i:04x}");
        while path.len() + 2 <= PATH_MAX {
            path.push_str("/a");
        }
        path
    };
    let entries: Vec<Entry> = (0..3800).map(|i| Entry::of(&deep(i), 0o644, b"")).collect();
    let m = Manifest::new(identity(Arch::X86_64), entries.clone()).unwrap();
    assert_eq!(Manifest::decode(&m.encode()), Ok(m));
    let mut holding = entries;
    holding.push(Entry::of("0007/a/a", 0o644, b""));
    let at = {
        let mut paths: Vec<&str> = holding.iter().map(|e| e.path.as_str()).collect();
        paths.sort();
        paths.iter().position(|p| *p == "0007/a/a").unwrap()
    };
    assert_eq!(
        Manifest::new(identity(Arch::X86_64), holding),
        Err(ManifestError::FileHoldsFiles(at))
    );
}

#[test]
fn paths_follow_the_rules() {
    let m = sample(Arch::X86_64);
    let long_name = "n".repeat(NAME_MAX + 1);
    let long_path = ["d"; PATH_MAX / 2 + 1].join("/");
    for bad in [
        "",
        "/a",
        "a/",
        "a//b",
        ".",
        "..",
        "a/./b",
        "a/../b",
        ".versions",
        "a/.versions/b",
        "a\0b",
        "a\nb",
        "a\x7fb",
        "\u{e9}",
        long_name.as_str(),
        long_path.as_str(),
    ] {
        assert_eq!(
            Manifest::decode(&raw(&m, &[(bad, 0o644, 0)])),
            Err(ManifestError::BadPath(0)),
            "{bad:?}"
        );
        assert_eq!(
            Manifest::new(identity(Arch::X86_64), vec![Entry::of(bad, 0o644, b"")]),
            Err(ManifestError::BadPath(0)),
            "{bad:?}"
        );
    }
    let longest_name = "n".repeat(NAME_MAX);
    // Five components: three of the longest name, 254 bytes and one, with four slashes.
    let longest_path = format!("{0}/{0}/{0}/{1}/e", longest_name, "d".repeat(NAME_MAX - 1));
    assert_eq!(longest_path.len(), PATH_MAX);
    for good in [
        "a",
        "a b",
        "...",
        ".a",
        "a..",
        ".versionsx",
        "~/x",
        longest_name.as_str(),
        longest_path.as_str(),
    ] {
        assert!(
            Manifest::decode(&raw(&m, &[(good, 0o644, 0)])).is_ok(),
            "{good:?}"
        );
    }
}

#[test]
fn modes_are_permissions_only() {
    let m = sample(Arch::X86_64);
    assert!(Manifest::decode(&raw(&m, &[("a", 0o777, 0)])).is_ok());
    assert!(Manifest::decode(&raw(&m, &[("a", 0, 0)])).is_ok());
    for bad in [0o1000, 0o4755, 0o2755, 0xffff] {
        assert_eq!(
            Manifest::decode(&raw(&m, &[("a", 0o644, 0), ("b", bad, 0)])),
            Err(ManifestError::BadMode(1)),
            "{bad:o}"
        );
    }
}

#[test]
fn sizes_must_not_overflow() {
    let m = sample(Arch::X86_64);
    assert!(Manifest::decode(&raw(&m, &[("a", 0o644, u64::MAX)])).is_ok());
    assert_eq!(
        Manifest::decode(&raw(&m, &[("a", 0o644, u64::MAX), ("b", 0o644, 1)])),
        Err(ManifestError::TooLarge)
    );
    assert_eq!(sample(Arch::X86_64).total_size(), 20 + 8 + 8 + 15);
}

#[test]
fn the_header_is_strict() {
    let m = sample(Arch::X86_64);
    let good = m.encode();
    let with = |at: usize, b: u8| {
        let mut bytes = good.clone();
        bytes[at] = b;
        bytes
    };
    assert_eq!(
        Manifest::decode(&with(0, b'X')),
        Err(ManifestError::BadMagic)
    );
    assert_eq!(
        Manifest::decode(&with(7, b'X')),
        Err(ManifestError::BadMagic)
    );
    assert_eq!(
        Manifest::decode(&with(ARCH_AT, 0)),
        Err(ManifestError::BadArch(0))
    );
    assert_eq!(
        Manifest::decode(&with(ARCH_AT, 3)),
        Err(ManifestError::BadArch(3))
    );
    assert_eq!(
        Manifest::decode(&with(RESERVED_AT, 1)),
        Err(ManifestError::Reserved)
    );
    assert_eq!(
        Manifest::decode(&with(LABEL_AT, 0x1f)),
        Err(ManifestError::BadLabel)
    );
    assert_eq!(
        Manifest::decode(&with(LABEL_AT, 0x7f)),
        Err(ManifestError::BadLabel)
    );
    assert_eq!(
        identify(&with(LABEL_AT, 0x80)),
        Err(ManifestError::BadLabel)
    );
    // A label of length zero: the label bytes are read as the count.
    assert_eq!(
        Manifest::decode(&with(LABEL_LEN_AT, 0)),
        Err(ManifestError::BadLabel)
    );
    for label in ["", &"l".repeat(LABEL_MAX + 1), "tab\there"] {
        assert_eq!(
            Manifest::new(
                Identity {
                    arch: Arch::X86_64,
                    label: label.into()
                },
                vec![Entry::of("a", 0o644, b"")]
            ),
            Err(ManifestError::BadLabel),
            "{label:?}"
        );
    }
    let longest = Identity {
        arch: Arch::X86_64,
        label: "l".repeat(LABEL_MAX),
    };
    let m = Manifest::new(longest.clone(), vec![Entry::of("a", 0o644, b"")]).unwrap();
    assert_eq!(Manifest::decode(&m.encode()).unwrap().identity(), &longest);
}

#[test]
fn a_version_from_the_future_is_refused() {
    let good = sample(Arch::X86_64).encode();
    for version in [0u16, 2, 0xffff] {
        let mut bytes = good.clone();
        bytes[VERSION_AT..VERSION_AT + 2].copy_from_slice(&version.to_le_bytes());
        assert_eq!(
            Manifest::decode(&bytes),
            Err(ManifestError::Version(version))
        );
        assert_eq!(identify(&bytes), Err(ManifestError::Version(version)));
        // A future version may change everything after the version: nothing more is read.
        bytes.truncate(VERSION_AT + 2);
        assert_eq!(
            Manifest::decode(&bytes),
            Err(ManifestError::Version(version))
        );
    }
}

#[test]
fn truncation_is_refused_everywhere() {
    let good = sample(Arch::Aarch64).encode();
    for len in 0..good.len() {
        assert_eq!(
            Manifest::decode(&good[..len]),
            Err(ManifestError::Truncated),
            "at {len}"
        );
        assert!(verify_manifest(&good[..len], &sample(Arch::Aarch64).pin()).is_err());
    }
}

#[test]
fn trailing_bytes_are_refused() {
    let mut bytes = sample(Arch::X86_64).encode();
    bytes.push(0);
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::Trailing));
}

/// A path of exactly `len` bytes (1 to [`PATH_MAX`]) under its own top folder `z<k>`, in
/// components of at most [`NAME_MAX`] bytes.
fn filler(k: usize, len: usize) -> String {
    let mut path = format!("z{k}");
    path.truncate(len);
    while path.len() < len.min(NAME_MAX) {
        path.push('a');
    }
    while path.len() < len {
        let room = len - path.len() - 1;
        let mut take = room.min(NAME_MAX);
        if room - take == 1 {
            take -= 1;
        }
        path.push('/');
        path.extend(core::iter::repeat_n('b', take));
    }
    assert_eq!(path.len(), len);
    path
}

#[test]
fn counts_are_bounded() {
    let m = sample(Arch::X86_64);
    let at = count_at(&m);
    let mut bytes = m.encode()[..at].to_vec();
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::Empty));
    let mut bytes = m.encode()[..at].to_vec();
    bytes.extend_from_slice(&(MAX_ENTRIES as u32 + 1).to_le_bytes());
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::TooLarge));
    // A huge count with no entries behind it reserves nothing big and is truncated.
    let mut bytes = m.encode()[..at].to_vec();
    bytes.extend_from_slice(&(MAX_ENTRIES as u32).to_le_bytes());
    assert_eq!(Manifest::decode(&bytes), Err(ManifestError::Truncated));
    assert_eq!(
        Manifest::new(identity(Arch::X86_64), Vec::new()),
        Err(ManifestError::Empty)
    );
    let many: Vec<Entry> = (0..=MAX_ENTRIES)
        .map(|i| Entry::of(&format!("f{i}"), 0o644, b""))
        .collect();
    assert_eq!(
        Manifest::new(identity(Arch::X86_64), many[..MAX_ENTRIES].to_vec())
            .map(|m| m.entries().len()),
        Ok(MAX_ENTRIES)
    );
    assert_eq!(
        Manifest::new(identity(Arch::X86_64), many),
        Err(ManifestError::TooLarge)
    );
    // Long paths reach 4 MiB well before MAX_ENTRIES; fillers of chosen lengths then make
    // a manifest of exactly MAX_MANIFEST_BYTES, which `new` keeps, and one byte more, which
    // it refuses as `decode` would.
    let long = |i: usize| {
        let name = "y".repeat(NAME_MAX);
        format!("{i:05}{}/{name}/{name}/{name}", "x".repeat(NAME_MAX - 5))
    };
    let at_size = |total: usize| {
        let fixed = HEADER + identity(Arch::X86_64).label.len() + 4;
        let per = ENTRY_FIXED + long(0).len();
        // Leave at least one whole filler's room (a path of one byte or more).
        let count = (total - fixed - (ENTRY_FIXED + 1)) / per;
        let mut entries: Vec<Entry> = (0..count)
            .map(|i| Entry::of(&long(i), 0o644, b""))
            .collect();
        let mut left = total - fixed - count * per;
        let mut k = 0;
        while left > 0 {
            let len = if left - ENTRY_FIXED <= 1000 {
                left - ENTRY_FIXED
            } else {
                900
            };
            entries.push(Entry::of(&filler(k, len), 0o644, b""));
            left -= ENTRY_FIXED + len;
            k += 1;
        }
        entries
    };
    let exact = Manifest::new(identity(Arch::X86_64), at_size(MAX_MANIFEST_BYTES)).unwrap();
    let bytes = exact.encode();
    assert_eq!(bytes.len(), MAX_MANIFEST_BYTES);
    assert_eq!(exact.encoded_len(), bytes.len());
    assert_eq!(Manifest::decode(&bytes), Ok(exact));
    assert_eq!(
        Manifest::new(identity(Arch::X86_64), at_size(MAX_MANIFEST_BYTES + 1)),
        Err(ManifestError::TooLarge)
    );
    let huge = vec![0u8; MAX_MANIFEST_BYTES + 1];
    assert_eq!(Manifest::decode(&huge), Err(ManifestError::TooLarge));
    assert_eq!(identify(&huge), Err(ManifestError::TooLarge));
    assert_eq!(verify_manifest(&huge, &m.pin()), Err(VerifyError::TooLarge));
}

#[test]
fn verify_accepts_only_the_pinned_manifest() {
    let m = sample(Arch::X86_64);
    let pin = m.pin();
    assert_eq!(pin.arch, Arch::X86_64);
    assert_eq!(pin.digest, m.digest());
    assert_eq!(verify_manifest(&m.encode(), &pin), Ok(m.clone()));
    // Another build's manifest of the same architecture.
    let other = Manifest::new(
        Identity {
            arch: Arch::X86_64,
            label: "sumi other".into(),
        },
        m.entries().to_vec(),
    )
    .unwrap();
    assert_eq!(
        verify_manifest(&other.encode(), &pin),
        Err(VerifyError::DigestMismatch)
    );
    // A digest mismatch with the right digest of something else.
    let mut wrong = pin;
    wrong.digest[31] ^= 1;
    assert_eq!(
        verify_manifest(&m.encode(), &wrong),
        Err(VerifyError::DigestMismatch)
    );
    // Garbage is a mismatch, not a decoding error.
    assert_eq!(
        verify_manifest(b"not a manifest", &pin),
        Err(VerifyError::DigestMismatch)
    );
    assert_eq!(verify_manifest(b"", &pin), Err(VerifyError::DigestMismatch));
}

#[test]
fn verify_names_a_wrong_architecture() {
    let x86 = sample(Arch::X86_64);
    let arm = sample(Arch::Aarch64);
    assert_eq!(
        verify_manifest(&arm.encode(), &x86.pin()),
        Err(VerifyError::WrongArchitecture {
            found: Arch::Aarch64,
            expected: Arch::X86_64
        })
    );
    // The pin's digest but another architecture on its arch line.
    let lying = Pin {
        arch: Arch::Aarch64,
        digest: x86.digest(),
    };
    assert_eq!(
        verify_manifest(&x86.encode(), &lying),
        Err(VerifyError::WrongArchitecture {
            found: Arch::X86_64,
            expected: Arch::Aarch64
        })
    );
}

#[test]
fn a_pin_of_malformed_bytes_does_not_make_them_a_manifest() {
    let mut bytes = sample(Arch::X86_64).encode();
    bytes.push(0);
    let pin = Pin {
        arch: Arch::X86_64,
        digest: manifest_digest(&bytes),
    };
    assert_eq!(
        verify_manifest(&bytes, &pin),
        Err(VerifyError::Malformed(ManifestError::Trailing))
    );
}

#[test]
fn any_change_to_the_manifest_breaks_the_pin() {
    let m = sample(Arch::Aarch64);
    let pin = m.pin();
    let good = m.encode();
    for at in 0..good.len() {
        for bit in [0x01u8, 0x80] {
            let mut bytes = good.clone();
            bytes[at] ^= bit;
            let got = verify_manifest(&bytes, &pin);
            assert!(
                matches!(
                    got,
                    Err(VerifyError::DigestMismatch | VerifyError::WrongArchitecture { .. })
                ),
                "byte {at} bit {bit:#x}: {got:?}"
            );
        }
    }
}

#[test]
fn entry_tampering_is_caught() {
    let m = sample(Arch::X86_64);
    let e = m.entry("bin/tcc").unwrap();
    assert_eq!(verify_entry(e, b"\x7fELF tcc"), Ok(()));
    assert_eq!(
        verify_entry(e, b"\x7fELF tcd"),
        Err(EntryError::DigestMismatch)
    );
    assert_eq!(
        verify_entry(e, b"\x7fELF tc"),
        Err(EntryError::SizeMismatch {
            expected: 8,
            found: 7
        })
    );
    assert_eq!(
        verify_entry(e, b"\x7fELF tcc\0"),
        Err(EntryError::SizeMismatch {
            expected: 8,
            found: 9
        })
    );
    // Another entry's bytes.
    assert_eq!(
        verify_entry(e, b"sumi system image 1\n"),
        Err(EntryError::SizeMismatch {
            expected: 8,
            found: 20
        })
    );
    let empty = m.entry("share/empty").unwrap();
    assert_eq!(verify_entry(empty, b""), Ok(()));
    assert_eq!(
        verify_entry(empty, b"x"),
        Err(EntryError::SizeMismatch {
            expected: 0,
            found: 1
        })
    );
    // A tampered entry: same size, other digest.
    let mut forged = e.clone();
    forged.digest[0] ^= 1;
    assert_eq!(
        verify_entry(&forged, b"\x7fELF tcc"),
        Err(EntryError::DigestMismatch)
    );
}

#[test]
fn streamed_content_matches_whole_content() {
    let mut rng = Rng(0x6d31_0001);
    for _ in 0..50 {
        let len = rng.below(5000) as usize;
        let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let entry = Entry::of("f", 0o644, &data);
        let mut h = ContentHasher::default();
        let mut at = 0;
        while at < len {
            let n = (rng.below(700) as usize + 1).min(len - at);
            h.update(&data[at..at + n]);
            at += n;
        }
        assert_eq!(h.finish(), (len as u64, content_digest(&data)));
        assert_eq!(h.verify(&entry), Ok(()));
        h.update(b"more");
        assert!(h.verify(&entry).is_err());
    }
}

/// The context strings are part of the format (recovery spec, "Installation media"): a
/// change to either changes every pin, so each is pinned here by its own spelling.
#[test]
fn the_digest_contexts_are_fixed() {
    let bytes = sample(Arch::X86_64).encode();
    let keyed = |context: &str, data: &[u8]| {
        let mut h = blake3::Hasher::new_derive_key(context);
        h.update(data);
        *h.finalize().as_bytes()
    };
    assert_eq!(
        manifest_digest(&bytes),
        keyed("org.sumi.install.manifest.v1", &bytes)
    );
    assert_eq!(
        content_digest(&bytes),
        keyed("org.sumi.install.content.v1", &bytes)
    );
    assert_eq!(
        content_digest(b""),
        keyed("org.sumi.install.content.v1", b"")
    );
}

#[test]
fn manifest_and_content_digests_are_separate() {
    let bytes = sample(Arch::X86_64).encode();
    assert_ne!(manifest_digest(&bytes), content_digest(&bytes));
    assert_ne!(content_digest(b""), *blake3::hash(b"").as_bytes());
    assert_ne!(manifest_digest(b""), *blake3::hash(b"").as_bytes());
}

#[test]
fn pin_round_trip() {
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let pin = sample(arch).pin();
        let text = pin.encode();
        assert_eq!(Pin::decode(text.as_bytes()), Ok(pin));
        assert!(text.starts_with("sumi install pin 1\narch "));
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 3);
    }
    let pin = Pin {
        arch: Arch::Aarch64,
        digest: [0xab; 32],
    };
    assert_eq!(
        pin.encode(),
        format!(
            "sumi install pin 1\narch aarch64\nmanifest {}\n",
            "ab".repeat(32)
        )
    );
}

#[test]
fn pin_files_are_strict() {
    let good = sample(Arch::X86_64).pin().encode();
    let hex = good.lines().nth(2).unwrap()["manifest ".len()..].to_string();
    let cases: Vec<(String, PinError)> = vec![
        (String::new(), PinError::Malformed),
        (good.trim_end().to_string(), PinError::Malformed),
        (format!("{good}\n"), PinError::Malformed),
        (format!("{good}x"), PinError::Malformed),
        (good.replace("pin 1", "pin 2"), PinError::Version),
        (good.replace("pin 1", "pin 10"), PinError::Version),
        (good.replace("pin 1", "pin x"), PinError::Malformed),
        (good.replace("pin 1", "pin "), PinError::Malformed),
        (good.replace("x86_64", "riscv64"), PinError::BadArch),
        (good.replace("x86_64", "X86_64"), PinError::BadArch),
        (good.replace("arch ", "arch  "), PinError::BadArch),
        (good.replace("arch", "Arch"), PinError::Malformed),
        (good.replace(&hex, &hex.to_uppercase()), PinError::Malformed),
        (good.replace(&hex, &hex[1..]), PinError::Malformed),
        (good.replace(&hex, &format!("{hex}0")), PinError::Malformed),
        (
            good.replace(&hex, &format!("g{}", &hex[1..])),
            PinError::Malformed,
        ),
        (good.replace('\n', "\r\n"), PinError::Malformed),
        (good.replace("manifest ", "manifest\t"), PinError::Malformed),
    ];
    for (text, want) in cases {
        assert_eq!(Pin::decode(text.as_bytes()), Err(want), "{text:?}");
    }
    assert_eq!(Pin::decode(&[0xff, 0xfe]), Err(PinError::Malformed));
    // A digit only some hex alphabets have.
    let mut bytes = good.clone().into_bytes();
    let last = bytes.len() - 2;
    bytes[last] = b'A';
    assert_eq!(Pin::decode(&bytes), Err(PinError::Malformed));
}

#[test]
fn arch_names_and_bytes_round_trip() {
    for arch in [Arch::X86_64, Arch::Aarch64] {
        assert_eq!(Arch::from_byte(arch.byte()), Some(arch));
        assert_eq!(Arch::from_name(arch.name()), Some(arch));
    }
    assert_eq!(Arch::from_byte(0), None);
    assert_eq!(Arch::from_name("arm64"), None);
}

/// A random manifest of `rng`: up to 40 entries under a few folders.
fn random_manifest(rng: &mut Rng) -> Manifest {
    const NAMES: [&str; 8] = ["a", "b", "bin", "lib", "x.h", "..a", "z z", "~"];
    let mut entries: Vec<Entry> = Vec::new();
    let n = rng.below(40) + 1;
    while (entries.len() as u64) < n {
        let depth = rng.below(3) + 1;
        let mut parts = Vec::new();
        for _ in 0..depth {
            parts.push(NAMES[rng.below(NAMES.len() as u64) as usize]);
        }
        let path = parts.join("/");
        let clash = entries.iter().any(|e| {
            e.path == path
                || e.path.starts_with(&format!("{path}/"))
                || path.starts_with(&format!("{}/", e.path))
        });
        if clash {
            continue;
        }
        let len = rng.below(64) as usize;
        let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        entries.push(Entry::of(
            &path,
            (rng.below(u64::from(MODE_MAX) + 1)) as u16,
            &data,
        ));
    }
    let label: String = (0..rng.below(LABEL_MAX as u64) + 1)
        .map(|_| (0x20 + rng.below(0x5f) as u8) as char)
        .collect();
    let arch = if rng.below(2) == 0 {
        Arch::X86_64
    } else {
        Arch::Aarch64
    };
    Manifest::new(Identity { arch, label }, entries).unwrap()
}

/// Property-style: random manifests round-trip, their pins verify them, and random damage to
/// their bytes is either refused or decodes to bytes that re-encode identically (one byte
/// form), and never verifies against the original pin.
#[test]
fn random_manifests_and_random_damage() {
    let mut rng = Rng(0x6d31_5eed);
    for round in 0..300 {
        let m = random_manifest(&mut rng);
        let bytes = m.encode();
        assert_eq!(Manifest::decode(&bytes).as_ref(), Ok(&m), "round {round}");
        let pin = Pin::decode(m.pin().encode().as_bytes()).unwrap();
        assert_eq!(
            verify_manifest(&bytes, &pin).as_ref(),
            Ok(&m),
            "round {round}"
        );
        for _ in 0..20 {
            let mut bad = bytes.clone();
            match rng.below(4) {
                0 => {
                    let at = rng.below(bad.len() as u64) as usize;
                    bad[at] = rng.next() as u8;
                }
                1 => bad.truncate(rng.below(bad.len() as u64) as usize),
                2 => {
                    let at = rng.below(bad.len() as u64 + 1) as usize;
                    bad.insert(at, rng.next() as u8);
                }
                _ => {
                    let at = rng.below(bad.len() as u64) as usize;
                    bad.remove(at);
                }
            }
            if bad == bytes {
                continue;
            }
            if let Ok(decoded) = Manifest::decode(&bad) {
                assert_eq!(decoded.encode(), bad, "round {round}: not canonical");
            }
            assert!(verify_manifest(&bad, &pin).is_err(), "round {round}");
        }
    }
}
