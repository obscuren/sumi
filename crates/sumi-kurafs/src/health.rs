//! Privileged inspection of a stopped image. Only [`diagnose`] performs a
//! scan. Querying a [`Diagnosis`] never opens the image or reads another byte.
//! The observations name one cut. They grant no authority to mutate it.
use crate::{
    BLOCK, CheckReport, DamageKind, Disk, DiskError, Error, Guid, OpenError, Pool,
    format::{BlockPtr, KIND_DATA, Label, STAGE6, Slot},
    pool::written_root,
    ring::{RECENT_SLOTS, RING_SLOTS, recent_pos, slot_block},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Healthy,
    Degraded,
    ReadOnly,
    Stopped,
    Unavailable,
}

/// A commit number can recur after rewind. Bind observations to both roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    pub pool: Guid,
    pub device: Guid,
    pub commit: u64,
    pub chunk_root: BlockPtr,
    pub pool_root: BlockPtr,
}

impl Cut {
    pub(crate) fn of<D: Disk>(pool: &Pool<D>) -> Result<Self, Error> {
        Ok(Self {
            pool: pool.uuid(),
            device: pool.selected_device()?.uuid,
            commit: pool.last_commit(),
            chunk_root: written_root(&pool.chunk_tree)?,
            pool_root: written_root(&pool.pool_tree)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Open(OpenError),
    Inspect(Error),
    MutationDenied,
}

/// Coverage of this single observation, independent of scrub history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// No usable cut could be checked.
    Unknown,
    /// The legacy walker omits historical data and bitmap replicas.
    Legacy,
    /// There were unreachable owners, failed replicas or uncertain bounds.
    Incomplete,
    /// A clean retained-tree walk of the named cut.
    Verified,
}

/// Cheap observation summary. File names and owner details stay in the
/// privileged report. This scan does not establish a last scrub time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub coverage: Coverage,
    pub cut: Option<Cut>,
    pub read_attempts: u64,
    pub failed_reads: u64,
    pub denied_mutations: u64,
    pub damaged_header: bool,
}

pub struct Diagnosis {
    status: Status,
    result: Result<CheckReport, Failure>,
}

impl Diagnosis {
    pub fn status(&self) -> Status {
        self.status
    }

    pub fn state(&self) -> State {
        self.status.state
    }

    /// True only for clean revision 6 coverage of the inspected cut.
    /// The legacy walker omits historical data and bitmap replicas.
    pub fn complete(&self) -> bool {
        self.status.coverage == Coverage::Verified
    }

    pub fn read_attempts(&self) -> u64 {
        self.status.read_attempts
    }

    pub fn denied_mutations(&self) -> u64 {
        self.status.denied_mutations
    }

    pub fn failure(&self) -> Option<Failure> {
        self.result.as_ref().err().copied()
    }

    /// For an authorized offline administrator. The report can contain
    /// private paths and may exist even when the observation is incomplete.
    pub fn report(&self) -> Option<&CheckReport> {
        self.result.as_ref().ok()
    }

    /// Consume the privileged detail without cloning its contents.
    pub fn into_report(self) -> Option<CheckReport> {
        self.result.ok()
    }
}

/// A second boundary below the read-only mount. A failed operation can
/// never reach the source as a write or flush, including during open.
struct Source<'a, D> {
    disk: &'a mut D,
    blocks: u64,
    reads: u64,
    failures: u64,
    denied: u64,
    gone: bool,
    damaged_header: bool,
}

impl<'a, D: Disk> Source<'a, D> {
    fn new(disk: &'a mut D) -> Self {
        Self {
            blocks: disk.size() / BLOCK as u64,
            disk,
            reads: 0,
            failures: 0,
            denied: 0,
            gone: false,
            damaged_header: false,
        }
    }

    // Ordinary open can tolerate a lost label or malformed ring copy.
    // Observe those same reads without selecting a slot or trying a
    // different root. Zero-filled unused positions are normal.
    fn observe_header(&mut self, off: u64, buf: &[u8]) {
        let Ok(page) = <&[u8; BLOCK]>::try_from(buf) else {
            return;
        };
        let at = off / BLOCK as u64;
        if at == 0 || at + 1 == self.blocks {
            match Label::decode(page) {
                Ok(label) => self.blocks = label.pool_blocks,
                Err(_) => self.damaged_header = true,
            }
            return;
        }
        for copy in 0..2 {
            let Some(pos) = at.checked_sub(slot_block(self.blocks, copy, 0)) else {
                continue;
            };
            if pos < RING_SLOTS as u64 && page.iter().any(|&b| b != 0) {
                self.damaged_header |= match Slot::decode(page) {
                    Ok(slot) => pos < RECENT_SLOTS as u64 && recent_pos(slot.commit) as u64 != pos,
                    Err(_) => true,
                };
            }
        }
    }
}

impl<D: Disk> Disk for Source<'_, D> {
    fn size(&self) -> u64 {
        self.disk.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        self.reads = self.reads.saturating_add(1);
        let result = self.disk.read(off, buf);
        if let Err(why) = result {
            self.gone = why == DiskError::Gone;
            self.failures = self.failures.saturating_add(1);
        } else {
            self.observe_header(off, buf);
        }
        result
    }

    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
        self.denied = self.denied.saturating_add(1);
        Err(DiskError::Io)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.denied = self.denied.saturating_add(1);
        Err(DiskError::Io)
    }
}

pub(crate) fn classify(report: &CheckReport, restricted: bool, header_fault: bool) -> State {
    if restricted
        || !STAGE6
        || report.faults_truncated
        || report.leaked != 0
        || report.doubly_used != 0
        || report.free_recorded != report.free_recomputed
        || report.next_obj_behind != 0
    {
        return State::ReadOnly;
    }
    // With no verified metadata the set of owners can be incomplete.
    // A readable twin preserves containment. A failed payload can be
    // localized only if the walker still knows the affected object.
    // The walker coalesces by (logical address, replica) in that order.
    // Two adjacent faults for one metadata address exhaust its DUP pair.
    let missing_metadata = report.replica_faults.windows(2).any(|pair| {
        matches!(pair, [a, b] if a.pointer.kind != KIND_DATA && a.pointer.addr == b.pointer.addr)
    });
    let localized = report
        .replica_faults
        .iter()
        .any(|f| f.pointer.kind == KIND_DATA)
        && report.damaged.iter().all(|d| {
            d.obj.is_some() && matches!(d.what, DamageKind::Checksum | DamageKind::Unreadable)
        });
    if missing_metadata || (!report.damaged.is_empty() && !localized) {
        return State::ReadOnly;
    }
    if header_fault || !report.is_clean() || !report.repaired.is_empty() {
        State::Degraded
    } else {
        State::Healthy
    }
}

/// Run the full offline walk, using the ordinary admission path with both
/// maintenance guards. No raw fallback, maintenance replay or repair.
pub fn diagnose(disk: &mut impl Disk) -> Diagnosis {
    let mut source = Source::new(disk);
    let mut cut = None;
    let mut restricted = true;
    let mut missing_twin = false;
    let mut quarantined = false;
    let mut result = (|| {
        let (mut pool, publication_room) =
            Pool::open_for_inspection(&mut source).map_err(Failure::Open)?;
        restricted = pool.inspection_restricted().map_err(Failure::Inspect)? || !publication_room;
        quarantined = !pool.store.chunks().ledger().exclusions.is_empty();
        // An erased slot reads like an unused one. Its surviving counting
        // twin is the evidence that this cut has lost redundancy.
        missing_twin =
            (0..RING_SLOTS).any(|pos| pool.ring.counted(0, pos) != pool.ring.counted(1, pos));
        cut = Some(Cut::of(&pool).map_err(Failure::Inspect)?);
        pool.check().map_err(Failure::Inspect)
    })();

    source.damaged_header |= missing_twin;
    if source.denied != 0 {
        result = Err(Failure::MutationDenied);
    }
    let state = if source.gone
        || source.size() == 0
        || (source.reads > 0 && source.reads == source.failures)
    {
        // A later optional read could lose the device after the walker
        // produced useful details. Never expose a current report for it.
        if result.is_ok() {
            result = Err(Failure::Inspect(Error::Disk(DiskError::Gone)));
        }
        State::Unavailable
    } else {
        match &result {
            Ok(report) => classify(
                report,
                restricted,
                source.damaged_header || source.failures != 0 || quarantined,
            ),
            Err(_) => State::Stopped,
        }
    };
    Diagnosis {
        status: Status {
            state,
            coverage: match state {
                State::Stopped | State::Unavailable => Coverage::Unknown,
                State::Healthy => Coverage::Verified,
                _ if !STAGE6 => Coverage::Legacy,
                _ => Coverage::Incomplete,
            },
            cut: if result.is_ok() { cut } else { None },
            read_attempts: source.reads,
            failed_reads: source.failures,
            denied_mutations: source.denied,
            damaged_header: source.damaged_header,
        },
        result,
    }
}

#[cfg(test)]
#[path = "tests/health.rs"]
mod tests;
