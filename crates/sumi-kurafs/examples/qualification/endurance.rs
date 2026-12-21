//! C05 host component. One continuing pool, serialized maintenance turns
//! interleaved with file activity. No guest, concurrent clients or process
//! RSS measurement. The memory figures cover simulator and dirty data only.

use super::*;
use std::time::{Duration, Instant, SystemTime};
use sumi_kurafs::{
    RepairProgress,
    scrub::{Phase, ScrubProgress, ScrubWorker},
};

// One epoch remounts the same disk. Its cut and model carry forward.
// The immutable snapshot still owns the original duplicated allocation.
struct Work {
    model: Model,
    primary: u64,
    rng: Rng,
    completed: u64,
    peak_pending: usize,
    peak_dirty: u64,
    peak_write: Duration,
}

impl Work {
    fn start(f: Fixture) -> (Self, Pool<Device>) {
        let work = Self {
            model: f.model,
            primary: f.copies[0],
            rng: Rng::new(SEED),
            completed: 0,
            peak_pending: 0,
            peak_dirty: 0,
            peak_write: Duration::ZERO,
        };
        (
            work,
            Pool::open(Device::new(f.disk), Mode::ReadWrite).unwrap(),
        )
    }

    fn epoch(&mut self, mut p: Pool<Device>) -> Pool<Device> {
        let vol = self.model.volume;
        let n = self.completed + 1;
        // Advance synthetic commit time independently of host elapsed time.
        let now = n * 10_000_000_000;
        let policy = p.copy_policy(vol).unwrap();
        p.set_copy_policy(vol, policy, 3 - policy.copies, true, now)
            .unwrap();
        self.model.pressure(&mut p, now);

        // Publish a foreground change while a scrub pins the previous cut.
        let active = p.start_scrub(u128::from(n).to_le_bytes(), now).unwrap();
        let mut scrub = ScrubWorker::default();
        assert_eq!(scrub.step(&mut p, 1, now), Ok(ScrubProgress::Checking));
        let started = Instant::now();
        self.model.patch(&mut p, &mut self.rng, false);
        self.peak_dirty = self.peak_dirty.max(p.dirty_blocks());
        p.commit(now).unwrap();
        self.peak_write = self.peak_write.max(started.elapsed());
        for _ in 0..4096 {
            match scrub.step(&mut p, 64, now).unwrap() {
                ScrubProgress::Checking => {}
                ScrubProgress::Finished(Phase::Clean) => break,
                other => panic!("scrub failed {other:?}"),
            }
        }
        let status = p.scrub_status().unwrap();
        assert_eq!(status.phase, Phase::Clean);
        assert_eq!(status.successful.unwrap().commit, active.started);

        // Fault only the original allocation, still reachable through
        // "copy". The second physical copy must supply the original bytes.
        let device = p.into_disk();
        let at = self.primary + self.rng.below(BLOCK as u64);
        device.disk.borrow_mut().corrupt(at, &[1]);
        let mut p = Pool::open(device, Mode::ReadWrite).unwrap();
        self.model.read_clone(&mut p);
        self.peak_pending = self.peak_pending.max(p.repair_status().pending);
        assert_eq!(faults::repair(&mut p), Ok(RepairProgress::Verified));
        assert_eq!(p.repair_status().pending, 0);
        self.model.verify(&mut p);
        self.completed = n;
        p
    }

    fn report(&self, p: &Pool<Device>, elapsed: Duration) {
        let n = self.completed;
        println!(
            "qualification activity elapsed_ms={} completions={n} remounts={n} scrubs={n} repairs={n} checks={n} commit={} simulator_bytes={MIN_POOL_BYTES} peak_dirty_blocks={} peak_repair_queue={} peak_write_commit_ns={} free_blocks={}",
            elapsed.as_millis(),
            p.last_commit(),
            self.peak_dirty,
            self.peak_pending,
            self.peak_write.as_nanos(),
            p.usage().free_blocks
        );
    }
}

pub(super) fn rehearse(f: Fixture) {
    let (mut work, pool) = Work::start(f);
    let pool = work.epoch(pool);
    let pool = work.epoch(pool);
    println!(
        "qualification rehearsal_epochs={} commit={}",
        work.completed,
        pool.last_commit()
    );
}

// No checkpoint or elapsed-time input. Only this process's fresh monotonic
// clock earns credit. Refuse gaps in activity. The wall clock can veto a
// suspended run on systems where monotonic time excludes sleep.
fn continuous(monotonic: Duration, wall: Option<Duration>) -> bool {
    let limit = Duration::from_secs(60);
    monotonic <= limit && wall.is_some_and(|delta| delta <= limit)
}

pub(super) fn run(f: Fixture, seconds: u64) {
    println!(
        "qualification fixture_blake3={}",
        blake3::hash(f.disk.image())
    );
    let (mut work, mut pool) = Work::start(f);
    let start = Instant::now();
    let mut previous = start;
    let mut wall = SystemTime::now();
    let mut last_report = start;
    loop {
        pool = work.epoch(pool);
        let done = Instant::now();
        let current = SystemTime::now();
        assert!(
            continuous(done - previous, current.duration_since(wall).ok()),
            "interrupted workload"
        );
        previous = done;
        wall = current;
        let elapsed = done - start;
        let finished = elapsed >= Duration::from_secs(seconds);
        if finished || work.completed == 1 || done - last_report >= Duration::from_secs(30) {
            work.report(&pool, elapsed);
            last_report = done;
        }
        if finished {
            let device = pool.into_disk();
            println!(
                "qualification final_blake3={}",
                blake3::hash(device.disk.borrow().image())
            );
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_activity_preserves_the_snapshot_across_ring_wrap() {
        let (mut work, mut pool) = Work::start(Fixture::new());
        let initial = pool.last_commit();
        for _ in 0..12 {
            pool = work.epoch(pool);
        }
        assert!(pool.last_commit() >= initial + 64);
        assert!(work.peak_dirty > 0 && work.peak_pending > 0);
        work.model
            .verify(&mut Pool::open(pool.into_disk(), Mode::ReadOnly).unwrap());
    }

    #[test]
    fn reject_elapsed_gaps_and_clock_regression() {
        let short = Duration::from_secs(1);
        let long = Duration::from_secs(61);
        assert!(continuous(short, Some(short)));
        assert!(!continuous(long, Some(short)));
        assert!(!continuous(short, Some(long)));
        assert!(!continuous(short, None));
    }
}
