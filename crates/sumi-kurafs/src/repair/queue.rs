//! Volatile hints for the repair worker. A request never authorizes a write.
//! Keep just one cut for all pending observations and no file contents.
//! Refusals outlive a cut. Commits are frequent, including conversion
//! progress, and must not buy every unrecoverable target a fresh proof.

use crate::{FileRange, ReplicaFault, ReplicaFinding, format::BlockPtr, health::Cut};
use alloc::{collections::VecDeque, sync::Arc};

const LIMIT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub cut: Cut,
    pub finding: ReplicaFinding,
}

impl Request {
    /// One repair target on one cut. The reason alone can alternate between
    /// a failed read and a mismatch. It changes neither the bytes the parent
    /// names nor the authority, so it must not restart or requeue a proof.
    pub(crate) fn same_target(&self, other: &Request) -> bool {
        self.cut == other.cut && same_site(&self.finding, &other.finding)
    }
}

// The commit is left out so a refusal can match on a later cut. The
// pointer names birth and checksum and the range names the generation.
fn same_site(a: &ReplicaFinding, b: &ReplicaFinding) -> bool {
    a.pointer == b.pointer
        && a.file == b.file
        && a.fault.replica == b.fault.replica
        && a.fault.physical == b.fault.physical
}

#[derive(Default)]
pub(crate) struct Queue {
    cut: Option<Cut>,
    pending: VecDeque<ReplicaFinding>,
    // At most LIMIT refused targets on this device. Further reads still
    // count against verification, but need no duplicate authority walk.
    // A full record never evicts. Otherwise a rotating set of more
    // unrecoverable targets than it holds would refill the queue forever.
    // Only a clean scan, a finished scrub or another device clears it.
    refused: VecDeque<(ReplicaFinding, u64)>,
    // Volumes of findings dropped because the record was full, with the
    // epoch of the last drop. Overflow here fences every conversion.
    dropped: VecDeque<(crate::Guid, u64)>,
    common_epoch: u64,
    rescan: bool,
    // A drained queue can still invalidate a suspended proof on this cut.
    epoch: u64,
    // The front request whose proof started on the current cut. A new
    // cut on the same device retires it, which counts as a refusal even
    // when a foreground write, not a failed authority check, caused it.
    proving: Option<Request>,
    // A worker must never transfer a proof between two mounts, even if
    // both show an identical cut, pointer, request and pool identity.
    session: Option<Arc<()>>,
    // A refusal, or a fault no live-file row can carry, arrived since the
    // known-fault mark last recorded one (integrity/fault.rs).
    noted: bool,
    // How many times the pending list went from empty to non-empty: the
    // service's wait for the worker belongs to one such filling.
    fills: u64,
}

fn unattributed(f: &ReplicaFinding) -> bool {
    f.file.is_none_or(|file| file.snapshot.is_some())
}

impl Queue {
    /// Only bind once the published view is known. A rewind can reuse the
    /// commit number, so compare both roots and the device identity too.
    /// Refusals are hints, not authority, and survive a commit or rewind.
    pub(crate) fn bind(&mut self, cut: Cut) {
        if self
            .cut
            .is_some_and(|c| c.pool != cut.pool || c.device != cut.device)
        {
            self.reset_refusals();
        }
        if self.cut != Some(cut) {
            // Commits faster than one proof must not restart it forever.
            if let Some(retired) = self.proving.take()
                && retired.cut.pool == cut.pool
                && retired.cut.device == cut.device
            {
                self.refuse(retired.finding);
            }
            if !self.pending.is_empty() {
                // A dropped request was a known fault that nothing else may
                // carry (a dirty file's or a preview's read, a conversion's
                // observation): the known-fault mark must (integrity/fault.rs).
                self.pending.clear();
                self.noted = true;
                self.require_rescan();
            }
        }
        self.cut = Some(cut);
    }

    pub(crate) fn observe(
        &mut self,
        pointer: BlockPtr,
        fault: ReplicaFault,
        file: Option<FileRange>,
    ) {
        let Some(cut) = self.cut else { return };
        self.epoch = self.epoch.saturating_add(1);
        let observed = ReplicaFinding {
            commit: cut.commit,
            pointer,
            fault,
            file,
        };
        if let Some((prior, last)) = self
            .refused
            .iter_mut()
            .find(|(f, _)| same_site(f, &observed))
        {
            *prior = observed;
            *last = self.epoch;
            return;
        }
        // Check for duplicates even at capacity. Keep the FIFO position and
        // the latest reason when a read error turns into a checksum failure.
        if let Some(prior) = self.pending.iter_mut().find(|f| same_site(f, &observed)) {
            self.common_epoch = self.epoch;
            prior.fault = fault;
            return;
        }
        if self.refused.len() == LIMIT {
            self.noted = true;
            // Too many unrecoverable targets. Keep the queue drainable
            // and leave coverage incomplete instead. A clean scan or a
            // finished scrub admits new findings again.
            self.rescan = true;
            self.fence(file.map(|f| f.volume));
            return;
        }
        self.common_epoch = self.epoch;
        self.noted |= unattributed(&observed);
        if self.pending.len() == LIMIT {
            self.require_rescan();
        } else {
            if self.pending.is_empty() {
                self.fills = self.fills.wrapping_add(1);
            }
            self.pending.push_back(observed);
        }
    }

    /// Record a consumed request whose proof found no safe repair.
    pub(super) fn defer(&mut self, request: Request) {
        if self.cut != Some(request.cut) || self.front().is_some_and(|f| f.same_target(&request)) {
            return;
        }
        self.refuse(request.finding);
    }

    pub(super) fn begin(&mut self, request: Request) {
        self.proving = Some(request);
    }

    fn refuse(&mut self, site: ReplicaFinding) {
        self.noted = true;
        self.require_rescan();
        self.pending.retain(|f| !same_site(f, &site));
        if let Some((prior, last)) = self.refused.iter_mut().find(|(f, _)| same_site(f, &site)) {
            *prior = site;
            *last = self.epoch;
        } else if self.refused.len() == LIMIT {
            // Never evict an earlier refusal. Its next read would requeue it.
            self.fence(site.file.map(|f| f.volume));
        } else {
            self.refused.push_back((site, self.epoch));
        }
    }

    /// Fence conversions a dropped finding could concern. Unscoped
    /// metadata, or more distinct volumes than recorded, fence them all.
    fn fence(&mut self, volume: Option<crate::Guid>) {
        let epoch = self.epoch;
        let full = self.dropped.len() == LIMIT;
        match volume.map(|v| (v, self.dropped.iter_mut().find(|(d, _)| *d == v))) {
            Some((_, Some((_, last)))) => *last = epoch,
            Some((v, None)) if !full => self.dropped.push_back((v, epoch)),
            _ => self.common_epoch = epoch,
        }
    }

    /// A finished scrub gives every known target one paced retry. The
    /// schedule's retry floor bounds how often this can happen.
    pub(crate) fn retry_refused(&mut self) {
        self.reset_refusals();
    }

    fn reset_refusals(&mut self) {
        if !self.refused.is_empty() || !self.dropped.is_empty() {
            self.common_epoch = self.epoch;
            self.refused.clear();
            self.dropped.clear();
        }
    }

    /// A duplicate refusal from a different volume cannot change this
    /// volume's live data. Scrub must still see every observation, as
    /// must a conversion on the affected volume. Any new finding, lost
    /// detail, or unscoped metadata observation fences every conversion.
    pub(crate) fn conversion_epoch(&self, volume: crate::Guid) -> u64 {
        if self.epoch == u64::MAX {
            return self.epoch;
        }
        let dropped = self
            .dropped
            .iter()
            .filter(|(v, _)| *v == volume)
            .map(|(_, last)| *last);
        self.refused
            .iter()
            .filter(|(f, _)| f.file.is_none_or(|file| file.volume == volume))
            .map(|(_, last)| *last)
            .chain(dropped)
            .fold(self.common_epoch, u64::max)
    }

    pub(crate) fn session(&mut self) -> Arc<()> {
        self.session.get_or_insert_with(|| Arc::new(())).clone()
    }

    pub(crate) fn owns(&self, session: &Arc<()>) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, session))
    }

    pub(crate) fn front(&self) -> Option<Request> {
        Some(Request {
            cut: self.cut?,
            finding: *self.pending.front()?,
        })
    }

    pub(crate) fn pop(&mut self) -> Option<Request> {
        self.proving = None;
        Some(Request {
            cut: self.cut?,
            finding: self.pending.pop_front()?,
        })
    }

    /// Bumped each time the pending list goes from empty to non-empty.
    pub(crate) fn fills(&self) -> u64 {
        self.fills
    }

    /// Start over when the cut cannot be named. The count of fillings goes
    /// on, so no filling's number repeats, and a pending or refused request
    /// it drops is a known fault the mark must carry (integrity/fault.rs).
    pub(crate) fn reset(&mut self) {
        let fills = self.fills;
        let noted = self.noted || !self.pending.is_empty() || !self.refused.is_empty();
        *self = Self::default();
        self.fills = fills;
        self.noted = noted;
        self.require_rescan();
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    /// A pending request no live-file evidence row can carry: metadata,
    /// or a read through a snapshot. The known-fault mark records it.
    pub(crate) fn unattributed(&self) -> bool {
        self.pending.iter().any(unattributed)
    }

    /// A refusal, an unattributed fault or a dropped request arrived since
    /// `fault_saved`.
    pub(crate) fn fault_noted(&self) -> bool {
        self.noted
    }

    /// A known-fault mark at or after the current commit records them.
    pub(crate) fn fault_saved(&mut self) {
        self.noted = false;
    }

    /// Targets whose proof found no safe repair, kept until a finished
    /// scrub or a clean scan retries them.
    pub(crate) fn refused(&self) -> usize {
        self.refused.len()
    }

    /// Draining the queue or publishing a new cut cannot restore lost coverage.
    pub(crate) fn needs_rescan(&self) -> bool {
        self.rescan
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }
    /// Only a complete, clean verification of the current cut can clear uncertainty.
    pub(crate) fn scanned(&mut self) {
        if self.pending.is_empty() {
            self.reset_refusals();
            self.rescan = false;
        }
    }

    pub(crate) fn require_rescan(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.common_epoch = self.epoch;
        self.rescan = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DamageKind, ObjId,
        format::{CSUM_BLAKE3, KIND_DATA, KIND_NODE},
    };

    const PTR: BlockPtr = BlockPtr {
        addr: 1024,
        blocks: 1,
        kind: KIND_DATA,
        level: 0,
        birth: 4,
        csum_alg: CSUM_BLAKE3,
        checksum: [5; 32],
    };
    const CUT: Cut = Cut {
        pool: [1; 16],
        device: [2; 16],
        commit: 8,
        chunk_root: BlockPtr {
            addr: 256,
            kind: KIND_NODE,
            ..PTR
        },
        pool_root: BlockPtr {
            addr: 512,
            kind: KIND_NODE,
            ..PTR
        },
    };
    const FAULT: ReplicaFault = ReplicaFault {
        replica: 0,
        physical: 2048,
        what: DamageKind::Unreadable,
    };
    const FILE: FileRange = FileRange {
        volume: [3; 16],
        object: ObjId(9),
        owner: 7,
        data_generation: 2,
        offset: 0,
        length: 8192,
        snapshot: None,
    };

    #[test]
    fn a_reset_keeps_its_fillings_and_notes_what_it_drops() {
        let mut q = Queue::default();
        q.bind(CUT);
        q.reset();
        assert!(!q.fault_noted() && q.needs_rescan(), "nothing dropped");
        q.bind(CUT);
        q.observe(PTR, FAULT, Some(FILE));
        assert!(!q.fault_noted());
        let fills = q.fills();
        q.reset();
        assert_eq!((q.len(), q.fills()), (0, fills));
        assert!(q.fault_noted());
        q.fault_saved();
        q.bind(CUT);
        q.observe(PTR, FAULT, Some(FILE));
        let consumed = q.pop().unwrap();
        q.defer(consumed);
        assert_eq!((q.len(), q.refused()), (0, 1));
        q.fault_saved();
        q.reset();
        assert!(q.fault_noted(), "a refusal it drops");
    }

    #[test]
    fn only_a_consumed_or_retired_request_is_refused_until_a_retry() {
        let mut q = Queue::default();
        q.bind(CUT);
        q.observe(PTR, FAULT, Some(FILE));
        q.defer(q.front().unwrap());
        assert_eq!(q.len(), 1);
        assert!(q.refused.is_empty());
        let consumed = q.pop().unwrap();
        q.defer(consumed);
        let epoch = q.epoch();
        for _ in 0..100 {
            q.observe(PTR, FAULT, Some(FILE));
        }
        assert!(q.needs_rescan());
        assert_eq!(q.len(), 0);
        assert_eq!(q.refused.len(), 1);
        assert_eq!(q.epoch(), epoch + 100);
        assert_eq!(q.conversion_epoch(FILE.volume), q.epoch());
        assert_eq!(q.conversion_epoch([44; 16]), epoch);

        // A new fault is never silenced, even on the same allocation.
        let other = ReplicaFault {
            replica: 1,
            physical: 3072,
            ..FAULT
        };
        q.observe(PTR, other, Some(FILE));
        assert_eq!(q.len(), 1);
        assert_eq!(q.conversion_epoch([44; 16]), q.epoch());
        // A commit neither clears the record nor buys a fresh proof.
        let next = Cut {
            commit: CUT.commit + 1,
            ..CUT
        };
        q.bind(next);
        q.observe(PTR, FAULT, Some(FILE));
        assert_eq!(q.len(), 0);
        // The commit retired the proof of the other replica. It counts as
        // a refusal, including the copy a read queued on the new cut.
        q.observe(PTR, other, Some(FILE));
        q.begin(q.front().unwrap());
        let newer = Cut {
            commit: next.commit + 1,
            ..next
        };
        q.bind(newer);
        assert_eq!(q.refused.len(), 2);
        assert_eq!(q.refused[1].0.fault, other);
        q.observe(PTR, other, Some(FILE));
        assert_eq!(q.len(), 0);
        // A finished proof leaves nothing for the next cut to retire.
        q.observe(BlockPtr { birth: 9, ..PTR }, FAULT, Some(FILE));
        q.begin(q.front().unwrap());
        q.pop();
        q.bind(Cut {
            commit: newer.commit + 1,
            ..newer
        });
        assert_eq!(q.refused.len(), 2);
        // Another device starts from nothing and ignores older requests.
        q.bind(Cut {
            device: [9; 16],
            ..newer
        });
        assert!(q.refused.is_empty());
        q.defer(consumed);
        assert!(q.refused.is_empty());
        q.observe(PTR, FAULT, Some(FILE));
        assert_eq!(q.len(), 1);
        assert!(q.needs_rescan());
    }

    #[test]
    fn a_full_refusal_record_never_evicts_and_drops_new_findings_until_a_retry() {
        let site = |n: u64| BlockPtr {
            addr: PTR.addr + n,
            ..PTR
        };
        let mut q = Queue::default();
        q.bind(CUT);
        // Rotate more unrecoverable targets than the record holds.
        for n in 0..LIMIT as u64 - 1 {
            q.observe(site(n), FAULT, Some(FILE));
            let request = q.pop().unwrap();
            q.defer(request);
        }
        // Two targets are queued before the record fills. The second
        // refusal finds no room and cannot evict an earlier one.
        let last = LIMIT as u64 - 1;
        q.observe(site(last), FAULT, Some(FILE));
        q.observe(site(last + 1), FAULT, Some(FILE));
        for _ in 0..2 {
            let request = q.pop().unwrap();
            q.defer(request);
        }
        assert_eq!(q.refused.len(), LIMIT);
        assert!(q.refused.iter().all(|(f, _)| f.pointer != site(last + 1)));
        let other = q.conversion_epoch([44; 16]);
        for _ in 0..3 {
            for n in 0..LIMIT as u64 + 2 {
                q.observe(site(n), FAULT, Some(FILE));
                assert_eq!(q.len(), 0);
            }
            // Even a target never seen before stays out of the queue.
            q.observe(site(1000), FAULT, Some(FILE));
            assert_eq!(q.len(), 0);
            assert_eq!(q.refused.len(), LIMIT);
            assert!(q.needs_rescan());
            assert_eq!(q.conversion_epoch(FILE.volume), q.epoch());
            assert_eq!(q.conversion_epoch([44; 16]), other);
        }
        // Unscoped metadata cannot be tied to one volume.
        q.observe(CUT.pool_root, FAULT, None);
        assert_eq!(q.len(), 0);
        assert_eq!(q.conversion_epoch([44; 16]), q.epoch());
        // A commit keeps the record and the overflow fence.
        q.bind(Cut {
            commit: CUT.commit + 1,
            ..CUT
        });
        q.observe(site(LIMIT as u64 + 1), FAULT, Some(FILE));
        assert_eq!(q.len(), 0);
        assert_eq!(q.refused.len(), LIMIT);
        assert_eq!(q.conversion_epoch(FILE.volume), q.epoch());
        // A finished scrub gives every target one more attempt.
        q.retry_refused();
        assert!(q.refused.is_empty() && q.dropped.is_empty());
        q.observe(site(LIMIT as u64 + 1), FAULT, Some(FILE));
        assert_eq!(q.len(), 1);
        q.pop();
        q.scanned();
        assert!(!q.needs_rescan());
    }

    #[test]
    fn a_changed_reason_is_the_same_target_for_proofs_and_refusals() {
        let mismatch = ReplicaFault {
            what: DamageKind::Checksum,
            ..FAULT
        };
        let mut q = Queue::default();
        q.bind(CUT);
        q.observe(PTR, FAULT, Some(FILE));
        let started = q.front().unwrap();
        q.observe(PTR, mismatch, Some(FILE));
        let current = q.front().unwrap();
        assert_ne!(current, started);
        assert!(current.same_target(&started));
        // The request is still queued, so it was not consumed.
        q.defer(started);
        assert!(q.refused.is_empty());
        q.pop();
        q.defer(started);
        assert_eq!(q.refused.len(), 1);
        for fault in [FAULT, mismatch, FAULT] {
            q.observe(PTR, fault, Some(FILE));
            assert_eq!(q.len(), 0);
            assert_eq!(q.refused.len(), 1);
            assert_eq!(q.refused[0].0.fault, fault);
        }
        // Another replica or cut is a different target.
        let twin = ReplicaFault {
            replica: 1,
            physical: 3072,
            ..FAULT
        };
        assert!(!started.same_target(&Request {
            finding: ReplicaFinding {
                fault: twin,
                ..started.finding
            },
            ..started
        }));
        assert!(!started.same_target(&Request {
            cut: Cut {
                commit: CUT.commit + 1,
                ..CUT
            },
            ..started
        }));
    }

    #[test]
    fn disabled_until_bound_and_keeps_structural_identity() {
        let mut queue = Queue::default();
        queue.observe(PTR, FAULT, Some(FILE));
        assert_eq!(queue.len(), 0);
        queue.bind(CUT);
        queue.observe(CUT.pool_root, FAULT, None);
        queue.bind(CUT);
        assert_eq!(
            queue.pop(),
            Some(Request {
                cut: CUT,
                finding: ReplicaFinding {
                    commit: CUT.commit,
                    pointer: CUT.pool_root,
                    fault: FAULT,
                    file: None,
                },
            })
        );
        assert_eq!(queue.pop(), None);
        assert!(!queue.needs_rescan());
    }

    #[test]
    fn distinct_owners_generations_and_mappings_do_not_coalesce() {
        let mut queue = Queue::default();
        queue.bind(CUT);
        for file in [
            FILE,
            FileRange {
                volume: [4; 16],
                ..FILE
            },
            FileRange {
                object: ObjId(10),
                ..FILE
            },
            FileRange {
                data_generation: 3,
                ..FILE
            },
            FileRange {
                offset: 4096,
                ..FILE
            },
            FileRange {
                snapshot: Some(1),
                ..FILE
            },
        ] {
            queue.observe(PTR, FAULT, Some(file));
        }
        queue.observe(BlockPtr { birth: 5, ..PTR }, FAULT, Some(FILE));
        queue.observe(
            BlockPtr {
                checksum: [6; 32],
                ..PTR
            },
            FAULT,
            Some(FILE),
        );
        queue.observe(
            PTR,
            ReplicaFault {
                physical: 4096,
                ..FAULT
            },
            Some(FILE),
        );
        queue.observe(
            PTR,
            ReplicaFault {
                replica: 1,
                physical: 4096,
                ..FAULT
            },
            Some(FILE),
        );
        assert_eq!(queue.len(), 10);
    }

    #[test]
    fn full_queue_merges_repeats_in_place_and_flags_lost_work() {
        let mut queue = Queue::default();
        queue.bind(CUT);
        for n in 0..64 {
            queue.observe(
                BlockPtr {
                    addr: PTR.addr + n,
                    ..PTR
                },
                ReplicaFault {
                    physical: FAULT.physical + n,
                    ..FAULT
                },
                Some(FILE),
            );
        }
        let mismatch = ReplicaFault {
            what: DamageKind::Checksum,
            ..FAULT
        };
        queue.observe(PTR, mismatch, Some(FILE));
        assert!(!queue.needs_rescan());
        queue.observe(CUT.pool_root, FAULT, None);
        assert_eq!(queue.len(), 64);
        assert!(queue.needs_rescan());
        for n in 0..64 {
            let request = queue.pop().unwrap();
            assert_eq!(request.finding.pointer.addr, PTR.addr + n);
            if n == 0 {
                assert_eq!(request.finding.fault, mismatch);
            }
        }
        assert_eq!(queue.pop(), None);
        assert!(queue.needs_rescan());
    }

    #[test]
    fn a_reused_commit_number_cannot_rebind_pending_work() {
        for next in [
            Cut {
                pool: [7; 16],
                ..CUT
            },
            Cut {
                device: [7; 16],
                ..CUT
            },
            Cut {
                commit: CUT.commit + 1,
                ..CUT
            },
            Cut {
                pool_root: CUT.chunk_root,
                ..CUT
            },
            Cut {
                chunk_root: CUT.pool_root,
                ..CUT
            },
        ] {
            let mut queue = Queue::default();
            queue.bind(CUT);
            queue.observe(PTR, FAULT, Some(FILE));
            queue.bind(next);
            assert!(queue.needs_rescan());
            assert_eq!(queue.pop(), None);
            queue.observe(PTR, FAULT, Some(FILE));
            let fresh = queue.pop().unwrap();
            assert_eq!(fresh.cut, next);
            assert_eq!(fresh.finding.commit, next.commit);
            assert!(queue.needs_rescan());
        }
    }
}
