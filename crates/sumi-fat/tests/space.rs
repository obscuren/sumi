//! A full disk, the 4 GiB − 1 limit and fragmented allocation.
mod support;

use sumi_fat::{Error, MAX_FILE_SIZE, Volume};
use support::*;

#[test]
fn a_full_disk_refuses_whole_calls_and_keeps_earlier_files() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let first = pattern(1, 10_000);
    put(&mut vol, root, "first", &first, 4096);
    let free = vol.info().free_clusters as u64;
    let mut w = vol.create_file(root, "filler", t0()).unwrap();
    // Leave three clusters.
    let fill = (free - 3) * 512 - 100;
    vol.write_zeros(&mut w, fill).unwrap();
    assert_eq!(vol.check_fits(3 * 512 - 100 + 1), Ok(()));
    // 101 bytes complete the current cluster's room; more than three clusters more is refused.
    let before = vol.info().free_clusters;
    assert_eq!(
        vol.write(&mut w, &vec![7u8; 100 + 3 * 512 + 1]),
        Err(Error::NoSpace)
    );
    assert_eq!(
        vol.write_zeros(&mut w, 100 + 3 * 512 + 1),
        Err(Error::NoSpace)
    );
    assert_eq!(vol.info().free_clusters, before);
    assert_eq!(w.len(), fill);
    // Exactly what fits is accepted.
    vol.write(&mut w, &vec![7u8; 100 + 3 * 512]).unwrap();
    let e = vol.finish(w).unwrap();
    assert_eq!(e.len(), fill + 100 + 3 * 512);
    assert_eq!(vol.info().free_clusters, 0);
    assert_eq!(vol.check_fits(1), Err(Error::NoSpace));
    assert_eq!(vol.check_fits(0), Ok(()));
    // An empty file still fits in the root's free slots; a directory needs a cluster.
    let w = vol.create_file(root, "empty", t0()).unwrap();
    vol.finish(w).unwrap();
    assert_eq!(vol.create_dir(root, "d", t0()), Err(Error::NoSpace));
    let mut w = vol.create_file(root, "no room", t0()).unwrap();
    assert_eq!(vol.write(&mut w, b"x"), Err(Error::NoSpace));
    vol.finish(w).unwrap();
    // Fill the root's last slots, then a name that needs the directory to grow is refused.
    let mut i = 0;
    loop {
        match vol.create_file(root, &format!("E{i}"), t0()) {
            Ok(w) => {
                vol.finish(w).unwrap();
                i += 1;
            }
            Err(e) => {
                assert_eq!(e, Error::NoSpace);
                break;
            }
        }
    }
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.free, 0);
    assert_eq!(r.file("/first").unwrap(), first);
    assert_eq!(r.file("/no room").unwrap(), b"");
    match r.tree.get("/filler") {
        Some(Node::File { len, .. }) => assert_eq!(*len, fill + 100 + 3 * 512),
        other => panic!("{other:?}"),
    }
}

#[test]
fn freed_space_is_used_again_after_a_full_disk() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let free = vol.info().free_clusters as u64;
    let mut w = vol.create_file(root, "all", t0()).unwrap();
    vol.write_zeros(&mut w, free * 512).unwrap();
    vol.finish(w).unwrap();
    assert_eq!(vol.info().free_clusters, 0);
    vol.remove_file(root, "all").unwrap();
    let data = pattern(5, 20_000);
    put(&mut vol, root, "again", &data, 3000);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/again").unwrap(), data);
}

/// A volume over 4 GiB with 32 KiB clusters, on a sparse device.
fn big() -> Volume<SparseDevice> {
    let bytes = (4u64 << 30) + (256 << 20);
    let mut d = SparseDevice::new(bytes);
    mkfs::format(&mut d, &mkfs::Params::new(bytes, 64));
    Volume::open(d).unwrap()
}

#[test]
fn the_size_limit_is_refused_not_truncated() {
    let mut vol = big();
    let root = vol.root();
    assert_eq!(vol.check_fits(MAX_FILE_SIZE), Ok(()));
    assert_eq!(vol.check_fits(MAX_FILE_SIZE + 1), Err(Error::FileTooLarge));
    let free = vol.info().free_clusters;
    // Asking for 4 GiB at once is refused before anything is written.
    let mut w = vol.create_file(root, "too big", t0()).unwrap();
    assert_eq!(
        vol.write_zeros(&mut w, MAX_FILE_SIZE + 1),
        Err(Error::FileTooLarge)
    );
    assert_eq!(vol.write_zeros(&mut w, u64::MAX), Err(Error::FileTooLarge));
    assert_eq!(vol.info().free_clusters, free);
    assert_eq!(w.len(), 0);
    vol.abort(w).unwrap();

    let mut w = vol.create_file(root, "largest.bin", t0()).unwrap();
    vol.write(&mut w, b"head").unwrap();
    vol.write_zeros(&mut w, MAX_FILE_SIZE - 8).unwrap();
    vol.write(&mut w, b"tai").unwrap();
    assert_eq!(w.len(), MAX_FILE_SIZE - 1);
    // One byte to the limit, then nothing more.
    assert_eq!(vol.write(&mut w, b"le"), Err(Error::FileTooLarge));
    vol.write(&mut w, b"l").unwrap();
    assert_eq!(w.len(), MAX_FILE_SIZE);
    assert_eq!(vol.write(&mut w, b"x"), Err(Error::FileTooLarge));
    assert_eq!(vol.write_zeros(&mut w, 1), Err(Error::FileTooLarge));
    let e = vol.finish(w).unwrap();
    assert_eq!(e.len(), MAX_FILE_SIZE);
    let mut r = vol.open_reader(&e).unwrap();
    let mut b = [0u8; 4];
    vol.read(&mut r, &mut b).unwrap();
    assert_eq!(&b, b"head");
    r.seek(MAX_FILE_SIZE - 4);
    assert_eq!(vol.read(&mut r, &mut b).unwrap(), 4);
    assert_eq!(&b, b"tail");
    let dev = vol.close().unwrap();
    let rep = check(&dev);
    rep.assert_clean();
    match rep.tree.get("/largest.bin") {
        Some(Node::File { len, .. }) => assert_eq!(*len, MAX_FILE_SIZE),
        other => panic!("{other:?}"),
    }
}

#[test]
fn allocation_fills_holes_left_by_removed_files() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    // 200 files of 3 clusters each, then every other one removed: 100 holes of 3 clusters.
    for i in 0..200 {
        put(&mut vol, root, &format!("f{i}"), &pattern(i, 1536), 1536);
    }
    for i in (0..200).step_by(2) {
        vol.remove_file(root, &format!("f{i}")).unwrap();
    }
    let free_before = vol.info().free_clusters;
    let total = vol.info().clusters;
    let dev = vol.close().unwrap();
    // The free count is exact, and the hint is honoured by reopening.
    let mut vol = Volume::open(dev).unwrap();
    assert_eq!(vol.info().free_clusters, free_before);
    let root = vol.root();
    let data = pattern(999, 600 * 512 + 17);
    let e = put(&mut vol, root, "fragmented", &data, 7777);
    assert_eq!(get(&mut vol, root, "fragmented"), data);
    let first = e.first_cluster();
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/fragmented").unwrap(), data);
    for i in (1..200).step_by(2) {
        assert_eq!(r.file(&format!("/f{i}")).unwrap(), pattern(i, 1536));
    }
    assert!(first >= 2 && first < total + 2);
}

#[test]
fn allocation_wraps_from_the_hint_to_the_start() {
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    // A file near the start, then fill to the end, free the start file, and write again:
    // the search runs from the hint to the end, then wraps.
    put(&mut vol, root, "early", &pattern(1, 4096), 4096);
    let free = vol.info().free_clusters as u64;
    let mut w = vol.create_file(root, "rest", t0()).unwrap();
    vol.write_zeros(&mut w, (free - 1) * 512).unwrap();
    vol.finish(w).unwrap();
    vol.remove_file(root, "early").unwrap();
    let data = pattern(2, 8 * 512 + 1);
    put(&mut vol, root, "wrapped", &data, 512);
    assert_eq!(vol.info().free_clusters, 0);
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.file("/wrapped").unwrap(), data);
}

#[test]
fn a_new_directory_needs_its_own_cluster_besides_its_parents_growth() {
    let (dev, log) = MemDevice::recording(mkfs::image(SMALL, 1));
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    // Every cluster but one taken, then the root's 16 slots filled with 8.3 names.
    let free = u64::from(vol.info().free_clusters);
    let mut w = vol.create_file(root, "FILL", t0()).unwrap();
    vol.write_zeros(&mut w, (free - 1) * 512).unwrap();
    vol.finish(w).unwrap();
    for i in 0..15 {
        let w = vol.create_file(root, &format!("E{i}"), t0()).unwrap();
        vol.finish(w).unwrap();
    }
    assert_eq!(vol.info().free_clusters, 1);
    // The root must grow by the one free cluster, and the directory needs another.
    let n = log.borrow().len();
    let before = vol.list(root).unwrap();
    assert_eq!(vol.create_dir(root, "D", t0()), Err(Error::NoSpace));
    assert_eq!(log.borrow().len(), n, "a refused create_dir wrote");
    assert_eq!(vol.info().free_clusters, 1);
    assert_eq!(vol.list(root).unwrap(), before);
    // With a slot free the root need not grow, and the one cluster is the directory's.
    vol.remove_file(root, "E0").unwrap();
    let d = vol.create_dir(root, "D", t0()).unwrap();
    assert_eq!(vol.info().free_clusters, 0);
    assert!(vol.list(d).unwrap().is_empty());
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.free, 0);
    assert_eq!(r.tree.get("/D"), Some(&Node::Dir));
}

#[test]
fn a_finish_refused_for_space_drops_its_file_whole() {
    // Two files written side by side: the second takes every free cluster, so the first's
    // last, partly filled cluster has nowhere to go.
    let mut vol = fresh(SMALL, 1);
    let root = vol.root();
    let kept = pattern(2, 700);
    put(&mut vol, root, "kept.txt", &kept, 700);
    let mut a = vol.create_file(root, "a.kura-partial", t0()).unwrap();
    vol.write(&mut a, &pattern(1, 512 * 3 + 10)).unwrap();
    let mut b = vol.create_file(root, "b.bin", t0()).unwrap();
    let free = u64::from(vol.info().free_clusters);
    vol.write_zeros(&mut b, free * 512).unwrap();
    vol.finish(b).unwrap();
    assert_eq!(vol.info().free_clusters, 0);
    assert_eq!(vol.finish(a).err(), Some(Error::NoSpace));
    // Nothing of the first file is left: no entry, and its three clusters are free again.
    assert_eq!(vol.lookup(root, "a.kura-partial").unwrap(), None);
    let names: Vec<String> = vol
        .list(root)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["kept.txt", "b.bin"]);
    assert_eq!(vol.info().free_clusters, 3);
    let (dev, r) = close_and_check(vol);
    r.assert_clean();
    assert_eq!(r.free, 3);
    assert_eq!(r.file("/kept.txt").unwrap(), kept);
    match r.tree.get("/b.bin") {
        Some(Node::File { len, .. }) => assert_eq!(*len, free * 512),
        other => panic!("{other:?}"),
    }
    assert!(Volume::open(dev).is_ok());
}
