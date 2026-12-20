//! Files and directories written, closed, checked by the oracle and read back.
mod support;

use sumi_fat::{CheckReason, Error, FileTimes, Timestamp, Volume};
use support::*;

#[test]
fn a_fresh_volume_is_clean_and_opening_it_writes_nothing() {
    let img = mkfs::image(SMALL, 1);
    check(&MemDevice::new(img.clone())).assert_clean();
    let vol = Volume::open(MemDevice::new(img.clone())).unwrap();
    let info = vol.info();
    assert_eq!(info.cluster_bytes, 512);
    assert_eq!(info.free_clusters, info.clusters - 1);
    assert_eq!(info.volume_id, 0x1234_5678);
    assert_eq!(&info.label, b"SUMI EXPORT");
    let dev = vol.close().unwrap();
    assert_eq!(dev.writes, 0);
    assert_eq!(dev.data, img);
}

#[test]
fn files_of_every_edge_size_round_trip() {
    for spc in [1u8, 2] {
        let mut vol = fresh(SMALL * u64::from(spc), spc);
        let cb = vol.info().cluster_bytes as usize;
        let root = vol.root();
        let sizes = [0, 1, 511, 512, 513, cb - 1, cb, cb + 1, 3 * cb + 7, 70_000];
        for (i, &n) in sizes.iter().enumerate() {
            for chunk in [1usize, 100, 4096, usize::MAX] {
                if chunk == 1 && n > 4000 {
                    continue;
                }
                let name = format!("file {i} chunk {chunk}.bin");
                let data = pattern(i as u64 * 31 + chunk.min(1 << 20) as u64, n);
                let e = put(&mut vol, root, &name, &data, chunk);
                assert_eq!(e.len(), n as u64);
                assert_eq!(e.name, name);
                assert_eq!(get(&mut vol, root, &name), data);
            }
        }
        let free_before_close = vol.info().free_clusters;
        let (dev, r) = close_and_check(vol);
        r.assert_clean();
        assert_eq!(r.free, free_before_close);
        for (i, &n) in sizes.iter().enumerate() {
            let data = pattern(i as u64 * 31 + 100, n);
            assert_eq!(r.file(&format!("/file {i} chunk 100.bin")).unwrap(), data);
        }
        // Reopened, the writer reads the same bytes.
        let mut vol = Volume::open(dev).unwrap();
        let root = vol.root();
        assert_eq!(
            get(&mut vol, root, "FILE 3 CHUNK 4096.BIN"),
            pattern(3 * 31 + 4096, 512)
        );
    }
}

#[test]
fn nested_directories_and_dot_entries() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let a = vol.create_dir(root, "alpha", t0()).unwrap();
    let b = vol.create_dir(a, "beta with a long name", t0()).unwrap();
    let c = vol.create_dir(b, "GAMMA", t0()).unwrap();
    put(&mut vol, c, "deep.txt", b"deep", 7);
    put(&mut vol, a, "mid.txt", b"mid", 7);
    assert_eq!(vol.open_dir(root, "ALPHA").unwrap(), a);
    assert_eq!(vol.open_dir(a, "Beta With A Long Name").unwrap(), b);
    assert_eq!(vol.open_dir(root, "missing"), Err(Error::NotFound));
    assert_eq!(vol.open_dir(a, "mid.txt"), Err(Error::NotDir));
    assert_eq!(vol.create_dir(root, "Alpha", t0()), Err(Error::Exists));
    let names: Vec<String> = vol.list(a).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["beta with a long name", "mid.txt"]);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(
        r.file("/alpha/beta with a long name/GAMMA/deep.txt")
            .unwrap(),
        b"deep"
    );
    assert_eq!(r.tree.get("/alpha/beta with a long name"), Some(&Node::Dir));
}

#[test]
fn timestamps_are_stored() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let times = FileTimes {
        created: Timestamp::new(2001, 2, 3, 4, 5, 7)
            .unwrap()
            .with_centis(89)
            .unwrap(),
        modified: Timestamp::new(2099, 12, 31, 23, 59, 59).unwrap(),
        accessed: Timestamp::new(1980, 1, 1, 0, 0, 0).unwrap(),
    };
    let w = vol.create_file(root, "t", times).unwrap();
    let e = vol.finish(w).unwrap();
    assert_eq!(e.created(), Some(times.created));
    // A write time keeps even seconds; an access time keeps the date.
    assert_eq!(e.modified(), Timestamp::new(2099, 12, 31, 23, 59, 58));
    assert_eq!(e.accessed(), Some(times.accessed));
    let d = vol.create_dir(root, "d", times).unwrap();
    let _ = d;
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    let m = &r.meta["/t"];
    assert_eq!(m.cdate, (21 << 9) | (2 << 5) | 3);
    assert_eq!(m.ctime, (4 << 11) | (5 << 5) | 3);
    assert_eq!(m.ctenth, 189);
    assert_eq!(m.wdate, (119 << 9) | (12 << 5) | 31);
    assert_eq!(m.wtime, (23 << 11) | (59 << 5) | 29);
    assert_eq!(m.adate, (1 << 5) | 1);
    assert_eq!(m.attr, 0x20);
    assert_eq!(r.meta["/d"].attr, 0x10);
}

#[test]
fn an_unclosed_volume_stays_dirty_and_needs_a_check() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    put(&mut vol, root, "a", b"a", 1);
    vol.flush().unwrap();
    let dev = vol.into_device();
    let r = check(&dev);
    assert_eq!(r.problems, vec![Problem::Dirty]);
    assert_eq!(r.file("/a").unwrap(), b"a");
    assert!(matches!(
        Volume::open(dev.clone()),
        Err(Error::NeedsCheck(CheckReason::Dirty))
    ));
    // Read-only, it opens, reads and refuses changes.
    let mut ro = Volume::open_read_only(dev).unwrap();
    let root = ro.root();
    assert_eq!(get(&mut ro, root, "a"), b"a");
    assert_eq!(ro.create_dir(root, "x", t0()), Err(Error::ReadOnly));
    assert_eq!(ro.flush(), Ok(()));
    let dev = ro.close().unwrap();
    assert_eq!(check(&dev).problems, vec![Problem::Dirty]);
}

#[test]
fn flush_updates_fsinfo_and_close_marks_clean() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    put(&mut vol, root, "x", &pattern(1, 5000), 999);
    vol.flush().unwrap();
    let free = vol.info().free_clusters;
    let dev = vol.into_device();
    let r = check(&dev);
    assert_eq!(r.problems, vec![Problem::Dirty]);
    assert_eq!(r.free, free);
    let mut vol = Volume::open_read_only(dev).unwrap();
    let root = vol.root();
    assert_eq!(get(&mut vol, root, "x"), pattern(1, 5000));
}

#[test]
fn a_label_entry_in_the_root_is_skipped() {
    let mut d = MemDevice::new(vec![0u8; SMALL as usize]);
    let mut p = mkfs::Params::new(SMALL, 1);
    p.label_entry = true;
    mkfs::format(&mut d, &p);
    let mut vol = Volume::open(d).unwrap();
    let root = vol.root();
    assert!(vol.list(root).unwrap().is_empty());
    put(&mut vol, root, "SUMI EXPORT", b"not the label", 4);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/SUMI EXPORT").unwrap(), b"not the label");
}

#[test]
fn write_zeros_reads_back_as_zeros() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let mut w = vol.create_file(root, "holey", t0()).unwrap();
    vol.write(&mut w, b"head").unwrap();
    vol.write_zeros(&mut w, 2000).unwrap();
    vol.write(&mut w, b"tail").unwrap();
    assert_eq!(w.len(), 2008);
    vol.finish(w).unwrap();
    let mut want = b"head".to_vec();
    want.extend(vec![0u8; 2000]);
    want.extend(b"tail");
    assert_eq!(get(&mut vol, root, "holey"), want);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/holey").unwrap(), want);
}

#[test]
fn the_reader_seeks() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let data = pattern(9, 10_000);
    let e = put(&mut vol, root, "s", &data, 4096);
    let mut r = vol.open_reader(&e).unwrap();
    for pos in [9000u64, 0, 513, 9999, 10_000, 5000] {
        r.seek(pos);
        let mut b = [0u8; 700];
        let n = vol.read(&mut r, &mut b).unwrap();
        let end = (pos as usize + 700).min(10_000);
        assert_eq!(&b[..n], &data[pos as usize..end]);
    }
    let d = vol.create_dir(root, "dir", t0()).unwrap();
    let _ = d;
    let de = vol.lookup(root, "dir").unwrap().unwrap();
    assert!(de.is_dir());
    assert_eq!(vol.open_reader(&de).err(), Some(Error::IsDir));
}

#[test]
fn stale_bytes_past_the_end_marker_stay_hidden() {
    // A root whose first slot ends the directory, with an old entry after it that readers
    // never see. Taking the first slot must keep that old entry hidden.
    let mut img = mkfs::image(SMALL, 1);
    let l = mkfs::layout(&mkfs::Params::new(SMALL, 1));
    let root = l.first_data as usize * 512;
    img[root + 32..root + 43].copy_from_slice(b"JUNK    TXT");
    img[root + 32 + 11] = 0x20;
    let mut vol = Volume::open(MemDevice::new(img)).unwrap();
    let r = vol.root();
    assert!(vol.list(r).unwrap().is_empty());
    put(&mut vol, r, "A", b"a", 1);
    let names: Vec<String> = vol.list(r).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["A"]);
    let (dev, rep) = close_and_check(vol);
    rep.assert_clean();
    let mut vol = Volume::open(dev).unwrap();
    let r = vol.root();
    assert_eq!(vol.list(r).unwrap().len(), 1);
}

#[test]
fn the_reserved_top_bits_of_fat_entries_are_kept() {
    // FAT32 entries are 28 bits; the top 4 are reserved and a writer must keep them. Clusters
    // 2 (the root) to 63 carry 0xA there in both copies, free or not.
    let fat_sectors = mkfs::layout(&mkfs::Params::new(SMALL, 1)).fat_sectors as usize;
    let fats = [32 * 512, (32 + fat_sectors) * 512];
    let mut img = mkfs::image(SMALL, 1);
    for at in fats {
        for c in 2..64 {
            img[at + 4 * c + 3] |= 0xA0;
        }
    }
    let mut vol = Volume::open(MemDevice::new(img)).unwrap();
    let root = vol.root();
    // Clusters claimed, linked and freed again, and the root grown (entry 2 relinked).
    put(&mut vol, root, "gone", &pattern(1, 3 * 512), 512);
    let kept = pattern(2, 5 * 512 + 1);
    put(&mut vol, root, "kept", &kept, 1000);
    vol.remove_file(root, "gone").unwrap();
    for i in 0..8 {
        put(
            &mut vol,
            root,
            &format!("A long name to grow the root {i}"),
            b"",
            1,
        );
    }
    let (dev, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/kept").unwrap(), kept);
    let mut touched = 0;
    for at in fats {
        for c in 2..64 {
            let raw = u32::from_le_bytes(dev.data[at + 4 * c..at + 4 * c + 4].try_into().unwrap());
            assert_eq!(raw >> 28, 0xA, "cluster {c}: {raw:#010x}");
            touched += usize::from(raw & 0x0FFF_FFFF != 0);
        }
    }
    // In use: the root's three clusters (34 slots) and the kept file's six; the gone file's
    // three are free again.
    assert_eq!(touched, 2 * (3 + 6));
}
