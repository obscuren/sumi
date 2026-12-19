//! Private live-file evidence, stored separately from event history.
//! A record describes observations only. Never use it to authorize a
//! repair, open a file, or expose another principal's findings.
//!
//! The six states, the replica summary, the repair outcome and the time
//! validity correspond one to one with the `INTEGRITY` reply in
//! `sumi_proto::kura::integrity`. Every record satisfies that reply's
//! consistency rules, so the service can copy it without reinterpreting.
mod outcome;
mod unit;

use crate::{BLOCK, Error, FileRange, MAX_FILE, ROOT_OBJ, format::BlockPtr};
use alloc::vec::Vec;
pub(crate) use codec::TY_INTEGRITY;
use unit::{Span, Unit};

/// Most disjoint verified byte ranges held for one file generation.
/// One more sheds coverage but never a finding; later reads rebuild it.
pub const SPANS: usize = 12;
/// Most verification units with an outstanding or repaired finding held
/// for one file generation. One more marks the record incomplete and
/// keeps a summary of the severity it could not hold.
pub const UNITS: usize = 12;
/// The earliest valid wall time (2000), shared with scrub and snapshots.
const FIRST: u64 = crate::snapshot::timing::START;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Evidence unavailable, inconsistent, lost or stale.
    Unknown,
    /// A known generation with no verified bytes on record.
    NeverVerified,
    /// Some, not all, current bytes verified.
    PartiallyVerified,
    /// Every byte verified with no outstanding content failure.
    Verified,
    /// A known unresolved unreadable range, even if other bytes verify.
    Damaged,
    /// As Verified, after a repair whose reread succeeded.
    RepairedAndVerified,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replicas {
    Unknown,
    Healthy,
    Degraded,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repair {
    None,
    Pending,
    Verified,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Damaged,
    Degraded,
    Repaired,
}

/// When this generation last completed verification of every byte.
/// Missing history and a completion under an untrusted clock differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verified {
    /// No complete verification is on record, because none happened or
    /// because its evidence was lost.
    Absent,
    /// Completed at this validated UTC time in nanoseconds.
    At(u64),
    /// Completed while the wall clock was unknown or had regressed.
    ClockInvalid,
}

/// Only logical byte ranges are visible outside the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detail {
    pub offset: u64,
    pub length: u64,
    pub issue: Issue,
}

/// One row for a live file generation. No paths or file bytes. Positive
/// coverage is bounded independently of failures and never implies that
/// both copies were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityRecord {
    file: FileRange,
    pub(super) revision: u64,
    verified: Verified,
    covered: Vec<Span>,
    units: Vec<Unit>,
    all_copies: bool,
    incomplete: bool,
    lost_damage: bool,
    lost_degraded: bool,
}

impl IntegrityRecord {
    /// The bound identity. The offset is always zero.
    pub fn file(&self) -> FileRange {
        self.file
    }
    /// Changes with every changed observation of this generation.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn verified(&self) -> Verified {
        self.verified
    }
    /// Evidence was lost. Rechecking is required before reporting clean.
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }
    pub fn verified_bytes(&self) -> u64 {
        self.covered.iter().map(|s| s.end - s.start).sum()
    }
    pub fn state(&self) -> State {
        if self.lost_damage || self.units.iter().any(|u| u.damaged) {
            return State::Damaged;
        }
        if self.incomplete {
            return State::Unknown;
        }
        let bytes = self.verified_bytes();
        if bytes == 0 && !self.all_copies {
            State::NeverVerified
        } else if bytes < self.file.length {
            State::PartiallyVerified
        } else if self.repair() == Repair::Verified {
            State::RepairedAndVerified
        } else {
            State::Verified
        }
    }
    pub fn replicas(&self) -> Replicas {
        // A degraded detail remains relevant alongside another unreadable
        // range. State::Damaged still takes precedence for file contents.
        if self.lost_degraded || self.units.iter().any(|u| u.issue() == Issue::Degraded) {
            Replicas::Degraded
        } else if self.lost_damage || self.units.iter().any(|u| u.damaged) {
            Replicas::Unavailable
        } else if self.all_copies {
            Replicas::Healthy
        } else {
            Replicas::Unknown
        }
    }
    pub fn repair(&self) -> Repair {
        if self.units.iter().any(|u| u.failed != 0) {
            Repair::Failed
        } else if self.lost_degraded || self.lost_damage || self.units.iter().any(|u| u.bad != 0) {
            Repair::Pending
        } else if self.units.is_empty() {
            Repair::None
        } else {
            Repair::Verified
        }
    }

    pub fn details(&self) -> impl Iterator<Item = Detail> + '_ {
        self.units.iter().map(|u| Detail {
            offset: u.offset,
            length: u.span(self.file.length).end - u.offset,
            issue: u.issue(),
        })
    }

    /// A marker and positive evidence only; the loss filter can hold it.
    pub(super) fn marker_only(&self) -> bool {
        self.incomplete
            && !self.lost_damage
            && !self.lost_degraded
            && self.units.iter().all(|u| u.bad == 0)
    }

    /// Dropping this row would lose a finding or an incomplete marker,
    /// not only positive evidence.
    pub(super) fn unresolved(&self) -> bool {
        self.incomplete
            || self.lost_damage
            || self.lost_degraded
            || self.units.iter().any(|u| u.bad != 0)
    }

    pub(crate) fn new(file: FileRange) -> Result<Self, Error> {
        if file.volume == [0; 16]
            || file.object <= ROOT_OBJ
            || file.object.0 == u64::MAX
            || file.length > MAX_FILE
            || file.snapshot.is_some()
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            file: FileRange { offset: 0, ..file },
            revision: 0,
            verified: Verified::Absent,
            covered: Vec::new(),
            units: Vec::new(),
            all_copies: false,
            incomplete: false,
            lost_damage: false,
            lost_degraded: false,
        })
    }

    pub(crate) fn matches(&self, file: FileRange) -> bool {
        self.file == FileRange { offset: 0, ..file }
    }

    // One revision per changed observation. Never wrap a cursor back to
    // an old page. A failed mutation leaves the row unchanged.
    fn update(&mut self, f: impl FnOnce(&mut Self)) -> Result<bool, Error> {
        let mut next = self.clone();
        f(&mut next);
        if *self == next {
            return Ok(false);
        }
        next.revision = self.revision.checked_add(1).ok_or(Error::Invalid)?;
        *self = next;
        Ok(true)
    }

    fn forget(&mut self) {
        self.incomplete = true;
        self.covered.clear();
        self.all_copies = false;
        self.verified = Verified::Absent;
    }

    // Too many ranges: drop positive evidence only. Keep repaired units'
    // ranges, as their details require, then `keep` if it still fits.
    fn shed(&mut self, keep: Option<Span>) {
        const _: () = assert!(UNITS <= SPANS);
        self.covered.clear();
        self.all_copies = false;
        self.verified = Verified::Absent;
        let (n, units) = (self.file.length, &self.units);
        for u in units.iter().filter(|u| !u.damaged && u.repaired != 0) {
            unit::merge(&mut self.covered, u.span(n), units, n);
        }
        let held = self.covered.clone();
        if keep.is_some_and(|s| !unit::merge(&mut self.covered, s, units, n)) {
            self.covered = held;
        }
    }

    /// The caller lost continuity with the last observation, for example
    /// after an unclean restart. Preserve faults until a matching proof.
    pub(crate) fn lose_coverage(&mut self) -> Result<bool, Error> {
        self.update(Self::forget)
    }

    /// Only a whole, clean verification of this same live generation,
    /// including every replica, can supersede incomplete detail.
    pub(crate) fn mark_known_good(&mut self, file: FileRange, utc_ns: u64) -> Result<bool, Error> {
        if !self.matches(file) {
            return Err(Error::Invalid);
        }
        self.update(|row| {
            row.units.retain_mut(|u| {
                u.bad = 0;
                u.failed = 0;
                u.damaged = false;
                u.repaired != 0
            });
            row.incomplete = false;
            row.lost_damage = false;
            row.lost_degraded = false;
            row.all_copies = true;
            row.covered.clear();
            if file.length > 0 {
                row.covered.push(Span {
                    start: 0,
                    end: file.length,
                });
            }
            row.stamp(utc_ns);
        })
    }

    /// Date a completed verification. The caller passes wall time it
    /// validated against its high-water mark, or zero when the clock is
    /// unknown. A time before 2000, or before the completion on record,
    /// counts as an invalid clock: the completion stands, its age does not.
    fn stamp(&mut self, utc_ns: u64) {
        let previous = match self.verified {
            Verified::At(t) => t,
            Verified::Absent | Verified::ClockInvalid => 0,
        };
        self.verified = if (FIRST..u64::MAX).contains(&utc_ns) && utc_ns >= previous {
            Verified::At(utc_ns)
        } else {
            Verified::ClockInvalid
        };
    }

    // Merge overlaps and adjacency before applying the cap. A read may
    // never restore credit for an unresolved unreadable unit.
    fn cover(&mut self, span: Span, utc_ns: u64) {
        if self.incomplete {
            return;
        }
        if !unit::merge(&mut self.covered, span, &self.units, self.file.length) {
            self.shed(Some(span));
        } else if self.verified_bytes() == self.file.length {
            self.stamp(utc_ns);
        }
    }

    /// Count only bytes actually verified. A zero-byte read, including
    /// at EOF, says nothing about the rest of the file.
    pub(crate) fn read(&mut self, file: FileRange, bytes: u64, utc_ns: u64) -> Result<bool, Error> {
        if !self.matches(file) {
            return Err(Error::Invalid);
        }
        if bytes == 0 {
            return Ok(false);
        }
        let start = file.offset;
        let end = start
            .checked_add(bytes)
            .filter(|&n| n <= file.length)
            .ok_or(Error::Invalid)?;
        if self.incomplete
            || self
                .covered
                .iter()
                .any(|s| s.start <= start && s.end >= end)
        {
            return Ok(false);
        }
        self.update(|row| row.cover(Span { start, end }, utc_ns))
    }

    /// Record one failed replica. Set damaged only if no copy verifies.
    /// A later successful read cannot discharge the original finding.
    pub(crate) fn fault(
        &mut self,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        damaged: bool,
    ) -> Result<bool, Error> {
        if !self.matches(file) || replica > 1 {
            return Err(Error::Invalid);
        }
        let bit = 1 << replica;
        let unit = Unit {
            offset: file.offset,
            ptr,
            bad: bit,
            failed: 0,
            repaired: 0,
            damaged,
        };
        if !unit.valid(file.length) {
            return Err(Error::Invalid);
        }
        self.update(|row| {
            row.all_copies = false;
            let span = unit.span(file.length);
            if let Some(u) = row
                .units
                .iter_mut()
                .find(|u| u.offset == file.offset && u.ptr == ptr)
            {
                u.bad |= bit;
                u.repaired &= !bit;
                u.damaged |= damaged;
            } else if row.units.len() == UNITS
                || row
                    .units
                    .iter()
                    .any(|u| u.offset < span.end && u.span(file.length).end > span.start)
            {
                // A changed mapping or an exhausted table cannot erase a
                // previous fault. Keep the more severe summary as well.
                row.lost_damage |= damaged;
                row.lost_degraded |= !damaged;
                row.forget();
                return;
            } else {
                let at = row.units.partition_point(|u| u.offset < unit.offset);
                row.units.insert(at, unit);
            }
            if damaged {
                unit::exclude(&mut row.covered, span);
                if row.covered.len() > SPANS {
                    row.shed(None);
                }
            }
        })
    }

    /// Whether the unit at `file.offset` is the file's only unit.
    pub(super) fn whole_file(file: FileRange, ptr: BlockPtr) -> bool {
        file.offset == 0 && file.length <= u64::from(ptr.blocks) * BLOCK as u64
    }
}

mod codec;
#[cfg(test)]
mod tests;
