//! The hold that waiting `kura.maintenance` approvals put on publishing
//! maintenance (K-I2), and the budget that keeps it from starving that
//! maintenance (K-M1). privd prepares before its password box, so a process
//! in the admin group could otherwise chain approvals, each holding for its
//! whole lifetime, without ever typing a password.

/// Most hold time before maintenance must run again: one approval lifetime.
pub(crate) const BUDGET: u64 = 120_000_000_000;

/// The latest expiry among the unconsumed maintenance approvals at `clock`.
pub(crate) fn hold<'a>(
    permits: impl IntoIterator<Item = &'a sumi_kurafs_serve::Approval>,
    clock: u64,
) -> Option<u64> {
    permits
        .into_iter()
        .filter_map(|a| a.holds_maintenance(clock))
        .max()
}

/// At most [`BUDGET`] of hold, counted over every hold, until [`BUDGET`]
/// passes with none in force and a maintenance turn runs in that time. So
/// no window of twice the budget holds for more than the budget. An
/// approval made while the budget is spent still works, but maintenance may
/// move its commit first: the client gets `BUSY` and retries.
#[derive(Debug, Default)]
pub(crate) struct Waiting {
    /// The end of the hold in force, if any.
    end: Option<u64>,
    /// When the hold in force was last accounted.
    from: u64,
    used: u64,
    /// When the last hold ended.
    free_since: u64,
    last_turn: Option<u64>,
}

impl Waiting {
    /// The approvals waiting at `mono` hold until `until`, if the budget allows.
    pub(crate) fn set(&mut self, until: Option<u64>, mono: u64) {
        // A hold still in force at `mono` has had no free time yet.
        let running = self.held(mono).is_some();
        if let Some(end) = self.end.take() {
            let stop = mono.min(end);
            self.used = self.used.saturating_add(stop.saturating_sub(self.from));
            if !running {
                self.free_since = end;
            }
        }
        let rested = !running
            && mono.saturating_sub(self.free_since) >= BUDGET
            && self.last_turn.is_some_and(|t| t >= self.free_since);
        if rested {
            self.used = 0;
        }
        let left = BUDGET.saturating_sub(self.used);
        self.end = until
            .filter(|&u| u > mono && left > 0)
            .map(|u| u.min(mono.saturating_add(left)));
        if running && self.end.is_none() {
            // This call ended the hold: free time starts now.
            self.free_since = mono;
        }
        self.from = mono;
    }

    /// The end of a hold in force at `mono`.
    pub(crate) fn held(&self, mono: u64) -> Option<u64> {
        self.end.filter(|&t| mono < t)
    }

    /// A maintenance turn ran at `mono`, with no hold in force.
    pub(crate) fn turned(&mut self, mono: u64) {
        self.last_turn = Some(mono);
    }
}
