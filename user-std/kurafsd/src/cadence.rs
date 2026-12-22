//! The loop's timing (crate docs, item 4): the timer armed for the next commit, expiry or
//! maintenance deadline, the drain's commit with the test argument's stop, the maintenance
//! hold, and the health turns between workers (K-I2, K-I3).

use sumi_kurafs_serve::health::Dates;
use sumi_proto::Status;
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, SIG_SIGNALED, clock_get, debug_format, debug_write, timer_set, wait_async};

use crate::conn::Kurafsd;
use crate::maintenance::dispatch::{Maintenance, foreground_changes};
use crate::mount::{make_marker, mono, now};
use crate::serve::KEY_TIMER;

/// The loop's own state besides the handler's: the timer and the test argument.
pub struct Cadence {
    pub port: Handle,
    pub timer: Handle,
    /// The monotonic deadline the timer is armed for, and whether a wait on it is queued.
    pub armed: Option<u64>,
    pub next_history: u64,
    pub watched: bool,
    /// Only syncs that commit changes count for the test. A recovery commit can
    /// happen before init even opens storage for the test client.
    pub exit_after: Option<u64>,
    pub commits: u64,
    /// A worker took the last turn: due health work goes first in the next (K-I3).
    pub health_first: bool,
}

impl Cadence {
    /// Wake for the next commit, expiry or maintenance, all on the monotonic clock: the date
    /// can be set back meanwhile, and moves none of them.
    pub fn arm(&mut self, k: &Kurafsd, maintenance: &mut Maintenance) {
        let hold = maintenance.held(clock_get());
        // A held background commit and history cut wait for the hold's end.
        let commit = k.fs.next_commit_at().map(|t| match hold {
            Some(h) if !foreground_changes(&k.fs) => t.0.max(h),
            _ => t.0,
        });
        let history = hold.map_or(self.next_history, |h| self.next_history.max(h));
        let Some(deadline) = commit
            .into_iter()
            .chain(k.copies.deadline())
            .chain(k.conns.values().filter_map(|c| {
                c.pending
                    .as_ref()
                    .map(|(_, t)| t.saturating_add(120_000_000_000))
            }))
            .chain(k.conns.values().filter_map(|c| {
                c.recovery
                    .as_ref()
                    .map(|s| s.touched.saturating_add(300_000_000_000))
            }))
            .chain(k.checks.deadline())
            // Health events wait for a hold like any background commit (K-I3).
            .chain(
                k.health
                    .deadline(k.fs.pool())
                    .map(|t| hold.map_or(t, |h| t.max(h))),
            )
            .chain(Some(history))
            .chain(maintenance.deadline(k.fs.pool(), clock_get(), now()))
            .min()
        else {
            return;
        };
        if self.watched && self.armed.is_some_and(|a| a <= deadline) {
            return;
        }
        let armed = timer_set(self.timer, deadline).and_then(|()| {
            if !self.watched {
                wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                self.watched = true;
            }
            Ok(())
        });
        match armed {
            Ok(()) => self.armed = Some(deadline),
            Err(e) => {
                let _ = debug_format(k.log, format_args!("timer: {e:?}"));
            }
        }
    }

    /// One commit (with the marker first, if it is the test argument's): `Some(n)` if
    /// that was the commit the test argument stops after.
    pub fn commit(&mut self, k: &mut Kurafsd, client_sync: bool) -> Result<Option<u64>, Status> {
        let t = now();
        k.fs.tick(mono());
        let stops = client_sync && self.exit_after == Some(self.commits + 1);
        if stops && let Err(why) = make_marker(&mut k.fs, t) {
            let _ = debug_format(k.log, format_args!("test marker: {why}"));
        }
        let n = k.fs.pool().last_commit() + 1;
        match k.fs.commit(t) {
            Ok(n) => {
                self.commits += u64::from(client_sync);
                Ok(stops.then_some(n))
            }
            Err(s) => {
                let _ = debug_format(k.log, format_args!("commit {n} failed: {}", StatusName(s)));
                Err(s)
            }
        }
    }
}

/// Health events and integrity checkpoints: one commit, never in the calendar's turn and
/// never while an approval holds background work (K-I2, K-I3). Health commits are dated by
/// the validated clock, a Stage 5 acknowledgement by the raw one (as before Stage 6).
fn health_turn(k: &mut Kurafsd, maintenance: &Maintenance, cadence: &Cadence) -> Result<bool, ()> {
    maintenance
        .health_turn(
            &mut k.health,
            k.fs.pool_mut(),
            clock_get(),
            cadence.next_history,
            || {
                let raw = now();
                Dates {
                    raw,
                    wall: k.wall.stamp(raw),
                }
            },
        )
        .map_err(|_| {
            let _ = debug_write(k.log, "health events failed; stopping to reopen");
        })
}

/// One health turn: whether it committed, or None when the service must stop (exit 5)
/// because the turn failed or left the pool failed, as the commit paths do.
pub fn health_step(k: &mut Kurafsd, maintenance: &Maintenance, cadence: &Cadence) -> Option<bool> {
    let done = health_turn(k, maintenance, cadence).ok()?;
    if k.fs.pool().is_failed() {
        let _ = debug_write(k.log, "the pool failed; stopping (a restart reopens it)");
        return None;
    }
    Some(done)
}

/// Hold background publication while any connection's approval, maintenance or not, waits
/// for its consume (K-I2; KuraFS 6G-R), within the hold budget (`maintenance::waiting`).
/// Consumption, expiry or the connection's close releases it.
pub fn hold(k: &Kurafsd, maintenance: &mut Maintenance) {
    let permits = k.conns.values().filter_map(|c| c.permit.as_deref());
    let mono = clock_get();
    maintenance.hold(crate::maintenance::hold(permits, mono), mono);
}
