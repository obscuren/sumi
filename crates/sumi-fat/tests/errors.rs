//! Typed refusals: bad boot sectors, other FAT types, volumes that need a checker, and device
//! failures.
mod support;

use sumi_fat::{BpbFault, CheckReason, DeviceError, Error, Volume};
use support::*;

fn open_err(img: Vec<u8>) -> Error {
    match Volume::open(MemDevice::new(img)) {
        Ok(_) => panic!("opened"),
        Err(e) => e,
    }
}

/// A change to an image.
type Patch = dyn Fn(&mut Vec<u8>);

fn patched(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut img = mkfs::image(SMALL, 1);
    f(&mut img);
    img
}

#[test]
fn bad_boot_sectors_are_named() {
    let cases: Vec<(Box<Patch>, Error)> = vec![
        (Box::new(|i| i[510] = 0), Error::BadBpb(BpbFault::Signature)),
        (Box::new(|i| i[0] = 0), Error::BadBpb(BpbFault::Signature)),
        (Box::new(|i| i[2] = 0), Error::BadBpb(BpbFault::Signature)),
        (
            Box::new(|i| i[11..13].copy_from_slice(&256u16.to_le_bytes())),
            Error::BadBpb(BpbFault::SectorSize),
        ),
        (
            Box::new(|i| i[13] = 3),
            Error::BadBpb(BpbFault::ClusterSize),
        ),
        (
            Box::new(|i| i[13] = 0),
            Error::BadBpb(BpbFault::ClusterSize),
        ),
        (
            Box::new(|i| i[14..16].fill(0)),
            Error::BadBpb(BpbFault::Layout),
        ),
        (Box::new(|i| i[16] = 0), Error::BadBpb(BpbFault::Layout)),
        (Box::new(|i| i[16] = 5), Error::BadBpb(BpbFault::Layout)),
        (
            Box::new(|i| i[36..40].fill(0)),
            Error::BadBpb(BpbFault::FatSize),
        ),
        // FATs too small for the clusters.
        (
            Box::new(|i| i[36..40].copy_from_slice(&100u32.to_le_bytes())),
            Error::BadBpb(BpbFault::FatSize),
        ),
        (Box::new(|i| i[42] = 1), Error::BadBpb(BpbFault::Version)),
        (
            Box::new(|i| i[44..48].copy_from_slice(&1u32.to_le_bytes())),
            Error::BadBpb(BpbFault::RootCluster),
        ),
        (
            Box::new(|i| i[44..48].copy_from_slice(&u32::MAX.to_le_bytes())),
            Error::BadBpb(BpbFault::RootCluster),
        ),
        (
            Box::new(|i| i[48..50].fill(0)),
            Error::BadBpb(BpbFault::FsInfo),
        ),
        (
            Box::new(|i| i[48..50].copy_from_slice(&40u16.to_le_bytes())),
            Error::BadBpb(BpbFault::FsInfo),
        ),
        (Box::new(|i| i[512] = 0), Error::BadBpb(BpbFault::FsInfo)),
        (
            Box::new(|i| i[512 + 511] = 0),
            Error::BadBpb(BpbFault::FsInfo),
        ),
        (
            Box::new(|i| i[512 + 484] = 0),
            Error::BadBpb(BpbFault::FsInfo),
        ),
        (Box::new(|i| i[21] = 0x12), Error::BadBpb(BpbFault::Media)),
        // FAT[0] no longer carries the media byte.
        (
            Box::new(|i| i[32 * 512] = 0xF0),
            Error::BadBpb(BpbFault::Media),
        ),
        // Mirroring turned off.
        (Box::new(|i| i[40] = 0x81), Error::Unsupported),
        // A root directory size or a 16-bit FAT size: FAT12 or FAT16.
        (Box::new(|i| i[17] = 1), Error::NotFat32),
        (Box::new(|i| i[22] = 1), Error::NotFat32),
    ];
    for (k, (patch, want)) in cases.into_iter().enumerate() {
        let img = patched(|i| patch(i));
        let got = Volume::open(MemDevice::new(img.clone())).err();
        assert_eq!(got, Some(want), "case {k}");
        // Read-only opening checks the same.
        assert_eq!(
            Volume::open_read_only(MemDevice::new(img)).err(),
            Some(want),
            "case {k}"
        );
    }
}

#[test]
fn a_volume_larger_than_its_device_is_refused() {
    let mut img = mkfs::image(SMALL, 1);
    img.truncate(img.len() - 4096);
    assert_eq!(open_err(img), Error::BadBpb(BpbFault::DeviceTooSmall));
}

#[test]
fn too_few_clusters_is_not_fat32() {
    // 20 MiB with 512-byte clusters: about 40 000 clusters, a FAT16 count.
    assert_eq!(open_err(mkfs::image(20 << 20, 1)), Error::NotFat32);
    assert_eq!(open_err(vec![0u8; 512]), Error::BadBpb(BpbFault::Signature));
    // A device smaller than one sector.
    assert_eq!(
        Volume::open(MemDevice::new(vec![])).err(),
        Some(Error::Device(DeviceError::OutOfRange))
    );
}

#[test]
fn volumes_that_need_a_checker_are_refused_for_writing() {
    let fat_sectors = mkfs::layout(&mkfs::Params::new(SMALL, 1)).fat_sectors as usize;
    // Entry 1's top byte, in both FATs.
    let flag = |i: &mut Vec<u8>, bit: u8| {
        for copy in 0..2 {
            i[(32 + copy * fat_sectors) * 512 + 7] &= !bit;
        }
    };
    let dirty = patched(|i| flag(i, 0x08));
    assert_eq!(
        open_err(dirty.clone()),
        Error::NeedsCheck(CheckReason::Dirty)
    );
    let errors = patched(|i| flag(i, 0x04));
    assert_eq!(
        open_err(errors.clone()),
        Error::NeedsCheck(CheckReason::HardErrors)
    );
    let differ = patched(|i| i[(32 + fat_sectors) * 512 + 4 * 100] = 1);
    assert_eq!(
        open_err(differ.clone()),
        Error::NeedsCheck(CheckReason::FatMismatch)
    );
    for img in [dirty, errors, differ] {
        let mut ro = Volume::open_read_only(MemDevice::new(img)).unwrap();
        let root = ro.root();
        assert!(ro.list(root).unwrap().is_empty());
        assert_eq!(ro.create_file(root, "x", t0()).err(), Some(Error::ReadOnly));
        assert_eq!(ro.remove_file(root, "x"), Err(Error::ReadOnly));
        assert_eq!(ro.rename_file(root, "x", root, "y"), Err(Error::ReadOnly));
    }
}

#[test]
fn trusting_the_first_fat_rewrites_the_other_copy_before_changing_anything() {
    let fat_sectors = mkfs::layout(&mkfs::Params::new(SMALL, 1)).fat_sectors as usize;
    let first = 32 * 512;
    let second = (32 + fat_sectors) * 512;
    // The second FAT claims clusters 100 and 101, in FAT sector 0 (which the dirty mark
    // rewrites anyway), and 5000 and 5001, in FAT sector 39 (which nothing below touches),
    // that the first calls free.
    let eoc2 = [0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F];
    let img = patched(|i| {
        i[second + 4 * 100..second + 4 * 102].copy_from_slice(&eoc2);
        i[second + 4 * 5000..second + 4 * 5002].copy_from_slice(&eoc2);
    });
    assert_eq!(
        open_err(img.clone()),
        Error::NeedsCheck(CheckReason::FatMismatch)
    );
    assert_eq!(
        check(&MemDevice::new(img.clone())).problems,
        vec![Problem::FatCopiesDiffer(4)]
    );
    let vol = Volume::open_trusting_first_fat(MemDevice::new(img.clone())).unwrap();
    // Opening writes nothing.
    assert_eq!(vol.into_device().data, img);
    let (dev, log) = MemDevice::recording(img.clone());
    let mut vol = Volume::open_trusting_first_fat(dev).unwrap();
    let root = vol.root();
    put(&mut vol, root, "after", &pattern(3, 70_000), 4096);
    // Before any other write, only the second copy is written, and then flushed: the image
    // at that first flush has two equal copies, the far sector included.
    let ops = log.borrow().clone();
    let flush = ops.iter().position(|o| matches!(o, Op::Flush)).unwrap();
    let fat_bytes = fat_sectors * 512;
    let mut at_flush = img.clone();
    for op in &ops[..flush] {
        let Op::Write(off, d) = op else {
            unreachable!()
        };
        let off = *off as usize;
        assert!(
            off >= second && off + d.len() <= second + fat_bytes,
            "a write at {off} before the copies agree"
        );
        at_flush[off..off + d.len()].copy_from_slice(d);
    }
    let far = 5000 / 128 * 512;
    assert_eq!(
        at_flush[second + far..second + far + 512],
        at_flush[first + far..first + far + 512]
    );
    assert_eq!(
        at_flush[second..second + fat_bytes],
        at_flush[first..first + fat_bytes]
    );
    let (_, r) = close_and_check(vol);
    r.assert_clean();
    // Still refuses a dirty volume.
    let dirty = patched(|i| {
        for copy in 0..2 {
            i[(32 + copy * fat_sectors) * 512 + 7] &= !0x08;
        }
    });
    assert_eq!(
        Volume::open_trusting_first_fat(MemDevice::new(dirty)).err(),
        Some(Error::NeedsCheck(CheckReason::Dirty))
    );
}

#[test]
fn a_refused_call_writes_at_most_the_dirty_mark_and_the_fat_resync() {
    let fat_sectors = u64::from(mkfs::layout(&mkfs::Params::new(SMALL, 1)).fat_sectors);
    let (first, second) = (32 * 512u64, (32 + fat_sectors) * 512);
    for trusting in [false, true] {
        let (dev, log) = MemDevice::recording(mkfs::image(SMALL, 1));
        let mut vol = if trusting {
            Volume::open_trusting_first_fat(dev).unwrap()
        } else {
            Volume::open(dev).unwrap()
        };
        let root = vol.root();
        // A first change refused by its own checks: the dirty mark (FAT sector 0 of each
        // copy) and, when trusting the first FAT, the second copy rewritten. Nothing else.
        assert!(matches!(
            vol.create_file(root, "bad?name", t0()).err(),
            Some(Error::InvalidName(_))
        ));
        let ops = log.borrow().clone();
        assert!(!ops.is_empty());
        for op in &ops {
            if let Op::Write(off, d) = op {
                let mark = (*off == first || *off == second) && d.len() == 512;
                let resync = trusting
                    && *off >= second
                    && *off + d.len() as u64 <= second + fat_sectors * 512;
                assert!(mark || resync, "trusting {trusting}: a write at {off}");
            }
        }
        // Later refusals write nothing at all.
        put(&mut vol, root, "x", b"x", 1);
        let mut w = vol.create_file(root, "partial", t0()).unwrap();
        let free = u64::from(vol.info().free_clusters);
        let n = log.borrow().len();
        assert_eq!(vol.create_file(root, "X", t0()).err(), Some(Error::Exists));
        assert_eq!(vol.create_dir(root, "x", t0()), Err(Error::Exists));
        assert_eq!(vol.remove_file(root, "nope"), Err(Error::NotFound));
        assert_eq!(
            vol.rename_file(root, "nope", root, "y"),
            Err(Error::NotFound)
        );
        assert!(matches!(
            vol.rename_file(root, "x", root, "bad*"),
            Err(Error::InvalidName(_))
        ));
        assert_eq!(vol.write_zeros(&mut w, free * 512 + 1), Err(Error::NoSpace));
        assert_eq!(
            vol.write_zeros(&mut w, sumi_fat::MAX_FILE_SIZE + 1),
            Err(Error::FileTooLarge)
        );
        assert_eq!(log.borrow().len(), n, "trusting {trusting}");
        assert_eq!(u64::from(vol.info().free_clusters), free);
        vol.abort(w).unwrap();
        let (_, r) = close_and_check(vol);
        r.assert_clean();
        assert_eq!(r.file("/x").unwrap(), b"x");
    }
}

#[test]
fn a_device_error_stops_every_later_change() {
    let mut failures = 0;
    for at in 0..40 {
        let d = MemDevice::new(mkfs::image(SMALL, 1));
        let faults = d.faults.clone();
        faults.write_at.set(Some(at));
        let mut vol = Volume::open(d).unwrap();
        let root = vol.root();
        let r = (|| -> Result<(), Error> {
            let dd = vol.create_dir(root, "a dir", t0())?;
            let mut w = vol.create_file(dd, "a file.txt", t0())?;
            vol.write(&mut w, &pattern(1, 3000))?;
            vol.finish(w)?;
            vol.rename_file(dd, "a file.txt", root, "moved.txt")?;
            vol.remove_file(root, "moved.txt")?;
            vol.flush()
        })();
        match r {
            Err(e) => {
                failures += 1;
                assert_eq!(e, Error::Device(DeviceError::Io), "write {at}");
                assert_eq!(vol.create_dir(root, "later", t0()), Err(Error::Failed));
                assert_eq!(vol.flush(), Err(Error::Failed));
                let dev = vol.into_device();
                // Whatever was cut, a checker can repair it.
                check(&dev).assert_repairable();
            }
            Ok(()) => {
                faults.write_at.set(None);
                check(&vol.close().unwrap()).assert_clean();
            }
        }
    }
    assert!(failures > 10, "{failures}");
}

#[test]
fn close_reports_a_failed_final_flush_and_the_volume_stays_dirty() {
    let mut d = MemDevice::new(mkfs::image(SMALL, 1));
    let faults = d.faults.clone();
    {
        let mut vol = Volume::open(&mut d).unwrap();
        let root = vol.root();
        let mut w = vol.create_file(root, "x", t0()).unwrap();
        vol.write(&mut w, b"x").unwrap();
        vol.finish(w).unwrap();
        vol.flush().unwrap();
        faults.flush.set(true);
        assert_eq!(vol.close().err(), Some(Error::Device(DeviceError::Io)));
    }
    faults.flush.set(false);
    let r = check(&d);
    assert_eq!(r.problems, vec![Problem::Dirty]);
    assert_eq!(r.file("/x").unwrap(), b"x");
    assert_eq!(
        Volume::open(d).err(),
        Some(Error::NeedsCheck(CheckReason::Dirty))
    );
}

#[test]
fn a_removed_device_is_gone() {
    let d = MemDevice::new(mkfs::image(SMALL, 1));
    let faults = d.faults.clone();
    let mut vol = Volume::open(d).unwrap();
    let root = vol.root();
    let mut w = vol.create_file(root, "x", t0()).unwrap();
    faults.gone.set(true);
    assert_eq!(
        vol.write(&mut w, &[1u8; 600]),
        Err(Error::Device(DeviceError::Gone))
    );
    assert_eq!(vol.finish(w).err(), Some(Error::Failed));
    assert_eq!(
        Volume::open_read_only(vol.into_device()).err(),
        Some(Error::Device(DeviceError::Gone))
    );
}

#[test]
fn other_layouts_open() {
    // One FAT; 4096-byte sectors on a sparse device; 64 KiB clusters.
    let mut d = MemDevice::new(vec![0u8; SMALL as usize]);
    let mut p = mkfs::Params::new(SMALL, 1);
    p.fats = 1;
    mkfs::format(&mut d, &p);
    let mut vol = Volume::open(d).unwrap();
    let root = vol.root();
    put(&mut vol, root, "one fat", &pattern(1, 3000), 1000);
    let (_, r) = close_and_check(vol);
    r.assert_clean();

    for (bps, spc) in [(4096u16, 1u8), (4096, 16), (512, 128)] {
        let bytes = 65_600u64 * u64::from(bps) * u64::from(spc) + (8 << 20);
        let mut d = SparseDevice::new(bytes);
        let mut p = mkfs::Params::new(bytes, spc);
        p.bps = bps;
        mkfs::format(&mut d, &p);
        let mut vol = Volume::open(d).unwrap();
        assert_eq!(vol.info().cluster_bytes, u32::from(bps) * u32::from(spc));
        let root = vol.root();
        let sub = vol.create_dir(root, "sub dir", t0()).unwrap();
        let data = pattern(u64::from(bps), 200_000);
        let mut w = vol.create_file(sub, "data.bin", t0()).unwrap();
        vol.write(&mut w, &data).unwrap();
        vol.finish(w).unwrap();
        assert_eq!(get(&mut vol, sub, "data.bin"), data);
        let dev = vol.close().unwrap();
        let r = check(&dev);
        r.assert_clean();
        assert_eq!(r.file("/sub dir/data.bin").unwrap(), data);
    }
}

#[test]
fn close_leaves_the_volume_dirty_while_a_writer_is_open() {
    // A writer dropped without `finish` or `abort` (as an early `?` return would) leaves an
    // empty entry and lost clusters: `close` flushes everything else but must not mark that
    // volume clean.
    let mut d = MemDevice::new(mkfs::image(SMALL, 1));
    {
        let mut vol = Volume::open(&mut d).unwrap();
        let root = vol.root();
        put(&mut vol, root, "kept.txt", b"kept", 4);
        let mut w = vol.create_file(root, "partial.bin", t0()).unwrap();
        vol.write(&mut w, &[9u8; 64 * 1024]).unwrap();
        drop(w);
        // Ended writers do not count.
        let w = vol.create_file(root, "aborted.bin", t0()).unwrap();
        vol.abort(w).unwrap();
        let w = vol.create_file(root, "empty.bin", t0()).unwrap();
        vol.finish(w).unwrap();
        assert_eq!(vol.close().err(), Some(Error::WritersOpen));
    }
    let r = check(&d);
    assert!(r.problems.contains(&Problem::Dirty), "{:?}", r.problems);
    assert!(
        r.problems.iter().any(|p| matches!(p, Problem::Lost(_))),
        "{:?}",
        r.problems
    );
    r.assert_repairable();
    assert_eq!(r.file("/kept.txt").unwrap(), b"kept");
    assert_eq!(r.file("/empty.bin").unwrap(), b"");
    assert_eq!(
        Volume::open(&mut d).err(),
        Some(Error::NeedsCheck(CheckReason::Dirty))
    );
}

#[test]
fn close_answering_writers_open_still_flushes_every_change() {
    // `WritersOpen` is answered after the flush, not instead of it: the last thing `close`
    // does to the device is a flush, so every write before it is durable, and a cut right
    // after `close` keeps the finished file.
    let base = mkfs::image(SMALL, 1);
    let (dev, log) = MemDevice::recording(base.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    let data = pattern(5, 3000);
    put(&mut vol, root, "kept.bin", &data, 700);
    let w = vol.create_file(root, "partial.bin", t0()).unwrap();
    drop(w);
    let before = log.borrow().len();
    assert_eq!(vol.close().err(), Some(Error::WritersOpen));
    let ops = log.borrow().clone();
    assert!(
        ops[before..].iter().any(|o| matches!(o, Op::Write(..))),
        "close wrote nothing"
    );
    assert!(
        matches!(ops.last(), Some(Op::Flush)),
        "close did not end with a flush"
    );
    // Dropping every unflushed write changes nothing: all of them were flushed.
    let all = cut_image(&base, &ops, ops.len(), &mut || true).to_vec();
    let flushed = cut_image(&base, &ops, ops.len(), &mut || false);
    assert!(flushed.to_vec() == all, "a write after the last flush");
    let r = check(&flushed);
    assert!(r.problems.contains(&Problem::Dirty), "{:?}", r.problems);
    r.assert_repairable();
    assert_eq!(r.file("/kept.bin").unwrap(), data);
    assert_eq!(r.file("/partial.bin").unwrap(), b"");
}

/// A device whose FSInfo sector (sector 1) reads as zeros once `broken` is set, as if another
/// writer had overwritten it after the volume was opened.
struct FsInfoLost {
    dev: MemDevice,
    broken: std::rc::Rc<std::cell::Cell<bool>>,
}

impl sumi_fat::Device for FsInfoLost {
    fn size(&self) -> u64 {
        self.dev.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        self.dev.read(off, buf)?;
        if self.broken.get() && off == 512 {
            buf.fill(0);
        }
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        self.dev.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        self.dev.flush()
    }
}

#[test]
fn a_flush_that_cannot_write_fsinfo_stops_every_later_change() {
    let broken = std::rc::Rc::new(std::cell::Cell::new(false));
    let dev = FsInfoLost {
        dev: MemDevice::new(mkfs::image(SMALL, 1)),
        broken: broken.clone(),
    };
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    put(&mut vol, root, "a", b"a", 1);
    broken.set(true);
    assert_eq!(vol.flush(), Err(Error::BadBpb(BpbFault::FsInfo)));
    assert_eq!(vol.create_file(root, "b", t0()).err(), Some(Error::Failed));
    assert_eq!(vol.flush(), Err(Error::Failed));
    assert_eq!(vol.close().err(), Some(Error::Failed));
}
