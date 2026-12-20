//! `INTEGRITY` on a live file handle (stage 6, 6I-4; design Q9). Evidence is owner-only
//! (owner ruling 2026-12-18): read access, group membership or administrator rights grant
//! none of it, restore candidates included. Every page resolves the file and checks the
//! rule again, and service storage is refused on every page (K9). A continuation whose
//! binding no longer matches answers [`RESTART`]; rows from two bindings are never mixed.
use super::{Disk, Fs, Node, ObjKind, Status, Who, check_mode, denied, mode_bits, status, want};
use sumi_kurafs::{
    Stat,
    integrity::{self as engine, Access},
};
use sumi_proto::{
    BAD_MESSAGE,
    kura::integrity::{
        Binding, Detail, Issue, PAGE_ROWS, Page, RESTART, Repair, Replicas, Request, State,
        Verified,
    },
};

impl<D: Disk> Fs<D> {
    /// A page of `node`'s private evidence for `who`. Only the opener supplies `hint`, its
    /// path relative to the volume root, never a request. The caller must hold a normal,
    /// readable file connection opened by this sender, and checks that on every page.
    pub fn integrity(
        &mut self,
        node: Node,
        who: &Who,
        hint: Option<&str>,
        q: &Request,
    ) -> Result<Page, Status> {
        let Node::In { vol, obj } = node else {
            return Err(denied());
        };
        let start = usize::from(q.cursor);
        if !start.is_multiple_of(PAGE_ROWS) || (start == 0) != q.binding.is_none() {
            return Err(BAD_MESSAGE);
        }
        // Authority first: a caller who lost it learns nothing, not even staleness.
        let evidence = self
            .pool
            .file_evidence(vol, obj, hint, |stat, access| allowed(who, stat, access))
            .map_err(status)?
            .ok_or_else(denied)?;
        let record = evidence.record;
        let file = record.file();
        let binding = Binding {
            volume: file.volume,
            object: file.object.0,
            data_gen: file.data_generation,
            length: file.length,
            revision: evidence.revision,
        };
        if q.binding.is_some_and(|earlier| earlier != binding) {
            return Err(RESTART);
        }
        let ranges = record.details().map(|d| Detail::Range {
            offset: d.offset,
            length: d.length,
            issue: match d.issue {
                engine::Issue::Damaged => Issue::Damaged,
                engine::Issue::Degraded => Issue::Degraded,
                engine::Issue::Repaired => Issue::Repaired,
            },
        });
        let candidates = evidence
            .candidates
            .into_iter()
            .map(|snapshot| Detail::Candidate { snapshot });
        let mut rows = ranges.chain(candidates).skip(start);
        let details = rows
            .by_ref()
            .take(PAGE_ROWS)
            .collect::<alloc::vec::Vec<_>>();
        // The same binding has the same rows, so this cursor was never handed out.
        if start > 0 && details.is_empty() {
            return Err(BAD_MESSAGE);
        }
        Ok(Page {
            binding,
            cursor: q.cursor,
            more: rows.next().is_some(),
            state: match record.state() {
                engine::State::Unknown => State::Unknown,
                engine::State::NeverVerified => State::NeverVerified,
                engine::State::PartiallyVerified => State::PartiallyVerified,
                engine::State::Verified => State::Verified,
                engine::State::Damaged => State::Damaged,
                engine::State::RepairedAndVerified => State::RepairedAndVerified,
            },
            replicas: match record.replicas() {
                engine::Replicas::Unknown => Replicas::Unknown,
                engine::Replicas::Healthy => Replicas::Healthy,
                engine::Replicas::Degraded => Replicas::Degraded,
                engine::Replicas::Unavailable => Replicas::Unavailable,
            },
            expected_copies: evidence.copies,
            verified_bytes: record.verified_bytes(),
            verified: match record.verified() {
                engine::Verified::Absent => Verified::Absent,
                engine::Verified::At(ns) => Verified::At(ns),
                engine::Verified::ClockInvalid => Verified::ClockInvalid,
            },
            repair: match record.repair() {
                engine::Repair::None => Repair::None,
                engine::Repair::Pending => Repair::Pending,
                engine::Repair::Verified => Repair::Verified,
                engine::Repair::Failed => Repair::Failed,
            },
            incomplete: record.incomplete(),
            details,
        })
    }
}

/// The rule for each metadata step, under `who`'s current rights (F1). The file itself, live
/// or saved behind a candidate, must be `who`'s own and readable by them now.
fn allowed(who: &Who, stat: Stat, access: Access) -> bool {
    let rights = match access {
        Access::ReadFile => {
            if stat.kind != ObjKind::File || stat.uid != who.uid {
                return false;
            }
            want::READ
        }
        Access::Search => want::SEARCH,
        Access::ListAndSearch => want::READ | want::SEARCH,
    };
    check_mode(
        who.uid,
        &who.groups,
        stat.uid,
        stat.gid,
        mode_bits(stat.mode),
        rights,
    )
}

#[cfg(test)]
mod tests;
