//! The pool (spec §5.1, §5.3, §5.2 items 2 and 3): format, open, commit and the ring of kept
//! roots. Invariants K1, K3 and K4 live here.
//!
//! # Layout
//!
//! In pool blocks (`n` = the pool's blocks, from the label): label A at 0, ring A at 1..=74, the
//! data region (the chunks) at 256 .. n - 256, ring B at n - 75 ..= n - 2, label B at n - 1. A
//! commit's root is a slot: its number and time, the feature flags, the roots of the chunk tree
//! and the pool tree, the SYSTEM chunks the chunk tree lives in, and the devices. Outside every
//! tree (revision 6): the maintenance guards at 75 and n - 76, the ledger pages at 76 and
//! n - 77 and the installation record at 77 and n - 78 (pool/install.rs, K-L1).
//!
//! # A commit (K3)
//!
//! Commit `N` (numbered above every root it could meet; see "Numbers"):
//! 1. Writes every dirty tree with `birth = N`: first the *volume phase* (volume.rs: the files'
//!    dirty pages written as extents or inline items (data.rs), each changed volume tree, its
//!    `TY_VOLUME` item updated, then one step of a dead volume's walk), then the bitmaps of the
//!    chunks whose allocation changed, then the chunk tree and the pool tree, again and again
//!    until neither has anything left to write (below). When the volume phase leaves the pool
//!    tree and the chunk tree clean and no bitmap was rebuilt (`metadata_due`), the rest of
//!    this step and step 2 are skipped: the volume phase wrote nothing, and the slot names the
//!    same roots as the last durable one, flushed then (R32). The release's list deletions and
//!    bitmap rewrites wait for the next commit that writes a tree; numbers still advance, timed
//!    slots rotate and release moves on. Births are not checked against a slot's commit, so a
//!    slot may name trees an earlier commit wrote; its SYSTEM chunks are the ones that chunk
//!    tree names (`slot`), whatever chunks a release gave back since.
//! 2. Flushes.
//! 3. Writes the slot to both rings at position `N % 64`, ring A first, then to both at a timed
//!    position when one is due (ring.rs). A copy the disk refuses (`Io`) keeps its old slot,
//!    which then stops counting (ring.rs, R29). When no copy lands, the same trees are written
//!    again under the next number, at most 4 numbers, and then the commit fails (`write_slot`).
//! 4. Flushes. Commit `N` (or the number it was retried under) is durable; `commit` returns
//!    the durable number (`N`, or above it after a refusal) after the steps that follow it (a
//!    shortened keep, the release: below), which never fail it or the pool (R26).
//!
//! The recorded time is `now_ns` while that is not behind the time of the newest root; behind it,
//! the newest time plus the clock's step since this session's last commit (nothing when it went
//! back, or when there is no earlier reading), so it never goes back and follows the clock's
//! steps, not its jumps (`record_time`, K4). A cut
//! before the second flush leaves the old root: every block step 1 wrote was free in every kept
//! root, and the slot positions written hold the oldest recent root and the oldest timed one,
//! never the root this commit stands on (a retry, at most 3 numbers past `N`, takes the position
//! of the root 64 below its own number). A cut after it leaves `N`.
//!
//! # Free space on disk (decision 8)
//!
//! The allocator's bits are kept on disk as bitmap pages (`TY_SPACE`, space.rs), rewritten in a
//! commit only for chunks whose bits changed since the last commit. Writing them changes the
//! allocation, and so does writing the trees; the fixpoint is cut this way:
//! - While a commit writes its own metadata (bitmaps, chunk tree, pool tree: the *metadata
//!   phase*) the allocator logs what it allocates. A bitmap page records the chunk's bits
//!   **without** those logged blocks: allocation as it stood before the metadata phase.
//! - Volume, detached and retention trees allocate with logging off. Their blocks
//!   are in the bitmaps. Every writable mount checks ownership before
//!   rewind, pending release or reuse.
//! - Open loads the bitmaps, then marks allocated every block the newest root's chunk tree and
//!   pool tree reach and the bitmap pages themselves (a walk of the two small trees), then
//!   replays the pending lists. The logged blocks still in use are exactly blocks that walk
//!   reaches, so open rebuilds the allocation the pool had when the commit was made; the tests
//!   check it equals what the kept roots reach plus what is pending.
//! - A block the metadata phase wrote and replaced again (a node of the pool tree written in one
//!   pass and changed in the next, a bitmap page rewritten on a retry) was never in a durable
//!   root and is freed at once. A replaced volume block covered by an
//!   earlier cut stays allocated in that cut's list. Other replacements
//!   go to `TY_PENDING` under `N`.
//! - The chunk tree and the pool tree are written in rounds: writing them allocates (perhaps a
//!   new chunk: a `TY_CHUNK` item) and replaces old nodes (more `TY_PENDING` items), so each
//!   round writes what the last one changed, until a round changes nothing.
//!
//! # Release (K1, K4)
//!
//! A block released in commit `N` becomes free once no kept root (a slot that counts in either
//! ring, ring.rs) has a commit below `N`. This is judged after a commit's slot is durable (it may
//! have replaced the oldest root), and at open; the freed lists' `TY_PENDING` items go in the
//! next commit that writes a tree (a list that still holds an extent, below, is written again
//! with what it holds). Empty chunks are then given back. The ring keeps the 64 newest roots
//! and timed roots reaching back at least five minutes (R11, ring.rs), so a block freed in
//! commit N waits at least 300 s after N, and the last root that has it stays kept for 64
//! commits. A ring position that could not be read at open holds back every release until a
//! commit's number falls on it (a recent position) or a commit writes it in both rings (a timed
//! one) (R12).
//!
//! **After the slot (R26).** The steps after a commit's slot is durable (a shortened keep, the
//! release and its wipes) never fail the commit or the pool, and an open never fails for them
//! (a gone disk excepted): a step that does not go through is recorded as an [`Event`] and
//! tried again at the next commit or open. A gone disk ends them; the next call meets it.
//!
//! **Wipe.** A block a service volume releases carries the wipe flag (`TY_PENDING` flags bit 0):
//! when it comes due, every copy of it is zeroed and flushed before it is made free. An extent
//! whose zero write fails, or every extent of the batch when the flush fails, stays pending
//! with its flag, never freed unzeroed: `Event::WipeFailed`, and the next release tries again.
//! (A pool opened `ReadOnly` frees it in memory unwritten; nothing reuses it there, and the
//! pending item is still on disk for the next writable open.)
//!
//! **Pressure.** Freed blocks are not reused for 64 commits, but for [`KEEP_FLOOR`] (4) when
//! the pool is nearly full, logged (spec K4). To shorten the keep, the pool zeroes every slot that
//! counts but the [`KEEP_FLOOR`] newest roots' in both rings, and every blind position (R14),
//! flushes, releases what that allows and records `Event::KeepShortened { floor: 4 }`. A blind
//! copy whose zero write fails stays blind and keeps holding release. When a root below the
//! floor still counts after the durable zeros (a slot it drops did not take them, or the flush
//! failed) the shortening releases nothing, since that slot would point at reused blocks (K1,
//! for a later `open_at`): `Event::ShortenFailed`, and the next commit shortens again; the ring
//! forgets only the copies whose zeros are durable, and after a failed flush the copies written
//! are blind. A refused recent copy stops counting within 64 commits, a refused timed one at
//! the next timed write to its position. A picked timed copy whose twin holds an older slot (a
//! stale copy a refused write left) gets the newest root's slot instead of zeros: zeros would
//! let the stale root count again, though the pool has reused its blocks (R37). It happens in
//! two places:
//!
//! - Under pending pressure (R18). A call refused for room that blocks pending release of its
//!   own kind hold raises the pressure (alloc.rs "Reservations"); the call itself is `NoSpace`
//!   with nothing changed. The next commit, once its root is durable, shortens the keep and
//!   clears the pressure: once, whether or not that freed anything of the kind (no loop). A
//!   refusal that the commit cures by itself (room held by the calls since the last commit)
//!   raises nothing. A pool that gives history for room ([`Pool::give_history_for_room`]: only
//!   the Kura export destination opts in) is pressed also by a refusal that blocks of another
//!   kind hold (their chunks hold the places it needs), and at its writer's request
//!   ([`Pool::press_keep`], the export destination before its retry); every other pool is
//!   pressed by R18 alone, as before 6K-4b.
//! - The last resort, which reservations ("Space") keep an honest disk from reaching: when a
//!   commit runs out of space anyway (an allocation finds no room at all; a commit allocates as
//!   `Freeing`), the commit shortens the keep and tries once more: the second attempt goes on
//!   from the first (what it wrote stays written; the log still holds it).
//!
//! # Space (Task 8, K7)
//!
//! Every mutating call reserves what the next commit may allocate for it, after it has checked
//! everything else it could refuse and before its first change: a call that does not fit is
//! `NoSpace` with nothing changed. The arithmetic and the margin are alloc.rs's
//! ("Reservations"). Per call, in metadata blocks (`meta`) and data blocks (`data`), with
//! `R` = `RESERVE_PER_OP` (36), `P` the pages the call newly dirties (a page dirty since the last
//! commit counts nothing; a page inside a BIG extent brings its window: 32), `B` those of them
//! that stay dirty after the call (a cut drops the pages wholly past its end, but keeps a BIG
//! window that holds it; data.rs `need`) and `E` the extents it lets go of in the commit. A
//! commit writes at most one data block per dirty page (none for a file it writes inline), and
//! each dirty page's block was reserved by the call that made it dirty, so it never writes more
//! than was reserved:
//!
//! - `create_volume`, `create`, `set_mode`, `set_owner`, `set_mtime`, `rename` to a free name:
//!   `Normal`, meta R.
//! - `write`, `set_size` to a larger size: `Normal`, meta R + ceil(max(P, B) / 15), data B.
//! - `replace_contents`: `Normal`, meta R + ceil(N / 15) + ceil(E / 100), data N, with N the
//!   pages of the new contents (all of them: data.rs "Replacing") and E = the file's extents.
//! - `unlink`: `Freeing`, meta R + ceil(E / 100), E = the file's extents (0 for a directory).
//! - `rename` over a name: `Freeing`, meta R + ceil(E / 100), E = the replaced file's extents (0
//!   for a directory).
//! - `set_size` to a smaller size: `Freeing`, meta R + ceil(P / 15) + ceil(E / 100), data B,
//!   E = the extents from the new end on and the one holding it.
//! - `remove_volume`: `Freeing`, meta R (its walk is a commit's background work).
//!
//! A `write` of nothing and a `set_size` to the same size change nothing and reserve nothing.
//! `COMMIT_RESERVE` (64) metadata blocks are reserved at all times, taken again as soon as a
//! commit's root is durable, so a commit with only background work (a dead volume's walk) has
//! room. After each release (at a commit, and at open after its rebuild's reservation) the
//! bitmap pages the next commit rewrites are reserved too, quietly as `Freeing` (R24):
//! `pages(cb)` per chunk the allocator has as changed (`reserve_freed_pages`, `freed_pages`;
//! refused, the margin carries them; R32). A commit's writes (data extents, volume trees,
//! bitmaps, pending lists, the chunk and pool trees) allocate as `Freeing`, drawing on what was
//! reserved; then it gives back what it did not use. Each `TY_PENDING` value holds 85 extents,
//! so a call reserves a block per 100; each newly dirty page becomes at most one `TY_EXTENT`
//! item and lets go of at most one extent (129 bytes), and half-full leaves hold 15 of those.
//!
//! **On `NoSpace`, commit and retry once.** That is the rule for kurafsd (and any caller): a
//! call refused for room may fit after the next commit, which gives back what the calls since
//! the last one reserved and, under pending pressure ("Pressure"), shortens the keep so the
//! pending blocks come free. If the call is refused again right after a commit, the pool is
//! full: the answer is `NoSpace` (ENOSPC) to the program. On the churn test of a nearly full
//! pool, 207 of 216 refused calls went through on that retry (tests/space.rs).
//!
//! Range splits cap the tail contribution to E at 33. A detached tree
//! owns the excess until subsequent commits advance its cursor. Each
//! commit admits a single history or range batch against the available
//! freeing margin before modifying the source. See snapshot/drain.rs.
//!
//! **Limits.** A cut inside an extent keeps the page
//! holding the new end (a BIG extent: its whole window, data.rs), so it needs data blocks: where
//! the data room is gone it is `NoSpace`, while an unlink, a rename over a name, a cut to a
//! window's edge and a cut to nothing (an inline file's too) need metadata only. Dirty data is held
//! in memory without bound: the library never commits by itself, kurafsd decides when (decision
//! 8). The tests' raw tree access (`test_put`, `test_remove`) reserves nothing.
//!
//! # Numbers
//!
//! `format` writes commit 0. A commit is numbered one above the root it stands on: at open, one
//! above the newest valid slot once a read-write rewind has dropped the newer ones, so after a
//! rewind to `r` the next commit is `r + 1`, in session and after a reopen alike, and the dropped
//! roots' numbers are used again. A commit whose slot no copy took is written again under the
//! next number (at most 4 numbers, R29), so a number may be skipped; the blocks its trees
//! replaced stay pending under the number the trees were written as (`birth`), which releases
//! them exactly when the durable number would. A retry is at most 3 numbers past the first, so
//! it never lands on the recent position of the root the commit stands on.
//!
//! # Open and rewind
//!
//! `open` reads label A and checks label B at the recorded pool end. If A is unreadable,
//! it tries B at the disk's last block. Valid labels must agree and a shorter disk is
//! `Damaged`. Both rings are read, and every counting copy contributes its format requirements
//! before any write; slots without the installation bit are `PredatesInstallRecord`. Then the
//! ledger and the installation record are read (pool/install.rs). `open` selects the highest
//! commit. `open_at` takes a given kept root (a valid slot that does not count is
//! `NoSuchRoot`); in `ReadWrite` one older than the record's provisioning boundary, or any
//! but the newest of a fresh installation (KuraFS 6M-3a, the record's fresh flag), is
//! `Ineligible`, refused before any tree is read or anything is written (the ledger and
//! the record copies are read to find the boundary and the flag); so is one that does not
//! hold the record's default system (6L-2), refused once its tree is loaded and before
//! anything is written. In `ReadWrite` the selected
//! root and all older kept roots are checked for conflicting allocations with disk repairs
//! disabled.
//! A stale timed copy that counts again after twin loss (R38) can now block writable open.
//! Once ownership and policy checks pass, a rewind first deals with every
//! copy that does not count but would once the newer slots are gone (left by a refused write):
//! a recent one is zeroed, and a timed one is kept out by writing the opened root's slot over
//! its twin, which is above that root (R40; the stale copy's sector refused once and is not
//! asked again). It drops and flushes every intermediate slot in both rings before touching
//! *any* slot of the old head, even a timed twin. Rescue verifies this boundary on disk.
//! Finally it drops the head, using the same timed rule, and flushes before reuse (R14).
//! A refusal fails the open with `Disk(Io)`. Its next commit is one above the root it opened.
//!
//! # Read-only, and a failed pool (decision 10)
//!
//! A pool opened `ReadOnly` never writes: its store repairs only what it returns, and every
//! change and `commit` is `Error::ReadOnly`. A tree change that fails with anything but
//! `TooBig`, and a commit that fails with anything at all before its slot is durable (`NoSpace`
//! after the shortened keep included), may leave half a change in memory: the pool is then
//! **failed** ([`Pool::is_failed`]), and every later call but `into_disk`, `is_failed`,
//! `kept_roots`, `last_commit`, `usage`, `dirty_blocks` and `take_events` is `Error::Failed`
//! (R26).
//! (`ReadOnly`, and `Invalid` for a call refused before it touched anything, leave the pool as
//! it was.) The volume, object and directory calls check everything they can refuse before
//! their first change, so a refusal leaves the pool as it was; any error after that first
//! change fails the pool (`settled`). A failed pool's disk holds the last commit that returned
//! `Ok`, or the one that failed if its slot went through: the owner reopens it.

mod compat;
mod install;
mod recovery;
mod replacement;
mod rewind;
mod system;
mod trial;
pub use compat::{Compatibility, Incompatibility};
pub use install::read_install_record;
pub use recovery::{
    BlankError, BlankPlan, BlankReceipt, BlankStep, RecoveryError, RecoveryPlan, RecoveryReceipt,
    ReinstallError, ReinstallPlan, ReinstallReceipt, ReinstallStep,
};
pub(crate) use replacement::Charge;
pub use rewind::{
    CHANGE_NODES, ChangeCount, Maintenance, REWIND_ACTION, REWIND_WARNING, RewindError,
    RewindIneligible, RewindPreview, RewindTarget, RewindTargets, RewindToken, RootId, TrialEffect,
    VolumeChange, VolumeEffect, confirm_rewind, preview_rewind, rewind_targets,
};
pub use system::{
    NAMED_SYSTEM, RewindRefusal, STAGED_SYSTEM_PREFIX, ServedSystem, StartedTrial, SystemError,
    SystemRole, staged_system_name, staged_system_uuid,
};
pub use trial::{SystemEntry, TrialChoice, TrialError, TrialMark, TrialRefusal};

use crate::allocator::{Need, Purpose};
use crate::btree::{NodeCache, NodeRef, Tree};
use crate::chunks::{CHUNK_MAX, CHUNK_MIN, Chunk, ChunkKind, ChunkMap, DATA_START, DATA_TAIL};
use crate::data::Dirt;
use crate::format::history::{
    CLONE_RO, SNAPSHOT_RO, TY_HOLD, TY_RANGE, TY_REMOVAL, TY_SET, TY_STAGE, WORK_RO, clear_fence,
    fence_blocks,
};
use crate::format::{
    BlockPtr, BootstrapChunk, CHUNK_SYSTEM, CHUNK_TREE, DeviceEntry, FORMAT_VERSION, KIND_BITMAP,
    Key, Label, Node, POOL_TREE, Slot, TY_CHUNK, TY_DEAD_VOLUME, TY_DEVICE, TY_PENDING,
    TY_SNAPSHOT, TY_SPACE, TY_VOLUME, TY_VOLUME_NAME,
};
use crate::format::{
    STAGE6,
    install::{INSTALL_INCOMPAT, InstallRecord, Place},
    ledger::{Device, Ledger},
};
use crate::ring::{
    COPIES, Held, KEEP_FLOOR, RECENT_SLOTS, RING_ATTEMPTS, RING_SLOTS, Ring, read_ring, recent_pos,
    slot_block,
};
use crate::space::{
    DEVICE_ID, PENDING_PER_ITEM, PENDING_WIPE, bitmap_bytes, chunk_key, decode_chunk,
    decode_pending, decode_ptr, device_key, device_value_ok, encode_chunk, encode_device,
    encode_pending, encode_ptr, page, pages, pending_key, space_key,
};
use crate::store::Store;
use crate::volume::Volumes;
use crate::{
    BLOCK, Damage, DamageKind, Disk, DiskError, Error, Event, MIN_POOL_BYTES, Mode, OpenError,
};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

/// Active sets and resumable work are writable. B's inspection-only
/// fixtures remain fenced, including the experimental clone counts.
pub(crate) const KNOWN_RO_COMPAT: u64 = SNAPSHOT_RO
    | WORK_RO
    | CLONE_RO
    | crate::format::history::POLICY_RO
    | crate::format::history::TIME_RO
    | crate::snapshot::spans::PURGE_RO
    | crate::recovery::RECOVERY_RO;
/// Revision 6 requires bit 0 on every slot. No earlier revision understands it.
/// Bit 1 (stage 6L-1) says the pool keeps an installation record; a pool
/// without it predates the record and is refused in every mode.
pub(crate) const REQUIRED_INCOMPAT: u64 = if STAGE6 { 1 | INSTALL_INCOMPAT } else { 0 };
pub(crate) const KNOWN_INCOMPAT: u64 = REQUIRED_INCOMPAT;

/// The slots would be supported if every counting copy carried the
/// installation bit, and none does: a revision 6 pool from before 6L-1.
fn predates_install(union: u64, intersection: u64) -> bool {
    STAGE6
        && union & INSTALL_INCOMPAT == 0
        && supports_incompat(union | INSTALL_INCOMPAT, intersection | INSTALL_INCOMPAT)
}

/// All declared features must be known and every counting copy must
/// declare every feature required by the label revision.
pub(crate) fn supports_incompat(union: u64, intersection: u64) -> bool {
    features_match(union, intersection, KNOWN_INCOMPAT, REQUIRED_INCOMPAT)
}

pub(crate) fn features_match(union: u64, intersection: u64, known: u64, required: u64) -> bool {
    union & !known == 0 && intersection & required == required
}

/// Check both pages against the independently validated device identity.
/// A matching pair is usable only while retirement can still advance.
pub(crate) fn read_ledger(
    disk: &mut impl Disk,
    label: &Label,
    entry: DeviceEntry,
    mode: Mode,
) -> Result<Ledger, Error> {
    if entry.id != DEVICE_ID || entry.blocks != label.pool_blocks {
        return Err(damaged(0, DamageKind::Decode));
    }
    let device = Device {
        pool: label.pool_uuid,
        device: entry.uuid,
        blocks: entry.blocks,
    };
    let [a, b] = device.pages().map_err(|why| damaged(0, why))?;
    let mut read = |at| {
        let mut bytes = [0; BLOCK];
        disk.read(at * BLOCK as u64, &mut bytes)
            .map_err(Error::Disk)?;
        Ok::<_, Error>(bytes)
    };
    let ledger =
        Ledger::decode_pair(device, &read(a)?, &read(b)?).map_err(|why| damaged(a, why))?;
    if mode == Mode::ReadWrite && ledger.exhausted() {
        return Err(Error::ReadOnly);
    }
    Ok(ledger)
}

/// Every read-only survey compares the entire ring. Recovery also runs
/// the normal pre-write checks, then returns a *read-only* view without
/// any open-time repair, release, or slot changes. Only the consumed
/// recovery plan may perform the specific authorized publication.
enum Admission<'a> {
    Ordinary(Mode),
    Survey(&'a rewind::Ring),
    Recovery(&'a rewind::Ring),
}

/// A `TY_PENDING` item as open reads it: the commit it was freed in, its sequence number, its
/// extents `(addr, blocks, flags)`.
type PendingList = (u64, u64, Vec<(u64, u16, u16)>);

/// The most rounds of chunk-tree and pool-tree writes one commit takes; it needs two or three.
const SETTLE_ROUNDS: usize = 32;

/// The item type the tests put in the pool tree (decision 11). Never written by the library.
#[cfg(test)]
pub(crate) const TY_TEST: u8 = 200;

/// What `format` needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    pub pool_uuid: [u8; 16],
    pub device_uuid: [u8; 16],
    /// The installation identity the record starts with (nonzero; stage
    /// 6L-1). Fresh entropy, like the other two.
    pub install_uuid: [u8; 16],
    /// The time commit 0 records.
    pub now_ns: u64,
}

/// A kept root: a commit a slot that counts holds (R29), and the time it recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootInfo {
    pub commit: u64,
    pub time_ns: u64,
}

/// The pool's space, in blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// The pool's size, from its label.
    pub pool_blocks: u64,
    /// Free blocks (pending ones count as used): unallocated blocks in chunks plus the data
    /// region's blocks no chunk uses.
    pub free_blocks: u64,
    /// Free blocks only freeing operations may take.
    pub margin_blocks: u64,
    /// Blocks released but still kept for older roots.
    pub pending_blocks: u64,
}

/// What a `Normal` call could still take of a volume's file data and of the pool's metadata,
/// in logical blocks ([`Pool::room`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// File data of the volume's kind (SINGLE or DUP): what one more call could write.
    pub data: u64,
    /// Metadata.
    pub meta: u64,
}

mod journal;
mod projection;
mod scrub_pin;
pub(crate) use journal::Slots;

/// A volatile hold for one online check. Validate against the same
/// writer before every step, including the step that accepts the result.
pub(crate) struct ScrubPin(alloc::sync::Arc<scrub_pin::Cut>);

/// An open pool.
pub struct Pool<D: Disk> {
    pub(crate) policy: crate::quota::State,
    pub(crate) store: Store<D>,
    pub(crate) cache: NodeCache,
    pub(crate) chunk_tree: Tree,
    pub(crate) pool_tree: Tree,
    /// The volumes, live and dead (volume.rs).
    pub(crate) vols: Volumes,
    pub(crate) history: crate::snapshot::History,
    pub(crate) label: Label,
    mode: Mode,
    scrub: alloc::sync::Weak<scrub_pin::Cut>,
    saved_slots: Slots,
    /// What the rings hold on disk.
    pub(crate) ring: Ring,
    /// The newest durable root: what the trees were read from or last committed as.
    pub(crate) last: u64,
    /// The slot of `last` as written (from `write_slot`, or encoded at open), and what the ring
    /// records for it: a shortening writes it over a stale timed copy's twin (R37). The slot
    /// names no position or copy, so the same bytes serve anywhere in the ring.
    last_slot: Option<(Held, Box<[u8; BLOCK]>)>,
    /// The time to record at least: no commit records an earlier one than a root it has seen.
    time: u64,
    /// The caller's `now_ns` at this session's last durable commit; `None` after an open.
    clock: Option<u64>,
    /// The lowest number the next commit may take.
    next: u64,
    compat: u64,
    pub(crate) ro_compat: u64,
    devices: Vec<DeviceEntry>,
    /// The chunk tree's `TY_CHUNK` items, as the (in-memory) chunk tree holds them.
    chunk_items: BTreeMap<u64, Chunk>,
    /// The pool tree's `TY_PENDING` items: commit freed in -> their sequence numbers.
    pend_items: BTreeMap<u64, Vec<u64>>,
    /// Pending lists made free whose items the next commit deletes.
    freed_lists: BTreeSet<u64>,
    /// Extents released in the commit being written (pending under its number), with their
    /// `TY_PENDING` flags.
    pend_new: Vec<(u64, u16, u16)>,
    /// How many of `pend_new` the pool tree's items hold.
    pend_synced: usize,
    /// Chunks whose bitmap the commit being written writes (or deletes).
    dirty_chunks: BTreeSet<u64>,
    pub(crate) failed: bool,
    /// The last keep shortening did not reach the disk: the next commit tries again (R26).
    shorten_due: bool,
    /// The bitmaps were rebuilt since the last commit (check.rs), with the metadata blocks
    /// reserved for the next commit's writes of them: not a change the check refuses to look
    /// past.
    pub(crate) space_rebuilt: Option<u64>,
    /// The metadata blocks reserved after the last release for the bitmap pages the next commit
    /// rewrites (`reserve_freed_pages`, R32); 0 when that reservation was refused.
    pub(crate) freed_pages: u64,
    /// Read-only: the chunks whose bitmap did not read at open. They hold only what open marks,
    /// so the check leaves them out of its comparison (R20). Empty read-write (rebuilt, or held
    /// fully used: R25).
    pub(crate) unread_bitmaps: BTreeSet<u64>,
    /// The installation record as both copies hold it (pool/install.rs);
    /// `None` only on a revision 5 fixture.
    install: Option<InstallRecord>,
    /// Tests: commits that met `NoSpace` and took the last resort ("Pressure").
    #[cfg(test)]
    fallbacks: u64,
    pub(crate) events: Vec<Event>,
}

pub(crate) fn damaged(addr: u64, what: DamageKind) -> Error {
    Error::Damaged(Damage {
        addr,
        what,
        vol: None,
        obj: None,
    })
}

fn open_damaged(addr: u64) -> OpenError {
    OpenError::Damaged(Damage {
        addr,
        what: DamageKind::Decode,
        vol: None,
        obj: None,
    })
}

/// [`open_err`] for a step of a writable open that refuses with `ReadOnly` only because the
/// quarantine ledger stops writable admission ([`read_ledger`]): the pool is sound and opens
/// read-only, so the refusal says so instead of reporting damage.
fn admission_err(e: Error) -> OpenError {
    match e {
        Error::ReadOnly => OpenError::ReadOnly,
        e => open_err(e),
    }
}

/// An error met while opening, as the open's error.
fn open_err(e: Error) -> OpenError {
    match e {
        Error::Damaged(d) => OpenError::Damaged(d),
        Error::Disk(d) => OpenError::Disk(d),
        _ => open_damaged(0),
    }
}

/// `chunk_blocks = clamp(prev_power_of_two(data_region_blocks / 64), 256, 262 144)`.
fn chunk_blocks_for(region: u64) -> u64 {
    let x = region / 64;
    let p = if x == 0 {
        0
    } else {
        1u64 << (63 - x.leading_zeros())
    };
    p.clamp(CHUNK_MIN, CHUNK_MAX)
}

/// A tree's root pointer once it is written.
pub(crate) fn written_root(tree: &Tree) -> Result<BlockPtr, Error> {
    match tree.root {
        NodeRef::Disk(p) => Ok(p),
        NodeRef::Dirty(_) => Err(Error::Invalid),
    }
}

/// [`Tree::walk`] that stops at the first damaged node, with its damage: the node is read
/// again to tell a bad checksum or a disk error from a node that does not decode.
fn walk_strict<D: Disk>(
    tree: &mut Tree,
    cache: &mut NodeCache,
    store: &mut Store<D>,
    f: &mut dyn FnMut(&BlockPtr, &Node) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut bad: Option<BlockPtr> = None;
    let walked = tree.walk(cache, store, &mut |ptr, node| match node {
        Some(node) => f(ptr, node),
        None => {
            bad = Some(*ptr);
            Err(Error::Invalid)
        }
    });
    let Some(ptr) = bad else {
        return walked;
    };
    Err(match store.read(&ptr) {
        Err(e) => e,
        Ok(bytes) => {
            let what = match <&[u8; BLOCK]>::try_from(bytes.as_slice()) {
                Ok(b) => Node::decode(b, tree.id).err().unwrap_or(DamageKind::Tree),
                Err(_) => DamageKind::Decode,
            };
            damaged(ptr.addr, what)
        }
    })
}

/// A missing or unreadable label can be recovered from its twin. Two
/// checksum-valid labels must agree before the pool can be opened.
pub(crate) fn read_label<D: Disk>(disk: &mut D) -> Result<Label, OpenError> {
    let blocks = disk.size() / BLOCK as u64;
    if blocks == 0 {
        return Err(OpenError::NotKura);
    }
    let mut read = |at: u64| -> Result<Option<Label>, OpenError> {
        let mut buf = [0u8; BLOCK];
        match disk.read(at * BLOCK as u64, &mut buf) {
            Ok(()) => {}
            Err(DiskError::Io) => return Ok(None),
            Err(e) => return Err(OpenError::Disk(e)),
        }
        let Ok(label) = Label::decode(&buf) else {
            return Ok(None);
        };
        if label.version != FORMAT_VERSION {
            return Err(OpenError::Unsupported);
        }
        if STAGE6 && label.encode() != buf {
            return Err(open_damaged(at));
        }
        Ok(Some(label))
    };
    let Some(primary) = read(0)? else {
        return read(blocks - 1)?.ok_or(OpenError::NotKura);
    };
    // A partition may have grown. Never follow an unchecked size off the device.
    if primary.pool_blocks == 0 || primary.pool_blocks > blocks {
        return Err(open_damaged(0));
    }
    let last = primary.pool_blocks - 1;
    if let Some(other) = read(last)?
        && primary != other
    {
        return Err(open_damaged(last));
    }
    Ok(primary)
}

/// Recheck the label, geometry and both maintenance guards before selecting slots.
pub(crate) fn checked_header(disk: &mut impl Disk) -> Result<Label, OpenError> {
    let label = read_label(disk)?;
    let n = label.pool_blocks;
    let bytes = n.checked_mul(BLOCK as u64).ok_or(open_damaged(0))?;
    if bytes < MIN_POOL_BYTES || disk.size() < bytes {
        return Err(open_damaged(0));
    }
    // Fail closed on a torn, foreign or non-clear maintenance record.
    // No root selection, repair, release or rewind may precede this check.
    for block in fence_blocks(n) {
        let mut fence = [0; BLOCK];
        disk.read(block * BLOCK as u64, &mut fence)
            .map_err(OpenError::Disk)?;
        if fence != clear_fence(label.pool_uuid, block) {
            return Err(open_damaged(block));
        }
    }
    Ok(label)
}

impl<D: Disk> Pool<D> {
    /// Makes a new, empty pool on `disk`, which is the pool's own range (a `Partition`): its
    /// size, a multiple of `BLOCK` of at least `MIN_POOL_BYTES`, else `Invalid`. Writes commit 0
    /// at `opts.now_ns`, then the labels.
    pub fn format(disk: D, opts: &FormatOptions) -> Result<Pool<D>, Error> {
        Self::format_with(disk, opts, false)
    }

    /// [`Pool::format`], with the installation record marked fresh: an
    /// explicitly initialized fresh installation, waiting for its first
    /// administrator (6M-3; recovery spec "First boot"). This is the only
    /// way the record's `fresh` flag is ever set; [`Pool::mark_provisioned`]
    /// clears it. `Invalid` on a build without the record (revision 5).
    pub fn format_fresh_install(disk: D, opts: &FormatOptions) -> Result<Pool<D>, Error> {
        if !STAGE6 {
            return Err(Error::Invalid);
        }
        Self::format_with(disk, opts, true)
    }

    fn format_with(disk: D, opts: &FormatOptions, fresh: bool) -> Result<Pool<D>, Error> {
        let size = disk.size();
        if size < MIN_POOL_BYTES
            || !size.is_multiple_of(BLOCK as u64)
            || (STAGE6 && opts.install_uuid == [0; 16])
        {
            return Err(Error::Invalid);
        }
        let n = size / BLOCK as u64;
        let region = n
            .checked_sub(DATA_START + DATA_TAIL)
            .ok_or(Error::Invalid)?;
        let chunk_blocks = chunk_blocks_for(region);
        let record = if fresh {
            InstallRecord::initial_fresh(opts.install_uuid)
        } else {
            InstallRecord::initial(opts.install_uuid)
        };
        let mut store = Store::new(disk, ChunkMap::for_pool(n, chunk_blocks)?)?;
        let label = Label {
            version: FORMAT_VERSION,
            pool_uuid: opts.pool_uuid,
            pool_blocks: n,
            chunk_blocks,
            created_ns: opts.now_ns,
        };
        // What an earlier pool left goes first: its labels and both rings.
        let zero = [0u8; BLOCK];
        store.write_block(0, &zero)?;
        store.write_block(n - 1, &zero)?;
        for block in fence_blocks(n) {
            store.write_block(block, &clear_fence(label.pool_uuid, block))?;
        }
        if STAGE6 {
            let device = Device {
                pool: opts.pool_uuid,
                device: opts.device_uuid,
                blocks: n,
            };
            let ledger = Ledger {
                generation: 1,
                exclusions: Vec::new(),
            };
            for at in device.pages().map_err(|_| Error::Invalid)? {
                let bytes = ledger.encode(device, at).map_err(|_| Error::Invalid)?;
                store.write_block(at, &bytes)?;
            }
            let place = Place {
                pool: opts.pool_uuid,
                blocks: n,
            };
            for at in place.copies().map_err(|_| Error::Invalid)? {
                let bytes = record.encode(place, at).map_err(|_| Error::Invalid)?;
                store.write_block(at, &bytes)?;
            }
        }
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                store.write_block(slot_block(n, copy, pos), &zero)?;
            }
        }
        store.flush()?;
        let mut cache = NodeCache::new();
        let chunk_tree = Tree::new_empty(CHUNK_TREE, &mut cache);
        let pool_tree = Tree::new_empty(POOL_TREE, &mut cache);
        let device = DeviceEntry {
            id: DEVICE_ID,
            uuid: opts.device_uuid,
            blocks: n,
        };
        let mut pool = Pool {
            policy: Default::default(),
            scrub: Default::default(),
            saved_slots: Default::default(),
            store,
            cache,
            chunk_tree,
            pool_tree,
            vols: Volumes::default(),
            history: crate::snapshot::History::default(),
            label,
            mode: Mode::ReadWrite,
            ring: Ring::new(),
            last: 0,
            last_slot: None,
            time: opts.now_ns,
            clock: Some(opts.now_ns),
            next: 0,
            compat: 0,
            ro_compat: 0,
            devices: alloc::vec![device],
            chunk_items: BTreeMap::new(),
            pend_items: BTreeMap::new(),
            freed_lists: BTreeSet::new(),
            pend_new: Vec::new(),
            pend_synced: 0,
            dirty_chunks: BTreeSet::new(),
            failed: false,
            shorten_due: false,
            space_rebuilt: None,
            freed_pages: 0,
            unread_bitmaps: BTreeSet::new(),
            install: STAGE6.then_some(record),
            #[cfg(test)]
            fallbacks: 0,
            events: Vec::new(),
        };
        pool.chunk_tree.insert(
            &mut pool.cache,
            &mut pool.store,
            device_key(DEVICE_ID),
            &encode_device(&device),
        )?;
        pool.install_policy()?;
        pool.commit_as(0, opts.now_ns)?;
        // The labels last: a disk cut before them holds no pool.
        let bytes = label.encode();
        pool.store.write_block(0, &bytes)?;
        pool.store.write_block(n - 1, &bytes)?;
        pool.store.flush()?;
        Ok(pool)
    }

    /// Opens the pool on `disk` at its newest root.
    pub fn open(disk: D, mode: Mode) -> Result<Pool<D>, OpenError> {
        Self::open_inner(disk, None, Admission::Ordinary(mode)).map(|(pool, _)| pool)
    }

    /// Opens the pool on `disk` at kept root `commit` (`NoSuchRoot` if no slot that counts holds
    /// it).
    /// In `ReadWrite` this is a rewind: the newer roots are dropped from the disk first.
    pub fn open_at(disk: D, commit: u64, mode: Mode) -> Result<Pool<D>, OpenError> {
        Self::open_inner(disk, Some(commit), Admission::Ordinary(mode)).map(|(pool, _)| pool)
    }

    /// Return the same publication-space decision used for admission,
    /// before the inspection view releases due extents in memory.
    pub(crate) fn open_for_inspection(disk: D) -> Result<(Pool<D>, bool), OpenError> {
        Self::open_inner(disk, None, Admission::Ordinary(Mode::ReadOnly))
    }

    fn open_inner(
        mut disk: D,
        at: Option<u64>,
        admission: Admission<'_>,
    ) -> Result<(Pool<D>, bool), OpenError> {
        let recovery = matches!(admission, Admission::Recovery(_));
        let (mode, survey) = match admission {
            Admission::Ordinary(mode) => (mode, None),
            Admission::Survey(ring) => (Mode::ReadOnly, Some(ring)),
            Admission::Recovery(ring) => (Mode::ReadWrite, Some(ring)),
        };
        let label = checked_header(&mut disk)?;
        let n = label.pool_blocks;
        let mut map = ChunkMap::for_pool(n, label.chunk_blocks).map_err(|_| open_damaged(0))?;
        let found = read_ring(&mut disk, n).map_err(OpenError::Disk)?;
        // An older target can briefly appear as newest on another
        // medium. Eligibility depends on that distinction. Compare
        // this exact read before using it, even if a later read would
        // see the original again. Invalidate the whole survey on change.
        if survey.is_some_and(|expected| !expected.matches(&found)) {
            return Err(OpenError::NoSuchRoot);
        }
        let newest = found.ring.newest().ok_or(OpenError::NoSuchRoot)?;
        let chosen = at.unwrap_or(newest.commit);
        let slot = found
            .slots
            .get(&chosen)
            .ok_or(OpenError::NoSuchRoot)?
            .clone();
        // A writable rewind can erase newer roots. Check every retained
        // copy before loading trees, repairing blocks or dropping slots.
        if predates_install(found.incompat, found.common_incompat) {
            return Err(OpenError::PredatesInstallRecord);
        }
        if !supports_incompat(found.incompat, found.common_incompat)
            || (mode == Mode::ReadWrite && found.ro_compat & !KNOWN_RO_COMPAT != 0)
        {
            return Err(OpenError::Unsupported);
        }
        let mut install = None;
        if STAGE6 {
            if found.conflicting_roots {
                return Err(open_damaged(0));
            }
            let device = found.common_device.ok_or(open_damaged(0))?;
            map.set_ledger(read_ledger(&mut disk, &label, device, mode).map_err(admission_err)?);
            let selected = install::read_install(&mut disk, &label)?;
            // In rescue a repair is not part of the confirmed action.
            if recovery && selected.stale != [false; 2] {
                return Err(OpenError::ReadOnly);
            }
            // A boundary past every root contradicts the ring: fail closed.
            if let Some(boundary) = selected.record.provisioned
                && boundary > newest.commit
            {
                let [first, _] = Place {
                    pool: label.pool_uuid,
                    blocks: n,
                }
                .copies()
                .map_err(|_| open_damaged(0))?;
                return Err(open_damaged(first));
            }
            install = Some(selected);
        }
        // Q13: a writable rewind never selects a root older than provisioning
        // completion. Refused before any tree is read or anything written.
        if mode == Mode::ReadWrite
            && let Some(boundary) = install.and_then(|s| s.record.provisioned)
            && chosen < boundary
        {
            return Err(OpenError::Ineligible);
        }
        // 6M-3: a fresh installation (no first administrator yet) is never
        // rewound: a rewind could drop an administrator's record saved before
        // its provisioning was marked, and offer creation a second time.
        if mode == Mode::ReadWrite
            && install.is_some_and(|s| s.record.fresh)
            && chosen != newest.commit
        {
            return Err(OpenError::Ineligible);
        }
        let mut store = Store::new(disk, map).map_err(|_| open_damaged(0))?;
        store.integrity.reopen();
        // Even a metadata read can repair a bad copy. Keep the disk read-only
        // until the selected view has passed ownership and policy checks.
        store.set_read_only(true);
        let kept = found.ring.kept();
        let time = kept.iter().map(|h| h.time_ns).max().unwrap_or(slot.time_ns);
        let mut pool = Pool {
            policy: Default::default(),
            scrub: Default::default(),
            saved_slots: Default::default(),
            store,
            cache: NodeCache::new(),
            chunk_tree: Tree::open(CHUNK_TREE, slot.chunk_root),
            pool_tree: Tree::open(POOL_TREE, slot.pool_root),
            vols: Volumes::default(),
            history: crate::snapshot::History::default(),
            label,
            mode,
            ring: found.ring,
            last: chosen,
            last_slot: slot.encode().ok().map(|bytes| {
                let held = Held {
                    commit: slot.commit,
                    time_ns: slot.time_ns,
                };
                (held, Box::new(bytes))
            }),
            time,
            clock: None,
            // Set below, once the rewind has dropped the newer roots.
            next: 0,
            compat: slot.compat,
            ro_compat: slot.ro_compat,
            devices: slot.devices.clone(),
            chunk_items: BTreeMap::new(),
            pend_items: BTreeMap::new(),
            freed_lists: BTreeSet::new(),
            pend_new: Vec::new(),
            pend_synced: 0,
            dirty_chunks: BTreeSet::new(),
            failed: false,
            shorten_due: false,
            space_rebuilt: None,
            freed_pages: 0,
            unread_bitmaps: BTreeSet::new(),
            install: install.map(|s| s.record),
            #[cfg(test)]
            fallbacks: 0,
            events: Vec::new(),
        };
        let unreadable = pool.load(&slot).map_err(open_err)?;
        // 6L-2: a writable rewind keeps the record's default system, or is
        // refused before anything is written (pool/system.rs).
        let rewind = mode == Mode::ReadWrite && chosen < newest.commit;
        if rewind && !pool.rewind_keeps_default() {
            return Err(OpenError::Ineligible);
        }
        if slot.ro_compat & CLONE_RO != 0 {
            pool.store.space_mut().shared_floor();
        }
        let mut rebuilt = None;
        let publication_room = pool.store.space().publication_room();
        if mode == Mode::ReadWrite {
            // Sound but full: a read-only open of the same pool still works.
            if !publication_room {
                return Err(OpenError::ReadOnly);
            }
            rebuilt = pool
                .validate_ownership_before_write(&found.slots, &unreadable)
                .map_err(open_err)?;
        }
        pool.install_policy().map_err(open_err)?;
        if mode == Mode::ReadWrite {
            pool.confirm_ledger(mode).map_err(open_err)?;
        }
        if recovery {
            // Do not leak a normal writer to the caller. There is no
            // tree transaction here and no opportunity to persist a
            // bitmap rebuild. Invalidate this whole view after use.
            if rebuilt.is_some() {
                return Err(OpenError::ReadOnly);
            }
            pool.mode = Mode::ReadOnly;
            return Ok((pool, publication_room));
        }
        pool.store.set_read_only(mode == Mode::ReadOnly);
        if mode == Mode::ReadWrite
            && let Some(selected) = install
        {
            pool.repair_install(selected.stale).map_err(open_err)?;
        }
        if rewind {
            // The record first: a cut before the slots go leaves the newest
            // root with the trial disarmed, never the old root armed.
            pool.reconcile_rewind().map_err(open_err)?;
            pool.drop_newer(chosen, None).map_err(open_err)?;
        }
        // One above the newest valid slot: after a read-write rewind to `r`, `r + 1` ("Numbers").
        pool.next = pool
            .ring
            .newest()
            .map_or(chosen, |h| h.commit)
            .saturating_add(1);
        if mode == Mode::ReadOnly {
            pool.unread_bitmaps = unreadable.into_iter().collect();
        } else if !STAGE6 && !unreadable.is_empty() {
            let chunks = unreadable.into_iter().collect();
            rebuilt = pool.rebuild_at_open(&chunks).map_err(open_err)?;
        }
        pool.release_kept().map_err(open_err)?;
        // The next commit's bitmap writes are reserved once the release has made what room it
        // makes (R32): the rebuilt chunks', then those of every chunk changed.
        pool.reserve_rebuilt(rebuilt);
        pool.reserve_freed_pages();
        let floor = pool.shortened_floor();
        pool.store.space_mut().settle(floor);
        pool.store.integrity.restore(&pool.history.records);
        pool.bind_repairs(true);
        Ok((pool, publication_room))
    }

    /// Rebuilds the chunk map and the allocation from the root `slot` names (module header).
    /// Returns the chunks whose bitmap did not read (`Damaged`, or the disk's `Io`: R9): they
    /// hold only what this walk marks, the pending extents included (check.rs "Free space is
    /// a cache").
    fn load(&mut self, slot: &Slot) -> Result<Vec<u64>, Error> {
        let bad = |addr| damaged(addr, DamageKind::Decode);
        for b in &slot.bootstrap {
            let kind = ChunkKind::from_u8(b.kind).filter(|&k| k == ChunkKind::System);
            let Some(kind) = kind else {
                return Err(bad(0));
            };
            let chunk = Chunk {
                index: b.index,
                kind,
                profile: b.profile,
                stripes: b.stripes,
            };
            self.store
                .space_mut()
                .add_chunk(chunk)
                .map_err(|w| damaged(0, w))?;
        }
        // The chunk tree, read through the bootstrap chunks.
        let mut reached: Vec<BlockPtr> = Vec::new();
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut matched_device = false;
        walk_strict(
            &mut self.chunk_tree,
            &mut self.cache,
            &mut self.store,
            &mut |ptr, node| {
                reached.push(*ptr);
                if let Node::Leaf { items, .. } = node {
                    for (k, v) in items {
                        match k.ty {
                            TY_CHUNK if k.off == 0 => chunks
                                .push(decode_chunk(k.obj, v).map_err(|w| damaged(ptr.addr, w))?),
                            TY_DEVICE if k.off == 0 && device_value_ok(v) => {
                                if STAGE6 {
                                    let [device] = slot.devices.as_slice() else {
                                        return Err(bad(ptr.addr));
                                    };
                                    if matched_device
                                        || *k != device_key(DEVICE_ID)
                                        || v.as_slice() != encode_device(device)
                                    {
                                        return Err(bad(ptr.addr));
                                    }
                                    matched_device = true;
                                }
                            }
                            _ => return Err(bad(ptr.addr)),
                        }
                    }
                }
                Ok(())
            },
        )?;
        let root = slot.chunk_root.addr;
        if STAGE6 && !matched_device {
            return Err(bad(root));
        }
        for c in &chunks {
            if c.kind == ChunkKind::System {
                if self.store.chunks().get(c.index) != Some(c) {
                    return Err(bad(root));
                }
            } else {
                self.store
                    .space_mut()
                    .add_chunk(*c)
                    .map_err(|w| damaged(root, w))?;
            }
            self.chunk_items.insert(c.index, *c);
        }
        let all_named = self
            .store
            .chunks()
            .iter()
            .all(|c| self.chunk_items.get(&c.index) == Some(c));
        if !all_named {
            return Err(bad(root));
        }

        // The pool tree: the bitmap pages, the pending lists and the volumes.
        let mut space: BTreeMap<(u64, u64), BlockPtr> = BTreeMap::new();
        let mut lists: Vec<PendingList> = Vec::new();
        let mut volumes: Vec<(Key, Vec<u8>, u64)> = Vec::new();
        let mut history = crate::volume::Catalogue::default();
        let mut records = crate::snapshot::Records::default();
        walk_strict(
            &mut self.pool_tree,
            &mut self.cache,
            &mut self.store,
            &mut |ptr, node| {
                reached.push(*ptr);
                if let Node::Leaf { items, .. } = node {
                    for (k, v) in items {
                        let w = |what| damaged(ptr.addr, what);
                        match k.ty {
                            TY_SPACE => {
                                space.insert((k.obj, k.off), decode_ptr(v).map_err(w)?);
                            }
                            TY_PENDING => lists.push((k.obj, k.off, decode_pending(v).map_err(w)?)),
                            TY_VOLUME | TY_DEAD_VOLUME => volumes.push((*k, v.clone(), ptr.addr)),
                            crate::snapshot::timing::TY_CLOCK
                                ..=crate::snapshot::timing::TY_NOTICE
                                if slot.ro_compat & crate::format::history::TIME_RO != 0 =>
                            {
                                records.load_time(*k, v, slot.commit).map_err(w)?
                            }
                            crate::recovery::TY_RECOVERY
                                if slot.ro_compat & crate::recovery::RECOVERY_RO != 0 =>
                            {
                                records.add_recovery(*k, v, slot.commit).map_err(w)?
                            }
                            crate::snapshot::spans::TY_TRACE
                                if slot.ro_compat & crate::snapshot::spans::PURGE_RO != 0 =>
                            {
                                history.add_trace(*k, v).map_err(w)?
                            }
                            crate::snapshot::spans::TY_SPAN
                                if slot.ro_compat & crate::snapshot::spans::PURGE_RO != 0 =>
                            {
                                history.add_span(*k, v, slot.commit).map_err(w)?
                            }
                            crate::snapshot::TY_RESULT
                                if slot.ro_compat & crate::format::history::POLICY_RO != 0 =>
                            {
                                records.add_result(*k, v, slot.commit).map_err(w)?
                            }
                            TY_RANGE | TY_REMOVAL if slot.ro_compat & WORK_RO != 0 => {
                                records.add_work(*k, v).map_err(w)?
                            }
                            crate::integrity::TY_INTEGRITY
                                if STAGE6
                                    && slot.ro_compat & crate::format::history::POLICY_RO != 0 =>
                            {
                                records.add_integrity(*k, v, slot.commit).map_err(w)?;
                            }
                            crate::scrub::TY_SCRUB
                                if STAGE6
                                    && slot.ro_compat & crate::format::history::POLICY_RO != 0 =>
                            {
                                records
                                    .add_scrub(*k, v, self.label.pool_uuid, Some(slot))
                                    .map_err(w)?;
                            }
                            crate::protection::TY_CONVERSION
                                if STAGE6
                                    && slot.ro_compat & crate::format::history::POLICY_RO != 0 =>
                            {
                                records.add_conversion(*k, v, slot.commit).map_err(w)?;
                            }
                            TY_STAGE
                                if slot.ro_compat & CLONE_RO != 0 && records.stage.is_none() =>
                            {
                                records.stage =
                                    Some(crate::clone::Stage::decode(*k, v).map_err(w)?);
                            }
                            TY_SET | TY_HOLD if slot.ro_compat & SNAPSHOT_RO != 0 => {
                                records.add(*k, v).map_err(w)?
                            }
                            TY_SNAPSHOT
                                if slot.ro_compat
                                    & (SNAPSHOT_RO | crate::format::history::HISTORY_RO)
                                    != 0 =>
                            {
                                history.add(*k, v).map_err(w)?
                            }
                            TY_VOLUME_NAME => {}
                            #[cfg(test)]
                            TY_TEST => {}
                            _ => return Err(bad(ptr.addr)),
                        }
                    }
                }
                Ok(())
            },
        )?;
        // Volume trees are covered by the bitmaps. Check the ancestor path
        // of a persisted removal before a writer can act on its cursor.
        self.vols = Volumes::load(&volumes)?;
        records
            .validate_integrity(&self.vols)
            .map_err(|_| bad(root))?;
        records
            .validate_conversions(self.uuid(), &self.vols)
            .map_err(|_| bad(root))?;
        if self.mode == Mode::ReadWrite {
            self.vols.validate_cursors(&mut self.store)?;
        }
        history
            .validate(&self.vols, self.last, self.label.pool_blocks)
            .map_err(|_| bad(root))?;

        if slot.ro_compat & KNOWN_RO_COMPAT != 0 {
            records
                .validate_work(&history, &self.vols, self.last)
                .map_err(|_| bad(root))?;
        }
        if slot.ro_compat & SNAPSHOT_RO != 0 {
            records
                .validate(&history, &self.vols)
                .map_err(|_| bad(root))?;
        }
        if slot.ro_compat & crate::format::history::TIME_RO != 0 {
            records
                .check_time(&self.vols, &history)
                .map_err(|_| bad(root))?;
        }
        self.history.catalogue = history;
        self.history.records = records;

        // The bitmaps: every page of a chunk, or none (a chunk made by the last commit's own
        // metadata, which the walk above covers).
        let cb = self.store.chunks().chunk_blocks();
        let per_chunk = pages(cb);
        for (&(index, p), ptr) in &space {
            if p >= per_chunk || self.store.chunks().get(index).is_none() {
                return Err(bad(ptr.addr));
            }
        }
        let indexes: Vec<u64> = self.store.chunks().iter().map(|c| c.index).collect();
        let len = bitmap_bytes(cb);
        let mut unreadable = Vec::new();
        'chunks: for index in indexes {
            let ptrs: Vec<BlockPtr> = (0..per_chunk)
                .filter_map(|p| space.get(&(index, p)).copied())
                .collect();
            let Some(first) = ptrs.first() else {
                // A DATA chunk always has its pages: the volume phase that made it changed it,
                // so that commit wrote them. One without is a chunk whose bitmap did not read
                // (M-1, R20), not an empty one. (A META or SYSTEM chunk the last commit's own
                // metadata made has none: the walk above covers it.)
                if self
                    .store
                    .chunks()
                    .get(index)
                    .is_some_and(|c| c.kind.is_data())
                {
                    unreadable.push(index);
                }
                continue;
            };
            if ptrs.len() as u64 != per_chunk {
                return Err(bad(first.addr));
            }
            if let Some(p) = ptrs
                .iter()
                .find(|p| p.kind != KIND_BITMAP || p.blocks != 1 || p.level != 0)
            {
                return Err(bad(p.addr));
            }
            reached.extend_from_slice(&ptrs);
            let mut bits = Vec::with_capacity(ptrs.len() * BLOCK);
            for p in &ptrs {
                match self.store.read(p) {
                    Ok(page) => bits.extend_from_slice(&page),
                    Err(Error::Damaged(_) | Error::Disk(DiskError::Io)) => {
                        unreadable.push(index);
                        continue 'chunks;
                    }
                    Err(e) => return Err(e),
                }
            }
            if bits
                .get(len..)
                .is_none_or(|tail| tail.iter().any(|&b| b != 0))
            {
                return Err(bad(first.addr));
            }
            bits.truncate(len);
            self.store
                .space_mut()
                .load_bitmap(index, &bits)
                .map_err(|_| bad(first.addr))?;
        }
        for p in &reached {
            self.store
                .space_mut()
                .mark_used(p.addr, p.blocks)
                .map_err(|_| bad(p.addr))?;
        }
        // A pending block is allocated, in a chunk whose bitmap did not read too (the replay
        // below needs it so).
        for (_, _, extents) in &lists {
            for &(addr, blocks, _) in extents {
                if unreadable.contains(&(addr / cb)) {
                    self.store
                        .space_mut()
                        .mark_used(addr, blocks)
                        .map_err(|_| bad(addr))?;
                }
            }
        }
        for (freed_in, seq, extents) in lists {
            if freed_in == 0 || freed_in > self.last {
                return Err(bad(root));
            }
            for (addr, blocks, flags) in extents {
                let r = if flags & PENDING_WIPE != 0 {
                    self.store.release_wipe(addr, blocks, freed_in)
                } else {
                    self.store.release(addr, blocks, freed_in)
                };
                r.map_err(|_| bad(addr))?;
            }
            self.pend_items.entry(freed_in).or_default().push(seq);
        }
        Ok(unreadable)
    }

    /// The rewind to `commit` (R14): first deals with every copy that does not count but would
    /// once the newer slots are gone (left by a refused write). It zeroes and flushes each such
    /// recent slot (`c <= commit < c + 64`); for each such timed one (at or below `commit`,
    /// its twin above), it writes `commit`'s own slot over the twin instead and flushes, so
    /// rule X keeps the stale copy out without writing to the sector that refused it (R40).
    ///
    /// The original head is always last. Even an R40 overwrite can retire the sole surviving
    /// head copy. Until every intermediate root has gone, that could select an unreviewed
    /// root with different credentials on the next boot. Never rely on issue order within
    /// a flush batch. Recovery supplies the expected ring at the barrier for readback.
    fn drop_newer(&mut self, commit: u64, barrier: Option<&rewind::Ring>) -> Result<(), Error> {
        let newest = self.ring.newest().ok_or(Error::Invalid)?.commit;
        if newest <= commit || commit != self.last {
            return Err(Error::Invalid);
        }
        let mut stale = Vec::new();
        let mut twins = Vec::new();
        let mut head_twins = Vec::new();
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                let Some(h) = self.ring.get(copy, pos) else {
                    continue;
                };
                if h.commit > commit || self.ring.counted(copy, pos).is_some() {
                    continue;
                }
                let twin = (copy + 1) % COPIES;
                if pos < RECENT_SLOTS {
                    if h.commit.saturating_add(RECENT_SLOTS as u64) > commit {
                        stale.push((copy, pos));
                    }
                } else if let Some(t) = self.ring.get(twin, pos) {
                    if t.commit == newest {
                        head_twins.push((twin, pos));
                    } else if t.commit > commit {
                        twins.push((twin, pos));
                    }
                }
            }
        }
        if !stale.is_empty() && !self.drop_slots(&stale, &[], false)? {
            return Err(Error::Disk(DiskError::Io));
        }
        if !twins.is_empty() && !self.drop_slots(&[], &twins, false)? {
            return Err(Error::Disk(DiskError::Io));
        }
        let mut intermediate = Vec::new();
        let mut head = Vec::new();
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                // A stale slot hidden by the head may count once the head goes.
                let Some(h) = self.ring.get(copy, pos) else {
                    continue;
                };
                if h.commit == newest {
                    head.push((copy, pos));
                } else if h.commit > commit {
                    intermediate.push((copy, pos));
                }
            }
        }
        if !intermediate.is_empty() && !self.drop_slots(&intermediate, &[], false)? {
            return Err(Error::Disk(DiskError::Io));
        }
        if let Some(expected) = barrier {
            self.verify_rewind_barrier(expected)?;
        }
        // R40 overwrites take precedence over a zero at the same position.
        // Blind slots are possible only on the ordinary open_at path.
        if self.drop_slots(&head, &head_twins, true)? {
            Ok(())
        } else {
            Err(Error::Disk(DiskError::Io))
        }
    }

    /// Drops the ring copies `zero` (`(copy, pos)`) by zeroing them and the copies `newest` by
    /// writing the newest root's slot over them (R37), zeroes every blind position too with
    /// `blind` (R14), flushes, and records in the ring what is durable. Returns whether every
    /// copy of `zero` and `newest` took its write and the flush went through. A copy whose
    /// write fails keeps what it held: a picked one still holds its root (the ring says so), a
    /// blind one stays blind and keeps holding release. When the flush fails, what the written
    /// copies hold is not known: they become blind (R12) until written again. Only a gone disk
    /// is an error.
    fn drop_slots(
        &mut self,
        zero: &[(usize, usize)],
        newest: &[(usize, usize)],
        blind: bool,
    ) -> Result<bool, Error> {
        let n = self.label.pool_blocks;
        let zeros = [0u8; BLOCK];
        let last = self.last_slot.clone();
        let mut written: Vec<(usize, usize, Option<Held>)> = Vec::new();
        let mut all = true;
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                let over = newest.contains(&(copy, pos));
                let picked = over || zero.contains(&(copy, pos));
                if !picked && !(blind && self.ring.is_blind(copy, pos)) {
                    continue;
                }
                let (bytes, held) = match (over, &last) {
                    (false, _) => (&zeros, None),
                    (true, Some((h, b))) => (&**b, Some(*h)),
                    // No slot to write (open could not encode it): the copy stays.
                    (true, None) => {
                        all = false;
                        continue;
                    }
                };
                match self.store.write_block(slot_block(n, copy, pos), bytes) {
                    Ok(()) => written.push((copy, pos, held)),
                    Err(Error::Disk(DiskError::Gone)) => return Err(Error::Disk(DiskError::Gone)),
                    Err(_) => all &= !picked,
                }
            }
        }
        match self.store.flush() {
            Ok(()) => {
                for (copy, pos, held) in written {
                    self.ring.put(copy, pos, held);
                }
                Ok(all)
            }
            Err(Error::Disk(DiskError::Gone)) => Err(Error::Disk(DiskError::Gone)),
            Err(_) => {
                for (copy, pos, _) in written {
                    self.ring.make_blind(copy, pos);
                }
                Ok(false)
            }
        }
    }

    /// The kept roots: every commit a slot that counts holds (ring.rs, R29), oldest first.
    pub fn kept_roots(&self) -> Vec<RootInfo> {
        self.ring
            .kept()
            .into_iter()
            .map(|h| RootInfo {
                commit: h.commit,
                time_ns: h.time_ns,
            })
            .collect()
    }

    /// The newest root's commit: what the pool was opened at or last committed.
    pub fn last_commit(&self) -> u64 {
        self.last
    }

    /// The pool's UUID, from its label (what [`Pool::format`] was given).
    pub fn uuid(&self) -> [u8; 16] {
        self.label.pool_uuid
    }

    /// Reasons an offline inspection must withhold writable status even
    /// when the selected trees themselves are entirely readable.
    pub(crate) fn inspection_restricted(&mut self) -> Result<bool, Error> {
        if self.ring.blind()
            || !self.unread_bitmaps.is_empty()
            || !self.store.space().held().is_empty()
        {
            return Ok(true);
        }
        let found =
            read_ring(self.store.disk_mut(), self.label.pool_blocks).map_err(Error::Disk)?;
        if found.ring.blind() || found.ro_compat & !KNOWN_RO_COMPAT != 0 {
            return Ok(true);
        }
        if STAGE6 {
            let device = *self.selected_device()?;
            if found.conflicting_roots || found.common_device != Some(device) {
                return Err(damaged(0, DamageKind::Decode));
            }
            self.confirm_ledger(Mode::ReadOnly)?;
            return Ok(self.store.chunks().ledger().exhausted());
        }
        Ok(false)
    }

    /// Reject even a well-formed replacement pair if the ongoing proof or
    /// allocation used a different generation or different physical holds.
    pub(crate) fn confirm_ledger(&mut self, mode: Mode) -> Result<(), Error> {
        if STAGE6 {
            let device = *self.selected_device()?;
            let ledger = read_ledger(self.store.disk_mut(), &self.label, device, mode)?;
            if &ledger != self.store.chunks().ledger() {
                return Err(Error::ReadOnly);
            }
        }
        Ok(())
    }

    /// Recheck the latest parent on the live device at conversion
    /// publication. The worker may have yielded through a ring wrap.
    /// Check only copies that acknowledged this exact commit, including
    /// a timed slot if both recent writes had been refused.
    pub(crate) fn confirm_conversion_parent(&mut self) -> Result<(), Error> {
        let (held, bytes) = self.last_slot.as_ref().ok_or(Error::ReadOnly)?;
        let mut found = false;
        let mut raw = alloc::vec![0; BLOCK];
        for (copy, pos, h) in self.ring.counted_copies(0..RING_SLOTS) {
            if h.commit != self.last {
                continue;
            }
            let at = slot_block(self.label.pool_blocks, copy, pos) * BLOCK as u64;
            self.store
                .disk_mut()
                .read(at, &mut raw)
                .map_err(Error::Disk)?;
            if h != *held || raw.as_slice() != bytes.as_slice() {
                return Err(Error::ReadOnly);
            }
            found = true;
        }
        if !found {
            return Err(Error::ReadOnly);
        }
        Ok(())
    }

    pub(crate) fn selected_device(&self) -> Result<&DeviceEntry, Error> {
        match self.devices.as_slice() {
            [device] => Ok(device),
            _ => Err(damaged(0, DamageKind::Decode)),
        }
    }

    pub fn usage(&self) -> Usage {
        Usage {
            pool_blocks: self.label.pool_blocks,
            free_blocks: self.store.free_blocks(),
            margin_blocks: self.store.margin(),
            pending_blocks: self.store.space().pending_blocks(),
        }
    }

    /// The most one `Normal` call could take now of `vol`'s file data, with `keep_meta`
    /// metadata blocks left for later calls, and of metadata, in logical blocks (alloc.rs
    /// "Room"): asked of the reservation rule, with the margin and every kind's floor kept,
    /// and counting what a keep shortened to the four (`KEEP_FLOOR`) newest roots would free:
    /// on a pool that gives history for room ([`Pool::give_history_for_room`]) its writer
    /// gets that by pressing ([`Pool::press_keep`]) and committing ("Pressure"); an ordinary
    /// pool is pressed by R18 alone, which does not always reach it, so the room is a figure
    /// for such a pool's writer only. For
    /// planning: the room moves as metadata grows, and the calls still decide. `NotFound` for
    /// a volume the pool does not hold. Asks only: no allocation decision depends on it.
    pub fn room(&self, vol: crate::VolId, keep_meta: u64) -> Result<Room, Error> {
        let kind = self.data_kind(vol)?;
        let floor = self.shortened_floor();
        let (meta, data) = self.store.space().room_for(kind, floor, keep_meta);
        Ok(Room { data, meta })
    }

    /// The newest commit whose releases a keep shortened to the [`KEEP_FLOOR`] newest roots
    /// would free: the fourth-newest kept root's (blocks pending in the newest four stay
    /// pending). `None` while fewer roots are kept, or the ring is blind.
    fn shortened_floor(&self) -> Option<u64> {
        let kept = self.ring.kept();
        kept.len()
            .checked_sub(KEEP_FLOOR)
            .and_then(|i| kept.get(i))
            .map(|h| h.commit)
            .filter(|_| !self.ring.blind())
    }

    /// Replay only the refused reservation in a private projection. Keep every
    /// existing reservation and volume guarantee. Releasing pending blocks here
    /// neither runs a commit nor touches slots, named snapshots or the disk.
    pub(crate) fn rewind_blocks_write(
        &mut self,
        vol: crate::VolId,
        need: Need,
        releases: crate::data::Releases,
    ) -> bool {
        let (Some(oldest), Some(floor)) = (self.ring.oldest(), self.shortened_floor()) else {
            return false;
        };
        // Avoid attributing temporary competition with other callers'
        // reservations, or space also pinned by an ongoing scrub.
        if oldest >= floor || self.uncommitted() || self.scrub.strong_count() != 0 {
            return false;
        }
        let blocks = self.store.space().rewind_blocks(oldest, floor);
        if blocks.is_empty() {
            return false;
        }
        // Use the real chunk returns so a partly empty chunk cannot
        // contribute both its old holes and a whole new placement.
        let mut trial = self.trial();
        // An unrelated empty chunk could also supply room. Only credit
        // chunks made empty by the releases below.
        if !trial.store.return_empty_chunks().is_empty() {
            return false;
        }
        for (addr, count) in blocks {
            if trial.store.make_free(addr, count).is_err() {
                return false;
            }
        }
        trial.store.return_empty_chunks();
        trial.reserve_freed_pages();
        trial
            .reserve_volume(vol, need, releases, Purpose::Normal)
            .is_ok()
    }

    /// Opts this pool in to giving saved history for room, until it is closed: a call refused
    /// for room that blocks of another kind pending release hold presses too, and
    /// [`Pool::press_keep`] works ("Pressure"). For a disk whose history nobody reads: the Kura
    /// export destination opts in at open (its restart reads the newest commit only). Every
    /// other pool, `kurafsd`'s included, keeps R18 alone. The library does not limit who calls
    /// it; the caller decides that its pool needs no history.
    pub fn give_history_for_room(&mut self) {
        self.store.space_mut().give_history_for_room();
    }

    /// Asks the next commit to shorten the keep to the four (`KEEP_FLOOR`) newest roots once its
    /// root is durable, as a call refused for room under pending pressure does ("Pressure",
    /// R18), so what older roots hold comes free: for the writer of a pool that gives history
    /// for room ([`Pool::give_history_for_room`]), before it retries a call refused for room.
    /// On any other pool it does nothing.
    pub fn press_keep(&mut self) {
        let space = self.store.space_mut();
        if space.room_first() {
            space.press();
        }
    }

    /// What the pool did by itself since the last call: repairs, a shortened keep.
    pub fn take_events(&mut self) -> Vec<Event> {
        let mut out = self.store.take_events();
        out.append(&mut self.events);
        out
    }

    /// The mount policy, independent of failure. Check is_failed first.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether the pool failed (module header): every call but the infallible ones answers
    /// `Error::Failed`; the owner reopens the pool from its disk.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// What the calls since the last commit hold in memory for the next commit to write, in
    /// blocks: every file's dirty data pages plus the dirty nodes of every tree (each written
    /// as one new block; a DUP node takes two on the disk). 0 right after a commit and on a
    /// read-only pool. For the owner to decide when to commit: the commit also writes the
    /// bitmap pages and slot, which this does not count. Answers on a failed pool too.
    pub fn dirty_blocks(&self) -> u64 {
        let pages: u64 = self
            .vols
            .live
            .values()
            .flat_map(|v| v.data.values())
            .map(Dirt::page_count)
            .sum();
        pages.saturating_add(self.cache.dirty_len() as u64)
    }

    /// Recheck the underlying session's device identity without
    /// granting raw disk access or consulting cached filesystem data.
    /// Only a disk implementing [`Disk::revalidate`] has such a guard.
    pub fn revalidate_disk(&mut self) -> Result<(), DiskError> {
        self.store.disk_mut().revalidate()
    }

    /// The disk, for a reopen.
    pub fn into_disk(self) -> D {
        self.store.into_disk()
    }

    /// Whether the pool may change: `Failed` when it failed, `ReadOnly` when read-only.
    // Destruction is complete. Reopen through the same checked path as
    // boot, moving the freshly reconstructed state onto the original disk.
    pub(crate) fn reload(&mut self, expected: u64) -> Result<(), Error> {
        self.failed = true;
        let fresh =
            Pool::open(self.store.disk_mut(), Mode::ReadWrite).map_err(|_| Error::Failed)?;
        if fresh.last != expected {
            return Err(Error::Failed);
        }
        let Pool {
            store,
            policy,
            cache,
            chunk_tree,
            pool_tree,
            vols,
            history,
            label,
            mode,
            scrub,
            saved_slots,
            ring,
            last,
            last_slot,
            time,
            clock,
            next,
            compat,
            ro_compat,
            devices,
            chunk_items,
            pend_items,
            freed_lists,
            pend_new,
            pend_synced,
            dirty_chunks,
            failed,
            shorten_due,
            space_rebuilt,
            freed_pages,
            unread_bitmaps,
            install,
            events,
            #[cfg(test)]
            fallbacks,
        } = fresh;
        let state = store.detach();
        self.store.attach(state);
        self.policy = policy;
        self.cache = cache;
        self.chunk_tree = chunk_tree;
        self.pool_tree = pool_tree;
        self.vols = vols;
        self.history = history;
        self.store.integrity.restore(&self.history.records);
        self.label = label;
        self.mode = mode;
        self.scrub = scrub;
        self.saved_slots = saved_slots;
        self.ring = ring;
        self.last = last;
        self.last_slot = last_slot;
        self.time = time;
        self.clock = clock;
        self.next = next;
        self.compat = compat;
        self.ro_compat = ro_compat;
        self.devices = devices;
        self.chunk_items = chunk_items;
        self.pend_items = pend_items;
        self.freed_lists = freed_lists;
        self.pend_new = pend_new;
        self.pend_synced = pend_synced;
        self.dirty_chunks = dirty_chunks;
        self.failed = failed;
        self.shorten_due = shorten_due;
        self.space_rebuilt = space_rebuilt;
        self.freed_pages = freed_pages;
        self.unread_bitmaps = unread_bitmaps;
        self.install = install;
        self.events = events;
        #[cfg(test)]
        {
            self.fallbacks = fallbacks;
        }
        Ok(())
    }
    pub(crate) fn writable(&self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if self.mode == Mode::ReadOnly {
            return Err(Error::ReadOnly);
        }
        Ok(())
    }

    /// Whether the pool may be read: `Failed` when it failed.
    pub(crate) fn usable(&self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        Ok(())
    }

    /// The result of a tree change: any error but `TooBig` may have left half a change, so it
    /// fails the pool.
    // For the tests.
    #[cfg(test)]
    pub(crate) fn changed<T>(&mut self, r: Result<T, Error>) -> Result<T, Error> {
        if r.as_ref().is_err_and(|e| *e != Error::TooBig) {
            self.failed = true;
        }
        r
    }

    /// The result of a change of several steps, made after everything it could refuse was
    /// checked (Task 6's calls): any error at all may have left part of it, so it fails the
    /// pool.
    pub(crate) fn settled<T>(&mut self, r: Result<T, Error>) -> Result<T, Error> {
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    /// The number the next commit takes (module header "Numbers").
    pub(crate) fn next_commit(&self) -> Result<u64, Error> {
        Ok(self.next)
    }

    /// Makes every change so far durable as a new root, recorded at `record_time(now_ns)`; returns its commit number, which is above the one asked for when the disk
    /// refused that number's slot writes (`write_slot`). See the module header. An error means
    /// the commit's slot did not become durable (and fails the pool); what follows a durable
    /// slot never makes it an error (R26).
    pub fn commit(&mut self, now_ns: u64) -> Result<u64, Error> {
        self.writable()?;
        let n = self.next_commit()?;
        let time = self.record_time(now_ns);
        let r = self.commit_as(n, time);
        if r.is_ok() {
            self.clock = Some(now_ns);
        }
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    /// Tests only: the wall time the session last committed at.
    #[cfg(all(test, feature = "stage6-fixtures"))]
    pub(crate) fn session_clock(&self) -> Option<u64> {
        self.clock
    }

    /// The time a commit at the caller's `now_ns` is recorded at: `now_ns` when it is not behind
    /// the newest root's time; else that time plus the clock's step forward since the last
    /// commit of this session, so a jump of the clock (either way) costs the record one step,
    /// not the jump. With no earlier reading (just opened) it is the newest root's time.
    fn record_time(&self, now_ns: u64) -> u64 {
        if now_ns >= self.time {
            return now_ns;
        }
        match self.clock {
            Some(clock) => self.time.saturating_add(now_ns.saturating_sub(clock)),
            None => self.time,
        }
    }

    /// The commit protocol for the trees of commit `n` at `time`: an error only before its slot
    /// is durable. Returns the number that became durable.
    fn commit_as(&mut self, n: u64, time: u64) -> Result<u64, Error> {
        self.publish_result()?;
        self.publish_event()?;
        self.step_work(n)?;
        self.stage_unsaved()?;
        let wrote = match self.write_trees(n) {
            Err(Error::NoSpace) if !self.history.restoring => {
                #[cfg(test)]
                {
                    self.fallbacks = self.fallbacks.saturating_add(1);
                }
                self.shorten_keep()?;
                self.write_trees(n)?
            }
            r => r?,
        };
        self.store.space_mut().set_logging(false);
        // With no metadata written the slot names the trees of a durable root, flushed then:
        // nothing written since is anything it needs (`metadata_due`).
        if wrote {
            self.store.flush()?;
        }
        self.publish_trees(n, time, false)
    }

    /// The new trees are durable. Publish the slot, then release only
    /// what the surviving roots no longer need.
    fn publish_trees(&mut self, n: u64, time: u64, verify: bool) -> Result<u64, Error> {
        let k = self.write_slot(n, time, verify)?;

        // Commit k is durable: nothing from here on fails it, or the pool (R26).
        self.last = k;
        self.time = time;
        // `write_slot` takes no number without one after it.
        self.next = k.saturating_add(1);
        // The blocks the trees replaced stay pending under the trees' number: released once no
        // kept root is below `n`, which, `n..k` never being roots, is when none is below `k`.
        if !self.pend_new.is_empty() {
            let items = self.pend_new.len().div_ceil(PENDING_PER_ITEM) as u64;
            self.pend_items.insert(n, (0..items).collect());
        }
        self.pend_new.clear();
        self.pend_synced = 0;
        self.dirty_chunks.clear();
        self.store.space_mut().clear_log();
        self.store.space_mut().reset_reserved();
        self.freed_pages = 0;
        self.space_rebuilt = None;
        self.after_durable();
        self.bind_repairs(false);
        self.policy.changed();
        Ok(k)
    }

    /// Steps 3 and 4 of a commit (module header, R29): writes the slot of the trees written as
    /// commit `n`, recorded at `time`, to both copies of its recent position, then of a timed
    /// position when one is due (never one that holds the root the pool stands on), and
    /// flushes. A copy the disk refuses (`Disk(Io)`) keeps its old slot: [`Event::SlotRefused`].
    /// The commit is durable once one copy of one of its slots has landed; when none has, the
    /// same trees are written again under the next number, at most [`RING_ATTEMPTS`] numbers,
    /// and then the commit fails with `Disk(Io)`. A timed position that refused in both copies
    /// is deaf for the rest of the session (R30). Any other error ends it. Returns the number
    /// that became durable, which the ring then holds in the copies that took it; every recent
    /// position a number it tried falls on stops being blind (R12).
    fn write_slot(&mut self, n: u64, time: u64, verify: bool) -> Result<u64, Error> {
        let pool_blocks = self.label.pool_blocks;
        let mut k = n;
        for _ in 0..RING_ATTEMPTS {
            // The commit after this one needs a number too.
            let after = k.checked_add(1).ok_or(Error::Invalid)?;
            let bytes = self.slot(k, time)?.encode()?;
            let recent = recent_pos(k);
            let timed = self
                .ring
                .timed_target(time)
                .filter(|&p| !self.ring.holds(p, self.last));
            let mut landed = Vec::new();
            for pos in core::iter::once(recent).chain(timed) {
                let mut refused = 0;
                for copy in 0..COPIES {
                    let block = slot_block(pool_blocks, copy, pos);
                    self.save_scrub_slot(block)?;
                    match self.store.write_block(block, &bytes) {
                        Ok(()) => landed.push((copy, pos)),
                        Err(Error::Disk(DiskError::Io)) => {
                            self.events.push(Event::SlotRefused { block });
                            refused += 1;
                        }
                        Err(e) => return Err(e),
                    }
                }
                if pos >= RECENT_SLOTS && refused == COPIES {
                    self.ring.make_deaf(pos);
                }
            }
            if !landed.is_empty() {
                self.store.flush()?;
                // For a verified replacement, confirm every acknowledged
                // slot before retiring any prior reader. On disagreement
                // the new root may already be durable. Stop and reopen.
                if verify {
                    let mut observed = alloc::vec![0;BLOCK];
                    for &(copy, pos) in &landed {
                        let at = slot_block(pool_blocks, copy, pos) * BLOCK as u64;
                        self.store
                            .disk_mut()
                            .read(at, &mut observed)
                            .map_err(Error::Disk)?;
                        if observed != bytes {
                            return Err(Error::Disk(DiskError::Io));
                        }
                    }
                }
                let held = Held {
                    commit: k,
                    time_ns: time,
                };
                for (copy, pos) in landed {
                    self.ring.put(copy, pos, Some(held));
                }
                self.last_slot = Some((held, Box::new(bytes)));
                for m in n..=k {
                    self.ring.lapse_blind(recent_pos(m));
                }
                return Ok(k);
            }
            k = after;
        }
        Err(Error::Disk(DiskError::Io))
    }

    /// The steps after a commit's slot is durable (module header "Release", R26): the keep
    /// shortened when a call refused for room that pending blocks hold asks for it, once
    /// ("Pressure", R18), or when the last shortening did not reach the disk; then the release;
    /// then the reservation of the bitmap pages the next commit rewrites (R32). None of them
    /// fails: a step that does not go through is recorded as an [`Event`] and tried again at
    /// the next commit (or open). A gone disk ends the first two; the next call meets it.
    fn after_durable(&mut self) {
        let oldest = self.ring.oldest();
        let pressed = self.store.space_mut().take_pressure();
        let shortened = if pressed || self.shorten_due {
            self.shorten_keep()
        } else {
            Ok(true)
        };
        match shortened {
            Ok(true) => {
                let _ = self.release_kept();
            }
            // A shortening that did not reach the disk releases nothing: the release goes only
            // as far as it would have gone without it.
            Ok(false) => {
                if let Some(oldest) = oldest {
                    let _ = self.release_upto(oldest);
                }
            }
            Err(_) => {}
        }
        self.reserve_freed_pages();
        let floor = self.shortened_floor();
        self.store.space_mut().settle(floor);
    }

    /// After a release (at a commit, and at open): reserves, quietly as `Freeing` (R24), the
    /// metadata blocks for the bitmap pages the next commit rewrites, `pages(cb)` for every
    /// chunk the allocator has as changed (R32). Those are the chunks the release made blocks
    /// free in or gave back, and the ones the last metadata phase allocated in; a commit that
    /// writes no tree leaves them for the next one, and this reserves for all of them again.
    /// Refused, nothing is reserved and the margin carries them, as it did before. Read-only,
    /// nothing is (no commit follows).
    fn reserve_freed_pages(&mut self) {
        if self.mode != Mode::ReadWrite {
            return;
        }
        let chunks = self.store.space().changed().count() as u64;
        let need = pages(self.store.chunks().chunk_blocks()).saturating_mul(chunks);
        // What is reserved already counts (none after a commit: `reset_reserved`).
        let more = Need {
            meta: need.saturating_sub(self.freed_pages),
            data: 0,
            dup: 0,
        };
        if more.meta > 0
            && self
                .store
                .space_mut()
                .reserve_quiet(more, Purpose::Freeing)
                .is_ok()
        {
            self.freed_pages = need;
        }
    }

    /// Sets aside `need` for the next commit (module header "Space"); `NoSpace`, with nothing
    /// changed, when it does not fit. A call reserves after it has checked everything else it
    /// could refuse, and before its first change.
    pub(crate) fn reserve(&mut self, need: Need, purpose: Purpose) -> Result<(), Error> {
        self.store.space_mut().reserve(need, purpose)
    }

    /// The slot of commit `n` at `time`, once its trees are written. Its SYSTEM chunks are the
    /// ones the chunk tree names (`chunk_items`), which open requires: after a metadata phase
    /// that is the chunk map, and a commit that writes no tree names the trees of an earlier
    /// one, while a release since may have given a chunk back (R32).
    fn slot(&self, n: u64, time: u64) -> Result<Slot, Error> {
        let bootstrap = self
            .chunk_items
            .values()
            .filter(|c| c.kind == ChunkKind::System)
            .map(|c| BootstrapChunk {
                index: c.index,
                kind: CHUNK_SYSTEM,
                profile: c.profile,
                stripes: c.stripes,
            })
            .collect();
        Ok(Slot {
            commit: n,
            time_ns: time,
            compat: self.compat,
            ro_compat: self.ro_compat,
            incompat: REQUIRED_INCOMPAT,
            chunk_root: written_root(&self.chunk_tree)?,
            pool_root: written_root(&self.pool_tree)?,
            bootstrap,
            devices: self.devices.clone(),
        })
    }

    /// Whether a commit has metadata to write, taken after its volume phase (R32): the pool tree
    /// or the chunk tree is dirty, or bitmaps were rebuilt since the last commit. When not, the
    /// commit writes only its slot, which names the same roots as the last durable one; the
    /// release's list deletions and bitmap rewrites (and the bitmaps of the chunks the last
    /// metadata phase allocated in) wait for the next commit that writes a tree. The volume
    /// phase then wrote and released nothing: every data extent it writes goes into a volume
    /// tree, every changed volume tree is written with its `TY_VOLUME` item put in the pool
    /// tree, and a dead volume's walk puts or deletes its `TY_DEAD_VOLUME` item whenever it
    /// releases anything (one stopped before a node reading `Io`, with nothing visited, releases
    /// nothing and leaves the item as it was: R33).
    ///
    /// Blocks retired under this commit (`pend_new` not empty) also make it due. Today every
    /// path that retires a block also dirties the pool tree, so this changes nothing; it guards
    /// that invariant. Without it, a future path that retired blocks with a clean pool tree
    /// would make the commit idle, and its slot would name older trees that still reach blocks
    /// just retired under `n` (K1).
    fn metadata_due(&self) -> bool {
        self.pool_tree.is_dirty()
            || self.chunk_tree.is_dirty()
            || self.space_rebuilt.is_some()
            || !self.pend_new.is_empty()
    }

    /// Step 1 of a commit: every dirty tree and bitmap written as commit `n`. Returns whether it
    /// wrote the metadata phase (`metadata_due`): when not, nothing was written. On an error
    /// what was written stays written and a second call goes on from it (the metadata phase it
    /// entered leaves a tree dirty, or the rebuilt bitmaps, so the second call enters it too).
    fn write_trees(&mut self, n: u64) -> Result<bool, Error> {
        self.write_owners(n)?;
        if self.ro_compat & crate::format::history::POLICY_RO != 0 {
            self.install_policy()?;
        }
        self.write_metadata(n)
    }

    fn write_owners(&mut self, n: u64) -> Result<(), Error> {
        // The volume phase (volume.rs, with the file data of data.rs), before the log is on: what it
        // allocates belongs in this commit's bitmaps. On a retry it goes on from the first
        // attempt (and the dead volumes' walk is not run twice).
        self.store.space_mut().set_logging(false);
        self.write_volumes(n)?;
        self.write_ranges(n)?;
        self.finish_history(n)
    }

    fn write_metadata(&mut self, n: u64) -> Result<bool, Error> {
        if !self.metadata_due() {
            return Ok(false);
        }

        // The metadata phase.
        self.store.space_mut().set_logging(true);
        let changed = self.store.space_mut().take_changed();
        self.dirty_chunks.extend(changed);
        self.drop_freed_lists()?;
        self.write_bitmaps(n)?;
        for _ in 0..SETTLE_ROUNDS {
            self.sync_chunk_items()?;
            self.sync_pending_items(n)?;
            if !self.chunk_tree.is_dirty() && !self.pool_tree.is_dirty() {
                return Ok(true);
            }
            let mut released = Vec::new();
            self.chunk_tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut released,
                Purpose::Freeing,
            )?;
            self.retire_all(&mut released, n)?;
            self.pool_tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut released,
                Purpose::Freeing,
            )?;
            self.retire_all(&mut released, n)?;
        }
        Err(Error::Invalid)
    }

    /// A block the commit being written replaced: freed at once if this commit's metadata
    /// phase wrote it (no durable root has it), else pending under `n`; with `wipe` (a service
    /// volume's block) its copies are zeroed before it becomes free. A wiped block is never one
    /// the metadata phase wrote: the volume phase allocates with the log off, so that is a bug
    /// (`Invalid`).
    pub(crate) fn retire(&mut self, p: BlockPtr, n: u64, wipe: bool) -> Result<(), Error> {
        self.forget_span(p)?;
        if self.store.space().is_logged(p.addr, p.blocks) {
            if wipe {
                return Err(Error::Invalid);
            }
            return self.store.space_mut().free_now(p.addr, p.blocks);
        }
        let flags = if wipe {
            self.store.release_wipe(p.addr, p.blocks, n)?;
            PENDING_WIPE
        } else {
            self.store.release(p.addr, p.blocks, n)?;
            0
        };
        self.pend_new.push((p.addr, p.blocks, flags));
        Ok(())
    }

    fn retire_all(&mut self, released: &mut Vec<BlockPtr>, n: u64) -> Result<(), Error> {
        for p in core::mem::take(released) {
            self.retire(p, n, false)?;
        }
        Ok(())
    }

    /// Deletes the `TY_PENDING` items of the lists made free since the last commit; a list that
    /// still holds pending extents (a wipe that failed, R26) is written again with only those.
    fn drop_freed_lists(&mut self) -> Result<(), Error> {
        for freed_in in core::mem::take(&mut self.freed_lists) {
            for seq in self.pend_items.remove(&freed_in).unwrap_or_default() {
                self.pool_tree.remove(
                    &mut self.cache,
                    &mut self.store,
                    &pending_key(freed_in, seq),
                )?;
            }
            let left: Vec<(u64, u16, u16)> = self
                .store
                .space()
                .pending()
                .range((freed_in, 0)..=(freed_in, u64::MAX))
                .map(|(&(_, addr), &blocks)| {
                    let wipe = self.store.space().wipes(addr);
                    (addr, blocks, if wipe { PENDING_WIPE } else { 0 })
                })
                .collect();
            let mut seqs = Vec::new();
            for (seq, group) in (0u64..).zip(left.chunks(PENDING_PER_ITEM)) {
                self.pool_tree.insert(
                    &mut self.cache,
                    &mut self.store,
                    pending_key(freed_in, seq),
                    &encode_pending(group),
                )?;
                seqs.push(seq);
            }
            if !seqs.is_empty() {
                self.pend_items.insert(freed_in, seqs);
            }
        }
        Ok(())
    }

    /// Writes the bitmap pages of every chunk in `dirty_chunks` (its bits without this commit's
    /// own metadata), or deletes them for a chunk given back.
    fn write_bitmaps(&mut self, n: u64) -> Result<(), Error> {
        let per_chunk = pages(self.store.chunks().chunk_blocks());
        let chunks: Vec<u64> = self.dirty_chunks.iter().copied().collect();
        for index in chunks {
            match self.store.space().masked_bitmap(index) {
                Some(bits) => {
                    for p in 0..per_chunk {
                        let ptr = self.store.write_new(
                            ChunkKind::Meta,
                            &page(&bits, p),
                            n,
                            0,
                            KIND_BITMAP,
                            Purpose::Freeing,
                        )?;
                        let old = self.pool_tree.insert(
                            &mut self.cache,
                            &mut self.store,
                            space_key(index, p),
                            &encode_ptr(&ptr),
                        )?;
                        self.retire_value(old, n)?;
                    }
                }
                None => {
                    for p in 0..per_chunk {
                        let old = self.pool_tree.remove(
                            &mut self.cache,
                            &mut self.store,
                            &space_key(index, p),
                        )?;
                        self.retire_value(old, n)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Retires the page a `TY_SPACE` item pointed to before it was replaced or removed.
    fn retire_value(&mut self, old: Option<Vec<u8>>, n: u64) -> Result<(), Error> {
        match old {
            Some(v) => {
                let p = decode_ptr(&v).map_err(|w| damaged(0, w))?;
                self.retire(p, n, false)
            }
            None => Ok(()),
        }
    }

    /// Brings the chunk tree's `TY_CHUNK` items in line with the chunk map.
    fn sync_chunk_items(&mut self) -> Result<(), Error> {
        let map: Vec<Chunk> = self.store.chunks().iter().copied().collect();
        for c in &map {
            if self.chunk_items.get(&c.index) != Some(c) {
                self.chunk_tree.insert(
                    &mut self.cache,
                    &mut self.store,
                    chunk_key(c.index),
                    &encode_chunk(c),
                )?;
                self.chunk_items.insert(c.index, *c);
            }
        }
        let gone: Vec<u64> = self
            .chunk_items
            .keys()
            .filter(|&&i| self.store.chunks().get(i).is_none())
            .copied()
            .collect();
        for index in gone {
            self.chunk_tree
                .remove(&mut self.cache, &mut self.store, &chunk_key(index))?;
            self.chunk_items.remove(&index);
        }
        Ok(())
    }

    /// Writes the `TY_PENDING` items of commit `n` that `pend_new` has outgrown.
    fn sync_pending_items(&mut self, n: u64) -> Result<(), Error> {
        if self.pend_synced == self.pend_new.len() {
            return Ok(());
        }
        let first = self.pend_synced / PENDING_PER_ITEM;
        for (seq, group) in self
            .pend_new
            .chunks(PENDING_PER_ITEM)
            .enumerate()
            .skip(first)
        {
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                pending_key(n, seq as u64),
                &encode_pending(group),
            )?;
        }
        self.pend_synced = self.pend_new.len();
        Ok(())
    }

    /// Frees every pending list no kept root needs any more (none has a commit below the one
    /// it was freed in), then gives back the chunks left empty (module header "Release").
    /// Only a gone disk is an error.
    fn release_kept(&mut self) -> Result<(), Error> {
        let Some(oldest) = self.ring.oldest() else {
            return Ok(());
        };
        self.release_upto(oldest)
    }

    /// Frees every pending extent released in a commit at or below `oldest`, then gives back the
    /// chunks left empty. The extents to be wiped (a service volume's) are zeroed first, every
    /// copy, and that is flushed before any of them is free, so a zero write and a later write
    /// of new data to the same block are never in the disk's cache together. An extent whose
    /// zero write fails, or all of them when the flush fails, stays pending with its wipe flag
    /// and is tried again at the next release ([`Event::WipeFailed`], R26); the lists that
    /// lost extents are written again at the next commit with what they still hold. A read-only
    /// pool writes nothing (it never reuses a block either). Only a gone disk is an error.
    fn release_upto(&mut self, oldest: u64) -> Result<(), Error> {
        let oldest = self.scrub_release_limit(oldest);
        let gone = Error::Disk(DiskError::Gone);
        let due: Vec<(u64, u64, u16)> = self
            .store
            .space()
            .pending()
            .range(..=(oldest, u64::MAX))
            .map(|(&(freed_in, addr), &blocks)| (freed_in, addr, blocks))
            .collect();
        let mut stuck = BTreeMap::new();
        if self.mode == Mode::ReadWrite {
            let mut zeroed = Vec::new();
            for &(_, addr, blocks) in &due {
                if self.store.space().is_held(addr) || !self.store.space().wipes(addr) {
                    continue;
                }
                match self.store.zero(addr, blocks) {
                    Ok(()) => zeroed.push((addr, blocks)),
                    Err(e) if e == gone => return Err(e),
                    Err(_) => {
                        stuck.insert(addr, blocks);
                    }
                }
            }
            if !zeroed.is_empty() {
                match self.store.flush() {
                    Ok(()) if STAGE6 => {
                        for (addr, blocks) in zeroed {
                            match self.store.verify_zero(addr, blocks) {
                                Ok(()) => {}
                                Err(e) if e == gone => return Err(e),
                                Err(_) => {
                                    stuck.insert(addr, blocks);
                                }
                            }
                        }
                    }
                    Ok(()) => {}
                    Err(e) if e == gone => return Err(e),
                    Err(_) => stuck.extend(zeroed),
                }
            }
            for (&addr, &blocks) in &stuck {
                // A diagnostic commit also tries every due wipe. Repeating
                // the same quarantine warning here would keep that loop
                // alive indefinitely. Actual I/O failures still report
                // each retry, and every failed wipe stays in the stuck set.
                if STAGE6
                    && self.store.writable_copies(addr, blocks) == Err(Error::ReadOnly)
                    && !self.store.space_mut().mark_blocked_wipe_warned(addr)
                {
                    continue;
                }
                self.events.push(Event::WipeFailed { addr });
            }
        }
        for (freed_in, addr, blocks) in due {
            // An extent of a chunk held fully used stays pending (R25, alloc.rs). `make_free`
            // refuses nothing else of the pending set; what it did refuse would stay pending.
            if stuck.contains_key(&addr)
                || (self.mode == Mode::ReadOnly
                    && self.store.space().wipes(addr)
                    && self.store.writable_copies(addr, blocks).is_err())
                || self.store.space().is_held(addr)
                || self.store.make_free(addr, blocks).is_err()
            {
                continue;
            }
            if self.pend_items.contains_key(&freed_in) {
                self.freed_lists.insert(freed_in);
            }
        }
        // Read-only, a chunk stays: one whose bitmap did not read may look empty (check.rs), and
        // nothing is allocated anyway.
        if self.mode == Mode::ReadWrite {
            self.store.return_empty_chunks();
        }
        Ok(())
    }

    /// Allocation pressure: drops every kept root but the [`KEEP_FLOOR`] newest, and every
    /// blind position (R14), from both rings (durably), then frees what that allows. Only the
    /// copies that count are picked: a stale one (a refused write left it, R29) holds no root.
    /// A picked timed copy whose twin holds an older valid slot (a stale copy) gets the newest
    /// root's slot instead of zeros, so rule X keeps the stale copy out and the position holds a
    /// root at or above the floor (R37); zeros would let the stale root count again, with blocks
    /// the pool has reused. Returns whether it went through: when, after the writes that are
    /// durable, a root below the floor still counts (a picked copy did not take its write, or
    /// the flush failed) it releases nothing, records [`Event::ShortenFailed`] and leaves the
    /// next commit to try again (R26); the roots whose slots did take them are gone. Only a gone
    /// disk is an error.
    fn shorten_keep(&mut self) -> Result<bool, Error> {
        self.invalidate_scrub();
        let kept = self.ring.kept();
        let floor = kept
            .len()
            .checked_sub(KEEP_FLOOR)
            .and_then(|i| kept.get(i))
            .map(|h| h.commit);
        let older = floor.is_some_and(|f| kept.first().is_some_and(|h| h.commit < f));
        if !older && !self.ring.blind() {
            self.shorten_due = false;
            return Ok(true);
        }
        let mut zero = Vec::new();
        let mut newest = Vec::new();
        for (copy, pos, h) in self.ring.counted_copies(0..RING_SLOTS) {
            if !floor.is_some_and(|f| h.commit < f) {
                continue;
            }
            let stale_twin = pos >= RECENT_SLOTS
                && self
                    .ring
                    .get((copy + 1) % COPIES, pos)
                    .is_some_and(|twin| twin.commit < h.commit);
            if stale_twin {
                newest.push((copy, pos));
            } else {
                zero.push((copy, pos));
            }
        }
        let dropped = self.drop_slots(&zero, &newest, true)?;
        let below = floor.is_some_and(|f| self.ring.kept().first().is_some_and(|h| h.commit < f));
        if !dropped || below {
            self.shorten_due = true;
            self.events.push(Event::ShortenFailed);
            return Ok(false);
        }
        self.shorten_due = false;
        self.events.push(Event::KeepShortened {
            floor: KEEP_FLOOR as u32,
        });
        self.release_kept()?;
        Ok(true)
    }
}

/// Raw access to the pool tree for the tests (decision 11), restricted to [`TY_TEST`] items and
/// the volume id counter's `TY_VOLUME` item (obj 0).
#[cfg(test)]
impl<D: Disk> Pool<D> {
    fn test_key(key: &Key) -> Result<(), Error> {
        if key.ty == TY_TEST || (key.ty == TY_VOLUME && key.obj == 0 && key.off == 0) {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }

    pub(crate) fn test_put(&mut self, key: Key, value: &[u8]) -> Result<(), Error> {
        self.writable()?;
        Self::test_key(&key)?;
        let r = self
            .pool_tree
            .insert(&mut self.cache, &mut self.store, key, value);
        self.changed(r).map(|_| ())
    }

    pub(crate) fn test_get(&mut self, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        self.usable()?;
        Self::test_key(key)?;
        self.pool_tree.get(&mut self.cache, &mut self.store, key)
    }

    /// Any item of the pool tree, read (no restriction: reading changes nothing).
    pub(crate) fn test_read(&mut self, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        self.usable()?;
        self.pool_tree.get(&mut self.cache, &mut self.store, key)
    }

    pub(crate) fn test_remove(&mut self, key: &Key) -> Result<(), Error> {
        self.writable()?;
        Self::test_key(key)?;
        let r = self.pool_tree.remove(&mut self.cache, &mut self.store, key);
        self.changed(r).map(|_| ())
    }

    pub(crate) fn test_items(&mut self) -> Result<Vec<(Key, Vec<u8>)>, Error> {
        self.usable()?;
        let all = self.pool_tree.range(
            &mut self.cache,
            &mut self.store,
            &Key {
                obj: 0,
                ty: 0,
                off: 0,
            },
            &Key {
                obj: u64::MAX,
                ty: u8::MAX,
                off: u64::MAX,
            },
            usize::MAX,
        )?;
        Ok(all.into_iter().filter(|(k, _)| k.ty == TY_TEST).collect())
    }

    pub(crate) fn disk_mut(&mut self) -> &mut D {
        self.store.disk_mut()
    }

    /// Commits that drew more blocks of a kind than was reserved for them.
    pub(crate) fn overruns(&self) -> u64 {
        self.store.space().overruns()
    }

    /// Commits that met `NoSpace` and shortened the keep as the last resort.
    pub(crate) fn fallbacks(&self) -> u64 {
        self.fallbacks
    }

    /// The chunks the in-memory chunk tree's `TY_CHUNK` items name.
    pub(crate) fn named_chunks(&self) -> impl Iterator<Item = &Chunk> {
        self.chunk_items.values()
    }

    /// The metadata blocks reserved for the bitmap pages the next commit rewrites (R32).
    pub(crate) fn freed_pages(&self) -> u64 {
        self.freed_pages
    }

    /// Raises the metadata pressure as a refused reservation would (R18): the next commit,
    /// once durable, shortens the keep.
    pub(crate) fn press(&mut self) {
        self.store.space_mut().press();
    }

    /// R7: flips block `addr`'s bit in its chunk's allocation bitmap in memory and marks the
    /// chunk changed, so the next commit that writes a tree (R32) writes the lie with valid
    /// checksums. Returns the new bit.
    pub(crate) fn flip_bit(&mut self, addr: u64) -> Result<bool, Error> {
        self.store.space_mut().flip(addr)
    }

    /// Every pointer the newest root reaches (both trees, the bitmap pages, the volume trees and
    /// what the dead ones still hold), each read and verified: Task 9's check takes this over.
    pub(crate) fn reachable(&mut self) -> Result<Vec<BlockPtr>, Error> {
        let mut out = Vec::new();
        let mut space = Vec::new();
        walk_strict(
            &mut self.chunk_tree,
            &mut self.cache,
            &mut self.store,
            &mut |p, _| {
                out.push(*p);
                Ok(())
            },
        )?;
        walk_strict(
            &mut self.pool_tree,
            &mut self.cache,
            &mut self.store,
            &mut |p, node| {
                out.push(*p);
                if let Node::Leaf { items, .. } = node {
                    for (k, v) in items {
                        if k.ty == TY_SPACE {
                            space.push(decode_ptr(v).map_err(|w| damaged(p.addr, w))?);
                        }
                    }
                }
                Ok(())
            },
        )?;
        for p in space {
            self.store.read(&p)?;
            out.push(p);
        }
        out.extend(self.volume_blocks()?);
        Ok(out)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
#[path = "tests/quarantine_wipe.rs"]
mod quarantine_wipe;
#[cfg(all(test, feature = "stage6-fixtures"))]
#[path = "tests/stage6_admission.rs"]
mod stage6_admission;
