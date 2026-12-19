//! Hostile volumes: cluster chains that loop or run into the root directory, and directories
//! and FATs full of random bytes. Every answer is a typed error or a result; nothing panics or
//! hangs.
mod support;

use sumi_fat::{Error, Volume};
use support::*;

const BPS: usize = 512;

fn layout() -> mkfs::Layout {
    mkfs::layout(&mkfs::Params::new(SMALL, 1))
}

/// Sets cluster `c`'s entry in both FATs of a [`SMALL`] image.
fn fat_put(img: &mut [u8], l: &mkfs::Layout, c: u32, v: u32) {
    for copy in 0..2u64 {
        let at = ((32 + copy * u64::from(l.fat_sectors)) as usize) * BPS + c as usize * 4;
        img[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// Byte offset of cluster `c` (one sector per cluster).
fn cluster(l: &mkfs::Layout, c: u32) -> usize {
    (l.first_data as usize + (c as usize - 2)) * BPS
}

/// A short entry at byte `at`.
fn short(img: &mut [u8], at: usize, n: &[u8; 11], attr: u8, c: u32, size: u32) {
    let e = &mut img[at..at + 32];
    e.fill(0);
    e[..11].copy_from_slice(n);
    e[11] = attr;
    e[20..22].copy_from_slice(&((c >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(c as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
}

#[test]
fn a_root_chain_that_loops_is_corrupt() {
    let l = layout();
    for links in [&[(2u32, 2u32)][..], &[(2, 3), (3, 2)]] {
        let mut img = mkfs::image(SMALL, 1);
        for &(c, v) in links {
            fat_put(&mut img, &l, c, v);
        }
        let mut vol = Volume::open(MemDevice::new(img)).unwrap();
        let root = vol.root();
        assert!(
            matches!(vol.list(root), Err(Error::Corrupt(_))),
            "{links:?}"
        );
        assert_eq!(vol.create_file(root, "a", t0()).err(), Some(Error::Failed));
    }
}

/// A root holding `LOOP.BIN` (clusters 10 and 11 linked to each other) and `CROSS.BIN`
/// (cluster 20, linked to cluster 2: the root's own).
fn looped() -> Vec<u8> {
    let l = layout();
    let mut img = mkfs::image(SMALL, 1);
    let root = cluster(&l, 2);
    short(&mut img, root, b"LOOP    BIN", 0x20, 10, 0xFFFF_FFFF);
    fat_put(&mut img, &l, 10, 11);
    fat_put(&mut img, &l, 11, 10);
    short(&mut img, root + 32, b"CROSS   BIN", 0x20, 20, 1024);
    fat_put(&mut img, &l, 20, 2);
    img
}

#[test]
fn a_file_chain_that_loops_is_read_within_its_size_and_refused_when_freed() {
    let mut d = MemDevice::new(looped());
    let free0 = Volume::open_read_only(&mut d).unwrap().info().free_clusters;
    {
        let mut vol = Volume::open(&mut d).unwrap();
        let root = vol.root();
        let e = vol.lookup(root, "LOOP.BIN").unwrap().unwrap();
        let mut r = vol.open_reader(&e).unwrap();
        // The size bounds the read (a looping chain is not detected while reading).
        let mut buf = vec![0u8; 64 << 10];
        for _ in 0..4 {
            assert_eq!(vol.read(&mut r, &mut buf), Ok(buf.len()));
        }
        assert!(matches!(
            vol.remove_file(root, "LOOP.BIN"),
            Err(Error::Corrupt(_))
        ));
        assert_eq!(vol.info().free_clusters, free0);
        assert_eq!(vol.create_file(root, "b", t0()).err(), Some(Error::Failed));
    }
    // Nothing was freed: the loop was refused before the FAT changed.
    let mut vol = Volume::open_read_only(&mut d).unwrap();
    assert_eq!(vol.info().free_clusters, free0);
    let root = vol.root();
    assert!(vol.lookup(root, "CROSS.BIN").unwrap().is_some());
}

#[test]
fn freeing_a_chain_that_reaches_the_root_is_refused_with_nothing_freed() {
    let mut d = MemDevice::new(looped());
    let free0 = Volume::open_read_only(&mut d).unwrap().info().free_clusters;
    {
        let mut vol = Volume::open(&mut d).unwrap();
        let root = vol.root();
        assert!(matches!(
            vol.remove_file(root, "CROSS.BIN"),
            Err(Error::Corrupt(_))
        ));
        assert_eq!(vol.info().free_clusters, free0);
        assert_eq!(vol.create_file(root, "b", t0()).err(), Some(Error::Failed));
        assert_eq!(vol.flush(), Err(Error::Failed));
    }
    // The root's cluster (and cluster 20) are still allocated; the root still lists.
    let r = check(&d);
    assert!(r.problems.contains(&Problem::Dirty), "{:?}", r.problems);
    let mut vol = Volume::open_read_only(&mut d).unwrap();
    assert_eq!(vol.info().free_clusters, free0);
    let root = vol.root();
    let names: Vec<_> = vol
        .list(root)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["LOOP.BIN"]);
}

/// Both copies of the FAT of a [`SMALL`] image, without entry 1 (the dirty and hard-error
/// bits, which the first change sets).
fn fats_without_entry_1(img: &[u8], l: &mkfs::Layout) -> Vec<u8> {
    let mut out = Vec::new();
    for copy in 0..2u64 {
        let start = ((32 + copy * u64::from(l.fat_sectors)) as usize) * BPS;
        let end = start + l.fat_sectors as usize * BPS;
        out.extend_from_slice(&img[start..start + 4]);
        out.extend_from_slice(&img[start + 8..end]);
    }
    out
}

#[test]
fn freeing_a_broken_chain_is_corrupt_and_frees_nothing() {
    // `BROKEN.BIN` runs 30 -> 31 -> 32, and 32 links to cluster 33, which is free.
    // `HOLE.BIN` starts at cluster 40, which is itself free.
    let l = layout();
    let mut img = mkfs::image(SMALL, 1);
    let root = cluster(&l, 2);
    short(&mut img, root, b"BROKEN  BIN", 0x20, 30, 1500);
    fat_put(&mut img, &l, 30, 31);
    fat_put(&mut img, &l, 31, 32);
    fat_put(&mut img, &l, 32, 33);
    short(&mut img, root + 32, b"HOLE    BIN", 0x20, 40, 100);
    for name in ["BROKEN.BIN", "HOLE.BIN"] {
        let mut d = MemDevice::new(img.clone());
        let free0 = Volume::open_read_only(&mut d).unwrap().info().free_clusters;
        {
            let mut vol = Volume::open(&mut d).unwrap();
            let root = vol.root();
            assert!(
                matches!(vol.remove_file(root, name), Err(Error::Corrupt(_))),
                "{name}"
            );
            assert_eq!(vol.info().free_clusters, free0, "{name}");
            assert_eq!(vol.create_file(root, "b", t0()).err(), Some(Error::Failed));
        }
        // Not one FAT entry changed in either copy; only the dirty mark was written.
        assert!(
            fats_without_entry_1(&d.data, &l) == fats_without_entry_1(&img, &l),
            "{name}: the FAT changed"
        );
        let r = check(&d);
        assert!(r.problems.contains(&Problem::Dirty), "{:?}", r.problems);
        assert_eq!(
            Volume::open_read_only(&mut d).unwrap().info().free_clusters,
            free0
        );
    }
}

/// A short, seeded run of random directory slots and random FAT entries, then every kind of
/// call on what opens: typed errors, no panic, no hang.
#[test]
fn random_directories_and_fats_give_typed_errors() {
    let l = layout();
    let base = mkfs::image(SMALL, 1);
    let mut rng = Rng::new(83);
    let mut opened = 0;
    for round in 0..150 {
        let mut img = base.clone();
        let root = cluster(&l, 2);
        for s in 0..16 {
            let at = root + s * 32;
            for b in &mut img[at..at + 32] {
                *b = rng.next() as u8;
            }
            match rng.below(5) {
                0 => img[at + 11] = 0x0F,
                1 => img[at + 11] = 0x10,
                2 => img[at] = 0xE5,
                3 => img[at + 11] = 0x20,
                _ => {}
            }
            if rng.chance(1, 3) {
                img[at] = 0x40 | (rng.below(21) as u8);
            }
        }
        for c in 3..40 {
            if rng.chance(1, 2) {
                let v = match rng.below(4) {
                    0 => rng.next() as u32,
                    1 => 3 + rng.below(40) as u32,
                    2 => 0x0FFF_FFFF,
                    _ => 0,
                };
                fat_put(&mut img, &l, c, v);
            }
        }
        let Ok(mut vol) = Volume::open(MemDevice::new(img)) else {
            continue;
        };
        opened += 1;
        let root = vol.root();
        let entries = vol.list(root).unwrap_or_default();
        for e in entries.iter().take(4) {
            if e.is_dir() {
                if let Ok(d) = vol.open_dir(root, &e.name) {
                    let _ = vol.list(d);
                    if let Ok(w) = vol.create_file(d, "x.txt", t0()) {
                        let _ = vol.finish(w);
                    }
                }
            } else if let Ok(mut r) = vol.open_reader(e) {
                let mut b = vec![0u8; 8192];
                for _ in 0..4 {
                    if !matches!(vol.read(&mut r, &mut b), Ok(n) if n > 0) {
                        break;
                    }
                }
            }
            let _ = vol.remove_file(root, &e.name);
            let _ = vol.rename_file(root, &e.name, root, "renamed name.txt");
        }
        for k in 0..3 {
            let n = format!("Some Long Name {round} {k}.txt");
            if let Ok(mut w) = vol.create_file(root, &n, t0()) {
                let _ = vol.write(&mut w, &[1u8; 700]);
                let _ = vol.finish(w);
            }
        }
        let _ = vol.free_name(root, "renamed name.txt");
        // Most of these volumes failed on some chain; a close says so, or closes.
        assert!(matches!(vol.close().err(), None | Some(Error::Failed)));
    }
    assert!(opened > 100, "{opened}");
}
