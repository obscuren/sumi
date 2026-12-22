//! The commit policy `kurafsd` runs (plan "Commit cadence", items 55 and 58): ordinary writes
//! accumulate until commit. Clone batches commit directly and reset the clock.
//! For ordinary writes, `kurafsd` asks [`Fs::commit_due`] after each request and arms
//! its timer at [`Fs::next_commit_at`].
//!
//! - **Two clocks.** The interval is counted on the monotonic clock, which `kurafsd` gives with
//!   [`Fs::tick`] before each request, and [`Fs::commit_due`] and [`Fs::next_commit_at`] are on
//!   that clock too. The `now` of every other call is the wall clock, and only dates what is
//!   stored. *Why:* the date can be set at any moment (phase 12). Counted on it, a date set
//!   back by an hour would leave a change uncommitted for that hour, for a power cut to lose.
//! - **A commit is due** when the oldest change since the last commit is
//!   [`COMMIT_INTERVAL_NS`] old, after [`BATCH_OPS`] changing calls, or once the pool holds
//!   [`DIRTY_COMMIT_BLOCKS`] dirty blocks ([`Pool::dirty_blocks`](sumi_kurafs::Pool)).
//!   *Why a batch bound:* every changing call reserves `RESERVE_PER_OP` metadata blocks until
//!   the next commit, which runs out after about 190 calls on 64 MiB (item 55).
//! - **Never on a read-only pool**, whatever waits there: cleanup work, or calls counted that
//!   changed nothing. *Why:* the pool refuses every commit without failing. One that was due
//!   would stay due, and `kurafsd` would try it again at once, for ever, with a log line each
//!   time. The next writable mount does the work.
//! - **`SYNC`** ([`Fs::sync`]) commits if anything changed since the last commit, and answers
//!   at once otherwise. **The last commit** ([`Fs::close`], on `STOP`) does the same and
//!   answers the commit number the pool is closed at.
//! - **The interval** is [`COMMIT_INTERVAL_NS`] unless [`Fs::set_commit_interval`] sets
//!   another (`kurafsd`'s test argument `commit_interval_s`).
//! - **`NO_SPACE`** ([`Fs::with_room`], items 55 and 58): ordinary changing calls use it.
//!   Refused for room, the call may fit after a commit, which gives back what the calls since
//!   the last one reserved (and shortens the keep under pending pressure): it commits once and
//!   calls again. A second `NO_SPACE` is the answer: the pool is full, or others'
//!   reservations, made since that commit, hold the room (58). The pool is not failed.
//! - **Counting.** A call [`Fs::with_room`] answers `Ok` is a change: it counts toward
//!   [`BATCH_OPS`] and, the first after a commit, starts the timer. A refused call changed
//!   nothing (the library's rule, and [`Fs::make_home`]'s). A change made past `with_room`
//!   (on [`Fs::pool_mut`], or a call not counted) is not counted, but [`Fs::sync`] and the
//!   dirty bound still see it.

use core::ops::Add;

use sumi_kurafs::{Disk, Mode};
use sumi_proto::{IO, NO_SPACE, Status};

use crate::Fs;

/// Commit when the pool has changes older than this (5 s).
pub const COMMIT_INTERVAL_NS: u64 = 5_000_000_000;
/// Commit after this many changing calls since the last commit (item 55: below the about 190
/// that `RESERVE_PER_OP` allows on 64 MiB, and below the half of that on a 32 MiB pool).
pub const BATCH_OPS: u32 = 64;
/// Commit once `Pool::dirty_blocks()` reaches this (8 MiB held in memory).
pub const DIRTY_COMMIT_BLOCKS: u64 = 2048;

/// The status of a failed commit: `IO`, whatever the error. A commit that fails fails the
/// pool (library rule), `NoSpace` after the shortened keep included, so it is never answered
/// `NO_SPACE`, which says the pool is not failed (items 55 and 58).
pub(crate) fn commit_status(_: sumi_kurafs::Error) -> Status {
    IO
}

/// A time on the monotonic clock, in nanoseconds since boot: what the commit interval is counted
/// on (module header, "Two clocks"). A type of its own, because the wall time is a `u64` as well
/// and would bring the delayed commit back:
///
/// ```
/// use sumi_kurafs_serve::{Fs, Mono};
/// fn due<D: sumi_kurafs::Disk>(fs: &Fs<D>, clock: u64) -> bool {
///     fs.commit_due(Mono(clock))
/// }
/// ```
///
/// ```compile_fail,E0308
/// use sumi_kurafs_serve::{Fs, Mono};
/// fn due<D: sumi_kurafs::Disk>(fs: &Fs<D>, now: u64) -> bool {
///     fs.commit_due(now)
/// }
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mono(pub u64);

/// That many nanoseconds later, or the end of the clock.
impl Add<u64> for Mono {
    type Output = Mono;

    fn add(self, ns: u64) -> Mono {
        Mono(self.0.saturating_add(ns))
    }
}

impl<D: Disk> Fs<D> {
    /// The changing calls since the last commit (module header, "Counting").
    pub fn changed_calls(&self) -> u32 {
        self.changed
    }

    /// The monotonic clock reads `mono`: what is changed or committed from here on is timed
    /// from then (module header, "Two clocks"). `kurafsd` calls it before each request and each
    /// commit. A call left out makes the next commit early, never late: the time kept is then an
    /// older one, and boot (0) before the first call.
    pub fn tick(&mut self, mono: Mono) {
        self.mono = mono;
    }

    /// Whether a commit is due when the monotonic clock reads `mono` (module header): never on
    /// a read-only pool.
    pub fn commit_due(&self, mono: Mono) -> bool {
        self.note_deferral(mono);
        !self.read_only()
            && (self.changed >= BATCH_OPS
                || self.pool.dirty_blocks() >= DIRTY_COMMIT_BLOCKS
                || self.next_commit_at().is_some_and(|at| mono >= at))
    }

    /// Whether the pool was opened read-only, and so refuses every commit (module header).
    fn read_only(&self) -> bool {
        self.pool.mode() == Mode::ReadOnly
    }

    /// When, on the monotonic clock, the oldest change since the last commit is
    /// [`COMMIT_INTERVAL_NS`] old (or the interval [`Fs::set_commit_interval`] set). The same
    /// timer advances a pending background job, at once when it was found at the mount and one
    /// interval after a commit that left it, and records a known fault no commit has written yet
    /// (a refusal on an idle pool, K-I2): due at once, then, should that commit find no room for
    /// it, one interval after each attempt. While the repair worker can still act on a pending
    /// request, a known fault waits for it, at most one interval from when [`Fs::commit_due`]
    /// first saw the repair runnable: the commit would drop the request before its repair ran
    /// (design Q6). It stops when all are clear. `None` on a read-only pool (module header).
    pub fn next_commit_at(&self) -> Option<Mono> {
        if self.read_only() {
            return None;
        }
        self.first_change
            .map(|t| t + self.interval_ns)
            // A dropped clone lease can create cleanup work without a write.
            .or_else(|| self.background_at())
    }

    /// When background work alone makes a commit due (see [`Fs::next_commit_at`]).
    fn background_at(&self) -> Option<Mono> {
        if self.pool.has_background_work() {
            return Some(Mono(0));
        }
        if !self.fault_unwritten() {
            return None;
        }
        if self.pool.repair_runnable() {
            return self.waiting_since().map(|t| t + self.interval_ns);
        }
        Some(Mono(0))
    }

    /// Starts the wait for the repair worker (see [`Fs::next_commit_at`]) at the first `mono`
    /// that sees a runnable repair of the current filling of the queue: the earliest a known
    /// fault it bounds can have waited from. A wait from an earlier filling, since drained,
    /// is stale and counts as none, whether or not any call saw the queue empty.
    fn note_deferral(&self, mono: Mono) {
        if self.pool.repair_runnable() && self.waiting_since().is_none() {
            self.fault_waiting
                .set(Some((mono, self.pool.repair_fill())));
        }
    }

    /// When the wait of the current filling of the repair queue began.
    fn waiting_since(&self) -> Option<Mono> {
        let fill = self.pool.repair_fill();
        self.fault_waiting
            .get()
            .filter(|&(_, f)| f == fill)
            .map(|(t, _)| t)
    }

    /// Work only a commit can advance or record, with no client change.
    fn background(&self) -> bool {
        self.pool.has_background_work() || self.fault_unwritten()
    }

    /// [`Pool::fault_unwritten`](sumi_kurafs::Pool::fault_unwritten); in tests,
    /// `mark_without_room` stands for the library's refused reservation for the mark.
    fn fault_unwritten(&self) -> bool {
        #[cfg(test)]
        if self.mark_without_room {
            return true;
        }
        self.pool.fault_unwritten()
    }

    /// [`sumi_kurafs::Pool::fault_unwritten_at_stop`] counts every pending
    /// request because no worker runs after the stop. Tests can also
    /// simulate a full pool with `mark_without_room`.
    fn fault_unwritten_at_stop(&self) -> bool {
        #[cfg(test)]
        if self.mark_without_room {
            return true;
        }
        self.pool.fault_unwritten_at_stop()
    }

    /// After a commit or publication: the timer runs again only for work only a commit can
    /// advance or record, one interval from the last [`Fs::tick`].
    pub(crate) fn rearm(&mut self) {
        self.first_change = self.background().then_some(self.mono);
        // The commit's rebind dropped the queue: any later request is a new filling. Also
        // clear it here, so no wait outlives a commit.
        self.fault_waiting.set(None);
    }

    /// Commits the pool, recording `now`: the new commit's number. A failed commit fails the
    /// pool (library rule) and answers `IO` whatever its error ([`Fs::sync`] and
    /// [`Fs::with_room`] too); `kurafsd` logs it, and every later call answers `IO` too.
    pub fn commit(&mut self, now: u64) -> Result<u64, Status> {
        let n = self.pool.commit(now).map_err(commit_status)?;
        self.changed = 0;
        self.rearm();
        Ok(n)
    }

    /// `SYNC`: commits if anything changed since the last commit (counted, or dirty in the
    /// pool), and answers at once otherwise.
    pub fn sync(&mut self, now: u64) -> Result<(), Status> {
        if self.changed > 0 || self.pool.dirty_blocks() > 0 {
            self.commit(now)?;
        }
        Ok(())
    }

    /// Commits after `ns` instead of [`COMMIT_INTERVAL_NS`] (`kurafsd`'s test argument
    /// `commit_interval_s`, shutdown Task 7); the batch and dirty bounds stay.
    pub fn set_commit_interval(&mut self, ns: u64) {
        self.interval_ns = ns;
    }

    /// The last commit, when the service stops (shutdown spec §6.5): commits if anything
    /// changed since the last commit, as [`Fs::sync`], or if a known fault awaits its mark,
    /// any pending repair request included (a restart cannot improve health, K-I2), and answers
    /// the pool's commit number then (the one it had if nothing changed: nothing is written).
    /// `IO` if the pool has failed (before, or in this commit): what was written may be lost.
    /// Known gap: with no room to reserve for the mark, that commit proceeds without it and this
    /// still answers `Ok`; the fault stays unwritten, as at an unclean stop (K-I2).
    pub fn close(&mut self, now: u64) -> Result<u64, Status> {
        if self.pool.is_failed() {
            return Err(IO);
        }
        if self.fault_unwritten_at_stop() {
            self.commit(now)?;
        }
        self.sync(now)?;
        Ok(self.pool.last_commit())
    }

    /// One calendar decision between drains, always outside client edits: `now` is the
    /// calendar's wall time, `mono` the monotonic clock.
    pub fn history_tick(
        &mut self,
        timer: &mut sumi_kurafs::Cadence,
        now: u64,
        mono: Mono,
    ) -> Result<bool, Status> {
        if self.pool.dirty() {
            return Ok(true);
        }
        self.pool
            .record_pending_diagnostics(now)
            .map_err(crate::status)?;
        let random = self.random_id;
        let result = self
            .pool
            .schedule(timer, Some(now), mono.0, || {
                random().map_err(|_| sumi_kurafs::Error::Invalid)
            })
            .map_err(crate::status)?;
        if self.pool.has_background_work() {
            self.first_change.get_or_insert(mono);
        }
        Ok(result.is_some())
    }
    /// Calls `f`, a changing call, by items 55 and 58 (module header): answered `NO_SPACE`, it
    /// commits once and calls `f` once more, and that answer is the answer. `Ok` counts as a
    /// change, dated `now` and timed from the last [`Fs::tick`]. A failed commit is its status
    /// (`IO`), and `f` is not called again.
    pub fn with_room<T>(
        &mut self,
        now: u64,
        mut f: impl FnMut(&mut Self) -> Result<T, Status>,
    ) -> Result<T, Status> {
        self.pool.take_quota_refusal();
        self.pool.take_allocation_refusal();
        let r = match f(self) {
            Err(s) if s == NO_SPACE && !self.pool.take_quota_refusal() => {
                self.commit(now)?;
                self.pool.take_allocation_refusal();
                let retry = f(self);
                if matches!(&retry,Err(s) if *s==NO_SPACE)
                    && !self.pool.take_quota_refusal()
                    && self.pool.take_allocation_refusal()
                    && !self.pool.dirty()
                    && !self.pool.has_background_work()
                {
                    let Ok(op) = (self.random_id)() else {
                        return retry;
                    };
                    match self.pool.trim_one(now, op) {
                        Ok(true) => {
                            self.rearm();
                            f(self)
                        }
                        _ if self.pool.is_failed() => Err(IO),
                        _ => retry,
                    }
                } else {
                    retry
                }
            }
            r => r,
        };
        if r.is_ok() {
            self.changed = self.changed.saturating_add(1);
            self.first_change.get_or_insert(self.mono);
        }
        r
    }
}
