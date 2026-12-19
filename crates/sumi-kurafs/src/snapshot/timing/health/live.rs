//! The system-wide read-only warning, kept in memory (design Q9–Q10:
//! "Keep health reporting possible in memory when persistent writes are
//! unsafe"; a read-only transition is a "system-wide warning without
//! private details"). The service owns this state, as it owns
//! [`Cadence`](super::super::Cadence), so it survives a reopen of the pool.
//! It is never durable by itself: the transition reaches the ring only
//! through [`LiveHealth::persist`], once the pool can be written again.
use super::{Disk, Error, HealthDisposition, Pool, Reason};

/// What the service may show to every user while writes are refused.
/// No path, volume, object, owner or count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOnlyWarning {
    /// Validated UTC nanoseconds of the first observation, zero if the
    /// clock was unknown or behind the ledger's high water.
    pub since: u64,
    /// The writer stopped after a failure, rather than a read-only mount.
    pub failed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveHealth {
    read_only: Option<ReadOnlyWarning>,
    /// The first observation of a transition the ring does not hold yet.
    owed: Option<u64>,
}

impl LiveHealth {
    /// Reads in-memory pool state only: never reads the disk or writes,
    /// so it works on read-only and failed pools. A writable pool clears
    /// the warning; a transition not yet recorded stays owed.
    pub fn observe<D: Disk>(&mut self, pool: &Pool<D>, now: u64) -> Option<ReadOnlyWarning> {
        match pool.writable() {
            Ok(()) => self.read_only = None,
            Err(e) => {
                let failed = e == Error::Failed;
                match &mut self.read_only {
                    Some(w) => w.failed |= failed,
                    None => {
                        let since = pool.health_utc(now).unwrap_or_default();
                        self.read_only = Some(ReadOnlyWarning { since, failed });
                        self.owed.get_or_insert(since);
                    }
                }
            }
        }
        self.read_only
    }

    /// The warning as last observed.
    pub fn read_only(&self) -> Option<ReadOnlyWarning> {
        self.read_only
    }

    /// Whether a read-only transition still awaits its ring entry.
    pub fn owed(&self) -> bool {
        self.owed.is_some()
    }

    /// Records the owed transition as one `ReadOnly` ring entry, dated at
    /// its first observation when that time is still valid, in a commit
    /// dated `now` (validated UTC, or zero). Errors leave it owed:
    /// `ReadOnly` or `Failed` while writes are refused, `Busy` while
    /// repairs are pending or the pool is not settled, `NoSpace`. `None`
    /// when nothing is owed.
    pub fn persist<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        now: u64,
    ) -> Result<Option<HealthDisposition>, Error> {
        let Some(since) = self.owed else {
            return Ok(None);
        };
        let d = pool.record_dated(Reason::ReadOnly, None, since, now, 0)?;
        self.owed = None;
        Ok(Some(d))
    }
}
