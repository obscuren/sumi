//! The next loop pass with a pending approval (7G, S06). Observe the
//! actual disk boundary, including failed attempts and worker clones.
use super::*;
use crate::maintenance::{dispatch::Maintenance, hold};
use std::{cell::RefCell, rc::Rc};
use sumi_kurafs::{
    Disk, DiskError, FileRange, MIN_POOL_BYTES, ObjKind, Owner, ROOT_OBJ, RepairProgress,
    RepairSubject, VolumeKind,
};
use sumi_kurafs_serve::Mono;
use sumi_kurafs_serve::health::{Dates, RING, WINDOW_NS};
use sumi_proto::kura::{Op, Prepare, Request};

const SECOND: u64 = 1_000_000_000;
const OWNER: u32 = 1001;

#[derive(Clone)]
struct Traced(Rc<RefCell<SimDisk>>, Rc<RefCell<[u64; 3]>>);

impl Traced {
    fn sample(&self, phase: &str) -> [u64; 3] {
        let counts = self.1.replace([0; 3]);
        let [reads, writes, flushes] = counts;
        println!("S06 phase={phase} reads={reads} writes={writes} flushes={flushes}");
        counts
    }
}

impl Disk for Traced {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.1.borrow_mut()[0] += 1;
        self.0.borrow_mut().read(off, buf)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.1.borrow_mut()[1] += 1;
        self.0.borrow_mut().write(off, buf)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.1.borrow_mut()[2] += 1;
        self.0.borrow_mut().flush()
    }
}

fn fixture() -> (Fs<Traced>, Traced, FileRange) {
    let disk = Traced(
        Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        Rc::default(),
    );
    let mut pool = Pool::format(
        disk.clone(),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        },
    )
    .unwrap();
    let owner = Owner {
        uid: OWNER,
        gid: OWNER,
        mode: 0o700,
    };
    let v = pool
        .create_volume("home/test", [3; 16], VolumeKind::File, owner, NOW)
        .unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"private-name", ObjKind::File, owner, NOW)
        .unwrap();
    pool.write(v, f, 0, b"test", NOW).unwrap();
    pool.commit(NOW).unwrap();
    let file = FileRange {
        volume: [3; 16],
        object: f,
        owner: OWNER,
        data_generation: pool.stat(v, f).unwrap().data_gen,
        offset: 0,
        length: 4,
        snapshot: None,
    };
    (Fs::new(pool, [1; 16], || Ok([6; 16])), disk, file)
}

fn pending_read(
    fs: &mut Fs<Traced>,
    m: &mut Maintenance,
    mono: u64,
) -> sumi_kurafs_serve::Approval {
    let grant = Prepare {
        uid: 1000,
        app: 9,
        pid: 9,
        request: Request::new(Op::Volumes),
    };
    let approval = fs.prepare(grant, NOW, mono).unwrap();
    m.hold(hold([&approval], mono), mono);
    assert_eq!(m.held(mono), Some(mono + 120 * SECOND));
    approval
}

#[test]
fn held_dispatch_wakes_admin_and_owner_before_any_scan_or_publication() {
    let (mut fs, disk, file) = fixture();
    let mut m = Maintenance::new(fs.pool(), 0, NOW);
    let mut h = Health::new(fs.pool(), IDS);
    let mut parked = parked();
    let mut seen = 0;
    let admins = admins();
    let admin = current_in(h.alerts(), Audience::Admins);
    let public = current(h.alerts());
    assert_eq!(
        ask_in(&h, &mut parked, &admins, 1, &[ADMIN], admin),
        Ok(None)
    );
    for (conn, uid) in [(2, OWNER), (3, 1002)] {
        assert_eq!(
            ask(h.alerts(), &mut parked, conn, &home(uid), public, uid),
            Ok(None)
        );
    }

    // The last health turn recorded a notice. A second finding is known,
    // but its event still awaits publication. Both have in-memory wakes.
    h.note(Signal::Repair(
        RepairSubject::File(file),
        RepairProgress::Verified,
    ));
    let dates = Dates {
        raw: NOW,
        wall: NOW,
    };
    assert_eq!(h.turn(fs.pool_mut(), 0, dates), Ok(true));
    let notice = fs.pool().notice(OWNER).unwrap().seq;
    let active = fs.pool_mut().start_scrub([8; 16], NOW).unwrap();
    let a = pending_read(&mut fs, &mut m, SECOND);
    h.note(Signal::Scrub(Phase::Unresolved));
    let head = fs.pool().last_commit();
    let at = 2 * SECOND;
    disk.1.replace([0; 3]);
    let mut wakes = dispatch(&mut fs, &mut h, &mut parked, &mut seen, at, NOW);
    wakes.sort_by_key(|w| w.conn);
    let [admin_wake, owner_wake] = &wakes[..] else {
        panic!("{wakes:?}")
    };
    assert_eq!((admin_wake.conn, admin_wake.wake.notices), (1, 0));
    let damage = admin_wake.wake.alert.unwrap();
    assert_eq!(
        (damage.class, damage.text(), damage.suppressed),
        (DAMAGE, Some("Storage damage found"), 0)
    );
    assert_eq!(
        (
            owner_wake.conn,
            owner_wake.wake.notices,
            owner_wake.wake.alert
        ),
        (2, 1, None)
    );
    assert_eq!(parked.parked_for(1002), 1);
    assert_eq!(h.alerts().latest(Everyone), 0);
    assert_eq!(disk.sample("owner-and-admin-wakes"), [0; 3]);

    // Only the owner sees the name, through a separate foreground fetch.
    let clocks = (NOW, NOW, at);
    let owner = Who::from_stamp(&stamp(9, OWNER));
    let other = Who::from_stamp(&in_groups(9, 1000, &[ADMIN]));
    let n = fs.notice_reply(&mut h, &owner, 0, clocks, true).unwrap();
    assert_eq!(
        (n.id, n.detail.as_str()),
        (notice, "/home/test/private-name")
    );
    assert_eq!(
        fs.notice_reply(&mut h, &other, 0, clocks, true).unwrap().id,
        0
    );
    let [_, writes, flushes] = disk.sample("foreground-notice-fetch");
    assert_eq!((writes, flushes), (0, 0));
    let held = m.budget().clone().notice_hold(hold([&a], at), at);
    fs.notice_reply(&mut h, &owner, notice, clocks, held)
        .unwrap();
    assert!(h.acknowledged(OWNER, notice));
    assert!(h.deadline(fs.pool()).is_some_and(|t| t <= at));
    assert_eq!(
        m.health_turn(&mut h, fs.pool_mut(), at, u64::MAX, || dates),
        Ok(false)
    );
    assert_eq!(
        m.turn(fs.pool_mut(), || at, NOW, false, false, || Some([7; 16])),
        Ok(false)
    );
    assert_eq!(fs.pool().scrub_status(), Some(active));
    assert_eq!(fs.pool().notice(OWNER).unwrap().seq, notice);
    assert_eq!(fs.pool().last_commit(), head);
    assert_eq!(disk.sample("held-ack-and-workers"), [0; 3]);

    // A public state change still wakes the remaining session at once.
    fs.pool_mut().note_diagnosed_fault();
    assert!(fs.commit_due(Mono(at + 1)));
    let due = m.commit_due(&fs, Mono(at + 1));
    assert!(!due, "only a background task is due");
    let wakes = dispatch(&mut fs, &mut h, &mut parked, &mut seen, at + 1, NOW);
    assert_eq!(wakes.len(), 1);
    let public = wakes[0].wake;
    assert_eq!(
        (wakes[0].conn, public.latest, public.notices, public.lost),
        (3, 1, 0, false)
    );
    assert_eq!(public.alert.unwrap().class, DEGRADED);
    assert_eq!(disk.sample("public-state-wake"), [0; 3]);
    assert_eq!(m.held(at + 1), a.holds_background(at + 1));

    // The connection closes. The owed acknowledgement can finally commit.
    m.hold(None, at + 2);
    assert_eq!(
        m.health_turn(&mut h, fs.pool_mut(), at + 2, u64::MAX, || dates),
        Ok(true)
    );
    assert!(fs.pool().notice(OWNER).is_none());
    let [_, writes, flushes] = disk.sample("resumed-ack");
    assert!(writes > 0 && flushes > 0);
    // The scan is runnable and the read counter observes it.
    assert_eq!(
        m.turn(fs.pool_mut(), || at + 3, NOW, false, false, || None),
        Ok(true)
    );
    assert!(disk.sample("resumed-scrub")[0] > 0);
}

#[test]
fn a_held_damage_alert_obeys_the_hour_and_only_overruns_the_admin_ring() {
    let (mut fs, disk, _) = fixture();
    let mut h = Health::new(fs.pool(), IDS);
    let mut parked = parked();
    let mut seen = 0;
    let admins = admins();
    let old = current_in(h.alerts(), Audience::Admins);
    for hour in 0..RING as u64 {
        h.note(Signal::Scrub(Phase::Unresolved));
        dispatch(
            &mut fs,
            &mut h,
            &mut parked,
            &mut seen,
            hour * WINDOW_NS,
            NOW,
        );
    }
    let edge = RING as u64 * WINDOW_NS;
    let mut m = Maintenance::new(fs.pool(), edge - SECOND, NOW);
    let _a = pending_read(&mut fs, &mut m, edge - SECOND);
    disk.1.replace([0; 3]);
    let q = current_in(h.alerts(), Audience::Admins);
    assert_eq!(ask_in(&h, &mut parked, &admins, 1, &[ADMIN], q), Ok(None));
    h.note(Signal::Scrub(Phase::Unresolved));
    assert!(dispatch(&mut fs, &mut h, &mut parked, &mut seen, edge - 1, NOW).is_empty());
    h.note(Signal::Scrub(Phase::Unresolved));
    let wakes = dispatch(&mut fs, &mut h, &mut parked, &mut seen, edge, NOW);
    assert_eq!(wakes.len(), 1);
    let wake = wakes[0].wake;
    assert_eq!(wake.latest, RING as u64 + 1);
    assert_eq!(wake.alert.unwrap().suppressed, 0);
    for _ in 0..2 {
        assert_eq!(
            ask_in(&h, &mut parked, &admins, 1, &[ADMIN], q),
            Ok(Some(wake))
        );
    }
    let lost = ask_in(&h, &mut parked, &admins, 1, &[ADMIN], old)
        .unwrap()
        .unwrap();
    assert!(lost.lost);
    assert_eq!(lost.alert.unwrap().seq, 2);
    let q = Wait {
        flags: NOWAIT,
        instance: EVERYONE_ID,
        ..Wait::default()
    };
    let other = ask_in(&h, &mut parked, &admins, 2, &[], q)
        .unwrap()
        .unwrap();
    assert_eq!((other.latest, other.lost, other.alert), (0, false, None));
    assert_eq!(disk.sample("rate-limit-and-replay"), [0; 3]);
}
