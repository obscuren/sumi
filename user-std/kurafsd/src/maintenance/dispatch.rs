//! One action per drain. Only the original device handle can publish.
//! Deadlines are monotonic, including the backoff after an I/O step.
use super::{
    RETRY_NS, Repairs, advance,
    schedule::{Schedule, State},
};
use std::collections::BTreeMap;
use sumi_kurafs::{
    Disk, Error, Guid, Mode, Pool, RepairProgress, VolId,
    protection::{Conversion, ConversionProgress, ConversionWorker},
    scrub::{Phase, ScrubProgress, ScrubRecord, ScrubWorker},
};
use sumi_kurafs_serve::health::{Dates, Health, Signal};
use sumi_kurafs_serve::{Fs, Mono};

/// A client's changes still commit on time or on SYNC during a hold.
pub(crate) fn foreground_changes<D: Disk>(fs: &Fs<D>) -> bool {
    fs.changed_calls() > 0 || fs.pool().dirty_blocks() > 0
}

// The retained walk yields on individual metadata items as well as I/O.
// Permit more cheap checkpoints to finish within the pin window. Keep
// the same 2 ms deadline, checking after every single poll.
const SCRUB_CHECKPOINTS: usize = 32;
const QUIET_NS: u64 = 1_000_000_000;
const CONVERT_NS: u64 = 10_000_000;
// A blocked conversion rereads its failing source or rewalks the volume.
// Double the wait after each refusal, up to the scrub retry floor.
const HOLD_MAX_NS: u64 = 3600 * 1_000_000_000;

/// A volume whose conversion was refused. The hold lapses when its row
/// changes, it makes progress or a scrub finishes and retries repairs.
struct Hold {
    row: Conversion,
    until: u64,
    delay: u64,
}

fn state(row: Option<ScrubRecord>) -> State {
    match row.map(|r| r.phase) {
        None => State::New,
        Some(Phase::Paused) => State::Paused,
        Some(Phase::Active) => State::Active,
        Some(Phase::Clean) => State::Clean,
        Some(Phase::Cancelled | Phase::Failed | Phase::Unresolved) => State::Retry,
    }
}

pub(crate) struct Maintenance {
    repairs: Repairs,
    epoch: u64,
    schedule: Schedule,
    observed: Option<ScrubRecord>,
    scrub: ScrubWorker,
    idle_at: u64,
    wait_for_commit: bool,
    repair_streak: u8,
    convert: ConversionWorker,
    holds: BTreeMap<VolId, Hold>,
    after: Option<VolId>,
    convert_at: u64,
    prefer_conversion: bool,
    owed_history: bool,
    /// While an unconsumed approval waits, within its budget.
    waiting: super::waiting::Waiting,
    /// Repair and scrub outcomes for health events (6I-8), taken each loop.
    signals: Vec<Signal>,
}

impl Maintenance {
    pub(crate) fn new<D: Disk>(pool: &Pool<D>, mono: u64, wall: u64) -> Self {
        let observed = pool.scrub_status();
        let mut schedule = Schedule::new(
            state(observed),
            observed.and_then(|s| s.success_ns),
            observed.and_then(|s| s.attempt_ns),
            mono,
            Some(wall),
        );
        // A failed local readback stops the writer after recording
        // exclusions. The process that reopens it has no prior RAM queue.
        // Exclusions an earlier clean pass already confirmed do not count.
        if pool.repair_status().pending != 0
            || pool.unscrubbed_exclusions()
            || observed.is_some_and(|s| matches!(s.phase, Phase::Failed | Phase::Unresolved))
        {
            schedule.prioritize();
        }
        Self {
            repairs: Repairs::default(),
            epoch: pool.repair_epoch(),
            schedule,
            observed,
            scrub: ScrubWorker::default(),
            idle_at: mono.saturating_add(QUIET_NS),
            wait_for_commit: false,
            repair_streak: 0,
            convert: ConversionWorker::default(),
            holds: BTreeMap::new(),
            after: None,
            convert_at: mono,
            prefer_conversion: false,
            owed_history: false,
            waiting: Default::default(),
            signals: Vec::new(),
        }
    }

    /// Every approval binds the exact committed revision, and every scrub,
    /// repair or conversion step can publish. While one, maintenance or not,
    /// waits for its password box (`until` at `mono`, from `hold`), take no
    /// turn, within the hold budget; its expiry lifts the hold without other
    /// traffic (K-I2; KuraFS 6G-R).
    pub(crate) fn hold(&mut self, until: Option<u64>, mono: u64) {
        self.waiting.set(until, mono);
    }

    /// The end of a hold in force at `mono`.
    pub(crate) fn held(&self, mono: u64) -> Option<u64> {
        self.waiting.held(mono)
    }

    /// The same budget that the handler charges inside a drain (`Kurafsd::hold_budget`).
    #[cfg(any(target_os = "sumi", test))]
    pub(crate) fn budget(&self) -> &super::waiting::Waiting {
        &self.waiting
    }

    /// A commit due solely to background work waits for approval. Ask the
    /// policy even under a hold so its repair grace period still runs.
    pub(crate) fn commit_due<D: Disk>(&self, fs: &Fs<D>, mono: Mono) -> bool {
        fs.commit_due(mono) && (foreground_changes(fs) || self.held(mono.0).is_none())
    }

    /// Only durable health work competes with the calendar and approvals.
    /// ALERT uses the separate in-memory dispatch before the loop sleeps.
    pub(crate) fn health_turn<D: Disk>(
        &self,
        health: &mut Health,
        pool: &mut Pool<D>,
        mono: u64,
        next_history: u64,
        dates: impl FnOnce() -> Dates,
    ) -> Result<bool, Error> {
        if mono >= next_history || self.held(mono).is_some() {
            return Ok(false);
        }
        health.turn(pool, mono, dates())
    }

    /// The outcomes since the last call, oldest first: at most one per turn.
    pub(crate) fn take_signals(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.signals)
    }

    /// The validated clock the read paths share with the scheduler (6I-4): one mark per
    /// process, seeded from the pool's durable scrub times.
    pub(crate) fn wall(&self) -> super::wall::Wall {
        self.schedule.wall()
    }

    // Mirror accepted controls before checking any timer. In particular,
    // a pause releases a suspended scan even if no timer will be armed.
    fn observe<D: Disk>(&mut self, pool: &Pool<D>, mono: u64, wall: u64) {
        let row = pool.scrub_status();
        if self.observed != row {
            self.observed = row;
            self.wait_for_commit = false;
            self.scrub = ScrubWorker::default();
            self.schedule.note(state(row), mono, Some(wall));
        }
        // Reopening raises a general uncertainty flag. Only new adverse
        // evidence can bring a weekly deadline forward during this mount.
        if self.epoch != pool.repair_epoch() {
            self.epoch = pool.repair_epoch();
            self.schedule.prioritize();
        }
    }

    fn deadlines<D: Disk>(&mut self, pool: &Pool<D>, mono: u64, wall: u64) -> [Option<u64>; 3] {
        self.observe(pool, mono, wall);
        // A read-only mount (6I-10) runs no job: each would write, and its
        // refusal would stop the service. Nothing is due, so nothing wakes.
        if pool.mode() == Mode::ReadOnly {
            return [None; 3];
        }
        let pending = pool.repair_status().pending;
        let repair = self.repairs.deadline(pending);
        if repair.is_none() {
            self.repairs.worker = None;
            self.repair_streak = 0;
        }
        // A periodic retry during dirty edits can miss every clean cut.
        // Leave the wake to the existing commit timer in that case.
        if self.wait_for_commit && !pool.dirty() {
            self.wait_for_commit = false;
        }
        // Publishing a new cut would retire outstanding repair requests.
        // An active scan may still read but cannot finish ahead of them.
        let scrub =
            if !self.wait_for_commit && (pending == 0 || state(self.observed) == State::Active) {
                self.schedule
                    .deadline(mono, Some(wall), mono >= self.idle_at)
            } else {
                None
            };
        self.holds
            .retain(|v, h| pool.conversion(*v).is_ok_and(|row| row == Some(h.row)));
        let convert = match self.candidate(pool, mono) {
            // No job, or only paused ones. A pause releases any proof.
            Err(None) => {
                self.convert = ConversionWorker::default();
                self.after = None;
                None
            }
            // Do not poll an uncommitted view. On the next clean turn
            // the worker checks the selected roots before touching disk.
            _ if pool.dirty() || pending != 0 => None,
            Ok(_) => Some(self.convert_at),
            Err(Some(until)) => Some(until.max(self.convert_at)),
        };
        [repair, scrub, convert]
    }

    /// The next job in rotation that is neither paused nor held, or the
    /// earliest time a held job may retry. Err(None) means nothing can run
    /// until a control changes. A paused job never needs a wake-up.
    fn candidate<D: Disk>(
        &self,
        pool: &Pool<D>,
        mono: u64,
    ) -> Result<(VolId, Conversion), Option<u64>> {
        let first = pool.next_conversion(self.after).ok_or(None)?;
        let (mut next, mut wake) = (first, None::<u64>);
        loop {
            match self.holds.get(&next.0) {
                _ if next.1.paused => {}
                Some(h) if h.row == next.1 && h.until > mono => {
                    wake = Some(wake.map_or(h.until, |w| w.min(h.until)));
                }
                _ => return Ok(next),
            }
            next = pool.next_conversion(Some(next.0)).ok_or(wake)?;
            if next.0 == first.0 {
                return Err(wake);
            }
        }
    }

    pub(crate) fn deadline<D: Disk>(
        &mut self,
        pool: &Pool<D>,
        mono: u64,
        wall: u64,
    ) -> Option<u64> {
        // Wake at the end of a hold, not for work it defers.
        if let Some(until) = self.held(mono) {
            return Some(until);
        }
        self.deadlines(pool, mono, wall).into_iter().flatten().min()
    }

    /// Return true if a worker used this turn. If housekeeping was also
    /// due, its expired timer remains armed for a separate foreground drain.
    pub(crate) fn turn<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        clock: impl Fn() -> u64,
        wall: u64,
        foreground: bool,
        history_due: bool,
        random: impl FnOnce() -> Option<Guid>,
    ) -> Result<bool, Error> {
        let mono = clock();
        if foreground {
            self.idle_at = mono.saturating_add(QUIET_NS);
        }
        if self.held(mono).is_some() {
            return Ok(false);
        }
        self.waiting.turned(mono);
        let [repair, scrub, convert] = self
            .deadlines(pool, mono, wall)
            .map(|at| at.is_some_and(|t| t <= mono));
        if self.owed_history || !(repair || scrub || convert) {
            self.owed_history = false;
            return Ok(false);
        }
        self.owed_history = history_due;
        // Under sustained repair traffic, give a due active scrub
        // one read turn in five. Its worker defers final publication.
        if repair && !(scrub && self.repair_streak >= 4) {
            self.repair_streak = self.repair_streak.saturating_add(1);
            // A completed repair dates its verification like a read (6I-8).
            let stamp = self.schedule.sample(Some(wall)).unwrap_or(0);
            let mut subject = None;
            let pending = pool.repair_status().pending;
            let progress = self.repairs.turn(pending, clock, |worker, budget| {
                subject = pool.repair_subject();
                worker.step_at(pool, budget, stamp)
            })?;
            if let (Some(subject), Some(p)) = (subject, progress)
                && p != RepairProgress::Checking
            {
                self.signals.push(Signal::Repair(subject, p));
            }
        } else if convert && (!scrub || self.prefer_conversion) {
            self.convert_step(pool, &clock, mono)?;
            self.prefer_conversion = false;
        } else {
            self.repair_streak = 0;
            self.scrub_step(pool, &clock, wall, random)?;
            self.prefer_conversion = true;
        }
        Ok(true)
    }

    fn scrub_step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        clock: &impl Fn() -> u64,
        wall: u64,
        random: impl FnOnce() -> Option<Guid>,
    ) -> Result<(), Error> {
        use ScrubProgress as P;
        let stamp = self.schedule.sample(Some(wall));
        if state(self.observed) != State::Active {
            if pool.dirty() {
                self.wait_for_commit = true;
                return Ok(());
            }
            let Some(id) = random()
                .filter(|id| *id != [0; 16] && self.observed.is_none_or(|s| s.operation != *id))
            else {
                self.schedule.defer(clock(), true);
                return Ok(());
            };
            match pool.start_scrub(id, stamp.unwrap_or(0)) {
                Ok(started) => {
                    self.observed = Some(started);
                    self.schedule.note(State::Active, clock(), stamp);
                    self.schedule.defer(clock(), false);
                }
                Err(Error::Busy | Error::NoSpace) if !pool.is_failed() => {
                    self.schedule.defer(clock(), true)
                }
                Err(e) => return Err(e),
            }
            return Ok(());
        }
        let progress = super::advance_bounded(clock, SCRUB_CHECKPOINTS, P::Checking, || {
            self.scrub.step(pool, 1, stamp.unwrap_or(0))
        })?;
        let done = clock();
        match progress {
            P::Checking => self.schedule.scanning(
                done,
                self.observed
                    .is_some_and(|s| pool.last_commit() > s.started),
            ),
            P::Blocked | P::Stale if pool.dirty() => self.wait_for_commit = true,
            P::Blocked | P::Stale | P::Paused | P::Idle => self.schedule.defer(done, true),
            P::Finished(_) => {
                // The finish gave refused repairs a retry. So do held jobs.
                self.holds.clear();
                let result = pool.scrub_status().ok_or(Error::Failed)?;
                self.signals.push(Signal::Scrub(result.phase));
                self.observed = Some(result);
                self.schedule
                    .note(state(self.observed), done, result.attempt_ns);
                // Later commits are a separate backlog. The worker's own
                // result publication must never trigger a tight rescan loop.
                self.epoch = pool.repair_epoch();
                if result.phase != Phase::Clean {
                    self.schedule.prioritize();
                }
            }
        }
        Ok(())
    }

    fn convert_step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        clock: &impl Fn() -> u64,
        mono: u64,
    ) -> Result<(), Error> {
        use ConversionProgress as P;
        let Ok((v, row)) = self.candidate(pool, mono) else {
            return Ok(());
        };
        let progress = advance(clock, P::Checking, || self.convert.step(pool, v, 1))?;
        // Finish a proof before rotating to another volume. A refusal or
        // cancellation forfeits the turn without holding up later jobs.
        if progress != P::Checking {
            self.after = Some(v);
            self.convert = ConversionWorker::default();
        }
        match progress {
            P::Blocked | P::NoSpace => {
                let delay = self
                    .holds
                    .get(&v)
                    .filter(|h| h.row == row)
                    .map_or(RETRY_NS, |h| h.delay.saturating_mul(2).min(HOLD_MAX_NS));
                let until = clock().saturating_add(delay);
                self.holds.insert(v, Hold { row, until, delay });
            }
            P::Converted(_) | P::Complete => {
                self.holds.remove(&v);
            }
            _ => {}
        }
        let delay = match progress {
            P::Blocked | P::Stale | P::NoSpace | P::Idle | P::Paused => RETRY_NS,
            _ => CONVERT_NS,
        };
        self.convert_at = clock().saturating_add(delay);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
