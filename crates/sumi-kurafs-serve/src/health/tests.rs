//! Health events from the service (6I-8): producers, pacing, retries,
//! acknowledgements and the read-only warning.
mod alert;
mod dates;
mod live;
mod loss;
mod notice;
mod pressure;

use super::*;
use crate::Fs;
use alloc::{rc::Rc, vec, vec::Vec};
use core::cell::RefCell;
use sumi_kurafs::{
    Audit, BLOCK, DiskError, FormatOptions, MIN_POOL_BYTES, NoticeFile, ObjKind, Owner, ROOT_OBJ,
    VolId, VolumeKind, sim::SimDisk,
};
use sumi_ramfs::Who;

const NOW: u64 = 1_800_000_000_000_000_000;
/// The alert instances of every test's `Health`: everyone's, then the administrators'.
const IDS: Instances = Instances::new(0xe0e0, 0xfeed);
const SECOND: u64 = 1_000_000_000;
const OWNER: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};

fn who() -> Who {
    Who {
        uid: 7,
        groups: vec![7],
    }
}

/// Clones share the storage, as `kurafsd`'s device does. The flag fails
/// every flush.
#[derive(Clone)]
struct Device(Rc<RefCell<SimDisk>>, Rc<core::cell::Cell<bool>>);
impl Disk for Device {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, data: &[u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().write(off, data)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        if self.1.get() {
            return Err(DiskError::Io);
        }
        self.0.borrow_mut().flush()
    }
}
type TestFs = Fs<Device>;

/// A pool with `home/test/private-name`, owned by UID 7.
fn fresh() -> (TestFs, VolId, ObjId) {
    let (fs, _, v, f) = fresh_on();
    (fs, v, f)
}

fn fresh_on() -> (TestFs, Device, VolId, ObjId) {
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let disk = Device(
        Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        Rc::default(),
    );
    let mut pool = Pool::format(disk.clone(), &opts).unwrap();
    let v = pool
        .create_volume("home/test", [3; 16], VolumeKind::File, OWNER, NOW)
        .unwrap();
    pool.create_volume("service/db", [4; 16], VolumeKind::Service, OWNER, NOW)
        .unwrap();
    let f = file(&mut pool, v, ROOT_OBJ, b"private-name");
    pool.commit(NOW).unwrap();
    (Fs::new(pool, [1; 16], || Ok([6; 16])), disk, v, f)
}

fn file(pool: &mut Pool<Device>, v: VolId, dir: ObjId, name: &[u8]) -> ObjId {
    let f = pool
        .create(v, dir, name, ObjKind::File, OWNER, NOW)
        .unwrap();
    pool.write(v, f, 0, &[0x5c; BLOCK], NOW).unwrap();
    f
}

fn range(fs: &mut TestFs, v: VolId, f: ObjId) -> FileRange {
    let stat = fs.pool_mut().stat(v, f).unwrap();
    FileRange {
        volume: [3; 16],
        object: f,
        owner: stat.uid,
        data_generation: stat.data_gen,
        offset: 0,
        length: stat.size,
        snapshot: None,
    }
}

fn events(pool: &Pool<Device>) -> Vec<Audit> {
    pool.events_since(0).copied().collect()
}

/// The same time on both clocks.
fn at(t: u64) -> Dates {
    Dates { raw: t, wall: t }
}

fn reasons(h: &Health) -> Vec<Reason> {
    h.owed.iter().map(|o| o.reason).collect()
}

/// Turns until idle, at most `n`, each `GAP_NS` apart.
fn drain(h: &mut Health, fs: &mut TestFs, mut mono: u64, n: usize) -> u64 {
    for _ in 0..n {
        match h.deadline(fs.pool()) {
            Some(at) => mono = mono.max(at),
            None => break,
        }
        h.turn(fs.pool_mut(), mono, at(NOW)).unwrap();
    }
    mono
}

#[test]
fn each_outcome_owes_its_event_and_others_owe_nothing() {
    use RepairProgress as P;
    let (mut fs, v, f) = fresh();
    let live = range(&mut fs, v, f);
    let saved = FileRange {
        snapshot: Some(1),
        ..live
    };
    let cases = [
        (
            Signal::Repair(RepairSubject::File(live), P::Verified),
            Some(Reason::FileRepaired),
        ),
        (
            Signal::Repair(RepairSubject::File(live), P::Relocated),
            Some(Reason::FileRepaired),
        ),
        (
            Signal::Repair(RepairSubject::File(live), P::NoSource),
            Some(Reason::FileDamaged),
        ),
        (
            Signal::Repair(RepairSubject::File(saved), P::NoSource),
            Some(Reason::HealthAlert),
        ),
        (
            Signal::Repair(RepairSubject::File(saved), P::Verified),
            None,
        ),
        (
            Signal::Repair(RepairSubject::Metadata, P::Verified),
            Some(Reason::MetadataRepaired),
        ),
        (
            Signal::Repair(RepairSubject::Metadata, P::Relocated),
            Some(Reason::MetadataRepaired),
        ),
        (
            Signal::Repair(RepairSubject::Metadata, P::NoSource),
            Some(Reason::HealthAlert),
        ),
        (Signal::Scrub(Phase::Clean), Some(Reason::ScrubVerified)),
        (Signal::Scrub(Phase::Unresolved), Some(Reason::HealthAlert)),
        (Signal::Scrub(Phase::Failed), None),
        (Signal::Scrub(Phase::Cancelled), None),
    ];
    for (signal, want) in cases {
        let mut h = Health::new(fs.pool(), IDS);
        h.note(signal);
        assert_eq!(
            reasons(&h),
            want.into_iter().collect::<Vec<_>>(),
            "{signal:?}"
        );
    }
    for p in [P::Idle, P::Checking, P::Stale, P::Blocked, P::AlreadyGood] {
        let mut h = Health::build(0, IDS);
        h.note(Signal::Repair(RepairSubject::File(live), p));
        h.note(Signal::Repair(RepairSubject::Metadata, p));
        assert!(h.owed.is_empty(), "{p:?}");
    }
}

#[test]
fn repeats_coalesce_and_the_owed_list_is_bounded() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::build(0, IDS);
    let damaged = Signal::Repair(RepairSubject::File(r), RepairProgress::NoSource);
    h.note(damaged);
    h.note(damaged);
    h.note(Signal::Scrub(Phase::Clean));
    h.note(Signal::Scrub(Phase::Clean));
    assert_eq!(reasons(&h), [Reason::FileDamaged, Reason::ScrubVerified]);
    // Reported once per mount, even after its commit.
    h.owed.clear();
    h.note(damaged);
    assert!(h.owed.is_empty());
    for n in 0..OWED as u64 + 3 {
        let other = FileRange {
            object: ObjId(1000 + n),
            ..r
        };
        h.note(Signal::Repair(
            RepairSubject::File(other),
            RepairProgress::NoSource,
        ));
    }
    assert_eq!((h.owed.len(), h.lost()), (OWED, 3));
    // Only queued files are marked; the mark is bounded.
    assert_eq!(h.reported.len(), OWED + 1);
    for n in 0..REPORTED as u64 {
        h.owed.clear();
        let other = FileRange {
            object: ObjId(5000 + n),
            ..r
        };
        h.note(Signal::Repair(
            RepairSubject::File(other),
            RepairProgress::Verified,
        ));
    }
    assert_eq!(h.reported.len(), REPORTED);
}

#[test]
fn a_stale_owed_acknowledgement_is_retired_without_a_commit() {
    let (mut fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    h.acks.push((7, 999));
    let commit = fs.pool().last_commit();
    assert_eq!(h.deadline(fs.pool()), Some(0));
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    assert!(h.acks.is_empty());
    assert_eq!((fs.pool().last_commit(), h.next), (commit, GAP_NS));
}

#[test]
fn repeated_damage_follows_the_quarantine_count() {
    let (fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    assert_eq!(h.regions, 0);
    h.quarantine(1);
    assert!(h.owed.is_empty());
    h.quarantine(2);
    h.quarantine(2);
    assert_eq!(reasons(&h), [Reason::RepeatedDamage]);
    h.owed.clear();
    h.quarantine(2);
    assert!(h.owed.is_empty(), "only a new region renews it");
    h.quarantine(3);
    assert_eq!(reasons(&h), [Reason::RepeatedDamage]);
}

#[test]
fn a_refusal_backs_off_and_work_paces_the_next_turn() {
    let mut h = Health::build(0, IDS);
    assert_eq!(h.settle(5, Err(Error::Busy)), Ok(Act::Idle));
    assert_eq!(h.next, 5 + RETRY_NS);
    assert_eq!(h.settle(6, Err(Error::NoSpace)), Ok(Act::Idle));
    assert_eq!(h.next, 6 + 2 * RETRY_NS);
    for _ in 0..10 {
        h.settle(7, Err(Error::Busy)).unwrap();
    }
    assert_eq!(h.next, 7 + RETRY_MAX_NS);
    assert_eq!(h.settle(8, Ok(Act::Committed)), Ok(Act::Committed));
    assert_eq!((h.next, h.delay), (8 + GAP_NS, 0));
    assert_eq!(h.settle(9, Ok(Act::Skipped)), Ok(Act::Skipped));
    assert_eq!(h.next, 9 + GAP_NS);
    assert_eq!(h.settle(10, Ok(Act::Idle)), Ok(Act::Idle));
    assert_eq!(h.next, 9 + GAP_NS);
    assert_eq!(h.settle(9, Ok(Act::Refused)), Ok(Act::Refused));
    assert_eq!(h.next, 9 + GAP_NS);
    // A pool that refuses writes while it looks writable never spins.
    assert_eq!(h.settle(11, Err(Error::ReadOnly)), Ok(Act::Idle));
    assert_eq!(h.next, 11 + RETRY_NS);
    assert_eq!(h.settle(12, Err(Error::Failed)), Ok(Act::Idle));
    assert_eq!((h.next, h.delay), (12 + RETRY_NS, 0));
    assert_eq!(h.settle(11, Err(Error::TooBig)), Err(Error::TooBig));
}

#[test]
fn owed_events_commit_one_per_turn_without_scrub_credit() {
    let (mut fs, v, f) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    assert_eq!(h.deadline(fs.pool()), None);
    h.note(Signal::Scrub(Phase::Clean));
    h.note(Signal::Repair(
        RepairSubject::Metadata,
        RepairProgress::Verified,
    ));
    let r = range(&mut fs, v, f);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    let (scrub, epoch) = (fs.pool().scrub_status(), fs.pool().repair_epoch());
    // Uncommitted changes wait for the commit timer.
    fs.pool_mut().write(v, f, 0, b"x", NOW).unwrap();
    assert_eq!(h.deadline(fs.pool()), None);
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(h.deadline(fs.pool()), Some(0));
    let commit = fs.pool().last_commit();
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(true));
    assert_eq!(fs.pool().last_commit(), commit + 1);
    // Paced: not again before the gap.
    assert_eq!(h.deadline(fs.pool()), Some(GAP_NS));
    assert_eq!(h.turn(fs.pool_mut(), GAP_NS - 1, at(NOW)), Ok(false));
    drain(&mut h, &mut fs, GAP_NS, 8);
    assert!(h.owed.is_empty());
    assert_eq!(h.deadline(fs.pool()), None);
    let got: Vec<_> = events(fs.pool())
        .iter()
        .map(|a| (a.reason, a.owner))
        .collect();
    assert_eq!(
        got,
        [
            (Reason::ScrubVerified, u32::MAX),
            (Reason::MetadataRepaired, u32::MAX),
            (Reason::FileDamaged, 7),
        ]
    );
    assert!(
        events(fs.pool())
            .iter()
            .all(|a| a.volume == 0 && a.target == [0; 16])
    );
    assert_eq!(
        (fs.pool().scrub_status(), fs.pool().repair_epoch()),
        (scrub, epoch)
    );
}

#[test]
fn a_gone_file_is_retired_and_alerts_the_administrator() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    fs.pool_mut()
        .unlink(v, ROOT_OBJ, b"private-name", NOW)
        .unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let commit = fs.pool().last_commit();
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    // No notice can name it; the administrator's alert takes its place.
    assert_eq!(h.owed, [ALERT]);
    assert_eq!(fs.pool().last_commit(), commit);
    assert_eq!(h.next, GAP_NS);
    assert_eq!(h.turn(fs.pool_mut(), GAP_NS, at(NOW)), Ok(true));
    assert!(h.owed.is_empty());
    let last = *events(fs.pool()).last().unwrap();
    assert_eq!((last.reason, last.owner), (Reason::HealthAlert, u32::MAX));
    assert_eq!(fs.pool().notice(7), None);
}

#[test]
fn a_stop_applies_owed_work_within_its_budget() {
    let (mut fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    h.note(Signal::Scrub(Phase::Clean));
    h.note(Signal::Scrub(Phase::Unresolved));
    h.next = u64::MAX;
    let commit = fs.pool().last_commit();
    h.finish(fs.pool_mut(), || 0, at(NOW)).unwrap();
    assert_eq!(fs.pool().last_commit(), commit + 2);
    assert!(h.owed.is_empty());
    // Out of time: nothing more is attempted.
    h.note(Signal::Repair(
        RepairSubject::Metadata,
        RepairProgress::Verified,
    ));
    let t = core::cell::Cell::new(0);
    h.finish(
        fs.pool_mut(),
        || {
            t.set(t.get() + FINISH_NS);
            t.get()
        },
        at(NOW),
    )
    .unwrap();
    assert_eq!(h.owed.len(), 1);
}
