//! Keep the blocks of a captured ring readable while ordinary slots
//! advance. This does not pin the slot bytes themselves. Release still
//! uses the same durable pending records and service wipe protocol.
use super::{Disk, Error, Pool, STAGE6, ScrubPin};
use alloc::sync::{Arc, Weak};

// Charge every extent as DUP. Defer at most 1 MiB beyond the normal
// keep, even for an abandoned worker. A pressure turn always wins.
const MAX_PHYSICAL: u64 = 256;
const MAX_ADVANCE: u64 = 256;

pub(super) struct Cut {
    oldest: u64,
    started: u64,
}

impl ScrubPin {
    pub(crate) fn valid<D: Disk>(&self, pool: &Pool<D>) -> bool {
        !pool.failed
            && !pool.policy.preview
            && pool
                .scrub
                .upgrade()
                .is_some_and(|cut| Arc::ptr_eq(&cut, &self.0))
    }
}

impl<D: Disk> Pool<D> {
    pub(crate) fn pin_scrub(&mut self) -> Result<ScrubPin, Error> {
        self.writable()?;
        if !STAGE6
            || self.policy.preview
            || self.scrub.strong_count() != 0
            || self.uncommitted()
            || self.space_rebuilt.is_some()
            || self.shorten_due
            || self.ring.blind()
            || !self.store.space().held().is_empty()
        {
            return Err(Error::Busy);
        }
        let cut = Arc::new(Cut {
            oldest: self.ring.oldest().ok_or(Error::Busy)?,
            started: self.last,
        });
        self.saved_slots.clear();
        self.scrub = Arc::downgrade(&cut);
        Ok(ScrubPin(cut))
    }

    pub(crate) fn invalidate_scrub(&mut self) {
        self.scrub = Weak::new();
    }

    pub(super) fn scrub_release_limit(&mut self, oldest: u64) -> u64 {
        let Some(cut) = self.scrub.upgrade() else {
            return oldest;
        };
        if self.last.saturating_sub(cut.started) >= MAX_ADVANCE {
            self.invalidate_scrub();
            return oldest;
        }
        if oldest <= cut.oldest {
            return oldest;
        }
        // Count only releases prevented by this pin. Stop at the first
        // excess extent, before any allocator or wipe decision.
        let mut extra = 0;
        for (_, &blocks) in self
            .store
            .space()
            .pending()
            .range((cut.oldest + 1, 0)..=(oldest, u64::MAX))
        {
            extra += 2 * u64::from(blocks);
            if extra > MAX_PHYSICAL {
                self.invalidate_scrub();
                return oldest;
            }
        }
        cut.oldest
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
