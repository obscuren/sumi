use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use sumi_kurafs::{
    BLOCK, DiskError, FormatOptions, MIN_POOL_BYTES, ObjId, ObjKind, Owner, ROOT_OBJ, VolumeKind,
    protection::ConversionAction, scrub::ScrubAction, sim::SimDisk,
};

// Topic files reuse the helpers and the shared fake disk below.
mod budget;
mod contention;
mod health;
mod hold;
mod manual;
mod read_only;
mod wall;

const SECOND: u64 = 1_000_000_000;
const WEEK: u64 = 7 * 24 * 3600 * SECOND;
const UTC: u64 = 1_800_000_000 * SECOND;
const DATA: [u8; BLOCK] = [0x68; BLOCK];
const ROOT: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};

// The second field fails every read that starts at one block offset.
// The third counts reads that start at another (offset, reads).
#[derive(Clone)]
struct Shared(
    Rc<RefCell<SimDisk>>,
    Rc<Cell<Option<u64>>>,
    Rc<Cell<(u64, u64)>>,
);
impl Disk for Shared {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if self.1.get() == Some(off) {
            return Err(DiskError::Io);
        }
        let (watched, reads) = self.2.get();
        if watched == off {
            self.2.set((watched, reads + 1));
        }
        self.0.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.0.borrow_mut().flush()
    }
}

fn fresh() -> (Pool<Shared>, Shared) {
    let disk = Shared(
        Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        Rc::new(Cell::new(None)),
        Rc::new(Cell::new((u64::MAX, 0))),
    );
    let pool = Pool::format(
        disk.clone(),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: UTC,
        },
    )
    .unwrap();
    (pool, disk)
}

fn add(pool: &mut Pool<Shared>, id: u8, kind: VolumeKind) -> (VolId, ObjId) {
    let v = pool
        .create_volume(&format!("v{id}"), [id; 16], kind, ROOT, UTC)
        .unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, UTC)
        .unwrap();
    pool.write(v, f, 0, &DATA, UTC).unwrap();
    pool.commit(UTC).unwrap();
    (v, f)
}

fn turn(m: &mut Maintenance, pool: &mut Pool<Shared>, mono: u64, busy: bool) -> bool {
    let id = u128::from(pool.last_commit() + 1).to_le_bytes();
    m.turn(pool, || mono, UTC + mono, busy, false, || Some(id))
        .unwrap()
}

fn locate(disk: &Shared, contents: impl Fn(&[u8; BLOCK]) -> bool) -> Vec<u64> {
    blocks(&disk.0, contents)
}

/// Byte offsets of the image blocks whose contents match.
fn blocks(disk: &RefCell<SimDisk>, contents: impl Fn(&[u8; BLOCK]) -> bool) -> Vec<u64> {
    disk.borrow()
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(n, b)| contents(b).then_some((n * BLOCK) as u64))
        .collect()
}

fn finish(m: &mut Maintenance, pool: &mut Pool<Shared>, mut mono: u64) -> u64 {
    for _ in 0..1000 {
        if state(pool.scrub_status()) == State::Clean {
            return mono;
        }
        mono += CONVERT_NS;
        turn(m, pool, mono, true);
    }
    panic!("scrub did not finish")
}

#[test]
fn one_slice_bounds_elapsed_time_and_poll_count() {
    let calls = Cell::new(0);
    for (elapsed, limit) in [(0, 32), (2_000_000, 1)] {
        calls.set(0);
        let mono = || calls.get() * elapsed;
        super::super::advance_bounded(&mono, SCRUB_CHECKPOINTS, true, || {
            calls.set(calls.get() + 1);
            Ok(true)
        })
        .unwrap();
        assert_eq!(calls.get(), limit);
    }
    for (elapsed, limit) in [(0, 8), (2_000_000, 1)] {
        calls.set(0);
        let mono = || calls.get() * elapsed;
        advance(&mono, true, || {
            calls.set(calls.get() + 1);
            Ok(true)
        })
        .unwrap();
        assert_eq!(calls.get(), limit);
    }
}

#[test]
fn foreground_traffic_defers_weekly_work_but_not_overdue_work() {
    let (mut pool, _) = fresh();
    let mut m = Maintenance::new(&pool, 0, UTC);
    assert!(!turn(&mut m, &mut pool, 0, false));
    assert!(turn(&mut m, &mut pool, SECOND, false));
    assert_eq!(state(pool.scrub_status()), State::Active);
    let at = finish(&mut m, &mut pool, SECOND);
    let cut = pool.last_commit();
    let mut m = Maintenance::new(&pool, at, UTC + at);
    assert!(!turn(&mut m, &mut pool, at + WEEK, true));
    assert!(m.deadline(&pool, at + WEEK, UTC + at + WEEK).unwrap() > at + WEEK);
    assert_eq!(pool.last_commit(), cut);
    assert!(turn(&mut m, &mut pool, at + 2 * WEEK, true));
    assert_eq!(state(pool.scrub_status()), State::Active);
    assert_eq!(pool.last_commit(), cut + 1);
    finish(&mut m, &mut pool, at + 2 * WEEK);
    assert!(pool.scrub_status().unwrap().success_ns.unwrap() >= UTC + 2 * WEEK);
}

#[test]
fn manual_pause_drops_the_scan_and_cancellation_survives_restart() {
    let (mut pool, _) = fresh();
    let mut m = Maintenance::new(&pool, 0, UTC);
    let active = pool.start_scrub([8; 16], UTC).unwrap();
    assert!(turn(&mut m, &mut pool, 0, true));
    let paused = pool
        .control_scrub(active, ScrubAction::Pause, UTC + 1)
        .unwrap();
    assert_eq!(m.deadline(&pool, 1, UTC + 1), None);
    let resumed = pool
        .control_scrub(paused, ScrubAction::Resume, UTC + 2)
        .unwrap();
    assert!(turn(&mut m, &mut pool, 2, true));
    pool.control_scrub(resumed, ScrubAction::Cancel, UTC + 3)
        .unwrap();
    assert!(!turn(&mut m, &mut pool, 3, true));
    let mut m = Maintenance::new(&pool, 4, UTC + 4);
    assert!(m.deadline(&pool, 4, UTC + 4).unwrap() >= 3600 * SECOND);
    let next = pool.start_scrub([9; 16], UTC + 5).unwrap();
    assert!(turn(&mut m, &mut pool, 5, true));
    finish(&mut m, &mut pool, 5);
    assert_eq!(pool.scrub_status().unwrap().operation, next.operation);
}

#[test]
fn unavailable_entropy_and_busy_publications_do_not_spin() {
    let (mut pool, disk) = fresh();
    let mut m = Maintenance::new(&pool, 0, UTC);
    let writes = disk.0.borrow().writes();
    assert_eq!(
        m.turn(&mut pool, || SECOND, UTC + SECOND, false, false, || None),
        Ok(true)
    );
    assert!(m.deadline(&pool, SECOND, UTC + SECOND).unwrap() > SECOND);
    pool.create_volume("v", [3; 16], VolumeKind::File, ROOT, UTC + SECOND)
        .unwrap();
    assert!(turn(&mut m, &mut pool, 2 * SECOND, false));
    assert!(m.deadline(&pool, 2 * SECOND, UTC + 2 * SECOND).is_none());
    assert_eq!(disk.0.borrow().writes(), writes);
    pool.commit(UTC + 3 * SECOND).unwrap();
    assert!(turn(&mut m, &mut pool, 3 * SECOND, false));
    assert_eq!(state(pool.scrub_status()), State::Active);
}

#[test]
fn repair_precedes_priority_scan_and_the_calendar_gets_a_turn() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let mut at = finish(&mut m, &mut pool, 60 * SECOND);
    let prior = pool.last_commit();
    let off = disk
        .0
        .borrow()
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .position(|b| *b == DATA)
        .unwrap()
        * BLOCK;
    disk.0.borrow_mut().corrupt(off as u64, &[1]);
    let mut buf = [0; BLOCK];
    assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
    assert_eq!(buf, DATA);
    assert_eq!(pool.repair_status().pending, 1);
    let mut history = 0;
    for _ in 0..1000 {
        at += CONVERT_NS;
        if !m
            .turn(
                &mut pool,
                || at,
                UTC + at,
                true,
                true,
                || panic!("start before repair"),
            )
            .unwrap()
        {
            history += 1;
        }
        if pool.repair_status().pending == 0 {
            break;
        }
    }
    assert!(history > 0);
    assert_eq!(pool.repair_status().pending, 0);
    assert_eq!(pool.last_commit(), prior);
    assert_eq!(disk.0.borrow().image()[off..off + BLOCK], DATA);
    // The failed read brought verification forward even under traffic.
    for _ in 0..2 {
        at += CONVERT_NS;
        if turn(&mut m, &mut pool, at, true) {
            break;
        }
    }
    assert_eq!(state(pool.scrub_status()), State::Active);
}

#[test]
fn conversion_rotates_past_paused_jobs_while_scrub_and_reads_advance() {
    let (mut pool, _) = fresh();
    let mut prepare = |id| {
        let (v, f) = add(&mut pool, id, VolumeKind::File);
        let policy = pool.copy_policy(v).unwrap();
        pool.set_copy_policy(v, policy, 2, false, UTC).unwrap();
        let preview = pool.preview_conversion(v).unwrap();
        let job = pool
            .start_conversion(v, &preview, [id + 10; 16], false, UTC)
            .unwrap();
        (v, f, job)
    };
    let (a, _, first) = prepare(3);
    let (b, f, _) = prepare(4);
    let paused = pool
        .control_conversion(a, first, ConversionAction::Pause, UTC)
        .unwrap()
        .unwrap();
    let mut m = Maintenance::new(&pool, 0, UTC);
    pool.start_scrub([8; 16], UTC).unwrap();
    let mut at = 0;
    let mut reads = 0;
    let mut buf = [0; BLOCK];
    for _ in 0..2000 {
        let before = pool.last_commit();
        assert_eq!(pool.read(b, f, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, DATA);
        reads += 1;
        turn(&mut m, &mut pool, at, true);
        assert!(pool.last_commit() <= before + 1);
        at += CONVERT_NS;
        if state(pool.scrub_status()) == State::Clean && pool.conversion(b).unwrap().is_none() {
            break;
        }
    }
    assert!(reads > 10);
    assert_eq!(state(pool.scrub_status()), State::Clean);
    assert_eq!(pool.conversion(b), Ok(None));
    assert_eq!(pool.conversion(a), Ok(Some(paused)));
    assert!(m.deadline(&pool, at, UTC + at).unwrap() > at);
    pool.control_conversion(a, paused, ConversionAction::Resume, UTC + at)
        .unwrap();
    for _ in 0..2000 {
        at += CONVERT_NS;
        turn(&mut m, &mut pool, at, true);
        if pool.conversion(a).unwrap().is_none() {
            break;
        }
    }
    assert_eq!(pool.conversion(a), Ok(None));
    assert!(pool.check().unwrap().is_clean());
}
#[test]
fn conversion_finishes_during_unrelated_dirty_and_committed_writes() {
    for cap in [false, true] {
        let (mut pool, _) = fresh();
        let (v, f) = add(&mut pool, 3, VolumeKind::File);
        let (busy, g) = add(&mut pool, 4, VolumeKind::File);
        // More than one scheduler slice even without ring reads.
        for n in 1..13 {
            pool.write(v, f, n * BLOCK as u64 * 32, &DATA, UTC).unwrap();
        }
        pool.commit(UTC).unwrap();
        if cap {
            pool.set_limits(
                v,
                sumi_kurafs::quota::Limits {
                    limit: 512 * BLOCK as u64,
                    reserve: 256 * BLOCK as u64,
                    warning: 0,
                },
                UTC,
            )
            .unwrap();
        }
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, UTC)
            .unwrap();
        let plan = pool.preview_conversion(v).unwrap();
        pool.start_conversion(v, &plan, [9; 16], false, UTC)
            .unwrap();
        let mut m = Maintenance::new(&pool, 0, UTC);
        let mut writes = 0;
        for i in 1..=144 {
            let at = i * (CONVERT_NS + 6_000_000);
            pool.write(busy, g, 0, &[i as u8; BLOCK], UTC + at).unwrap();
            assert!(!turn(&mut m, &mut pool, at, true));
            pool.commit(UTC + at + 1).unwrap();
            writes += 1;
            let before = pool.last_commit();
            // Charge 2 ms for each poll, including the first one.
            // Every suspended batch must cross a foreground commit.
            let now = Cell::new(at + 1);
            let clock = || {
                let t = now.get();
                now.set(t + 2_000_000);
                t
            };
            assert!(
                m.turn(&mut pool, clock, UTC + at + 1, true, false, || None)
                    .unwrap()
            );
            if i == 1 {
                assert_eq!(pool.last_commit(), before);
            }
            assert!(pool.last_commit() <= before + 1);
            if pool.conversion(v).unwrap().is_none() {
                break;
            }
        }
        assert!(writes > 14);
        assert!(
            pool.conversion(v).unwrap().is_none(),
            "cap={cap}, writes={writes}"
        );
        let mut buf = [0; BLOCK];
        assert_eq!(pool.read(busy, g, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, [writes as u8; BLOCK]);
        let observed = pool.preview_conversion(v).unwrap();
        assert_eq!(observed.remaining_extents, 0);
        let capacity = pool.capacity(pool.last_commit()).unwrap();
        assert_eq!(
            capacity.guarantees,
            observed
                .usage
                .limits
                .reserve
                .saturating_sub(observed.usage.charged())
        );
        assert!(pool.check().unwrap().is_clean());
    }
}

#[test]
fn repeated_unrecoverable_reads_allow_overdue_scrub_and_unrelated_conversion() {
    let (mut pool, disk) = fresh();
    let (bad, file) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let done = finish(&mut m, &mut pool, 60 * SECOND);
    let prior = pool.scrub_status().unwrap();
    // Only the damaged volume exists here. Neither copy has another
    // retained source, although several roots refer to the same unit.
    let locations = locate(&disk, |b| *b == DATA);
    assert_eq!(locations.len(), 2);
    let (good, g) = add(&mut pool, 4, VolumeKind::File);
    pool.set_copy_policy(good, pool.copy_policy(good).unwrap(), 2, false, UTC + done)
        .unwrap();
    let plan = pool.preview_conversion(good).unwrap();
    pool.start_conversion(good, &plan, [33; 16], false, UTC + done)
        .unwrap();
    for at in locations {
        disk.0.borrow_mut().corrupt(at, &[1]);
    }
    let mut at = done + 2 * WEEK;
    let mut buf = [0; BLOCK];
    for _ in 0..1800 {
        assert!(pool.read(bad, file, 0, &mut buf).is_err());
        assert_eq!(pool.read(good, g, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, DATA);
        turn(&mut m, &mut pool, at, true);
        at += SECOND;
        let row = pool.scrub_status().unwrap();
        assert_eq!(row.successful, prior.successful);
        assert_eq!(row.success_ns, prior.success_ns);
        if row.phase == Phase::Unresolved && pool.conversion(good).unwrap().is_none() {
            assert!(row.findings > 0);
            assert!(pool.repair_status().needs_rescan);
            assert_eq!(pool.preview_conversion(good).unwrap().remaining_extents, 0);
            return;
        }
    }
    panic!(
        "scrub {:?}, conversion {:?}, queue {:?}",
        pool.scrub_status(),
        pool.conversion(good),
        pool.repair_status()
    );
}

#[test]
fn alternating_failure_reasons_cannot_restart_a_repair_proof() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let mut at = finish(&mut m, &mut pool, 60 * SECOND) + SECOND;
    let locations = locate(&disk, |b| *b == DATA);
    assert_eq!(locations.len(), 2);
    // Damage the replica a read tries first. Its twin stays healthy.
    let mut buf = [0; BLOCK];
    let first = locations
        .into_iter()
        .find(|&at| {
            disk.0.borrow_mut().corrupt(at, &[1]);
            assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
            let observed = pool.repair_status().pending == 1;
            if !observed {
                disk.0.borrow_mut().corrupt(at, &[1]);
            }
            observed
        })
        .unwrap();
    for n in 0..400 {
        // Each read before a turn changes the reason for the same replica.
        disk.1.set((n % 2 == 0).then_some(first));
        assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, DATA);
        disk.1.set(None);
        turn(&mut m, &mut pool, at, true);
        at += SECOND;
        if pool.repair_status().pending == 0 {
            assert!(!pool.is_failed());
            let image = disk.0.borrow().image()[first as usize..][..BLOCK].to_vec();
            assert_eq!(image, DATA);
            return;
        }
    }
    panic!("repair never finished: {:?}", pool.repair_status());
}

/// Turns until a 41-extent conversion on a healthy volume finishes and
/// until an overdue scrub leaves Active, with optional unrecoverable reads
/// of another volume and periodic foreground commits on a third.
fn contended(damage: bool, read_every: u64, commit_every: Option<u64>) -> [Option<u64>; 2] {
    let (mut pool, disk) = fresh();
    let (bad, file) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let done = finish(&mut m, &mut pool, 60 * SECOND);
    let prior = pool.scrub_status().unwrap();
    let locations = locate(&disk, |b| *b == DATA);
    assert_eq!(locations.len(), 2);
    let (good, g) = add(&mut pool, 4, VolumeKind::File);
    for n in 1..41 {
        pool.write(good, g, n * BLOCK as u64 * 32, &DATA, UTC)
            .unwrap();
    }
    let (busy, b) = add(&mut pool, 5, VolumeKind::File);
    pool.set_copy_policy(good, pool.copy_policy(good).unwrap(), 2, false, UTC + done)
        .unwrap();
    let plan = pool.preview_conversion(good).unwrap();
    pool.start_conversion(good, &plan, [33; 16], false, UTC + done)
        .unwrap();
    if damage {
        for at in locations {
            disk.0.borrow_mut().corrupt(at, &[1]);
        }
    }
    let mut at = done + 2 * WEEK;
    let mut buf = [0; BLOCK];
    let mut result = [None; 2];
    for i in 0..20_000u64 {
        if i % read_every == 0 {
            assert_eq!(pool.read(bad, file, 0, &mut buf).is_err(), damage);
        }
        if commit_every.is_some_and(|n| i % n == n - 1) {
            pool.write(busy, b, 0, &[i as u8; BLOCK], UTC + at).unwrap();
            pool.commit(UTC + at).unwrap();
        }
        turn(&mut m, &mut pool, at, true);
        at += CONVERT_NS;
        let row = pool.scrub_status().unwrap();
        assert_eq!(row.success_ns.is_some(), prior.success_ns.is_some());
        if result[0].is_none() && pool.conversion(good).unwrap().is_none() {
            result[0] = Some(i);
        }
        if result[1].is_none() && row.phase != Phase::Active && row.operation != prior.operation {
            result[1] = Some(i);
        }
        if result.iter().all(Option::is_some) {
            break;
        }
    }
    assert!(!pool.is_failed());
    result
}

#[test]
fn unrecoverable_reads_cost_an_unrelated_conversion_a_bounded_delay_not_one_per_extent() {
    let clean = contended(false, 25, None);
    let [Some(converted), Some(scrubbed)] = contended(true, 25, None) else {
        panic!("maintenance starved");
    };
    // Two refusal proofs before the overdue scrub, then one paced retry
    // after it publishes. Before the fix each extent paid a fresh proof.
    assert!(
        clean.iter().all(|t| t.is_some_and(|t| t < 200)),
        "{clean:?}"
    );
    assert!(scrubbed < 1_000, "{scrubbed}");
    assert!(converted < 4_000, "{converted}");
}

#[test]
fn foreground_commits_cannot_buy_refused_targets_a_proof_ahead_of_maintenance() {
    // Commits every 5 s or every second, shorter than one refusal proof.
    for every in [500, 100] {
        let [converted, scrubbed] = contended(true, 1, Some(every));
        assert!(
            converted.is_some_and(|t| t < 4_000),
            "{every}: {converted:?}"
        );
        assert!(scrubbed.is_some_and(|t| t < 1_000), "{every}: {scrubbed:?}");
    }
}

#[test]
fn a_conversion_blocked_on_its_own_unrecoverable_extent_backs_off() {
    for cap in [false, true] {
        let (mut pool, disk) = fresh();
        let (v, f) = add(&mut pool, 3, VolumeKind::File);
        let (other, _) = add(&mut pool, 4, VolumeKind::File);
        pool.write(v, f, 0, &[0x5a; BLOCK], UTC).unwrap();
        pool.commit(UTC).unwrap();
        let locations = locate(&disk, |b| *b == [0x5a; BLOCK]);
        assert_eq!(locations.len(), 1);
        if cap {
            let limits = sumi_kurafs::quota::Limits {
                limit: 512 * BLOCK as u64,
                reserve: 256 * BLOCK as u64,
                warning: 0,
            };
            pool.set_limits(v, limits, UTC).unwrap();
        }
        let mut m = Maintenance::new(&pool, 0, UTC);
        let done = finish(&mut m, &mut pool, 60 * SECOND);
        for vol in [v, other] {
            pool.set_copy_policy(vol, pool.copy_policy(vol).unwrap(), 2, false, UTC)
                .unwrap();
            let plan = pool.preview_conversion(vol).unwrap();
            pool.start_conversion(vol, &plan, [vol.0 as u8; 16], false, UTC)
                .unwrap();
        }
        // The only copy is unreadable. Converting it can never succeed.
        disk.0.borrow_mut().corrupt(locations[0], &[1]);
        disk.2.set((locations[0], 0));
        let mut at = done;
        for _ in 0..600 {
            at += SECOND;
            turn(&mut m, &mut pool, at, false);
        }
        // An unrelated volume still finishes. The blocked one waits with
        // a doubling delay instead of rereading the failing source.
        assert_eq!(pool.conversion(other), Ok(None), "cap={cap}");
        assert_eq!(pool.conversion(v).unwrap().unwrap().extents, 0);
        let (_, reads) = disk.2.get();
        assert!(reads <= 30, "cap={cap}: {reads} reads in 600 s");
        assert!(!pool.is_failed());
        let mut buf = [0; BLOCK];
        assert!(pool.read(v, f, 0, &mut buf).is_err());
    }
}

#[test]
fn a_paused_job_beside_a_held_one_does_not_wake_the_service() {
    let (mut pool, disk) = fresh();
    let (a, _) = add(&mut pool, 3, VolumeKind::File);
    let (b, f) = add(&mut pool, 4, VolumeKind::File);
    pool.write(b, f, 0, &[0x5a; BLOCK], UTC).unwrap();
    pool.commit(UTC).unwrap();
    let locations = locate(&disk, |b| *b == [0x5a; BLOCK]);
    assert_eq!(locations.len(), 1);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let done = finish(&mut m, &mut pool, 60 * SECOND);
    let mut jobs = [a, b].map(|v| {
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, UTC)
            .unwrap();
        let plan = pool.preview_conversion(v).unwrap();
        pool.start_conversion(v, &plan, [v.0 as u8; 16], false, UTC)
            .unwrap()
    });
    jobs[0] = pool
        .control_conversion(a, jobs[0], ConversionAction::Pause, UTC)
        .unwrap()
        .unwrap();
    disk.0.borrow_mut().corrupt(locations[0], &[1]);
    disk.2.set((locations[0], 0));
    // Follow the service's own deadlines, as its port wait would.
    let end = done + 600 * SECOND;
    // Count every wake-up, including ones that find no work.
    let (mut at, mut wakes) = (done, 0);
    while let Some(next) = m.deadline(&pool, at, UTC + at) {
        at = next.max(at + 1);
        if at > end {
            break;
        }
        turn(&mut m, &mut pool, at, false);
        wakes += 1;
        assert!(wakes < 10_000, "tight loop");
    }
    assert!(wakes <= 500, "{wakes} wake-ups in 600 s");
    assert!(disk.2.get().1 <= 30, "{:?}", disk.2.get());
    assert_eq!(pool.conversion(a), Ok(Some(jobs[0])));
    assert_eq!(pool.conversion(b).unwrap().unwrap().extents, 0);
    // Resuming the paused job runs it promptly despite the held one.
    pool.control_conversion(a, jobs[0], ConversionAction::Resume, UTC + at)
        .unwrap();
    for _ in 0..200 {
        at += CONVERT_NS;
        turn(&mut m, &mut pool, at, false);
        if pool.conversion(a).unwrap().is_none() {
            return;
        }
    }
    panic!("resumed job did not finish");
}

#[test]
fn dirty_backoff_cannot_miss_every_foreground_commit() {
    let (mut pool, _) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    // Every one-second retry sees the next dirty batch. Each batch also
    // provides a clean foreground turn shortly after that deadline.
    for i in 60..72 {
        let at = i * SECOND;
        pool.write(v, f, 0, &DATA, UTC + at).unwrap();
        turn(&mut m, &mut pool, at, true);
        pool.commit(UTC + at + 1).unwrap();
        turn(&mut m, &mut pool, at + 1, true);
        if state(pool.scrub_status()) == State::Active {
            return;
        }
    }
    panic!("missed every clean cut");
}

#[test]
fn new_faults_cannot_bypass_pause_or_cancellation_backoff() {
    let mut s = Schedule::new(State::Paused, None, None, 0, Some(UTC));
    s.prioritize();
    assert_eq!(s.deadline(0, Some(UTC), true), None);
    s.note(State::Retry, 0, Some(UTC));
    s.prioritize();
    assert_eq!(
        s.deadline(SECOND, Some(UTC + SECOND), true),
        Some(3600 * SECOND)
    );
}

#[test]
fn removal_during_automatic_start_stops_the_writer() {
    let (mut pool, disk) = fresh();
    let mut m = Maintenance::new(&pool, 0, UTC);
    disk.0.borrow_mut().arm_cut_after(0);
    let work = m.turn(
        &mut pool,
        || SECOND,
        UTC + SECOND,
        false,
        false,
        || Some([3; 16]),
    );
    assert_eq!(work, Err(Error::Disk(DiskError::Gone)));
    assert!(pool.is_failed());
    assert_eq!(pool.scrub_status(), None);
}

#[test]
fn foreground_commits_advance_while_a_finite_scrub_pass_finishes() {
    for tick in [CONVERT_NS, 1_000_000] {
        sustained(tick, true);
    }
}

#[test]
fn losing_a_pin_publishes_failure_and_paces_the_next_attempt() {
    sustained(100_000, false);
}

fn sustained(tick: u64, can_finish: bool) {
    // A full recent ring requires more than 256 eight-poll turns. Keep
    // committing past the pin lifetime while observing every read reply.
    let (mut pool, _) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::File);
    for i in 1..=64u64 {
        pool.write(v, f, 0, &[i as u8; BLOCK], UTC + i).unwrap();
        pool.commit(UTC + i).unwrap();
    }
    let mut m = Maintenance::new(&pool, 0, UTC);
    let active = pool.start_scrub([8; 16], UTC).unwrap();
    let mut completed = None;
    for turn_id in 0..300u64 {
        let at = (turn_id + 1) * tick;
        pool.write(v, f, 0, &[(turn_id + 1) as u8; BLOCK], UTC + at)
            .unwrap();
        pool.commit(UTC + at).unwrap();
        let mut buf = [0; BLOCK];
        assert_eq!(pool.read(v, f, 0, &mut buf).unwrap(), BLOCK);
        assert_eq!(buf, [(turn_id + 1) as u8; BLOCK]);

        turn(&mut m, &mut pool, at, true);
        if completed.is_none() && state(pool.scrub_status()) == State::Clean {
            let record = pool.scrub_status().unwrap();
            assert!(record.successful.unwrap().commit > active.started);
            assert!(record.successful.unwrap().commit < pool.last_commit() - 1);
            assert!(pool.repair_status().needs_rescan);
            completed = Some(turn_id);
        }
    }
    assert!(pool.last_commit() > active.started + 300);
    if can_finish {
        assert!(completed.is_some_and(|id| id < 256));
    } else {
        assert!(completed.is_none());
        let lost = pool.scrub_status().unwrap();
        assert_eq!(lost.phase, Phase::Failed);
        assert_eq!(lost.successful, None);
        assert_eq!(lost.attempted, None);
        assert_eq!(lost.blocks_verified, 0);
        assert!(pool.repair_status().needs_rescan);
        let at = 300 * tick;
        assert!(m.deadline(&pool, at, UTC + at).unwrap() >= at + 3599 * SECOND);
        let pool = Pool::open(pool.into_disk(), sumi_kurafs::Mode::ReadWrite).unwrap();
        assert_eq!(pool.scrub_status(), Some(lost));
        let mut m = Maintenance::new(&pool, at, UTC + at);
        assert!(m.deadline(&pool, at, UTC + at).unwrap() >= at + 3599 * SECOND);
    }
}

#[test]
fn a_proof_retired_by_a_commit_is_repaired_after_the_next_unresolved_scrub() {
    let (mut pool, disk) = fresh();
    let (s, h) = add(&mut pool, 3, VolumeKind::Service);
    let locations = locate(&disk, |b| *b == DATA);
    let (v, f) = add(&mut pool, 4, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let mut at = finish(&mut m, &mut pool, 60 * SECOND);
    let mut buf = [0; BLOCK];
    let first = locations
        .into_iter()
        .find(|&at| {
            disk.0.borrow_mut().corrupt(at, &[1]);
            assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
            let observed = pool.repair_status().pending == 1;
            if !observed {
                disk.0.borrow_mut().corrupt(at, &[1]);
            }
            observed
        })
        .unwrap();
    let healed = |disk: &Shared| disk.0.borrow().image()[first as usize..][..BLOCK] == DATA;
    // One proof turn, then an unrelated commit retires it.
    at += SECOND;
    turn(&mut m, &mut pool, at, true);
    assert_eq!(pool.repair_status().pending, 1);
    pool.write(v, f, 0, &[9; BLOCK], UTC + at).unwrap();
    pool.commit(UTC + at).unwrap();
    assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
    assert_eq!(pool.repair_status().pending, 0);
    assert!(pool.repair_status().needs_rescan);
    // The new finding brings the scan forward. It reports the bad copy,
    // ends unresolved and requeues the target, which is then repaired.
    for _ in 0..20_000 {
        at += CONVERT_NS;
        assert!(at < 3000 * SECOND);
        assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
        turn(&mut m, &mut pool, at, false);
        if healed(&disk) {
            assert!(!pool.is_failed());
            assert!(pool.scrub_status().unwrap().phase != Phase::Clean);
            return;
        }
    }
    panic!(
        "never repaired: {:?} {:?}",
        pool.repair_status(),
        pool.scrub_status().map(|s| s.phase)
    );
}

#[test]
fn a_failed_scrub_retries_a_repairable_target_whose_proof_a_commit_retired() {
    let tick = 100_000;
    let (mut pool, disk) = fresh();
    let (s, h) = add(&mut pool, 3, VolumeKind::Service);
    let locations = locate(&disk, |b| *b == DATA);
    assert_eq!(locations.len(), 2);
    let (v, f) = add(&mut pool, 4, VolumeKind::File);
    for i in 1..=64u64 {
        pool.write(v, f, 0, &[i as u8; BLOCK], UTC + i).unwrap();
        pool.commit(UTC + i).unwrap();
    }
    // Damage the replica a read tries first. Its twin stays healthy.
    let mut buf = [0; BLOCK];
    let first = locations
        .into_iter()
        .find(|&at| {
            disk.0.borrow_mut().corrupt(at, &[1]);
            assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
            let observed = pool.repair_status().pending == 1;
            if !observed {
                disk.0.borrow_mut().corrupt(at, &[1]);
            }
            observed
        })
        .unwrap();
    let healed = |disk: &Shared| disk.0.borrow().image()[first as usize..][..BLOCK] == DATA;
    let mut m = Maintenance::new(&pool, 0, UTC);
    pool.start_scrub([8; 16], UTC).unwrap();
    // A commit every turn retires each proof and outlives the scan's pin.
    let mut at = 0;
    for turn_id in 1..=300u64 {
        at = turn_id * tick;
        pool.write(v, f, 0, &[turn_id as u8; BLOCK], UTC + at)
            .unwrap();
        pool.commit(UTC + at).unwrap();
        assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
        turn(&mut m, &mut pool, at, true);
        if pool.scrub_status().unwrap().phase == Phase::Failed {
            break;
        }
    }
    assert_eq!(pool.scrub_status().unwrap().phase, Phase::Failed);
    assert!(!healed(&disk));
    // The next attempt is an hour away. A quiet window repairs it now.
    for _ in 0..20_000 {
        at += CONVERT_NS;
        assert!(at < 3000 * SECOND);
        assert_eq!(pool.read(s, h, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, DATA);
        turn(&mut m, &mut pool, at, true);
        if healed(&disk) {
            assert!(!pool.is_failed());
            return;
        }
    }
    panic!("never retried: {:?}", pool.repair_status());
}

#[test]
fn an_interrupted_active_run_is_paced_after_every_remount() {
    let (mut pool, _) = fresh();
    let active = pool.start_scrub([8; 16], UTC).unwrap();
    // An unsafe scan can stop the writer before it can record failure.
    // Repeated service restarts must not immediately hit that same fault.
    for now in [0, SECOND, 100 * SECOND] {
        pool = Pool::open(pool.into_disk(), sumi_kurafs::Mode::ReadWrite).unwrap();
        let mut m = Maintenance::new(&pool, now, 0);
        let at = now + 60 * SECOND;
        assert_eq!(m.deadline(&pool, now, 0), Some(at));
        assert!(!turn(&mut m, &mut pool, at - 1, true));
        assert!(turn(&mut m, &mut pool, at, true));
        assert_eq!(pool.scrub_status(), Some(active));
    }
}

#[test]
fn persisted_regions_after_a_failed_local_recheck_bring_forward_the_full_pass() {
    use sumi_kurafs::Mode;
    let (mut pool, _) = fresh();
    add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    let prior = pool.scrub_status().unwrap().successful;
    assert_eq!(pool.quarantined_regions(), 0);
    drop(m);
    // Model a new paired device ledger after the last scrub. Only the
    // second stripe is bad. No client read on this mount discovers it.
    let (disk, locs) = exclude(pool, 3);
    disk.0.borrow_mut().corrupt(locs[1] * BLOCK as u64, &[1]);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(pool.mode(), Mode::ReadWrite);
    assert_eq!(pool.quarantined_regions(), 2);
    assert_eq!(pool.repair_status().pending, 0);
    let mut m = Maintenance::new(&pool, at, UTC + at);
    for step in 1..1000 {
        turn(&mut m, &mut pool, at + step * CONVERT_NS, true);
        if state(pool.scrub_status()) == State::Retry {
            break;
        }
    }
    let result = pool.scrub_status().unwrap();
    assert_eq!(result.phase, Phase::Unresolved);
    assert_eq!(result.successful, prior);
    assert_eq!(pool.repair_status().pending, 1);
    assert_eq!(pool.quarantined_regions(), 2);
}

// Publish a paired device ledger outside any commit that excludes both
// copies of the one data block, as a failed local readback leaves it.
fn exclude(pool: Pool<Shared>, generation: u64) -> (Shared, Vec<u64>) {
    use sumi_kurafs::format::ledger::{Device, Exclusion, Ledger, Reason};
    let mut disk = pool.into_disk();
    let locs = disk
        .0
        .borrow()
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (*b == DATA).then_some(i as u64))
        .collect::<Vec<_>>();
    assert_eq!(locs.len(), 2);
    let device = Device {
        pool: [1; 16],
        device: [2; 16],
        blocks: MIN_POOL_BYTES / BLOCK as u64,
    };
    let ledger = Ledger {
        generation,
        exclusions: locs
            .iter()
            .map(|&start| Exclusion {
                start,
                blocks: 1,
                incident: start,
                occurrences: 2,
                reason: Reason::Checksum,
            })
            .collect(),
    };
    for page in device.pages().unwrap() {
        disk.write(page * BLOCK as u64, &ledger.encode(device, page).unwrap())
            .unwrap();
        disk.flush().unwrap();
    }
    (disk, locs)
}

#[test]
fn exclusions_a_clean_pass_confirmed_do_not_bring_every_later_pass_forward() {
    use sumi_kurafs::Mode;
    const DAY: u64 = 24 * 3600 * SECOND;
    let (mut pool, _) = fresh();
    add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    drop(m);
    let (disk, _) = exclude(pool, 3);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(pool.unscrubbed_exclusions());
    // Unconfirmed exclusions are brought forward under foreground load.
    let at = at + DAY;
    let old = pool.scrub_status().unwrap().operation;
    let mut m = Maintenance::new(&pool, at, UTC + at);
    let mut now = at;
    while pool.scrub_status().unwrap().operation == old
        || state(pool.scrub_status()) != State::Clean
    {
        assert!(now < at + 10 * SECOND, "the pass was not brought forward");
        now += CONVERT_NS;
        turn(&mut m, &mut pool, now, true);
    }
    let at = now;
    let done = pool.scrub_status().unwrap();
    assert_eq!(done.ledger, 3);
    assert!(!pool.unscrubbed_exclusions());
    drop(m);
    // The exclusions are permanent. A later mount keeps the weekly pace.
    for days in [1, 3, 6] {
        let later = at + days * DAY;
        let disk = pool.into_disk();
        pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert_eq!(pool.quarantined_regions(), 2);
        assert!(!pool.unscrubbed_exclusions());
        let mut m = Maintenance::new(&pool, later, UTC + later);
        assert!(m.deadline(&pool, later, UTC + later).unwrap() >= at + WEEK);
        assert!(!turn(&mut m, &mut pool, later + SECOND, true));
        assert_eq!(pool.scrub_status(), Some(done));
    }
}
