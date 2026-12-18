//! Volatile hints for the repair worker. A request never authorizes a write.
//! Keep just one cut for all pending observations and no file contents.

use crate::{FileRange, ReplicaFault, ReplicaFinding, format::BlockPtr, health::Cut};
use alloc::{collections::VecDeque, sync::Arc};

const LIMIT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub cut: Cut,
    pub finding: ReplicaFinding,
}

#[derive(Default)]
pub(crate) struct Queue {
    cut: Option<Cut>,
    pending: VecDeque<ReplicaFinding>,
    rescan: bool,
    // A drained queue can still invalidate a suspended proof on this cut.
    epoch: u64,
    // A worker must never transfer a proof between two mounts, even if
    // both show an identical cut, pointer, request and pool identity.
    session: Option<Arc<()>>,
}

impl Queue {
    /// Only bind once the published view is known. A rewind can reuse the
    /// commit number, so compare both roots and the device identity too.
    pub(crate) fn bind(&mut self, cut: Cut) {
        if self.cut != Some(cut) && !self.pending.is_empty() {
            self.pending.clear();
            self.require_rescan();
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
        // Check for duplicates even at capacity. Keep the FIFO position and
        // the latest reason when a read error turns into a checksum failure.
        if let Some(prior) = self.pending.iter_mut().find(|f| {
            f.pointer == pointer
                && f.file == file
                && f.fault.replica == fault.replica
                && f.fault.physical == fault.physical
        }) {
            prior.fault = fault;
        } else if self.pending.len() == LIMIT {
            self.require_rescan();
        } else {
            self.pending.push_back(ReplicaFinding {
                commit: cut.commit,
                pointer,
                fault,
                file,
            });
        }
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
        Some(Request {
            cut: self.cut?,
            finding: self.pending.pop_front()?,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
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
            self.rescan = false;
        }
    }

    pub(crate) fn require_rescan(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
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
