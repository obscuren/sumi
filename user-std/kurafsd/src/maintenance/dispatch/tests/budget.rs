//! The work cap of one scrub turn, a slow device and a failing sector,
//! seen through `Maintenance::turn` as the service loop calls it.
use super::*;
use sumi_kurafs::Mode;

// Every read costs `cost` ns of the shared fake clock. A read that starts
// at `fail` reports an I/O error, as a sector that never recovers would.
#[derive(Clone)]
struct Timed {
    disk: Rc<RefCell<SimDisk>>,
    now: Rc<Cell<u64>>,
    reads: Rc<Cell<u64>>,
    cost: Rc<Cell<u64>>,
    fail: Rc<Cell<Option<u64>>>,
}
impl Disk for Timed {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.reads.set(self.reads.get() + 1);
        self.now.set(self.now.get() + self.cost.get());
        if self.fail.get() == Some(off) {
            return Err(DiskError::Io);
        }
        self.disk.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.borrow_mut().flush()
    }
}

/// A pool whose one file has `blocks` blocks on a `kind` volume.
fn timed(kind: VolumeKind, blocks: u64) -> (Pool<Timed>, Timed, VolId, ObjId) {
    let t = Timed {
        disk: Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        now: Rc::new(Cell::new(0)),
        reads: Rc::new(Cell::new(0)),
        cost: Rc::new(Cell::new(0)),
        fail: Rc::new(Cell::new(None)),
    };
    let options = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: UTC,
    };
    let mut pool = Pool::format(t.clone(), &options).unwrap();
    let v = pool.create_volume("v3", [3; 16], kind, ROOT, UTC).unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, UTC)
        .unwrap();
    for n in 0..blocks {
        pool.write(v, f, n * 4 * BLOCK as u64, &DATA, UTC).unwrap();
    }
    pool.commit(UTC).unwrap();
    (pool, t, v, f)
}

/// The clock samples of one turn that followed device reads: one per
/// scrub step, since every step reads the device before the turn checks
/// its deadline or ends. Other clock reads are not counted.
fn polls(baseline: u64, samples: &[(u64, u64)]) -> Vec<u64> {
    let mut reads = baseline;
    let mut polls = Vec::new();
    for &(at, seen) in samples {
        if seen > reads {
            polls.push(at);
        }
        reads = seen;
    }
    polls
}

#[test]
fn a_scrub_turn_stops_at_its_poll_cap_or_after_one_slow_poll() {
    let cap = SCRUB_CHECKPOINTS;
    for cost in [0, 5_000_000] {
        let (mut pool, t, v, f) = timed(VolumeKind::File, 20);
        let mut m = Maintenance::new(&pool, 0, UTC);
        pool.start_scrub([8; 16], UTC).unwrap();
        t.cost.set(cost);
        let (mut turns, mut widest) = (0, 0);
        while state(pool.scrub_status()) == State::Active {
            let due = m.deadline(&pool, t.now.get(), UTC).unwrap();
            t.now.set(due.max(t.now.get()));
            let samples = RefCell::new(Vec::new());
            let clock = || {
                samples.borrow_mut().push((t.now.get(), t.reads.get()));
                t.now.get()
            };
            let commit = pool.last_commit();
            let (at, baseline) = (t.now.get(), t.reads.get());
            assert!(
                m.turn(&mut pool, clock, UTC + at, true, false, || None)
                    .unwrap()
            );
            turns += 1;
            assert!(turns < 1000, "cost {cost}: the pass did not end");
            if pool.last_commit() != commit {
                continue; // the result publication never yields
            }
            let polls = polls(baseline, &samples.into_inner());
            assert!(!polls.is_empty(), "cost {cost}: a turn without a step");
            assert!(polls.len() <= cap, "cost {cost}: {} steps", polls.len());
            widest = widest.max(polls.len());
            let end = t.now.get();
            if cost != 0 {
                // Only the last poll may end past the 2 ms deadline. The next
                // turn is paced from the end of that I/O, not from its start.
                let (last, earlier) = polls.split_last().unwrap();
                assert!(earlier.iter().all(|&s| s < at + 2_000_000));
                assert!(*last >= at + cost, "{last} after {at}");
                if state(pool.scrub_status()) == State::Active {
                    let next = m.deadline(&pool, end, UTC + end).unwrap();
                    assert!(next >= end + 1_000_000, "{next} after {end}");
                }
            }
            // A foreground read between turns still sees its data.
            t.cost.set(0);
            let mut buf = [0; BLOCK];
            assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
            assert_eq!(buf, DATA);
            t.cost.set(cost);
        }
        assert_eq!(state(pool.scrub_status()), State::Clean, "cost {cost}");
        if cost == 0 {
            // Time never passes, so only the poll cap can end a turn. A
            // pass longer than one capped slice spans several turns, and
            // the widest of them used the whole cap.
            assert!(turns >= 4, "{turns} turns");
            assert_eq!(widest, cap);
        } else {
            // One slow read already passes the deadline.
            assert_eq!(widest, 1);
        }
    }
}

#[test]
fn a_sector_that_always_fails_costs_paced_retries_not_a_spin() {
    const HOUR: u64 = 3600 * SECOND;
    let (mut pool, t, v, f) = timed(VolumeKind::Service, 1);
    let copies = blocks(&t.disk, |b| *b == DATA);
    assert_eq!(copies.len(), 2);
    let mut m = Maintenance::new(&pool, 0, UTC);
    pool.start_scrub([8; 16], UTC).unwrap();
    t.fail.set(Some(copies[0]));
    // Follow the service's own deadlines for three hours. A worker error
    // exits for a checked reopen, which the restart policy then performs.
    let (mut turns, mut restarts, mut same, mut last) = (0, 0, 0, u64::MAX);
    while let Some(next) = m.deadline(&pool, t.now.get(), UTC + t.now.get()) {
        let at = next.max(t.now.get());
        if at > 3 * HOUR {
            break;
        }
        t.now.set(at);
        same = if at == last { same + 1 } else { 0 };
        assert!(same < 4, "{same} turns at {at}");
        last = at;
        let id = u128::from(pool.last_commit() + 100).to_le_bytes();
        let clock = || t.now.get();
        let work = m.turn(&mut pool, clock, UTC + at, true, false, || Some(id));
        turns += 1;
        assert!(turns < 1000, "tight loop at {at}");
        if work.is_err() {
            assert!(pool.is_failed());
            restarts += 1;
            let at = t.now.get();
            pool = Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap();
            m = Maintenance::new(&pool, at, UTC + at);
            // Neither the reopened scrub nor the repair it queues runs
            // straight away: an unresolved pass waits out its retry floor.
            assert!(m.deadline(&pool, at, UTC + at).unwrap() >= at + 60 * SECOND);
        }
    }
    assert!((1..=3).contains(&restarts), "{restarts} restarts");
    assert!(turns < 600, "{turns} turns in three hours");
    let row = pool.scrub_status().unwrap();
    assert_ne!(row.phase, Phase::Clean);
    assert_eq!(row.successful, None);
    t.fail.set(None);
    let mut buf = [0; BLOCK];
    assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
    assert_eq!(buf, DATA);
}
