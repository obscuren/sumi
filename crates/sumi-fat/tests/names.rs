//! Long names, short-name generation, collisions, renaming and removal.
mod support;

use sumi_fat::name::{self, change};
use sumi_fat::{Error, NameFault, Volume};
use support::*;

#[test]
fn long_names_at_entry_boundaries() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let names = [
        "a".repeat(12),
        "b".repeat(13),
        "c".repeat(14),
        "d".repeat(26),
        "e".repeat(27),
        "f".repeat(255),
        "😀".repeat(127),
        format!("x{}", "😀".repeat(6)),
        "日本語のファイル名.テキスト".to_string(),
        "  spaces inside  and leading".to_string(),
        "many.dots.in.a.name.tar.gz".to_string(),
        ".hidden".to_string(),
        "UPPER.TXT".to_string(),
        "lower.txt".to_string(),
        "MiXeD.TxT".to_string(),
        "a+b,c;d=e[f]".to_string(),
    ];
    for (i, n) in names.iter().enumerate() {
        let e = put(&mut vol, root, n, n.as_bytes(), 50);
        assert_eq!(&e.name, n);
        assert_eq!(e.has_long_name(), n != "UPPER.TXT", "{n}");
        let _ = i;
    }
    let shorts: Vec<String> = vol
        .list(root)
        .unwrap()
        .iter()
        .map(|e| e.short_name())
        .collect();
    assert!(shorts.contains(&"UPPER.TXT".to_string()));
    // Only the case differs: no numeric tail.
    assert!(shorts.contains(&"LOWER.TXT".to_string()));
    assert!(shorts.contains(&"MIXED.TXT".to_string()));
    assert!(shorts.contains(&"AAAAAA~1".to_string()));
    assert!(shorts.contains(&"HIDDEN~1".to_string()));
    assert!(shorts.contains(&"A_B_C_~1".to_string()));
    assert!(shorts.contains(&"MANYDO~1.GZ".to_string()));
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    for n in &names {
        assert_eq!(r.file(&format!("/{n}")).unwrap(), n.as_bytes(), "{n}");
    }
}

#[test]
fn names_differing_in_case_collide() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    put(&mut vol, root, "Report.txt", b"1", 1);
    for n in ["report.txt", "REPORT.TXT", "rEpOrT.TxT"] {
        assert_eq!(vol.create_file(root, n, t0()).err(), Some(Error::Exists));
        assert_eq!(vol.create_dir(root, n, t0()).err(), Some(Error::Exists));
    }
    // Unicode case too.
    put(&mut vol, root, "straße", b"2", 1);
    put(&mut vol, root, "Ärger", b"3", 1);
    assert_eq!(
        vol.create_file(root, "äRGER", t0()).err(),
        Some(Error::Exists)
    );
    let (_, r) = close_and_check(vol);
    r.assert_clean();
}

#[test]
fn a_long_name_may_not_take_an_existing_short_name() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let e = put(&mut vol, root, "Long file name.txt", b"1", 1);
    assert_eq!(e.short_name(), "LONGFI~1.TXT");
    assert_eq!(
        vol.create_file(root, "longfi~1.txt", t0()).err(),
        Some(Error::Exists)
    );
    assert_eq!(
        vol.lookup(root, "LONGFI~1.TXT").unwrap().unwrap().name,
        "Long file name.txt"
    );
    // A file named like the next tail pushes the generator past it.
    put(&mut vol, root, "LONGFI~2.TXT", b"2", 1);
    let e = put(&mut vol, root, "Long file name 2.txt", b"3", 1);
    assert_eq!(e.short_name(), "LONGFI~3.TXT");
    let (_, r) = close_and_check(vol);
    r.assert_clean();
}

#[test]
fn numeric_tails_grow_and_cut_the_basis() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let mut shorts = Vec::new();
    for i in 0..120 {
        let e = put(
            &mut vol,
            root,
            &format!("Quarterly report {i:03}.xlsx"),
            b"q",
            1,
        );
        shorts.push(e.short_name());
    }
    assert_eq!(shorts[0], "QUARTE~1.XLS");
    assert_eq!(shorts[8], "QUARTE~9.XLS");
    assert_eq!(shorts[9], "QUART~10.XLS");
    assert_eq!(shorts[99], "QUAR~100.XLS");
    let mut sorted = shorts.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), shorts.len());
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.tree.len(), 121);
}

#[test]
fn invalid_names_are_refused_with_their_reason() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let cases: [(&str, Error); 8] = [
        ("", Error::InvalidName(NameFault::Empty)),
        (".", Error::InvalidName(NameFault::Dot)),
        ("a/b", Error::InvalidName(NameFault::Character)),
        ("a\\b", Error::InvalidName(NameFault::Character)),
        ("tab\there", Error::InvalidName(NameFault::Character)),
        ("end.", Error::InvalidName(NameFault::Trailing)),
        ("PRN.log", Error::InvalidName(NameFault::Reserved)),
        ("", Error::InvalidName(NameFault::Empty)),
    ];
    for (n, want) in cases {
        assert_eq!(vol.create_file(root, n, t0()).err(), Some(want), "{n:?}");
        assert_eq!(vol.create_dir(root, n, t0()).err(), Some(want), "{n:?}");
    }
    assert_eq!(
        vol.create_file(root, &"z".repeat(256), t0()).err(),
        Some(Error::NameTooLong)
    );
    // Refusals wrote nothing (not even the dirty mark beyond the first change).
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.tree.len(), 1);
}

#[test]
fn mapped_names_are_always_valid_and_free_names_avoid_collisions() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let inputs: [&[u8]; 7] = [
        b"plain.txt",
        b"PLAIN.TXT",
        b"a:b*c?.txt",
        b"\xff\xfe.bin",
        b"trailing. ",
        b"nul",
        b"",
    ];
    let mut written = Vec::new();
    for raw in inputs {
        let m = name::map(raw);
        assert_eq!(name::validate(&m.name), Ok(()), "{raw:?}");
        let n = vol.free_name(root, &m.name).unwrap();
        put(&mut vol, root, &n, raw, 3);
        written.push((n, m.changes));
    }
    assert_eq!(written[0], ("plain.txt".into(), 0));
    assert_eq!(written[1], ("PLAIN (2).TXT".into(), 0));
    assert_eq!(written[2], ("a_b_c_.txt".into(), change::CHARACTER));
    assert_eq!(written[3].1, change::INVALID_UTF8);
    assert_eq!(written[4], ("trailing__".into(), change::TRAILING));
    assert_eq!(written[5], ("nul_".into(), change::RESERVED));
    assert_eq!(written[6], ("_".into(), change::EMPTY_OR_DOT));
    assert_eq!(vol.free_name(root, "plain.txt").unwrap(), "plain (3).txt");
    // A long name keeps 255 units with its number.
    let long = format!("{}.dat", "L".repeat(251));
    put(&mut vol, root, &long, b"", 1);
    let next = vol.free_name(root, &long).unwrap();
    assert_eq!(next.encode_utf16().count(), 255);
    assert!(next.ends_with(" (2).dat"));
    let (_, r) = close_and_check(vol);
    r.assert_clean();
}

#[test]
fn rename_moves_a_staging_file_to_its_final_name() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let data = pattern(4, 3000);
    put(&mut vol, root, "photo.jpg.partial-export", &data, 1000);
    put(&mut vol, root, "other", b"o", 1);
    vol.rename_file(root, "photo.jpg.partial-export", root, "Photo.jpg")
        .unwrap();
    assert!(
        vol.lookup(root, "photo.jpg.partial-export")
            .unwrap()
            .is_none()
    );
    assert_eq!(get(&mut vol, root, "Photo.jpg"), data);
    // To an existing name: refused, nothing changes.
    assert_eq!(
        vol.rename_file(root, "Photo.jpg", root, "OTHER"),
        Err(Error::Exists)
    );
    assert_eq!(
        vol.rename_file(root, "missing", root, "x"),
        Err(Error::NotFound)
    );
    // Case only, to itself.
    vol.rename_file(root, "Photo.jpg", root, "PHOTO.JPG")
        .unwrap();
    let e = vol.lookup(root, "photo.jpg").unwrap().unwrap();
    assert_eq!(e.name, "PHOTO.JPG");
    assert!(!e.has_long_name());
    // Into another directory.
    let d = vol.create_dir(root, "album", t0()).unwrap();
    vol.rename_file(root, "photo.jpg", d, "A rather long photo name.jpg")
        .unwrap();
    assert_eq!(get(&mut vol, d, "a rather long photo name.jpg"), data);
    assert_eq!(vol.rename_file(root, "album", root, "x"), Err(Error::IsDir));
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/album/A rather long photo name.jpg").unwrap(), data);
    assert_eq!(
        r.meta["/album/A rather long photo name.jpg"].wdate,
        r.meta["/other"].wdate
    );
}

#[test]
fn remove_and_abort_free_their_clusters() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let free0 = vol.info().free_clusters;
    put(&mut vol, root, "gone soon", &pattern(1, 5000), 512);
    assert_eq!(vol.info().free_clusters, free0 - 10);
    vol.remove_file(root, "GONE SOON").unwrap();
    assert_eq!(vol.info().free_clusters, free0);
    assert_eq!(vol.remove_file(root, "gone soon"), Err(Error::NotFound));
    let mut w = vol.create_file(root, "half", t0()).unwrap();
    vol.write(&mut w, &pattern(2, 2000)).unwrap();
    assert!(vol.info().free_clusters < free0);
    vol.abort(w).unwrap();
    assert_eq!(vol.info().free_clusters, free0);
    assert!(vol.lookup(root, "half").unwrap().is_none());
    let d = vol.create_dir(root, "dir", t0()).unwrap();
    let _ = d;
    assert_eq!(vol.remove_file(root, "dir"), Err(Error::IsDir));
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.tree.len(), 2);
}

#[test]
fn a_writer_whose_entry_vanished_is_stale() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let free0 = vol.info().free_clusters;
    let mut w = vol.create_file(root, "staged", t0()).unwrap();
    vol.write(&mut w, &pattern(3, 1500)).unwrap();
    vol.remove_file(root, "staged").unwrap();
    assert_eq!(vol.finish(w).err(), Some(Error::Stale));
    assert_eq!(vol.info().free_clusters, free0);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
}

#[test]
fn directories_grow_across_clusters_with_long_names_spanning_them() {
    // 512-byte clusters hold 16 slots; a 255-unit name takes 21.
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let d = vol.create_dir(root, "many", t0()).unwrap();
    let mut names = Vec::new();
    for i in 0..60 {
        let n = format!("{i:02}{}", "n".repeat(30 + (i * 37) % 220));
        put(&mut vol, d, &n, n.as_bytes(), 512);
        names.push(n);
    }
    // Remove some, so new names reuse deleted runs.
    for n in names.iter().step_by(3) {
        vol.remove_file(d, n).unwrap();
    }
    for i in 0..20 {
        let n = format!("re{i}");
        put(&mut vol, d, &n, n.as_bytes(), 512);
    }
    let (dev, r) = close_and_check(vol);
    r.assert_clean();
    for (i, n) in names.iter().enumerate() {
        let got = r.file(&format!("/many/{n}"));
        if i % 3 == 0 {
            assert!(got.is_none());
        } else {
            assert_eq!(got.unwrap(), n.as_bytes());
        }
    }
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    let d = vol.open_dir(root, "many").unwrap();
    assert_eq!(vol.list(d).unwrap().len(), 40 + 20);
}

#[test]
fn inspection_bounds_directory_indexes_including_cached_lookups() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let d = vol.create_dir(root, "docs", t0()).unwrap();
    let long = "x".repeat(255);
    put(&mut vol, d, &long, b"a", 8);
    put(&mut vol, d, "TWO.TXT", b"b", 8);
    put(&mut vol, d, "removed", b"x", 8);
    vol.remove_file(d, "removed").unwrap();
    assert_eq!(vol.list(d).unwrap().len(), 2);

    // Neither a cached directory nor an early match bypasses the limit.
    vol.limit_directory_entries(Some(1));
    assert_eq!(vol.lookup(d, &long).err(), Some(Error::DirectoryLimit));
    assert_eq!(vol.list(d).err(), Some(Error::DirectoryLimit));
    assert_eq!(
        vol.create_file(root, "new", t0()).err(),
        Some(Error::ReadOnly)
    );
    // Count the user-visible entries. Dots, deleted slots and the
    // twenty long-name slots are all excluded.
    vol.limit_directory_entries(Some(2));
    assert_eq!(vol.list(d).unwrap().len(), 2);
    assert!(vol.lookup(d, &long).unwrap().is_some());
    vol.limit_directory_entries(None);
    put(&mut vol, d, "third", b"c", 8);
    let (_, oracle) = close_and_check(vol);
    oracle.assert_clean();
    assert_eq!(oracle.file("/docs/third"), Some(b"c".to_vec()));
}

#[test]
fn a_directory_stops_at_the_fat_limit() {
    // 65 536 slots: with one slot per name (exact 8.3 names) and 2 for `.`/`..`, 65 534 names.
    let mut vol = fresh(SMALL * 3, 1);
    let root = vol.root();
    let d = vol.create_dir(root, "full", t0()).unwrap();
    for i in 0..65_534u32 {
        let w = vol.create_file(d, &format!("{i:X}"), t0()).unwrap();
        vol.finish(w).unwrap();
    }
    assert_eq!(
        vol.create_file(d, "ONEMORE", t0()).err(),
        Some(Error::DirectoryFull)
    );
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.tree.len(), 65_534 + 2);
}

#[test]
fn a_long_name_whose_checksum_does_not_match_is_not_used() {
    // A foreign entry: its long-name parts carry another short name's checksum, so readers
    // show the short name.
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let e = put(&mut vol, root, "Mismatched long name.txt", b"m", 1);
    assert_eq!(e.short_name(), "MISMAT~1.TXT");
    let mut dev = vol.close().unwrap();
    let l = mkfs::layout(&mkfs::Params::new(SMALL, 1));
    let root_off = l.first_data as usize * 512;
    // Two long-name entries, then the short entry.
    for slot in 0..2 {
        assert_eq!(dev.data[root_off + slot * 32 + 11], 0x0F);
        dev.data[root_off + slot * 32 + 13] ^= 0x5A;
    }
    let mut vol = Volume::open_read_only(dev).unwrap();
    let root = vol.root();
    let names: Vec<String> = vol
        .list(root)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["MISMAT~1.TXT"]);
    assert!(
        vol.lookup(root, "Mismatched long name.txt")
            .unwrap()
            .is_none()
    );
    assert_eq!(get(&mut vol, root, "mismat~1.txt"), b"m");
}

#[test]
fn a_stale_writer_cannot_touch_a_newer_entry_in_its_slot() {
    // Another name in the freed slot: the short names differ.
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let old = vol.create_file(root, "a.txt", t0()).unwrap();
    vol.remove_file(root, "a.txt").unwrap();
    let mut new = vol.create_file(root, "b.txt", t0()).unwrap();
    vol.abort(old).unwrap();
    vol.write(&mut new, b"newer").unwrap();
    vol.finish(new).unwrap();
    assert_eq!(get(&mut vol, root, "b.txt"), b"newer");
    let (_, r) = close_and_check(vol);
    r.assert_clean();

    // The same name again, so the same short name in the same slot: only the serial tells
    // the writers apart, for `abort` and for `finish`.
    for finish_old in [false, true] {
        let mut vol = fresh(SMALL, 1);
        let root = vol.root();
        let free0 = vol.info().free_clusters;
        let mut old = vol.create_file(root, "a.txt", t0()).unwrap();
        vol.write(&mut old, &pattern(1, 3000)).unwrap();
        vol.remove_file(root, "a.txt").unwrap();
        let mut new = vol.create_file(root, "a.txt", t0()).unwrap();
        if finish_old {
            assert_eq!(vol.finish(old).err(), Some(Error::Stale));
        } else {
            vol.abort(old).unwrap();
        }
        assert_eq!(vol.info().free_clusters, free0, "the old writer's clusters");
        vol.write(&mut new, b"newer").unwrap();
        vol.finish(new).unwrap();
        assert_eq!(get(&mut vol, root, "a.txt"), b"newer");
        let (_, r) = close_and_check(vol);
        r.assert_clean();
        assert_eq!(r.tree.len(), 2);
    }

    // An empty file renamed into the freed slot under the same name: same short name, no
    // clusters, size 0, and no writer of its own.
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let mut old = vol.create_file(root, "a.txt", t0()).unwrap();
    vol.write(&mut old, &pattern(2, 700)).unwrap();
    let e = vol.create_file(root, "e", t0()).unwrap();
    vol.finish(e).unwrap();
    vol.remove_file(root, "a.txt").unwrap();
    vol.rename_file(root, "e", root, "a.txt").unwrap();
    assert_eq!(vol.finish(old).err(), Some(Error::Stale));
    assert_eq!(get(&mut vol, root, "a.txt"), b"");
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.tree.len(), 2);
}

#[test]
fn map_gives_a_valid_name_for_any_bytes() {
    // A device name cut at 255 units: the `_` must not take it to 256.
    let mut s = b"con.".to_vec();
    s.extend(std::iter::repeat_n(b'a', 251));
    let m = name::map(&s);
    assert_eq!(name::validate(&m.name), Ok(()), "{:?}", m.name);
    assert_eq!(m.name.encode_utf16().count(), 255);
    assert!(m.name.starts_with("con_."), "{:?}", m.name);
    assert_eq!(m.changes, change::RESERVED | change::SHORTENED);
    // 255 units until the `_`; the second cut then ends in a space.
    let mut s = b"nul.".to_vec();
    s.extend(std::iter::repeat_n(b'b', 249));
    s.extend(b" c");
    let m = name::map(&s);
    assert_eq!(name::validate(&m.name), Ok(()), "{:?}", m.name);
    assert!(
        m.name.starts_with("nul_.") && m.name.ends_with("b_"),
        "{:?}",
        m.name
    );
    assert_eq!(
        m.changes,
        change::RESERVED | change::SHORTENED | change::TRAILING
    );

    // Generated: device stems, separators, long fillers, multi-unit characters, bad bytes.
    let stems: &[&[u8]] = &[
        b"con", b"CON", b"Prn", b"aux", b"nul", b"com1", b"COM9", b"lpt5", b"lPt1", b"com0",
        b"conx", b"", b".", b"..", b" ",
    ];
    let pieces: &[&[u8]] = &[
        b".",
        b" ",
        b"..",
        b". ",
        b"a",
        b"txt",
        b"\xC3\xA9",
        "日本".as_bytes(),
        "😀".as_bytes(),
        b"\xFF",
        b"\x01",
        b":",
        b"/",
        b"\\",
        b"*",
        b"\x7F",
    ];
    let mut rng = Rng::new(9);
    for i in 0..20_000 {
        let mut s = stems[rng.below(stems.len() as u64) as usize].to_vec();
        let parts = rng.below(8);
        for _ in 0..parts {
            s.extend_from_slice(pieces[rng.below(pieces.len() as u64) as usize]);
        }
        if rng.chance(1, 2) {
            let fill = b"a .x"[rng.below(4) as usize];
            s.extend(std::iter::repeat_n(fill, rng.below(300) as usize));
        }
        for _ in 0..rng.below(3) {
            s.extend_from_slice(pieces[rng.below(pieces.len() as u64) as usize]);
        }
        let m = name::map(&s);
        assert_eq!(
            name::validate(&m.name),
            Ok(()),
            "input {i}: {s:?} -> {:?}",
            m.name
        );
        assert_eq!(
            m.changes == 0,
            m.name.as_bytes() == s.as_slice(),
            "input {i}: {s:?}"
        );
    }
}
