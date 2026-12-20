//! Pool state from recorded evidence only (design Q3, Q6 `kura status`).
//! Nothing here reads the disk, scans or commits. The state is one of the
//! five Q3 states. Coverage, last-scrub age and lost integrity evidence are
//! separate fields, never a state of their own (review D4).
use super::report as page;
use crate::Fs;
use alloc::{format, string::String};
use sumi_kurafs::{
    Disk, Mode, Pool,
    protection::{Conversion, Preview},
    scrub::Phase,
};
use sumi_proto::{
    Status,
    kura::{Page, PoolState, Row},
};

/// The Q3 state of a mounted pool. A mounted pool always has its device,
/// so `Unavailable` is left to a server without one.
pub(crate) fn state<D: Disk>(p: &Pool<D>) -> PoolState {
    if !p.is_failed() && p.mode() == Mode::ReadOnly {
        return PoolState::ReadOnly;
    }
    recorded(p)
}

/// The state the pool's recorded evidence gives, whatever its mount mode:
/// [`state`] without the read-only mount (6J-4b: what a rescue mount, always
/// read-only, reports as the pool's health).
fn recorded<D: Disk>(p: &Pool<D>) -> PoolState {
    if p.is_failed() {
        return PoolState::Stopped;
    }
    let unresolved = p
        .scrub_status()
        .is_some_and(|r| r.phase == Phase::Unresolved);
    let repair = p.repair_status();
    // A known fault stays degraded until evidence resolves it: a refused
    // repair leaves the queue, and a restart empties it, but neither
    // repairs anything (Q3 "a restart cannot improve health", I07). Saved
    // rows and the known-fault mark carry what a restart would forget. Lost
    // evidence is a separate field, never a state (review D4). Two or more
    // suspect regions warrant a persistent device warning.
    if repair.pending != 0
        || repair.refused != 0
        || p.integrity_unresolved() != 0
        || p.fault_recorded()
        || unresolved
        || p.unscrubbed_exclusions()
        || p.quarantined_regions() > 1
    {
        return PoolState::Degraded;
    }
    PoolState::Healthy
}

/// A whole number of the largest fitting unit.
fn age(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    match s {
        0..120 => format!("{s}s"),
        120..7200 => format!("{}m", s / 60),
        7200..172_800 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// The age of a recorded wall time against a validated `wall` (zero when
/// the clock is invalid). A regressed clock never makes evidence younger.
pub(crate) fn since(wall: u64, recorded: Option<u64>) -> String {
    match recorded {
        None => "time not recorded".into(),
        Some(_) if wall == 0 => "age unknown, clock invalid".into(),
        Some(t) if wall < t => "age unknown, clock behind".into(),
        Some(t) => format!("{} ago", age(wall - t)),
    }
}

impl<D: Disk> Fs<D> {
    /// The public, redacted state: the same answer for every caller, with
    /// no names and no counts (owner ruling 2026-12-18).
    pub(crate) fn health(&self) -> Page {
        let state = self.state();
        let read_only = state != PoolState::Healthy && state != PoolState::Degraded;
        Page {
            revision: 0,
            next: 0,
            row: Row::Health { state, read_only },
        }
    }

    /// The pool's state with the service's in-memory read-only warning
    /// (6I-8), which never names what failed: the public state and the
    /// administrator's report agree. `kurafsd` feeds it to the pool alerts
    /// on every loop tick (K-I4).
    pub fn state(&self) -> PoolState {
        let state = state(&self.pool);
        if self.read_only_warning && matches!(state, PoolState::Healthy | PoolState::Degraded) {
            return PoolState::ReadOnly;
        }
        state
    }

    /// The pool's state from its recorded evidence alone: as [`Fs::state`],
    /// but a read-only mount and the in-memory read-only warning do not make it
    /// `ReadOnly` (6J-4b). `kurafsd`'s rescue mode, which always mounts read-only,
    /// reports it as the pool's health; it reads nothing from the disk.
    pub fn recorded_state(&self) -> PoolState {
        recorded(&self.pool)
    }

    /// The administrator's summary after approval.
    pub(super) fn pool_report(&self, wall: u64, check: bool) -> Result<Page, Status> {
        let p = &self.pool;
        let head = p.last_commit();
        let state = self.state();
        let ro = if state == PoolState::ReadOnly || state == PoolState::Stopped {
            " Writes are refused."
        } else {
            ""
        };
        if p.is_failed() {
            let text = format!(
                "Pool {}.{ro} Evidence uncertain. Reopen to inspect.",
                state.word()
            );
            return page(head, 0, text);
        }
        let record = p.scrub_status();
        let repair = p.repair_status();
        let regions = p.quarantined_regions();
        let successful = record.and_then(|r| r.successful);
        let coverage = match successful {
            None => "none, no completed scrub".into(),
            Some(c) if c.commit >= head => format!("verified at commit {}", c.commit),
            Some(c) => format!(
                "verified at commit {}, {} later commits not yet covered",
                c.commit,
                head - c.commit
            ),
        };
        let last = match record {
            Some(r) if successful.is_some() => since(wall, r.success_ns),
            _ => "never".into(),
        };
        let run = record.map_or_else(
            || "none".into(),
            |r| {
                format!(
                    "{:?} from commit {}, {} blocks verified, {} findings, last attempt {}",
                    r.phase,
                    r.started,
                    r.blocks_verified,
                    r.findings,
                    since(wall, r.attempt_ns)
                )
            },
        );
        let warning = if regions > 1 {
            " Device warning: several suspect regions."
        } else {
            ""
        };
        let incomplete = if p.integrity_incomplete() {
            "incomplete, some findings were lost"
        } else {
            "complete"
        };
        let dirty = if p.dirty() { ", unsaved changes" } else { "" };
        // A read-only mount that keeps findings in memory (6I-10, design Q10).
        let memory = if p.observing_in_memory() {
            " Findings are kept in memory only (read-only mount) and are lost at unmount."
        } else {
            ""
        };
        let conversion = if p.next_conversion(None).is_some() {
            "recorded"
        } else {
            "none"
        };
        page(
            head,
            0,
            format!(
                "Pool {}.{ro}{memory} Commit {head}{dirty}. Coverage: {coverage}. Last successful scrub: {last}. Scrub run: {run}. Rescan needed: {}. Repairs pending {}, refused {}. Files with findings {}. Unresolved fault known: {}. Quarantined regions {regions}.{warning} Integrity evidence: {incomplete}. Dropped diagnostics {}. Check {}. Conversion jobs {conversion}.",
                state.word(),
                if repair.needs_rescan { "yes" } else { "no" },
                repair.pending,
                repair.refused,
                p.integrity_unresolved(),
                if p.fault_recorded() { "yes" } else { "no" },
                p.dropped_diagnostics(),
                if check { "active" } else { "idle" },
            ),
        )
    }
}

pub(super) fn protection(p: &Preview, job: Option<Conversion>) -> Result<Page, Status> {
    let state = match job {
        None => "No conversion.".into(),
        Some(c) => {
            let stage = if c.paused { "paused" } else { "active" };
            format!(
                "Conversion {stage}. {} extents replaced ({} B).",
                c.extents, c.bytes
            )
        }
    };
    page(
        p.cut.commit,
        0,
        format!(
            "Protection at commit {}. New data copies={}. Logical {} B. Single {} B, duplicate {} B, inline {} B, sparse {} B. Physical data {} B, shared {} B, held by snapshots {} B. Charge {} B including history {} B. {state} Extents remaining {}, excluded {}. Gross replacement data {} B plus metadata. Snapshots stay unchanged.",
            p.cut.commit,
            p.policy.copies,
            p.usage.logical,
            p.single,
            p.duplicate,
            p.inline,
            p.holes,
            p.physical_data,
            p.shared_data,
            p.snapshot_held,
            p.usage.charged(),
            p.usage.history,
            p.remaining_extents,
            p.excluded_extents,
            p.replacement_data
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_and_invalid_clocks() {
        assert_eq!(since(0, Some(5)), "age unknown, clock invalid");
        assert_eq!(since(4, Some(5)), "age unknown, clock behind");
        assert_eq!(since(5, None), "time not recorded");
        let h = 3_600_000_000_000;
        assert_eq!(since(10 * h, Some(h)), "9h ago");
        assert_eq!(since(100 * h, Some(0)), "4d ago");
        assert_eq!(since(90_000_000_000, Some(0)), "90s ago");
    }
}
