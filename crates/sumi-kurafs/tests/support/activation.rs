//! The public writer, reader and repair worker must agree on one disposable image.
use std::{cell::RefCell, rc::Rc, vec::Vec};
use sumi_kurafs::{
    BLOCK, Disk, DiskError, Error, FormatOptions, MIN_POOL_BYTES, Mode, ObjKind, OpenError, Owner,
    Pool, ROOT_OBJ, RepairProgress, RepairWorker, SECTOR, VolumeKind,
    format::{
        Label,
        ledger::{Device, Ledger},
    },
    health::{State, diagnose},
    sim::SimDisk,
};

const PAGE: u64 = BLOCK as u64;
const CONTENT: [u8; BLOCK] = [0x6d; BLOCK];
const DEVICE: Device = Device {
    pool: [1; 16],
    device: [2; 16],
    blocks: MIN_POOL_BYTES / PAGE,
};

#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Write(u64, usize),
    Flush,
}
use Attempt::{Flush, Write};

struct Media {
    disk: SimDisk,
    attempts: Vec<Attempt>,
    lose: Option<u64>,
}

impl Media {
    fn new(disk: SimDisk) -> Self {
        Self {
            disk,
            attempts: Vec::new(),
            lose: None,
        }
    }

    // Reopen only from durable bytes. A volatile write cannot satisfy this test.
    fn restart(&mut self) {
        self.disk = SimDisk::from_image(self.disk.image().to_vec());
        self.attempts.clear();
        self.lose = None;
    }

    /// Find actual payload copies independently of the engine's chunk map.
    fn copies(&self) -> Vec<u64> {
        self.disk
            .image()
            .chunks_exact(BLOCK)
            .enumerate()
            .filter_map(|(i, b)| (b == CONTENT).then_some(i as u64 * PAGE))
            .collect()
    }
}

struct Access(Rc<RefCell<Media>>, bool);

impl Clone for Access {
    fn clone(&self) -> Self {
        Self(self.0.clone(), false)
    }
}

impl Disk for Access {
    fn size(&self) -> u64 {
        self.0.borrow().disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let mut m = self.0.borrow_mut();
        m.attempts.push(Write(off, buf.len()));
        assert!(self.1, "write through cloned reader");
        if m.lose == Some(off) {
            m.lose = None;
            return Ok(());
        }
        m.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        let mut m = self.0.borrow_mut();
        m.attempts.push(Flush);
        assert!(self.1, "flush through cloned reader");
        m.disk.flush()
    }
}

fn repair(pool: &mut Pool<Access>) -> Result<RepairProgress, Error> {
    let mut worker = RepairWorker::default();
    for _ in 0..500 {
        let result = worker.step(pool, 16);
        if result != Ok(RepairProgress::Checking) {
            return result;
        }
    }
    panic!("worker made no progress");
}

fn reject(media: &Media, locations: &[u64], page: &[u8; BLOCK], old: bool) {
    let mut image = media.disk.image().to_vec();
    for &off in locations {
        image[off as usize..][..BLOCK].copy_from_slice(page);
    }
    let mut disk = Access(
        Rc::new(RefCell::new(Media::new(SimDisk::from_image(image)))),
        true,
    );
    for result in [
        Pool::open(&mut disk, Mode::ReadWrite).err(),
        Pool::open_at(&mut disk, 0, Mode::ReadWrite).err(),
    ] {
        if old {
            assert_eq!(result, Some(OpenError::Unsupported));
        } else {
            assert!(matches!(result, Some(OpenError::Damaged(_))), "{result:?}");
        }
    }
    assert!(disk.0.borrow().attempts.is_empty());
}

#[test]
fn damaged_duplicate_survives_restart_quarantine_and_live_relocation() {
    let owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    let media = Rc::new(RefCell::new(Media::new(SimDisk::new(MIN_POOL_BYTES))));
    let mut pool = Pool::format(
        Access(media.clone(), true),
        &FormatOptions {
            pool_uuid: DEVICE.pool,
            device_uuid: DEVICE.device,
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let vol = pool
        .create_volume("service/accountd", [3; 16], VolumeKind::Service, owner, 2)
        .unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"record", ObjKind::File, owner, 2)
        .unwrap();
    pool.write(vol, file, 0, &CONTENT, 2).unwrap();
    let prior = pool.commit(2).unwrap();
    let old = pool.file_reference(vol, file, 0).unwrap().unwrap().0;
    let mut disk = pool.into_disk();
    let [target, source]: [u64; 2] = media
        .borrow()
        .copies()
        .try_into()
        .expect("two durable service replicas");
    let [low, high] = DEVICE.pages().unwrap().map(|b| b * PAGE);
    let mut before = [0; BLOCK];
    disk.read(high, &mut before).unwrap();
    let mut label = [0; BLOCK];
    disk.read(0, &mut label).unwrap();
    let mut legacy = Label::decode(&label).unwrap();
    assert_eq!(legacy.version, 0x0001_0006);
    legacy.version -= 1;
    let last = MIN_POOL_BYTES - PAGE;
    for labels in [&[last][..], &[0, last]] {
        reject(&media.borrow(), labels, &legacy.encode(), true);
    }

    media.borrow_mut().disk.corrupt(target, &[1]);
    media.borrow_mut().restart();
    let diagnosis = diagnose(&mut disk);
    assert_eq!(diagnosis.state(), State::Degraded);
    assert!(!diagnosis.complete());
    assert_eq!(diagnosis.denied_mutations(), 0);
    let report = diagnosis.report().unwrap();
    assert!(report.repaired.is_empty());
    assert_eq!(report.replica_faults.len(), 1);
    assert_eq!(report.replica_faults[0].fault.physical * PAGE, target);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(pool.check().unwrap(), *report);
    assert_eq!(pool.repair_status().pending, 0);
    let read = |p: &mut Pool<Access>| {
        let mut buf = [0; BLOCK];
        assert_eq!(p.read(vol, file, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, CONTENT);
    };
    read(&mut pool);
    assert_eq!(pool.repair_status().pending, 1);
    assert!(media.borrow().attempts.is_empty());

    media.borrow_mut().lose = Some(target);
    assert!(repair(&mut pool).is_err());
    assert!(pool.is_failed());
    assert_eq!(pool.commit(3), Err(Error::Failed));
    assert_eq!(
        media.borrow().attempts,
        [
            Write(target, BLOCK),
            Flush,
            Write(low, BLOCK),
            Flush,
            Write(high, BLOCK),
            Flush
        ]
    );
    let mut disk = pool.into_disk();
    media.borrow_mut().restart();
    let pages = [low, high].map(|off| {
        let mut b = [0; BLOCK];
        disk.read(off, &mut b).unwrap();
        b
    });
    let ledger = Ledger::decode_pair(DEVICE, &pages[0], &pages[1]).unwrap();
    assert_eq!(ledger.generation, 2);
    assert_eq!(ledger.exclusions.len(), 1);
    let held = &ledger.exclusions[0];
    assert_eq!((held.start * PAGE, held.blocks), (target, 1));
    // A cut before the second ledger write leaves two independently sealed generations.
    reject(&media.borrow(), &[high], &before, false);
    // One sector of the new payload with the old seal also forbids admission.
    before[..SECTOR].copy_from_slice(&pages[1][..SECTOR]);
    reject(&media.borrow(), &[high], &before, false);

    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    read(&mut pool);
    assert!(media.borrow().attempts.is_empty());
    assert_eq!(repair(&mut pool), Ok(RepairProgress::Relocated));
    assert!(pool.repair_status().needs_rescan);
    let new = pool.file_reference(vol, file, 0).unwrap().unwrap().0;
    assert_ne!(new.addr, old.addr);
    assert_eq!(new.checksum, old.checksum);
    let mut disk = pool.into_disk();
    let copies = media.borrow().copies();
    assert_eq!(copies.len(), 3);
    assert!(copies.contains(&source));
    assert!(!copies.contains(&target));
    for op in &media.borrow().attempts {
        if let Write(off, len) = *op {
            for protected in [target, source] {
                assert!(off + len as u64 <= protected || off >= protected + PAGE);
            }
        }
    }

    media.borrow_mut().restart();
    let after = diagnose(&mut disk);
    assert_eq!(after.state(), State::Degraded);
    assert!(!after.complete());
    let report = after.report().unwrap();
    assert_eq!((report.doubly_used, report.leaked), (0, 0));
    assert!(
        report
            .replica_faults
            .iter()
            .any(|f| f.pointer == old && f.fault.physical * PAGE == target)
    );
    assert_eq!(after.denied_mutations(), 0);
    let mut live = Pool::open(disk, Mode::ReadOnly).unwrap();
    assert_eq!(live.file_reference(vol, file, 0), Ok(Some((new, 1))));
    // Each new copy alone must serve the live file without the historical source.
    media.borrow_mut().disk.corrupt(source, &[1]);
    for off in copies.into_iter().filter(|&off| off != source) {
        media.borrow_mut().disk.corrupt(off, &[1]);
        read(&mut live);
        media.borrow_mut().disk.corrupt(off, &[1]);
    }
    media.borrow_mut().disk.corrupt(source, &[1]);
    let mut earlier = Pool::open_at(live.into_disk(), prior, Mode::ReadOnly).unwrap();
    assert_eq!(earlier.file_reference(vol, file, 0), Ok(Some((old, 1))));
    read(&mut earlier);
    assert!(media.borrow().attempts.is_empty());
}
