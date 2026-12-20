//! The installation state `accountd` asks for (KuraFS 6M-3): each state of the record as
//! `install_state` answers it, and `provision`, which commits the outstanding account record
//! before it marks provisioning complete, ends a fresh installation's fresh state, is
//! idempotent, and writes nothing on a read-only pool.

use std::cell::Cell;
use std::rc::Rc;

use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, Pool};
use sumi_proto::homes::{InstallState, Installation};

use super::policy::FlushFails;
use super::{DENIED, NOW, POOL_UUID, put, root, test_uuid};
use crate::Fs;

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
    let fail = Rc::new(Cell::new(false));
    let disk = FlushFails {
        disk: SimDisk::new(64 << 20),
        fail: fail.clone(),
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
    fail.set(true);
    assert!(fs.provision(NOW).is_err());
    assert!(fs.pool().is_failed());
    assert_eq!(
        fs.install_state().unwrap(),
        InstallState {
            installation: Installation::Fresh,
            writable: false
        }
    );
    // The flushes work again; the pool stays failed and is still refused.
    fail.set(false);
    assert!(fs.provision(NOW).is_err());
    let record = fs.pool().install_record().unwrap();
    assert!(record.fresh && record.provisioned.is_none());
}
