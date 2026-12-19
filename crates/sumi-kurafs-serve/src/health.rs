//! Health events from the storage service (plan 6I item 3; design Q9–Q10).
//!
//! `kurafsd` holds one [`Health`] beside its maintenance scheduler. The
//! scheduler reports each repair and scrub outcome as a [`Signal`]; this
//! state turns them into engine health events (format "Revision 6 health
//! events"), saves integrity evidence (`checkpoint_integrity`), records
//! the read-only warning once writes are possible, and applies health
//! acknowledgements that had to wait. Every action is one maintenance
//! commit, at most one per turn, paced and backed off on `Busy` or
//! `NoSpace`, so foreground traffic is never starved and nothing wedges.
//! None of them touches the repair queue, its epoch or the scrub record,
//! so none earns scrub credit (K-M1).
//!
//! | Outcome | Event (audience, design Q9–Q10) |
//! | --- | --- |
//! | Clean scheduled scrub | `ScrubVerified` (private history) |
//! | Metadata repaired or relocated | `MetadataRepaired` (private history) |
//! | Live file repaired or relocated | `FileRepaired` (owner notice, history) |
//! | Live file without a good copy | `FileDamaged` (owner notice, alert) |
//! | Metadata or a saved version without a good copy; scrub unresolved | `HealthAlert` |
//! | Two or more quarantined regions, more than last recorded | `RepeatedDamage` |
//! | Writes refused (in memory; recorded once writable) | `ReadOnly` |
//!
//! It also owns the run's immediate pool alerts ([`Alerts`], 6I-11a):
//! a `NoSource` repair, an unresolved scrub and repeated damage raise the
//! Damage class, and a recorded owner notice bumps that owner's count.
use alloc::{collections::VecDeque, vec::Vec};
use sumi_kurafs::{
    Disk, Error, FileRange, Guid, HealthDisposition, LiveHealth, Mode, ObjId, Pool,
    ReadOnlyWarning, Reason, RepairProgress, RepairSubject, scrub::Phase,
};

mod ack;
mod alert;
mod notice;
mod pace;
pub use alert::{
    AlertAnswer, Alerts, Audience, Instances, OWNERS, RING, WINDOW_NS, Waited, Waiters, Woken,
};
pub use notice::{UNREACHABLE, notice_detail, stage5_detail};

/// Events waiting for their commit. Beyond it a new event is counted in
/// [`Health::lost`] and dropped; the next health event's commit adds the
/// count to the ring's durable suppressed diagnostics (`dropped_diagnostics`).
const OWED: usize = 64;
/// File events already queued in this mount, by file contents (volume,
/// object, data generation), so a request retried after `NoSource` reports
/// those contents once and a later rewrite's damage is reported again.
const REPORTED: usize = 256;
/// File events whose owner notice the engine dropped under queue pressure.
const DROPPED: usize = 64;
/// Health acknowledgements answered but not yet durable.
const ACKS: usize = 64;
/// The least time between two health commits.
pub const GAP_NS: u64 = 10_000_000;
/// The first wait after `Busy` or `NoSpace`, doubled up to [`RETRY_MAX_NS`].
pub const RETRY_NS: u64 = 1_000_000_000;
pub const RETRY_MAX_NS: u64 = 64 * RETRY_NS;
/// A dropped owner notice is retried after this, or at once when its
/// owner acknowledges a notice and so makes room.
pub const DROPPED_RETRY_NS: u64 = 3600 * RETRY_NS;
/// The most time and commits a clean stop spends on owed work.
const FINISH_NS: u64 = 250_000_000;
const FINISH_STEPS: usize = 64;

/// The administrator's alert that stands in for an event no notice can carry.
const ALERT: Owed = Owed {
    reason: Reason::HealthAlert,
    file: None,
};

/// The clocks of one health action. `raw` is the service's raw clock,
/// which dates Stage 5's own commits (a notice acknowledgement included),
/// as before Stage 6: the pool's record never jumps from a zero stamp.
/// `wall` is the validated UTC stamp (zero when unset or behind), which
/// dates every health commit (format "Revision 6 health events").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dates {
    pub raw: u64,
    pub wall: u64,
}

/// One outcome of the maintenance scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// A repair step's final progress and the subject read before it.
    Repair(RepairSubject, RepairProgress),
    /// A scrub finished with this phase.
    Scrub(Phase),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owed {
    reason: Reason,
    file: Option<FileRange>,
}

/// What one step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Committed,
    /// An item was retired without a commit (stale or invalid).
    Skipped,
    /// The engine refused a file event's file: removed, of another owner,
    /// service storage or unreadable. Nothing was committed.
    Refused,
    Idle,
}

pub struct Health {
    owed: VecDeque<Owed>,
    reported: VecDeque<(Reason, Guid, ObjId, u64)>,
    /// With the monotonic time of the next retry.
    dropped: VecDeque<(Owed, u64)>,
    acks: Vec<(u32, u64)>,
    live: LiveHealth,
    /// The quarantined-region count last reported.
    regions: usize,
    next: u64,
    delay: u64,
    lost: u64,
    alerts: Alerts,
}

fn ready<D: Disk>(pool: &Pool<D>) -> bool {
    !pool.is_failed()
        && pool.mode() == Mode::ReadWrite
        && !pool.dirty()
        && pool.repair_status().pending == 0
}

impl Health {
    /// Exclusions no scrub has confirmed yet come from a run that may have
    /// stopped before its warning was recorded, so they are reported again.
    /// `instances` are this run's random alert instances, one per audience
    /// (K-I4): there is no default, so a service cannot forget them.
    pub fn new<D: Disk>(pool: &Pool<D>, instances: Instances) -> Self {
        let regions = if pool.unscrubbed_exclusions() {
            1
        } else {
            pool.quarantined_regions()
        };
        Self::build(regions, instances)
    }

    fn build(regions: usize, instances: Instances) -> Self {
        Self {
            owed: VecDeque::new(),
            reported: VecDeque::new(),
            dropped: VecDeque::new(),
            acks: Vec::new(),
            live: LiveHealth::default(),
            regions,
            next: 0,
            delay: 0,
            lost: 0,
            alerts: Alerts::new(instances),
        }
    }

    pub fn alerts(&self) -> &Alerts {
        &self.alerts
    }

    pub fn alerts_mut(&mut self) -> &mut Alerts {
        &mut self.alerts
    }

    /// Classify one outcome (module table). Other outcomes record nothing.
    pub fn note(&mut self, signal: Signal) {
        use RepairProgress::{NoSource, Relocated, Verified};
        let (reason, file) = match signal {
            Signal::Repair(RepairSubject::File(f), Verified | Relocated)
                if f.snapshot.is_none() =>
            {
                (Reason::FileRepaired, Some(f))
            }
            Signal::Repair(RepairSubject::File(f), NoSource) if f.snapshot.is_none() => {
                (Reason::FileDamaged, Some(f))
            }
            Signal::Repair(RepairSubject::Metadata, Verified | Relocated) => {
                (Reason::MetadataRepaired, None)
            }
            Signal::Repair(_, NoSource) | Signal::Scrub(Phase::Unresolved) => {
                (Reason::HealthAlert, None)
            }
            Signal::Scrub(Phase::Clean) => (Reason::ScrubVerified, None),
            _ => return,
        };
        self.push(Owed { reason, file });
    }

    /// Queue an event once. A file event is marked reported only once it
    /// is queued, so one lost to a full queue is reported if seen again.
    /// Damage raises an alert (rate-limited, never counted) unless it is
    /// a live file's contents already reported.
    fn push(&mut self, o: Owed) {
        let key = o
            .file
            .map(|f| (o.reason, f.volume, f.object, f.data_generation));
        let known = match key {
            Some(k) => self.reported.contains(&k),
            None => self.owed.contains(&o),
        };
        let damage = matches!(
            o.reason,
            Reason::FileDamaged | Reason::HealthAlert | Reason::RepeatedDamage
        );
        if damage && !(known && key.is_some()) {
            self.alerts.damage();
        }
        if known {
            return;
        }
        if self.owed.len() == OWED {
            self.lost = self.lost.saturating_add(1);
            return;
        }
        if let Some(k) = key {
            if self.reported.len() == REPORTED {
                self.reported.pop_front();
            }
            self.reported.push_back(k);
        }
        self.owed.push_back(o);
    }

    /// Call on every loop tick, with validated wall time (zero when
    /// unknown). Reads memory only; works on read-only and failed pools.
    pub fn observe<D: Disk>(&mut self, pool: &Pool<D>, wall: u64) -> Option<ReadOnlyWarning> {
        let warning = self.live.observe(pool, wall);
        self.quarantine(pool.quarantined_regions());
        warning
    }

    /// Two or more suspect regions warrant a persistent device warning
    /// (as the Q3 state); each further region renews it.
    fn quarantine(&mut self, regions: usize) {
        if regions > 1 && regions > self.regions {
            self.regions = regions;
            self.push(Owed {
                reason: Reason::RepeatedDamage,
                file: None,
            });
        }
    }

    /// The system-wide warning as last observed, for the public state.
    pub fn read_only(&self) -> Option<ReadOnlyWarning> {
        self.live.read_only()
    }

    /// Events given up because too many were owed and not yet counted in
    /// the ring's durable `dropped_diagnostics`. A health commit counts
    /// them; while any are uncounted a `HealthAlert` is owed to carry them.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    fn has_work<D: Disk>(&self, pool: &Pool<D>) -> bool {
        !self.acks.is_empty()
            || pool.integrity_pending()
            || self.live.owed()
            || !self.owed.is_empty()
            || self.lost != 0
    }

    /// The monotonic time of the next turn. None while a turn could not
    /// commit: writes refused, uncommitted changes (the commit timer wakes
    /// the loop) or pending repairs (the engine refuses until they drain).
    pub fn deadline<D: Disk>(&self, pool: &Pool<D>) -> Option<u64> {
        if !ready(pool) {
            return None;
        }
        if self.has_work(pool) {
            return Some(self.next);
        }
        self.dropped.iter().map(|d| d.1.max(self.next)).min()
    }

    /// At most one commit. True when it published one.
    pub fn turn<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        mono: u64,
        clocks: Dates,
    ) -> Result<bool, Error> {
        if !ready(pool) || mono < self.next {
            return Ok(false);
        }
        Ok(self.paced(pool, mono, clocks)? == Act::Committed)
    }

    fn step<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        mono: u64,
        clocks: Dates,
    ) -> Result<Act, Error> {
        let wall = clocks.wall;
        if let Some(&(uid, seq)) = self.acks.first() {
            // Dated by this turn's clocks, never by the ones it was owed at.
            let at = ack::dated(pool, (uid, seq), clocks);
            return match pool.acknowledge(uid, seq, at) {
                Ok(()) => {
                    self.acks.remove(0);
                    self.release(uid, mono);
                    Ok(Act::Committed)
                }
                // Already gone, as after a rewind: nothing left to apply.
                Err(Error::NotFound) => {
                    self.acks.remove(0);
                    Ok(Act::Skipped)
                }
                Err(e) => Err(e),
            };
        }
        if pool.integrity_pending() {
            return Ok(match pool.checkpoint_integrity(wall)? {
                true => Act::Committed,
                false => Act::Skipped,
            });
        }
        if self.live.owed() {
            self.live.persist(pool, wall)?;
            return Ok(Act::Committed);
        }
        if let Some(&o) = self.owed.front() {
            let act = self.record(pool, o, mono, wall)?;
            self.owed.pop_front();
            if act == Act::Refused && o.reason == Reason::FileDamaged {
                // No notice can name it, but the administrator still gets
                // the alert (design Q9–Q10; service storage, K9).
                self.owed.push_front(ALERT);
                if self.owed.iter().skip(1).any(|&q| q == ALERT) {
                    self.owed.pop_front();
                }
            }
            return Ok(act);
        }
        if self.lost != 0 {
            // Carry the uncounted losses even with nothing else to record.
            // An alert the engine will never take gives them up, never spins.
            let act = self.record(pool, ALERT, mono, wall)?;
            if act == Act::Skipped {
                self.lost = 0;
            }
            return Ok(act);
        }
        if let Some(i) = self.dropped.iter().position(|d| d.1 <= mono) {
            let (o, at) = self.dropped.remove(i).ok_or(Error::Invalid)?;
            // A refusal keeps the retry, as for an owed event. A retired
            // file needs no alert: its ring entry was recorded with the drop.
            return self
                .record(pool, o, mono, wall)
                .inspect_err(|_| self.dropped.insert(i, (o, at)));
        }
        Ok(Act::Idle)
    }

    /// `Busy` and `NoSpace` keep the event for a later turn. A file the
    /// engine refuses (gone, changed owner, service storage, unreadable) is
    /// retired as [`Act::Refused`], never retried forever. Every commit
    /// counts the uncounted [`Health::lost`] events durably.
    fn record<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        o: Owed,
        mono: u64,
        wall: u64,
    ) -> Result<Act, Error> {
        #[cfg(test)]
        let refused = REFUSE.with(core::cell::Cell::take);
        #[cfg(not(test))]
        let refused = None;
        let result = match refused {
            Some(e) => Err(e),
            None => pool.record_health_counting(o.reason, o.file.as_ref(), wall, self.lost),
        };
        if result.is_ok() {
            self.lost = 0;
        }
        match result {
            Ok(HealthDisposition::Dropped) => {
                // The ring entry and the drop's count are durable; only the
                // retry is given up when too many are kept.
                if self.dropped.len() < DROPPED {
                    self.dropped
                        .push_back((o, mono.saturating_add(DROPPED_RETRY_NS)));
                }
                Ok(Act::Committed)
            }
            Ok(HealthDisposition::Recorded) => {
                // Only a new notice in the owner's queue wakes the owner.
                if let (Reason::FileRepaired | Reason::FileDamaged, Some(f)) = (o.reason, o.file) {
                    self.alerts.bump(f.owner);
                }
                Ok(Act::Committed)
            }
            Ok(HealthDisposition::Coalesced) => Ok(Act::Committed),
            Err(Error::Invalid | Error::NotFound) if o.file.is_some() => Ok(Act::Refused),
            Err(Error::Damaged(_) | Error::Disk(_)) if o.file.is_some() && !pool.is_failed() => {
                Ok(Act::Refused)
            }
            Err(Error::Invalid | Error::NotFound) => Ok(Act::Skipped),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: the engine's next `record_health` answers this error, untried.
    static REFUSE: core::cell::Cell<Option<Error>> = const { core::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests;
