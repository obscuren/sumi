//! The Kura Filesystem's on-disk engine (phase 10). A host-tested library: it reads and writes
//! through the [`Disk`] trait and never reads a clock.
//!
//! - [`disk`]: the [`Disk`] trait, its errors and [`Partition`].
//! - [`sim`]: [`sim::SimDisk`], a disk that loses power, and its [`sim::Rng`].
//! - [`gpt`]: finding and writing the GUID partition table.
//! - [`format`]: the on-disk encodings (block pointers, keys, the label, commit slots, tree
//!   nodes, the item types). They are public for the `kura` tool and for diagnostics that read
//!   a pool's blocks, and are **not a stable API** (R28): they change with the format, and only
//!   [`Pool`] and the types it takes and gives are the engine's interface.
//! - `chunks`, `alloc.rs` (`allocator`), `store`: the block store: the chunk map, allocation
//!   with a freeing margin, duplicated metadata, verified reads and deferred repair.
//! - `btree`: the copy-on-write B-tree every tree of the pool is.
//! - `pool`, `volume`, `object`, `dir`, `data`: commits and the ring of kept roots, volumes,
//!   objects, directories and file data.
//!
//! This file also holds the types every layer shares.
#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        unsafe_code
    )
)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod crc32;
pub mod disk;
/// The on-disk encodings: public for the `kura` tool and diagnostics, not a stable API (R28).
pub mod format;
pub mod gpt;
pub mod sim;

// The engine: the block store (Task 3), the copy-on-write B-tree (Task 4), the pool (Task 5).
// `alloc.rs` is mounted as `allocator`: a module named `alloc` would clash with the `alloc`
// crate.
#[path = "alloc.rs"]
mod allocator;
/// The metadata blocks every changing call reserves until the next commit (pool.rs "Space").
pub use allocator::RESERVE_PER_OP;
mod btree;
mod check;
mod chunks;
mod clone;
pub use clone::{CloneBudget, CloneSession};
mod data;
mod dir;
mod identity;
mod object;
pub use identity::{history_cookie, version_cursor, version_identity};
mod owners;
mod removal;
pub use removal::PendingHome;
pub mod health;
pub mod integrity;
mod pool;
pub mod protection;
pub mod purge;
pub mod quota;
pub mod recovery;
mod repair;
pub mod scan;
pub use repair::{RepairProgress, RepairStatus, RepairSubject, RepairWorker};
mod ring;
pub mod scrub;
mod snapshot;
mod space;
mod store;
mod volume;

#[cfg(test)]
mod tests;

pub use check::{CheckReport, CheckSteps, DamagedItem, FileRange, ReplicaFinding};
pub use data::{DamagedUnit, Salvage};
pub use dir::{DirEntry, DirPage};
pub use disk::{Disk, DiskError, Partition};
pub use format::history::{Guid, Kind as SnapshotKind};
pub use format::install::{InstallRecord, TrialState};
pub use format::system::{SystemArch, SystemManifest};
pub use object::Stat;
pub use pool::{
    BlankError, BlankPlan, BlankReceipt, BlankStep, CHANGE_NODES, ChangeCount, Compatibility,
    FormatOptions, Incompatibility, Maintenance, NAMED_SYSTEM, Pool, REWIND_ACTION, REWIND_WARNING,
    RecoveryError, RecoveryPlan, RecoveryReceipt, ReinstallError, ReinstallPlan, ReinstallReceipt,
    ReinstallStep, RewindError, RewindIneligible, RewindPreview, RewindRefusal, RewindTarget,
    RewindTargets, RewindToken, Room, RootId, RootInfo, STAGED_SYSTEM_PREFIX, ServedSystem,
    StartedTrial, SystemEntry, SystemError, SystemRole, TrialChoice, TrialEffect, TrialError,
    TrialMark, TrialRefusal, Usage, VolumeChange, VolumeEffect, confirm_rewind, preview_rewind,
    read_install_record, rewind_targets, staged_system_name, staged_system_uuid,
};
pub use snapshot::timing::{
    Audit, Cadence, HealthDisposition, LiveHealth, NoticeFile, ReadOnlyWarning, Reason,
};
pub use snapshot::{
    CleanEntry, CleanPlan, Edit, HoldToken, Outcome, Removal, Retention, SavedSet, SnapshotId,
    SnapshotInfo, SnapshotReader, SnapshotRequest,
};
pub use store::ReplicaFault;
pub use volume::VolumeInfo;

/// The size of a block, the unit the pool is laid out and checksummed in.
pub const BLOCK: usize = 4096;
/// The size of a sector, the unit a disk reads and writes in (and tears at in a power cut).
pub const SECTOR: usize = 512;
/// The smallest pool: 32 MiB.
pub const MIN_POOL_BYTES: u64 = 32 << 20;
/// The largest file whose bytes live in its volume's tree (`TY_INLINE`) instead of extents.
pub const INLINE_MAX: usize = 1024;
/// The blocks of a big extent (128 KiB); the other extents are of one block.
pub const BIG: u16 = 32;
/// The largest file: 16 TiB.
pub const MAX_FILE: u64 = 1 << 44;

/// A volume's id (from 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VolId(pub u64);

/// An object's id inside a volume (`ROOT_OBJ` is 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjId(pub u64);

/// Every volume's root directory.
pub const ROOT_OBJ: ObjId = ObjId(1);

/// How a pool is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    ReadOnly,
    ReadWrite,
}

/// What an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjKind {
    File = 1,
    Dir = 2,
    Symlink = 3,
}

/// What a volume is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeKind {
    File = 1,
    Service = 2,
    Sealed = 3,
}

/// Who owns an object; `mode` keeps `0o7777`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

/// What a bad block was found to be, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damage {
    pub addr: u64,
    pub what: DamageKind,
    pub vol: Option<VolId>,
    pub obj: Option<ObjId>,
}

/// How a block is bad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageKind {
    /// Its checksum does not match.
    Checksum,
    /// Its checksum matches but its contents do not make sense.
    Decode,
    /// The tree it belongs to is shaped wrongly (too deep, keys out of order, ...).
    Tree,
    /// A physical read failed. For a whole unit, every copy failed to read
    /// (R9). The caller receives `Error::Disk` when no copy could be read.
    Unreadable,
}

/// Why an operation on an open pool failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    /// A hold, reader or unfinished ownership transfer conflicts with this operation.
    Busy,
    InvalidName,
    Invalid,
    NoSpace,
    ReadOnly,
    TooBig,
    Damaged(Damage),
    Disk(DiskError),
    /// The pool failed: a change or a commit stopped part way and may have left half of it in
    /// memory (pool.rs "Read-only, and a failed pool"). Every later call answers this; the owner
    /// reopens the pool from its disk, which holds the last commit that returned `Ok` (or the
    /// one that failed, if its slot went through). See [`Pool::is_failed`].
    Failed,
}

/// Why a pool did not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// No Kura label where one should be.
    NotKura,
    /// A feature this build does not know.
    Unsupported,
    /// No commit slot names a root that can be read.
    NoSuchRoot,
    Damaged(Damage),
    Disk(DiskError),
    /// A revision 6 pool whose slots lack pool feature bit 1: it predates the
    /// installation record (stage 6L-1, owner ruling Q10) and must be
    /// recreated. Refused in every mode; nothing reads past the ring and
    /// nothing is written. No tool upgrades or recreates it on its own.
    PredatesInstallRecord,
    /// A writable rewind to a root older than provisioning completion, which
    /// the installation record forbids (owner ruling Q13), or to a root that
    /// does not hold the record's default system as a committed sealed
    /// volume (stage 6L-2), or any writable rewind of a fresh installation
    /// that has no first administrator yet (6M-3). Nothing written.
    Ineligible,
    /// A sound pool that refuses writable admission and opens only read-only (Stage 6
    /// quarantine): its ledger is full or its generation exhausted, or the excluded ranges
    /// leave no room for the next commit. Only a `ReadWrite` open or rewind gives it, before
    /// anything is written; the same pool opens in `ReadOnly`, which never gives it.
    ReadOnly,
}

impl core::fmt::Display for OpenError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            OpenError::NotKura => f.write_str("no Kura label"),
            OpenError::Unsupported => {
                f.write_str("a KuraFS revision or feature this build does not know")
            }
            OpenError::NoSuchRoot => f.write_str("no commit slot names a readable root"),
            OpenError::Damaged(d) => write!(f, "damaged at block {}: {:?}", d.addr, d.what),
            OpenError::Disk(e) => write!(f, "disk error: {e:?}"),
            OpenError::PredatesInstallRecord => f.write_str(
                "the pool predates the installation record (KuraFS 6L-1, pool feature bit 1) \
                 and must be recreated; it is left untouched, and no tool upgrades or \
                 recreates it on its own",
            ),
            OpenError::Ineligible => f.write_str(
                "the root is older than provisioning completion, or lacks the default system \
                 volume, or the installation has no first administrator yet, and cannot be \
                 rewound to",
            ),
            OpenError::ReadOnly => f.write_str(
                "the pool's quarantine leaves no room to write (a full ledger, an exhausted \
                 generation or no space for the next commit); it opens only read-only",
            ),
        }
    }
}

/// Something the pool did by itself that its owner may want to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A bad copy of a block was rewritten from its good twin.
    Repaired { addr: u64 },
    /// The ring of kept commits was shortened to `floor` entries to make space.
    KeepShortened { floor: u32 },
    /// The space bitmaps were rebuilt from the trees: on demand every chunk's, at a read-write
    /// open the chunks whose bitmap page did not read (R25).
    SpaceRebuilt,
    /// A read-write open could not rebuild chunk `chunk`'s bitmap (its page did not read) because
    /// the walk met a block the disk could not read (`Unreadable`): what is below that block is
    /// not known, so the chunk is held fully used instead. Nothing is allocated from it and
    /// nothing freed into it (its pending extents stay pending) until a later read-write open
    /// reads its page or rebuilds it from a clean walk, or [`Pool::rebuild_space`] does (R25).
    SpaceHeld { chunk: u64 },
    /// A released extent of a service volume came due, but its zero write or the flush after it
    /// failed: it stays pending with its wipe flag (never freed unzeroed) and is tried again at
    /// the next commit or open (R26). A permanent quarantine also blocks
    /// the wipe and raises this event once per extent per mount.
    /// `addr` is its first logical block.
    WipeFailed { addr: u64 },
    /// Shortening the keep did not go through: after the writes that are durable, a root below
    /// the floor still counts, because a picked copy refused its write (the zeros, or the newest
    /// root's slot written over a stale timed copy, R37) or the flush after the writes failed.
    /// It released nothing, and the next commit tries again (R26). Roots whose slots did take
    /// their writes are gone.
    ShortenFailed,
    /// The walk that frees a removed volume's tree met a pointer it could not release (the
    /// block is pending already, not allocated, in a chunk of the wrong kind, or reached a
    /// second time), or a node that does not read as that tree's own (damaged, another tree's,
    /// or still reading `Io` after 8 commits in this open): it skipped it (a node that does not
    /// read with everything below it) and went on, so the walk ends and commits keep
    /// succeeding. If the block was the volume's it leaks, and the check reports it (R27, R33).
    /// `addr` is its first logical block.
    DeadSkipped { addr: u64 },
    /// A background transfer could not obtain one step's metadata credits.
    WorkDeferred { volume: VolId, metadata: u64 },
    /// A file's data extent `addr` (its first logical block) was let go but not released: the
    /// allocator does not hold it as allocated, not pending, in a DATA chunk. It leaks, and the
    /// check reports it; the commit goes on (R26).
    DataSkipped { addr: u64 },
    /// The disk refused (`Disk(Io)`) a commit's slot write to ring block `block`, a pool block:
    /// that copy keeps its old slot. The commit is durable once one copy of one of its slots
    /// is; when no copy took the write, it was written again under the next number, and after
    /// 4 numbers the commit failed and the pool with it (R29).
    SlotRefused { block: u64 },
    /// A `create` found an item at volume `vol`'s `next_obj` (`from`) and refused: the counter
    /// moved to `to`, one past the highest object, so the next create goes through (item 30).
    NextObjMoved { vol: u64, from: u64, to: u64 },
}
