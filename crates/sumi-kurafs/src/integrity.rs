//! Live per-file integrity evidence (stage 6, row I07). Evidence stays
//! private to this mount: it is held in memory, bounded by [`ROWS`] files
//! of at most [`SPANS`] verified ranges and [`UNITS`] findings each. A
//! diagnostic view and a projected write never share the ordinary
//! reader's observations.
//!
//! Unresolved findings outlive the mount (6I-3): a bounded maintenance
//! checkpoint saves them as format item 38, at most [`LIMIT`] rows, with
//! an overflow marker for any identity it could not save, and the next
//! open restores them. Positive coverage is never saved, so an open
//! still answers every file unknown or damaged until it is observed
//! again. Findings clear only with matching evidence: a new data
//! generation or owner keeps an incomplete marker until a whole
//! verification. They retire with their object, a purge of the object
//! or the removal of the volume.
//!
//! A read-only mount keeps findings in memory only, when its service opts
//! in (6I-10, owner ruling 2026-12-19 (b), design Q10; `read_only.rs`).
//! Nothing is queued or written, and the findings are lost at unmount.
//!
//! Nothing here is world readable. Evidence is served only to the file's
//! owner (owner ruling 2026-12-18), and the service checks that and the
//! opener's current authority on every query. Recording evidence never
//! touches the scrub record or the repair queue, and never earns scrub
//! credit (K-M1).
mod cache;
mod carry;
mod checkpoint;
mod durable;
mod evidence;
mod fault;
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) use carry::RESERVED as CARRY_RESERVED;
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) use fault::NO_ROOM as FAULT_NO_ROOM;
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) use unsaved::NO_ROOM as UNSAVED_NO_ROOM;
mod read_only;
pub(crate) use read_only::Quiet;
mod record;
mod repair;
mod retire;
mod unresolved;
mod unsaved;
mod verify;

pub(crate) use cache::Cache;
pub use cache::{MARK_BITS, ROWS};
pub use durable::LIMIT;
pub(crate) use durable::{Loss, Unsaved};
pub use evidence::{Access, FileEvidence, HINT_BYTES, HINT_COMPONENTS, RECENT};
pub(crate) use record::TY_INTEGRITY;
pub use record::{Detail, IntegrityRecord, Issue, Repair, Replicas, SPANS, State, UNITS, Verified};
pub use verify::{FILE_CHECK_UNITS, FileCheck, FileProgress};

#[cfg(test)]
mod tests;
