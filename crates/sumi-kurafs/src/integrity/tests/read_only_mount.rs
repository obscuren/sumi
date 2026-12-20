//! A read-only mount keeps findings in memory only when its service opts in
//! (6I-10; owner ruling 2026-12-19 (b), design Q10): reads record bad copies,
//! damaged units, dated coverage and metadata faults; nothing is queued or
//! written; views, forks and evidence queries record nothing; a reopen
//! forgets it all.
use crate::{
    BLOCK, Disk, DiskError, Error, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner,
    Pool, ROOT_OBJ, VolId, VolumeKind,
    btree::NodeCache,
    format::BlockPtr,
    integrity::{Issue, Replicas, State, Verified},
    sim::SimDisk,
};
use std::{cell::RefCell, rc::Rc, vec::Vec};

const S: u64 = 1_000_000_000;
const NOW: u64 = 1_800_000_000_000_000_000;
const PAGE: u64 = BLOCK as u64;
const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o600,
};

/// One disk shared by the mount and its views. Only the mount's own handle
/// may write; a write through a clone fails the test.
struct Shared {
    disk: Rc<RefCell<SimDisk>>,
    writer: bool,
}

impl Clone for Shared {
    fn clone(&self) -> Self {
        Self {
            disk: self.disk.clone(),
            writer: false,
        }
    }
}

impl Disk for Shared {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        assert!(self.writer, "write through a cloned reader");
        self.disk.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        assert!(self.writer, "flush through a cloned reader");
        self.disk.borrow_mut().flush()
    }
}

/// A pool with two copies of everything in `home/test`: `good` and `bad`,
/// one block each, committed.
struct Fixture {
    disk: Rc<RefCell<SimDisk>>,
    vol: VolId,
    good: ObjId,
    bad: ObjId,
    good_ptr: BlockPtr,
    bad_ptr: BlockPtr,
}

impl Fixture {
    fn new() -> Self {
        let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
        let device = Shared {
            disk: disk.clone(),
            writer: true,
        };
        let opts = FormatOptions {
            pool_uuid: [0x11; 16],
            device_uuid: [0x22; 16],
            install_uuid: [0x49; 16],
            now_ns: S,
        };
        let mut p = Pool::format(device, &opts).unwrap();
        let vol = p
            .create_volume("home/test", [3; 16], VolumeKind::File, OWNER, S)
            .unwrap();
        p.commit(S).unwrap();
        let policy = p.copy_policy(vol).unwrap();
        p.set_copy_policy(vol, policy, 2, false, S).unwrap();
        let mut file = |name: &[u8], byte| {
            let obj = p
                .create(vol, ROOT_OBJ, name, ObjKind::File, OWNER, S)
                .unwrap();
            p.write(vol, obj, 0, &[byte; BLOCK], S).unwrap();
            obj
        };
        let good = file(b"good", 0x61);
        let bad = file(b"bad", 0x62);
        p.commit(2 * S).unwrap();
        let mut ptr = |obj| p.file_reference(vol, obj, 0).unwrap().unwrap().0;
        let (good_ptr, bad_ptr) = (ptr(good), ptr(bad));
        let fixture = Fixture {
            disk,
            vol,
            good,
            bad,
            good_ptr,
            bad_ptr,
        };
        assert_eq!(fixture.copies(&p, &good_ptr).len(), 2);
        drop(p);
        fixture
    }

    /// The pool, opened afresh on the disk.
    fn open(&self, mode: Mode) -> Pool<Shared> {
        let device = Shared {
            disk: self.disk.clone(),
            writer: true,
        };
        Pool::open(device, mode).unwrap()
    }

    /// The mount that opted in.
    fn observing(&self) -> Pool<Shared> {
        let mut p = self.open(Mode::ReadOnly);
        assert!(!p.observing_in_memory());
        p.observe_read_only_mount().unwrap();
        assert!(p.observing_in_memory());
        p
    }

    /// The byte offset of each copy of `ptr`.
    fn copies<D: Disk>(&self, p: &Pool<D>, ptr: &BlockPtr) -> Vec<u64> {
        p.store
            .chunks()
            .locate(ptr.addr, ptr.blocks)
            .unwrap()
            .into_iter()
            .flatten()
            .map(|at| at * PAGE)
            .collect()
    }

    /// The first copy of `good` and every copy of `bad` turn bad.
    fn damage<D: Disk>(&self, p: &Pool<D>) {
        let first = self.copies(p, &self.good_ptr)[0];
        self.disk.borrow_mut().corrupt(first, &[1]);
        for at in self.copies(p, &self.bad_ptr) {
            self.disk.borrow_mut().corrupt(at, &[1]);
        }
    }

    /// The first copy of the volume's root node turns bad, and nothing of it
    /// is cached.
    fn damage_metadata<D: Disk>(&self, p: &mut Pool<D>) {
        let root = p.vol(self.vol).unwrap().disk_root.unwrap();
        let first = self.copies(p, &root)[0];
        self.disk.borrow_mut().corrupt(first + 9, &[1]);
        p.cache = NodeCache::new();
    }

    /// Read both files whole, at `NOW`.
    fn read_both<D: Disk>(&self, p: &mut Pool<D>) {
        let mut buf = [0; BLOCK];
        assert_eq!(
            p.read_at_time(self.vol, self.good, 0, &mut buf, NOW),
            Ok(BLOCK)
        );
        assert_eq!(buf, [0x61; BLOCK]);
        assert!(matches!(
            p.read_at_time(self.vol, self.bad, 0, &mut buf, NOW),
            Err(Error::Damaged(_))
        ));
    }

    fn writes(&self) -> u64 {
        self.disk.borrow().writes()
    }
}

/// Nothing to queue, checkpoint or write.
fn quiet<D: Disk>(p: &Pool<D>) {
    let repair = p.repair_status();
    assert_eq!((repair.pending, repair.refused), (0, 0));
    assert!(!p.integrity_pending());
    assert!(!p.fault_unwritten());
    assert!(!p.fault_unwritten_at_stop());
    assert!(!p.repair_runnable());
}

/// The evidence of a pool that recorded nothing about either file.
fn unrecorded<D: Disk>(f: &Fixture, p: &mut Pool<D>) {
    for obj in [f.good, f.bad] {
        let r = p.integrity(f.vol, obj).unwrap();
        assert_eq!(r.state(), State::Unknown);
        assert_eq!(r.details().count(), 0);
        assert_eq!(r.verified(), Verified::Absent);
    }
    assert_eq!(p.integrity_unresolved(), 0);
    assert!(!p.fault_recorded());
}

#[test]
fn reads_record_a_bad_copy_a_damaged_unit_and_dated_coverage() {
    let f = Fixture::new();
    let mut p = f.observing();
    f.damage(&p);
    let writes = f.writes();
    f.read_both(&mut p);
    let good = p.integrity(f.vol, f.good).unwrap();
    assert_eq!(good.state(), State::Verified);
    assert_eq!(good.verified(), Verified::At(NOW));
    assert_eq!(good.verified_bytes(), PAGE);
    assert_eq!(good.replicas(), Replicas::Degraded);
    let d = good.details().next().unwrap();
    assert_eq!((d.offset, d.length, d.issue), (0, PAGE, Issue::Degraded));
    let bad = p.integrity(f.vol, f.bad).unwrap();
    assert_eq!(bad.state(), State::Damaged);
    assert_eq!(bad.replicas(), Replicas::Unavailable);
    let d = bad.details().next().unwrap();
    assert_eq!((d.offset, d.length, d.issue), (0, PAGE, Issue::Damaged));
    assert_eq!(p.integrity_unresolved(), 2);
    // Data findings belong to their rows: no fault without a file.
    assert!(!p.fault_recorded());
    quiet(&p);
    assert_eq!(p.commit(NOW), Err(Error::ReadOnly));
    assert_eq!(f.writes(), writes, "a read-only mount never writes");
}

#[test]
fn without_the_opt_in_a_read_only_mount_records_nothing() {
    let f = Fixture::new();
    let mut p = f.open(Mode::ReadOnly);
    f.damage(&p);
    f.read_both(&mut p);
    f.damage_metadata(&mut p);
    assert!(p.stat(f.vol, f.good).is_ok());
    unrecorded(&f, &mut p);
    quiet(&p);
    assert!(!p.observing_in_memory());
}

#[test]
fn a_metadata_fault_is_a_known_fault_in_memory() {
    let f = Fixture::new();
    let mut p = f.observing();
    let writes = f.writes();
    f.damage_metadata(&mut p);
    assert!(p.stat(f.vol, f.good).is_ok());
    assert!(p.fault_recorded());
    quiet(&p);
    assert_eq!(f.writes(), writes);
    // Lost at unmount: a later mount, writable or not, does not know it.
    drop(p);
    assert!(!f.observing().fault_recorded());
    assert!(!f.open(Mode::ReadWrite).fault_recorded());
}

#[test]
fn only_the_read_only_mount_may_opt_in() {
    let f = Fixture::new();
    let mut writable = f.open(Mode::ReadWrite);
    assert_eq!(writable.observe_read_only_mount(), Err(Error::Invalid));
    assert!(!writable.observing_in_memory());
    // A view of a writable pool is read-only, but it is not the mount.
    let mut view = writable.recovery_read_view().unwrap();
    assert!(!view.store.observing());
    f.damage(&view);
    f.read_both(&mut view);
    assert_eq!(view.store.integrity.len(), 0);
    assert!(!view.fault_recorded());
    drop(view);
    drop(writable);
    // Asking twice changes nothing.
    let mut p = f.observing();
    p.observe_read_only_mount().unwrap();
    assert!(p.observing_in_memory());
}

#[test]
fn views_readers_and_forks_never_inherit_it() {
    let f = Fixture::new();
    let mut p = f.observing();
    assert!(!p.store.reader().observing());
    assert!(!p.store.map_reader(|d| d).observing());
    assert!(!p.store.fork().observing());
    assert!(!p.trial().store.observing());
    // The writer is busy elsewhere: no recovery view of a read-only mount.
    assert!(matches!(p.recovery_read_view(), Err(Error::ReadOnly)));
    f.damage(&p);
    let writes = f.writes();
    let mut view = p.scan_view(|d| d);
    assert!(!view.store.observing());
    f.read_both(&mut view);
    f.damage_metadata(&mut view);
    assert!(view.stat(f.vol, f.good).is_ok());
    assert_eq!(view.store.integrity.len(), 0);
    assert!(!view.fault_recorded());
    drop(view);
    // The mount itself learned nothing from its view, and still records.
    assert_eq!(p.store.integrity.len(), 0);
    assert!(!p.fault_recorded());
    f.read_both(&mut p);
    assert_eq!(p.integrity_unresolved(), 2);
    assert_eq!(f.writes(), writes);
}

#[test]
fn file_evidence_records_nothing() {
    let f = Fixture::new();
    let mut p = f.observing();
    f.damage_metadata(&mut p);
    let evidence = p.file_evidence(f.vol, f.good, None, |_, _| true).unwrap();
    assert_eq!(evidence.unwrap().record.state(), State::Unknown);
    assert!(p.integrity(f.vol, f.good).is_ok());
    assert!(!p.fault_recorded(), "resolving evidence records nothing");
    assert_eq!(p.store.integrity.len(), 0);
    // The mount still observes afterwards.
    assert!(p.observing_in_memory());
    p.cache = NodeCache::new();
    assert!(p.stat(f.vol, f.good).is_ok());
    assert!(p.fault_recorded());
}

#[test]
fn a_reopen_forgets_everything() {
    let f = Fixture::new();
    let mut p = f.observing();
    f.damage(&p);
    f.read_both(&mut p);
    f.damage_metadata(&mut p);
    assert!(p.stat(f.vol, f.good).is_ok());
    assert_eq!(p.integrity_unresolved(), 2);
    assert!(p.fault_recorded());
    drop(p);
    let mut again = f.observing();
    unrecorded(&f, &mut again);
    // A writable mount after it looks healthier: the accepted Q3 limit.
    drop(again);
    let mut writable = f.open(Mode::ReadWrite);
    unrecorded(&f, &mut writable);
}
