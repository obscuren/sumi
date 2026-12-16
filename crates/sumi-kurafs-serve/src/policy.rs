//! The commit policy `kurafsd` runs (plan "Commit cadence", items 55 and 58): ordinary writes
//! accumulate until commit. Clone batches commit directly and reset the clock.
//! For ordinary writes, `kurafsd` asks [`Fs::commit_due`] after each request and arms
//! its timer at [`Fs::next_commit_at`].
//!
//! - **A commit is due** when the oldest change since the last commit is
//!   [`COMMIT_INTERVAL_NS`] old, after [`BATCH_OPS`] changing calls, or once the pool holds
//!   [`DIRTY_COMMIT_BLOCKS`] dirty blocks ([`Pool::dirty_blocks`](sumi_kurafs::Pool)).
//!   *Why a batch bound:* every changing call reserves `RESERVE_PER_OP` metadata blocks until
//!   the next commit, which runs out after about 190 calls on 64 MiB (item 55).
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

use sumi_kurafs::Disk;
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

impl<D: Disk> Fs<D> {
    /// The changing calls since the last commit (module header, "Counting").
    pub fn changed_calls(&self) -> u32 {
        self.changed
    }

    /// Whether a commit is due at `now` (module header).
    pub fn commit_due(&self, now: u64) -> bool {
        self.changed >= BATCH_OPS
            || self.pool.dirty_blocks() >= DIRTY_COMMIT_BLOCKS
            || self.next_commit_at().is_some_and(|at| now >= at)
    }

    /// When the oldest change since the last commit is [`COMMIT_INTERVAL_NS`] old (or the
    /// interval [`Fs::set_commit_interval`] set). The same timer advances a pending
    /// background job after a restart or idle interval. It stops when both are clear.
    pub fn next_commit_at(&self) -> Option<u64> {
        self.first_change
            .map(|t| t.saturating_add(self.interval_ns))
            // A dropped clone lease can create cleanup work without a write.
            .or_else(|| self.pool.has_background_work().then_some(0))
    }

    /// Commits the pool, recording `now`: the new commit's number. A failed commit fails the
    /// pool (library rule) and answers `IO` whatever its error ([`Fs::sync`] and
    /// [`Fs::with_room`] too); `kurafsd` logs it, and every later call answers `IO` too.
    pub fn commit(&mut self, now: u64) -> Result<u64, Status> {
        let n = self.pool.commit(now).map_err(commit_status)?;
        self.changed = 0;
        self.first_change = self.pool.has_background_work().then_some(now);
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
    /// changed since the last commit, as [`Fs::sync`], and answers the pool's commit number
    /// then (the one it had if nothing changed: nothing is written). `IO` if the pool has
    /// failed (before, or in this commit): what was written may be lost.
    pub fn close(&mut self, now: u64) -> Result<u64, Status> {
        if self.pool.is_failed() {
            return Err(IO);
        }
        self.sync(now)?;
        Ok(self.pool.last_commit())
    }

    /// One calendar decision between drains, always outside client edits.
    pub fn history_tick(
        &mut self,
        timer: &mut sumi_kurafs::Cadence,
        now: u64,
        mono: u64,
    ) -> Result<bool, Status> {
        if self.pool.dirty() {
            return Ok(true);
        }
        let mut damage = false;
        let mut shortened = false;
        for e in self.pool.take_events() {
            if matches!(e, sumi_kurafs::Event::KeepShortened { .. }) {
                shortened = true;
            } else {
                damage = true;
            }
        }
        if damage {
            self.pool
                .diagnostic(sumi_kurafs::Reason::Damage, now)
                .map_err(crate::status)?;
        }
        if shortened {
            self.pool
                .diagnostic(sumi_kurafs::Reason::Shortened, now)
                .map_err(crate::status)?;
        }
        let random = self.random_id;
        let result = self
            .pool
            .schedule(timer, Some(now), mono, || {
                random().map_err(|_| sumi_kurafs::Error::Invalid)
            })
            .map_err(crate::status)?;
        if self.pool.has_background_work() {
            self.first_change.get_or_insert(now);
        }
        Ok(result.is_some())
    }
    /// Calls `f`, a changing call, by items 55 and 58 (module header): answered `NO_SPACE`, it
    /// commits once and calls `f` once more, and that answer is the answer. `Ok` counts as a
    /// change made at `now`. A failed commit is its status (`IO`), and `f` is not called again.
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
                            self.first_change = self.pool.has_background_work().then_some(now);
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
            self.first_change.get_or_insert(now);
        }
        r
    }
}
