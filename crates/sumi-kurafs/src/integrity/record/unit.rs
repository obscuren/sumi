//! Byte coverage and verification units of one record.
use super::{Issue, SPANS};
use crate::{
    BIG, BLOCK,
    format::{BlockPtr, CSUM_BLAKE3, KIND_DATA},
};
use alloc::vec::Vec;

/// Verified logical bytes `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub(super) start: u64,
    pub(super) end: u64,
}

/// The original pointer identifies the whole verification unit even
/// when only part of its last page belongs to this file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) offset: u64,
    pub(super) ptr: BlockPtr,
    // One bit per physical copy. Failed is a subset of bad.
    pub(super) bad: u8,
    pub(super) failed: u8,
    pub(super) repaired: u8,
    pub(super) damaged: bool,
}

impl Unit {
    pub(super) fn span(&self, length: u64) -> Span {
        let bytes = u64::from(self.ptr.blocks) * BLOCK as u64;
        Span {
            start: self.offset,
            end: length.min(self.offset.saturating_add(bytes)),
        }
    }

    pub(super) fn valid(&self, length: u64) -> bool {
        let p = self.ptr;
        self.offset < length
            && matches!(p.blocks, 1 | BIG)
            && self
                .offset
                .is_multiple_of(u64::from(p.blocks) * BLOCK as u64)
            && p.addr > 0
            && p.addr.checked_add(u64::from(p.blocks)).is_some()
            && p.kind == KIND_DATA
            && p.level == 0
            && p.birth > 0
            && p.csum_alg == CSUM_BLAKE3
            && (1..=3).contains(&(self.bad | self.repaired))
            && self.failed & !self.bad == 0
            && self.repaired & self.bad == 0
            && (!self.damaged || self.bad != 0)
    }

    pub(super) fn issue(&self) -> Issue {
        if self.damaged {
            Issue::Damaged
        } else if self.bad != 0 {
            Issue::Degraded
        } else {
            Issue::Repaired
        }
    }
}

/// Add `span`, merging overlaps and adjacency, then remove every damaged
/// unit. False when the result exceeds [`SPANS`] ranges.
pub(super) fn merge(covered: &mut Vec<Span>, span: Span, units: &[Unit], length: u64) -> bool {
    covered.push(span);
    covered.sort_unstable_by_key(|s| s.start);
    covered.dedup_by(|later, prior| {
        if later.start > prior.end {
            return false;
        }
        prior.end = prior.end.max(later.end);
        true
    });
    for u in units.iter().filter(|u| u.damaged) {
        exclude(covered, u.span(length));
    }
    covered.len() <= SPANS
}

pub(super) fn exclude(covered: &mut Vec<Span>, bad: Span) {
    // A single exclusion can split at most one disjoint interval.
    let mut tail = None;
    covered.retain_mut(|s| {
        if s.start >= bad.end || s.end <= bad.start {
            return true;
        }
        if s.start < bad.start {
            if s.end > bad.end {
                tail = Some(Span {
                    start: bad.end,
                    end: s.end,
                });
            }
            s.end = bad.start;
            true
        } else {
            s.start = bad.end;
            s.start < s.end
        }
    });
    if let Some(tail) = tail {
        let at = covered.partition_point(|s| s.start < tail.start);
        covered.insert(at, tail);
    }
}
