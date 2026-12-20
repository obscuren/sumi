//! The installation state `accountd` asks for (KuraFS 6M-3): each state of the record as
//! `install_state` answers it, and `provision`, which commits the outstanding account record
//! before it marks provisioning complete, ends a fresh installation's fresh state, is
//! idempotent, and writes nothing on a read-only pool.

use std::cell::Cell;
use std::rc::Rc;

use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{Disk, DiskError, FormatOptions, Mode, Pool};
use sumi_proto::homes::{InstallState, Installation};

use super::{DENIED, NOW, POOL_UUID, put, root, test_uuid};
use crate::{Completed, Fs};
use sumi_proto::IO;

fn options() -> FormatOptions {
    FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [7; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    }
}

/// A fresh installation (6M-3) with its storage volume made, committed.
fn fresh() -> Fs<SimDisk> {
    let pool = Pool::format_fresh_install(SimDisk::new(64 << 20), &options()).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    fs.open_storage("accountd", NOW).unwrap();
    fs.commit(NOW).unwrap();
    fs
}

fn state(fs: &Fs<SimDisk>) -> InstallState {
    fs.install_state().unwrap()
}

#[test]
fn each_record_state_is_answered() {
    let fs = fresh();
    assert_eq!(
        state(&fs),
        InstallState {
            installation: Installation::Fresh,
            writable: true
        }
    );
    let plain = Pool::format(SimDisk::new(64 << 20), &options()).unwrap();
    let mut plain = Fs::new(plain, POOL_UUID, test_uuid);
    assert_eq!(state(&plain).installation, Installation::Unprovisioned);
    plain.commit(NOW).unwrap();
    // Nothing outstanding: marked at the last commit, with no commit of its own.
    let last = plain.pool().last_commit();
    assert_eq!(plain.provision(NOW), Ok(Some(last)));
    assert_eq!(plain.pool().last_commit(), last);
    assert_eq!(state(&plain).installation, Installation::Provisioned);
    // Read-only: the state as it is, and not writable.
    let disk = fresh().into_pool().into_disk();
    let ro = Fs::new(
        Pool::open(disk, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(
        state(&ro),
        InstallState {
            installation: Installation::Fresh,
            writable: false
        }
    );
}

#[test]
fn provision_commits_the_record_then_ends_the_fresh_state() {
    let mut fs = fresh();
    let storage = fs.open_storage("accountd", NOW).unwrap();
    // The account record, written and not committed.
    put(
        &mut fs,
        storage,
        "passwd",
        &root(),
        b"root:0:0:root:/home/root:/bin/fude\n",
    )
    .unwrap();
    let before = fs.pool().last_commit();
    assert!(fs.pool().dirty_blocks() > 0);
    let boundary = fs.provision(NOW + 1).unwrap().unwrap();
    let record = fs.pool().install_record().unwrap();
    assert!(!record.fresh);
    // The boundary is the commit that holds the record.
    assert_eq!(record.provisioned, Some(boundary));
    assert!(boundary > before);
    assert_eq!(boundary, fs.pool().last_commit());
    assert_eq!(fs.pool().dirty_blocks(), 0);
    assert_eq!(state(&fs).installation, Installation::Provisioned);
    // Again: nothing more is written, and it answers Ok, marked before.
    let generation = record.generation;
    assert_eq!(fs.provision(NOW + 2), Ok(None));
    let again = fs.pool().install_record().unwrap();
    assert_eq!(
        (again.generation, again.provisioned),
        (generation, Some(boundary))
    );
    assert_eq!(fs.pool().last_commit(), boundary);
    // Durable: a new open sees it, and the record at the boundary holds the file.
    let disk = fs.into_pool().into_disk();
    let mut at = Pool::open_at(disk, boundary, Mode::ReadOnly).unwrap();
    assert_eq!(at.install_record().unwrap().provisioned, Some(boundary));
    let vol = at.volume("service/accountd").unwrap().unwrap();
    assert!(
        at.lookup(vol, sumi_kurafs::ROOT_OBJ, b"passwd")
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_read_only_pool_is_not_provisioned() {
    let disk = fresh().into_pool().into_disk();
    let mut ro = Fs::new(
        Pool::open(disk, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(ro.provision(NOW), Err(DENIED));
    let record = ro.pool().install_record().unwrap();
    assert!(record.fresh && record.provisioned.is_none());
}

/// An installation already provisioned answers `Ok` (marked before) also on a read-only pool:
/// a repeated `PROVISION` after a restart into a read-only boot is not an error.
#[test]
fn a_read_only_pool_already_provisioned_answers_ok() {
    let mut fs = fresh();
    let boundary = fs.provision(NOW).unwrap().unwrap();
    let disk = fs.into_pool().into_disk();
    let mut ro = Fs::new(
        Pool::open(disk, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(ro.provision(NOW), Ok(None));
    assert_eq!(
        ro.pool().install_record().unwrap().provisioned,
        Some(boundary)
    );
}

/// A failed pool is not writable, and `PROVISION` on it is refused with nothing marked: the
/// commit fails the pool, and the pool's own refusal answers.
#[test]
fn a_failed_pool_is_not_writable_and_is_not_provisioned() {
    let left = Rc::new(Cell::new(u64::MAX));
    let disk = FlushesLeft {
        disk: SimDisk::new(64 << 20),
        left: left.clone(),
    };
    let pool = Pool::format_fresh_install(disk, &options()).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    let storage = fs.open_storage("accountd", NOW).unwrap();
    put(
        &mut fs,
        storage,
        "passwd",
        &root(),
        b"root:0:0::/:/bin/fude\n",
    )
    .unwrap();
    left.set(0);
    // The commit fails: `IO`, and the pool is failed.
    assert_eq!(fs.provision(NOW), Err(IO));
    assert!(fs.pool().is_failed());
    assert_eq!(
        fs.install_state().unwrap(),
        InstallState {
            installation: Installation::Fresh,
            writable: false
        }
    );
    // The flushes work again; the pool stays failed and is still refused, the completion
    // step too, before it reads the record.
    left.set(u64::MAX);
    assert_eq!(fs.provision(NOW), Err(IO));
    assert_eq!(fs.complete_provisioning(&[], NOW), Err(IO));
    let record = fs.pool().install_record().unwrap();
    assert!(record.fresh && record.provisioned.is_none());
}

/// A disk whose flushes fail with `Io` once `left` of them have been made (the sim's own fault
/// hooks are the library's tests' alone).
struct FlushesLeft {
    disk: SimDisk,
    left: Rc<Cell<u64>>,
}

impl Disk for FlushesLeft {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        match self.left.get() {
            0 => Err(DiskError::Io),
            n => {
                self.left.set(n - 1);
                self.disk.flush()
            }
        }
    }
}

/// `PROVISION` answering `IO` is no answer (6M-3a review): here the mark's first record copy is
/// flushed and the second copy's flush fails, so the call answers `IO` and the pool is failed,
/// yet the mark is durable: a new open, where `accountd`'s restart asks again, finds the
/// installation provisioned.
#[test]
fn an_io_answer_can_hide_a_durable_mark() {
    let left = Rc::new(Cell::new(u64::MAX));
    let disk = FlushesLeft {
        disk: SimDisk::new(64 << 20),
        left: left.clone(),
    };
    let pool = Pool::format_fresh_install(disk, &options()).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    fs.open_storage("accountd", NOW).unwrap();
    fs.commit(NOW).unwrap();
    // Nothing outstanding: the mark is the record change alone, whose first copy is flushed.
    left.set(1);
    assert_eq!(fs.provision(NOW), Err(IO));
    assert!(fs.pool().is_failed());
    let disk = fs.into_pool().into_disk();
    left.set(u64::MAX);
    let again = Fs::new(
        Pool::open(disk, Mode::ReadWrite).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(
        again.install_state().unwrap().installation,
        Installation::Provisioned
    );
    assert!(!again.pool().install_record().unwrap().fresh);
}

/// The account record of root and `carol` (1000), in the storage of `fs`, uncommitted.
const PASSWD: &[u8] =
    b"root:0:0:root:/home/root:/bin/fude\ncarol:1000:1000::/home/carol:/bin/fude\n";

fn save_record(fs: &mut Fs<SimDisk>, passwd: &[u8], retired: &[u8]) {
    let storage = fs.open_storage("accountd", NOW).unwrap();
    put(fs, storage, "passwd", &root(), passwd).unwrap();
    put(fs, storage, "retired", &root(), retired).unwrap();
}

fn marked(boundary: Option<u64>, homes_missing: usize) -> Completed {
    Completed {
        marked: boundary,
        homes_missing,
    }
}

/// `PROVISION` (6M-3b, `complete_provisioning`): with no account record saved it is
/// `NOT_FOUND` and the installation stays fresh; with one, the first administrator's home is
/// made, and the boundary is a commit that holds the record and the home. Marked before, it
/// writes nothing; a read-only pool is refused before anything is read.
#[test]
fn completion_makes_the_record_s_homes_then_marks() {
    let mut fs = fresh();
    assert_eq!(
        fs.complete_provisioning(&[], NOW),
        Err(sumi_proto::NOT_FOUND)
    );
    assert_eq!(state(&fs).installation, Installation::Fresh);
    save_record(&mut fs, PASSWD, b"1000\n");
    assert_eq!(fs.pool_mut().volume("home/carol").unwrap(), None);
    let done = fs.complete_provisioning(&[], NOW + 1).unwrap();
    let boundary = done.marked.unwrap();
    assert_eq!(done.homes_missing, 0);
    assert_eq!(state(&fs).installation, Installation::Provisioned);
    assert_eq!(fs.pool().dirty_blocks(), 0);
    let generation = fs.pool().install_record().unwrap().generation;
    assert_eq!(fs.complete_provisioning(&[], NOW + 2), Ok(marked(None, 0)));
    assert_eq!(fs.pool().install_record().unwrap().generation, generation);
    let disk = fs.into_pool().into_disk();
    let mut at = Pool::open_at(disk, boundary, Mode::ReadOnly).unwrap();
    assert!(at.volume("home/carol").unwrap().is_some());
    // Already marked, opened read-only: `Ok`, marked before, and nothing written.
    let disk = at.into_disk();
    let mut ro = Fs::new(
        Pool::open(disk, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(ro.complete_provisioning(&[], NOW + 3), Ok(marked(None, 0)));
    assert_eq!(ro.pool().install_record().unwrap().generation, generation);
    assert_eq!(ro.pool().dirty_blocks(), 0);
    // A read-only fresh pool with a record: refused, nothing marked.
    let fresh_ro = {
        let mut fs = fresh();
        save_record(&mut fs, PASSWD, b"1000\n");
        fs.commit(NOW).unwrap();
        fs.into_pool().into_disk()
    };
    let mut ro = Fs::new(
        Pool::open(fresh_ro, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(ro.complete_provisioning(&[], NOW), Err(DENIED));
    assert!(ro.pool().install_record().unwrap().fresh);
}

/// A pending home removal is resolved by the record before the mark (as `RECONCILE` does):
/// `carol` removed in the record, and her home's removal ticket finished.
#[test]
fn completion_resolves_pending_home_removals_first() {
    let mut fs = fresh();
    save_record(&mut fs, PASSWD, b"1000\n");
    fs.make_home("carol", 1000, 1000, &[], false, NOW).unwrap();
    fs.prepare_removal("carol", 1000, true, &[], NOW).unwrap();
    assert_eq!(fs.pool().pending_homes().unwrap().len(), 1);
    // The record without her: the removal went through (`put` does not truncate).
    let storage = fs.open_storage("accountd", NOW).unwrap();
    fs.unlink(storage, "passwd", &root(), NOW).unwrap();
    save_record(&mut fs, b"root:0:0:root:/home/root:/bin/fude\n", b"1000\n");
    let done = fs.complete_provisioning(&[], NOW + 1).unwrap();
    assert!(done.marked.is_some());
    // root's home is made after the ticket is resolved (`make_home` refuses while one is
    // pending, so homes made first would all be missing).
    assert_eq!(done.homes_missing, 0);
    assert!(fs.pool().pending_homes().unwrap().is_empty());
    assert_eq!(fs.pool_mut().volume("home/carol").unwrap(), None);
}

/// KuraFS 6M-3b-2 (review round 2): removals before homes, directly. The old `carol` (1000,
/// retired) has a removal pending and a new `carol` (1001) is in the record: her home is the
/// new one, made after the old one is removed, owned by 1001.
#[test]
fn completion_removes_before_it_makes_homes() {
    let mut fs = fresh();
    save_record(&mut fs, PASSWD, b"1000\n");
    fs.make_home("carol", 1000, 1000, &[], false, NOW).unwrap();
    fs.prepare_removal("carol", 1000, true, &[], NOW).unwrap();
    let storage = fs.open_storage("accountd", NOW).unwrap();
    fs.unlink(storage, "passwd", &root(), NOW).unwrap();
    let again = b"root:0:0:root:/home/root:/bin/fude\ncarol:1001:1001::/home/carol:/bin/fude\n";
    save_record(&mut fs, again, b"1000\n");
    let done = fs.complete_provisioning(&[], NOW + 1).unwrap();
    assert!(done.marked.is_some());
    assert_eq!(done.homes_missing, 0);
    let home = fs.volume_root("home/carol").unwrap();
    assert_eq!(fs.stat(home).unwrap().uid, 1001);
}

/// The refusals come before any read: a read-only fresh pool with no record is
/// `ACCESS_DENIED`, not the read's `NOT_FOUND`; a failed pool with no record is `IO`, not
/// `NOT_FOUND` (review round 2, S5/S6).
#[test]
fn completion_refuses_before_it_reads() {
    let empty = {
        let mut fs = fresh();
        fs.open_storage("accountd", NOW).unwrap();
        fs.commit(NOW).unwrap();
        fs.into_pool().into_disk()
    };
    let mut ro = Fs::new(
        Pool::open(empty, Mode::ReadOnly).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(ro.complete_provisioning(&[], NOW), Err(DENIED));
    let left = Rc::new(Cell::new(u64::MAX));
    let disk = FlushesLeft {
        disk: SimDisk::new(64 << 20),
        left: left.clone(),
    };
    let pool = Pool::format_fresh_install(disk, &options()).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    let storage = fs.open_storage("accountd", NOW).unwrap();
    put(&mut fs, storage, "group", &root(), b"root:0:\n").unwrap();
    left.set(0);
    assert_eq!(fs.provision(NOW), Err(IO));
    assert!(fs.pool().is_failed());
    left.set(u64::MAX);
    assert_eq!(fs.complete_provisioning(&[], NOW), Err(IO));
}

/// A pending removal the record cannot resolve (its retired numbers do not read) refuses the
/// step with `RECONCILE`'s `IO`, and nothing is marked.
#[test]
fn completion_refuses_a_removal_it_cannot_resolve() {
    let mut fs = fresh();
    save_record(&mut fs, PASSWD, b"1000\n");
    fs.make_home("carol", 1000, 1000, &[], false, NOW).unwrap();
    fs.prepare_removal("carol", 1000, true, &[], NOW).unwrap();
    save_record(&mut fs, PASSWD, b"invalid\n");
    assert_eq!(fs.complete_provisioning(&[], NOW + 1), Err(IO));
    let record = fs.pool().install_record().unwrap();
    assert!(record.fresh && record.provisioned.is_none());
}

/// A home that cannot be made (here: no new volume id) is skipped and counted, and the mark is
/// still made: as at the start, it is made at the next start.
#[test]
fn a_home_that_cannot_be_made_is_counted_and_the_mark_made() {
    fn no_id() -> Result<[u8; 16], sumi_proto::Status> {
        Err(IO)
    }
    let mut fs = fresh();
    save_record(&mut fs, PASSWD, b"1000\n");
    fs.commit(NOW).unwrap();
    let disk = fs.into_pool().into_disk();
    let mut fs = Fs::new(Pool::open(disk, Mode::ReadWrite).unwrap(), POOL_UUID, no_id);
    let done = fs.complete_provisioning(&[], NOW + 1).unwrap();
    // root's home and carol's.
    assert_eq!(done.homes_missing, 2);
    assert!(done.marked.is_some());
    assert_eq!(state(&fs).installation, Installation::Provisioned);
}
