//! Subtract validated quarantine ranges from candidate physical space.

use crate::format::ledger::Ledger;
use alloc::vec::Vec;

/// A wrapped end cannot establish a usable physical range.
pub(super) fn overlaps(ledger: &Ledger, start: u64, blocks: u64) -> bool {
    let Some(end) = start.checked_add(blocks) else {
        return true;
    };
    let ranges = &ledger.exclusions;
    let i = ranges.partition_point(|e| e.start.saturating_add(e.blocks) <= start);
    start < end && ranges.get(i).is_some_and(|e| e.start < end)
}

/// Both inputs are sorted, disjoint half-open physical intervals. Only
/// intersections with free space reduce capacity. Keep a spanning exclusion
/// at the cursor until all affected holes have been visited.
pub(super) fn subtract(ledger: &Ledger, mut free: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if ledger.exclusions.is_empty() {
        free.retain(|&(start, end)| start < end);
        return free;
    }
    let mut usable = Vec::with_capacity(free.len());
    let mut excluded = ledger.exclusions.iter().peekable();
    for (mut start, end) in free {
        while let Some(e) = excluded.peek() {
            if e.start >= end {
                break;
            }
            if start < e.start {
                usable.push((start, e.start));
            }
            start = start.max(e.start.saturating_add(e.blocks));
            if start >= end {
                break;
            }
            excluded.next();
        }
        if start < end {
            usable.push((start, end));
        }
    }
    usable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ledger::{Exclusion, Reason};
    use alloc::vec;

    fn ledger(ranges: &[(u64, u64)]) -> Ledger {
        Ledger {
            generation: 2,
            exclusions: ranges
                .iter()
                .map(|&(start, end)| Exclusion {
                    start,
                    blocks: end - start,
                    incident: 1,
                    occurrences: 2,
                    reason: Reason::Io,
                })
                .collect(),
        }
    }

    #[test]
    fn one_exclusion_can_span_multiple_stripes_and_free_holes() {
        let q = ledger(&[(10, 20), (32, 87), (94, 95)]);
        let free = vec![(3, 10), (14, 35), (40, 52), (70, 80), (82, 99)];
        assert_eq!(subtract(&q, free), [(3, 10), (20, 32), (87, 94), (95, 99)]);
        assert!(!overlaps(&q, 20, 12));
        assert!(overlaps(&q, 20, 13));
        assert!(overlaps(&q, 19, 13));
        assert!(!overlaps(&q, 19, 0));
    }

    #[test]
    fn half_open_bounds_cannot_wrap() {
        let end = u64::MAX;
        let q = ledger(&[(end - 2, end)]);
        assert_eq!(subtract(&q, vec![(end - 5, end)]), [(end - 5, end - 2)]);
        assert!(!overlaps(&q, end - 3, 1));
        assert!(overlaps(&q, end - 1, 1));
        assert!(!overlaps(&q, end, 0));
        assert!(overlaps(&ledger(&[]), end - 1, 2));
    }

    #[test]
    fn all_small_free_and_excluded_sets_match_a_block_oracle() {
        // Build adjacent one-block exclusions. The free list instead
        // represents each uninterrupted run with one interval.
        const N: u64 = 6;
        for excluded in 0u64..1 << N {
            let bit = |b: u64| 1u64 << b;
            let q = ledger(
                &(0..N)
                    .filter(|&b| excluded & bit(b) != 0)
                    .map(|b| (b, b + 1))
                    .collect::<Vec<_>>(),
            );
            for start in 0..=N {
                for end in start..=N {
                    let any = (start..end).any(|b| excluded & bit(b) != 0);
                    assert_eq!(overlaps(&q, start, end - start), any);
                }
            }
            for free in 0u64..1 << N {
                let mut runs = Vec::new();
                let mut start = 0;
                for b in 0..=N {
                    if free & bit(b) == 0 {
                        if start < b {
                            runs.push((start, b));
                        }
                        start = b + 1;
                    }
                }
                let mut seen = 0;
                let mut last = 0;
                for (lo, hi) in subtract(&q, runs) {
                    assert!(last <= lo && lo < hi && hi <= N);
                    for b in lo..hi {
                        seen |= bit(b);
                    }
                    last = hi;
                }
                assert_eq!(seen, free & !excluded);
            }
        }
    }
}
