//! Approved pool maintenance and the public state (plan 6I-5).
mod check;
mod controls;
mod degraded;
mod diagnosed;
mod memory;
mod rescue;
mod system;
mod unwritten;

use super::super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use sumi_abi::Stamp;
use sumi_kurafs::{
    BLOCK, DiskError, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Pool, VolId,
    scrub::Phase, sim::SimDisk,
};
use sumi_proto::kura::{Control, MAX, PoolState};

const NOW: u64 = 1_800_000_000_000_000_000;
const ROOT: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};

#[derive(Clone)]
struct Device {
    disk: Rc<RefCell<SimDisk>>,
    reads: Rc<Cell<usize>>,
    writes: Rc<Cell<usize>>,
}
impl Device {
    fn quiet(&self) {
        self.reads.set(0);
        self.writes.set(0);
    }
    fn io(&self) -> (usize, usize) {
        (self.reads.get(), self.writes.get())
    }
}
impl Disk for Device {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.reads.set(self.reads.get() + 1);
        self.disk.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, data: &[u8]) -> Result<(), DiskError> {
        self.writes.set(self.writes.get() + 1);
        self.disk.borrow_mut().write(off, data)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.writes.set(self.writes.get() + 1);
        self.disk.borrow_mut().flush()
    }
}

/// A pool with `home/test/private-name` (one block) and a service volume.
fn fresh(id: u8) -> (Fs<Device>, Device, VolId, ObjId) {
    let disk = Device {
        disk: Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        reads: Rc::default(),
        writes: Rc::default(),
    };
    let opts = FormatOptions {
        pool_uuid: [id; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(disk.clone(), &opts).unwrap();
    let v = pool
        .create_volume("home/test", [3; 16], VolumeKind::File, ROOT, NOW)
        .unwrap();
    pool.create_volume("service/db", [4; 16], VolumeKind::Service, ROOT, NOW)
        .unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"private-name", ObjKind::File, ROOT, NOW)
        .unwrap();
    pool.write(v, f, 0, &[0x5c; BLOCK], NOW).unwrap();
    pool.commit(NOW).unwrap();
    (Fs::new(pool, [id; 16], || Ok([6; 16])), disk, v, f)
}

/// Damage the first on-disk copy of a block holding `data`: its byte offset.
fn corrupt(disk: &Device, data: &[u8; BLOCK]) -> u64 {
    let block = disk
        .disk
        .borrow()
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .position(|b| b == data)
        .unwrap();
    let at = (block * BLOCK) as u64;
    disk.disk.borrow_mut().corrupt(at, &[1]);
    at
}

/// A second mount of the same storage.
fn mount(disk: &Device, mode: Mode) -> Fs<Device> {
    let pool = Pool::open(disk.clone(), mode).unwrap();
    let uuid = pool.uuid();
    Fs::new(pool, uuid, || Ok([8; 16]))
}

fn actor() -> Stamp {
    Stamp {
        uid: 55,
        pid: 5,
        app: 17,
        ..Stamp::default()
    }
}
fn grant(q: &Request) -> Prepare {
    let s = actor();
    Prepare {
        uid: s.uid,
        pid: s.pid,
        app: s.app,
        request: q.clone(),
    }
}
fn at(clock: u64) -> Clocks {
    Clocks {
        now: NOW,
        wall: NOW,
        clock,
    }
}
fn run(fs: &mut Fs<Device>, checks: &mut Checks, q: &Request) -> Result<Page, Status> {
    let a = fs.prepare(grant(q), NOW, 0)?;
    fs.consume_with(a, &actor(), q, at(1), Some(checks))
}
fn execute(fs: &mut Fs<Device>, q: &Request) -> Result<Page, Status> {
    run(fs, &mut Checks::default(), q)
}
fn change(fs: &Fs<Device>, op: Op, volume: &str, n: u64) -> Request {
    let mut q = Request::new(op);
    q.volume = volume.into();
    q.revision = fs.pool().last_commit();
    q.nonce = 77;
    q.value = n;
    q
}
fn query(op: Op, volume: &str) -> Request {
    let mut q = Request::new(op);
    q.volume = volume.into();
    q
}
fn text(page: Page) -> String {
    let mut buf = [0; MAX];
    let len = page.encode(&mut buf).unwrap();
    assert_eq!(Page::decode(&buf[..len]).unwrap(), page);
    let Row::Report { poll: 0, text } = page.row else {
        panic!("{page:?}")
    };
    text
}

#[test]
fn status_reads_only_recorded_evidence() {
    let (mut fs, disk, v, f) = fresh(1);
    fs.pool_mut().write(v, f, 0, b"later", NOW).unwrap();
    let old = fs.pool().last_commit();
    let q = Request::new(Op::PoolStatus);
    disk.quiet();
    let revision = fs.personal(actor().uid, &q, NOW).unwrap();
    assert_eq!((revision.revision, revision.row), (old, Row::End));
    let answer = execute(&mut fs, &q).unwrap();
    assert_eq!(disk.io(), (0, 0), "no scan, no commit");
    assert_eq!(answer.revision, old);
    assert!(fs.pool().dirty());
    let text = text(answer);
    // A pool without a scrub is healthy with no coverage, never "unknown" (review D4).
    assert!(text.starts_with("Pool healthy."), "{text}");
    assert!(
        text.contains("Coverage: none, no completed scrub."),
        "{text}"
    );
    assert!(text.contains("Last successful scrub: never."), "{text}");
    assert!(text.contains("Integrity evidence: complete."), "{text}");
    assert!(text.contains("unsaved changes") && text.contains("Check idle"));
    assert!(!text.contains("home") && !text.contains("private-name"));
}

#[test]
fn health_is_public_redacted_and_the_same_for_everyone() {
    let (mut fs, disk, ..) = fresh(1);
    let q = Request::new(Op::Health);
    disk.quiet();
    let page = fs.personal(1000, &q, NOW).unwrap();
    assert_eq!(disk.io(), (0, 0));
    let healthy = Row::Health {
        state: PoolState::Healthy,
        read_only: false,
    };
    assert_eq!((page.revision, page.next, &page.row), (0, 0, &healthy));
    for uid in [0, 7, 55, 65_534] {
        assert_eq!(fs.personal(uid, &q, NOW), Ok(page.clone()));
    }
    // Never prepared, and never answered with names or counts.
    assert_eq!(fs.prepare(grant(&q), NOW, 0).unwrap_err(), denied());
    // A read-only mount says so, to everyone.
    let mut ro = mount(&disk, Mode::ReadOnly);
    let page = ro.personal(1000, &q, NOW).unwrap();
    let read_only = Row::Health {
        state: PoolState::ReadOnly,
        read_only: true,
    };
    assert_eq!(page.row, read_only);
    assert_eq!(ro.personal(0, &q, NOW).unwrap(), page);
}

#[test]
fn a_damaged_copy_with_a_pending_repair_reads_degraded() {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let mut buf = [0; 16];
    let _ = fs.pool_mut().read(v, f, 0, &mut buf);
    assert!(fs.pool().repair_status().pending > 0);
    let page = fs.personal(9, &Request::new(Op::Health), NOW).unwrap();
    let degraded = Row::Health {
        state: PoolState::Degraded,
        read_only: false,
    };
    assert_eq!(page.row, degraded);
    let text = text(execute(&mut fs, &Request::new(Op::PoolStatus)).unwrap());
    assert!(text.starts_with("Pool degraded."), "{text}");
    assert!(!text.contains("private-name") && !text.contains("home"));
}

#[test]
fn approvals_bind_every_field() {
    let (mut fs, disk, v, f) = fresh(1);
    let q = Request::new(Op::PoolStatus);
    let consume = |fs: &mut Fs<Device>, s: &Stamp, q2: &Request, clock: u64| {
        let a = fs.prepare(grant(&q), NOW, 10)?;
        fs.consume_with(a, s, q2, at(clock), None)
    };
    for thief in [
        Stamp { uid: 56, ..actor() },
        Stamp { app: 18, ..actor() },
        Stamp { pid: 6, ..actor() },
    ] {
        assert_eq!(consume(&mut fs, &thief, &q, 11), Err(denied()));
    }
    let other = Request {
        revision: 1,
        ..q.clone()
    };
    assert_eq!(consume(&mut fs, &actor(), &other, 11), Err(denied()));
    // Lifetime: expired, and a clock that ran backward past the grant.
    assert_eq!(consume(&mut fs, &actor(), &q, 10 + TTL), Err(denied()));
    assert_eq!(consume(&mut fs, &actor(), &q, 9), Err(BUSY));
    assert!(consume(&mut fs, &actor(), &q, 10 + TTL - 1).is_ok());
    // The committed revision.
    let a = fs.prepare(grant(&q), NOW, 10).unwrap();
    fs.pool_mut().write(v, f, 0, b"x", NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    assert_eq!(fs.consume_with(a, &actor(), &q, at(11), None), Err(BUSY));
    // Another mount of the same pool at the same commit.
    let a = fs.prepare(grant(&q), NOW, 10).unwrap();
    let mut twin = mount(&disk, Mode::ReadWrite);
    assert_eq!(twin.pool().last_commit(), fs.pool().last_commit());
    assert_eq!(twin.consume_with(a, &actor(), &q, at(11), None), Err(BUSY));
}

#[test]
fn controls_refuse_service_and_system_storage() {
    let (mut fs, ..) = fresh(1);
    for name in ["service/db", "sys", "service/missing"] {
        for q in [
            change(&fs, Op::Copies, name, 2),
            change(&fs, Op::Protect, name, Control::Start as u64),
            query(Op::Protection, name),
        ] {
            assert_eq!(execute(&mut fs, &q), Err(denied()), "{name} {:?}", q.op);
        }
    }
    // A service volume under any other name is still refused by its kind.
    fs.pool_mut()
        .create_volume("data/disguised", [9; 16], VolumeKind::Service, ROOT, NOW)
        .unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let q = change(&fs, Op::Copies, "data/disguised", 2);
    assert_eq!(execute(&mut fs, &q), Err(denied()));
}

#[test]
fn scrub_and_copies_apply_on_ordinary_storage() {
    let (mut fs, ..) = fresh(1);
    let q = change(&fs, Op::Scrub, "", Control::Start as u64);
    let page = execute(&mut fs, &q).unwrap();
    assert!(matches!(page.row, Row::Applied { commit, .. } if commit == page.revision));
    let record = fs.pool().scrub_status().unwrap();
    assert_eq!((record.phase, record.attempt_ns), (Phase::Active, None));
    let q = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &q).unwrap();
    let volumes = fs.pool_mut().volumes().unwrap();
    let id = volumes.iter().find(|v| v.name == "home/test").unwrap().id;
    assert_eq!(fs.pool().copy_policy(id).unwrap().copies, 2);
    let report = text(execute(&mut fs, &query(Op::Protection, "home/test")).unwrap());
    assert!(report.contains("New data copies=2"), "{report}");
    // The same count again is no change.
    let q = change(&fs, Op::Copies, "home/test", 2);
    assert_eq!(execute(&mut fs, &q), Err(EXISTS));
}

#[test]
fn a_read_only_pool_refuses_controls_but_answers_status() {
    let (fs, disk, ..) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    disk.quiet();
    let text = text(execute(&mut ro, &Request::new(Op::PoolStatus)).unwrap());
    assert!(
        text.starts_with("Pool read-only. Writes are refused."),
        "{text}"
    );
    let q = change(&ro, Op::Scrub, "", Control::Start as u64);
    assert!(execute(&mut ro, &q).is_err());
    assert_eq!(disk.writes.get(), 0);
}

/// The administrator's report agrees with the public state: the service's
/// in-memory read-only warning (6I-8) shows in both.
#[test]
fn the_report_shows_the_services_read_only_warning() {
    let (mut fs, ..) = fresh(1);
    fs.set_read_only_warning(true);
    assert!(matches!(
        fs.health().row,
        Row::Health {
            read_only: true,
            ..
        }
    ));
    let text = text(execute(&mut fs, &Request::new(Op::PoolStatus)).unwrap());
    assert!(
        text.starts_with("Pool read-only. Writes are refused."),
        "{text}"
    );
}
