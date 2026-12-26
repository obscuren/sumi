//! The check (Task 9, spec §5.2 item 2, §8.1, §8.2): every block the kept roots reach is verified,
//! what cannot be read is named, and the allocation is compared with what the kept roots and
//! the pending lists need. Free space is a cache: the bitmaps are rebuilt from the trees when
//! one does not read, or on demand.
//!
//! # What the check does
//!
//! [`Pool::check`] looks at the last commit: with changes not committed (dirty trees or pages,
//! or reservations above the commit's own [`COMMIT_RESERVE`], the rebuilt bitmaps' and the
//! bitmap pages reserved after the last release, pool.rs "Space") it is `Invalid` and does
//! nothing. Then:
//!
//! 1. **The roots.** The kept roots at or below the one the pool stands on, newest first: the
//!    newest from the trees in memory, every older one's slot read again from the ring on the
//!    disk (a kept root whose slot no longer reads is damage of the pool: `Unreadable` when
//!    every ring copy that counts and holds it failed with `Io`, else `Checksum`; R25). A root
//!    newer than the pool's (a read-only pool opened at an older root) is not looked at.
//! 2. **Each root's trees**, newest first: the chunk tree, the pool tree, every bitmap page its
//!    `TY_SPACE` items name (a cache: below), every volume tree its `TY_VOLUME` items name (not obj 0, the volume
//!    id counter) with the file data of their `TY_EXTENT` items, and every removed volume's
//!    tree (`TY_DEAD_VOLUME`) from that root's own cursor on (below).
//!    - Every copy of every metadata block is read and checked against the checksum in its
//!      parent ([`Store::read_all`]). Revision 6 reports each failed replica without
//!      writing or scheduling a rewrite. A bad twin makes the report unclean even
//!      when verified bytes are available. Revision 5 lists repairable addresses
//!      in `repaired` and rewrites them on writable pools.
//!    - A node is checked as every tree read checks it (btree.rs "Damage"): the pointer's kind,
//!      block count and level (one below its parent's, so levels strictly decrease and no walk
//!      goes deeper than `MAX_HEIGHT`: a node pointing at itself or an ancestor is damage, not a
//!      loop), the header, the decode, and its keys within the bounds the parent's separators
//!      give it.
//!    - Revision 6 verifies file data and bitmap replicas reachable only through
//!      older roots too. Each referring slot supplies its own bootstrap. The
//!      walker checks every reached chunk against the selected map before it
//!      reads through that root's map. Revision 5 reads only newest-root data.
//!    - Revisit shared metadata with the bounds of each view. Consecutive slots
//!      publishing identical trees and feature state need only one walk.
//!      A walk that does not read file data keeps the nodes it has read
//!      (kept.rs), so another root visits them without a second read.
//!      A history view includes its catalogue, active saved roots and retention
//!      lists. Check each list against membership derived independently from
//!      the roots. A drain protects its remaining extents individually.
//!    - Bitmap pages are a cache, never damage (R20): every root's are reached (they are in
//!      the recomputed set). Revision 5 skips older pages and pages rebuilt
//!      since the last commit. An unreadable page is never included in
//!      `damaged`. Revision 6 reports the faulty replicas separately. Only the
//!      revision 5 writable check schedules another write of the page, with one
//!      `Freeing` metadata block reserved per page (a chunk whose reservation does not fit is
//!      left as it is: the next read-write open rebuilds it).
//!    - `blocks_verified` counts the distinct blocks read and checked (a 32-block extent is 32),
//!      not their copies.
//! 3. **The pending lists** (`TY_PENDING`) of the newest root, then the comparison (below).
//!
//! The revision 5 writable check flushes its repairs at the end.
//!
//! # Damage, named once
//!
//! A block that does not read is reported once, and nothing below it is visited: no copy with
//! the right checksum and one read with a wrong one, `Checksum`; every copy a disk error (the
//! disk could not read it, not corruption: R9, R21), `Unreadable`; a node that does not decode
//! or a pointer the map cannot place, `Decode`; a node of the wrong shape, `Tree`. A disk that
//! is gone ends the check with `Disk(Gone)`. A bitmap page is never damage (above).
//!
//! - In the pool's own trees (chunk tree, pool tree, a pool-tree item that does not decode, a
//!   kept slot that does not read): one [`DamagedItem`] with `volume` empty, no path, no object.
//! - A node of a live volume's tree in the newest root: one item per object whose keys may lie
//!   in the node's key range (from its parent's separators; an object's keys run from
//!   `(obj, TY_INODE, 0)` to `(obj + 1, 0, 0)`) and that a readable directory entry leads to (or
//!   the root directory), with its path when one leads to it from the root directory. When no
//!   object can be named: one item with neither.
//! - A file data block of the newest root (or a `TY_EXTENT` or `TY_DIR_ENTRY` item that does not
//!   decode): one item with the file's (or directory's) object and its path if one leads to it.
//! - Damage only an older root reaches: the volume's name, no path, no object (an item of a
//!   live volume's tree that does not decode: its object). A removed volume has no name: it is
//!   named `#` and its id.
//!
//! **Paths** are bytes: the names from the volume's root directory down, joined by `/`, with no
//! leading `/` (the root directory's own path is empty). Directories are walked once (a seen
//! set), shortest path first, so a damaged directory graph cannot loop and an object reached by
//! two paths gets the shorter. Identical items are reported once.
//!
//! # Allocation: recorded and recomputed (decision 5)
//!
//! **Recomputed** is the set of blocks (logical addresses) the pool needs: every block any kept
//! root (step 1) reaches, its removed volumes' trees from its cursor on, the file data of every
//! leaf reached, the bitmap pages its `TY_SPACE` items name; plus every block of the newest
//! root's `TY_PENDING` lists not released yet (a list of commit `N` is released when no kept
//! root is below `N`: `N <= oldest kept`, 0 while a ring position is blind, as pool.rs
//! releases them), and every extent of a released list the pool still holds pending (its wipe
//! failed, R26, or its chunk is held, R25: it stays pending).
//!
//! **Recorded** is the allocation state the pool works from: the in-memory allocator's bitmaps,
//! pending blocks counted allocated. After an open that is the newest root's bitmap pages
//! (written by its commit `N` *without* the blocks `N`'s own metadata phase allocated:
//! pool.rs "Free space on disk", Task 5's decision 8), plus every block of the newest root's
//! chunk tree and pool tree and every bitmap page (marked by open's walk: exactly the blocks
//! the bitmaps leave out), plus the pending lists replayed, less the lists released at open;
//! after a commit it is what that commit and the ones before left. In both cases the lists
//! released after a commit's second flush are free in it although their `TY_PENDING` items stay
//! in the newest root until the next commit that writes a tree deletes them (commits that write
//! only their slot name the same trees, R32): that is why recomputed leaves out the released
//! lists. An empty chunk given back holds nothing.
//!
//! Then, block by block over the chunks of the map:
//! - allocated in recorded, not in recomputed: `leaked`;
//! - in recomputed, free in recorded (or in no chunk of the map): `doubly_used`.
//!
//! And these also count in `doubly_used`, one per block concerned:
//! - partial overlap, conflicting pointers, a change of owner or a repeated
//!   node in a single view. A data extent may have multiple file owners
//!   within a view only with an exact clone count and distinct file IDs.
//!   The same pointer in different cuts of one volume is counted once for
//!   space and separately for membership. Each chunk map must be injective
//!   and agree with the selected map at every reachable address.
//! - a block in two pending lists, or pending under commit `N` and reached by a kept root at or
//!   after `N` (a root that reaches it walks it first: roots go newest first).
//!
//! `free_recorded` is [`Pool::usage`]'s `free_blocks`: the free blocks of every chunk plus the
//! data region's blocks no chunk uses. `free_recomputed` is the same sum with the recomputed
//! bits in place of the recorded ones. An honest pool gives 0 leaked, 0 doubly used and equal
//! free counts after every commit and every open.
//!
//! **Read-only, a chunk whose bitmap did not read at open** holds only what open marks (below):
//! it is left out of `leaked`, `doubly_used`, `free_recorded` and `free_recomputed` (R20). So is
//! a chunk held fully used (below, R25).
//!
//! **A kept root whose slot the disk cannot read** is kept and cannot be walked: it may reach
//! any block allocated, so none counts as `leaked` (R25).
//!
//! # Removed volumes and older roots
//!
//! A removed volume's tree is freed by a walk (volume.rs, btree.rs `drain`): post-order from a
//! cursor saved in its `TY_DEAD_VOLUME` item; every subtree whose keys end at or below the cursor
//! (a child whose next separator, or its parent's end, is `<= cursor`) has been released, and
//! may be free and written over by now. Each root's dead tree is therefore walked from **that
//! root's** cursor: such a child is skipped, and only a child whose range holds the cursor is
//! walked with it; the rest whole. This reaches exactly what `drain` with an unlimited budget
//! visits (volume.rs `dead_blocks`). An older root's cursor is lower: where a newer root's walk
//! met the same node from a higher cursor, the node is walked again from the lower one (at most
//! once per root and level), its children met as usual.
//!
//! # Free space is a cache
//!
//! The bitmaps can be rebuilt from the trees: a chunk's bits become the recomputed set (and
//! every pending block, which stays pending). Open in read-write mode does it for the chunks
//! whose bitmap page does not read (`Damaged`, or the disk's `Io`; a gone disk fails the open:
//! R9), and only for them (R25): it records [`Event::SpaceRebuilt`], and the next commit writes
//! their bitmaps. A read-only open leaves such a chunk with only what open marks (the trees it
//! walks, the bitmap pages, the pending extents), and never gives a chunk back.
//! [`Pool::rebuild_space`] rebuilds every chunk on demand. Either reserves (as `Freeing`) one
//! metadata block per bitmap page the next commit rewrites; a rebuild that cannot is `NoSpace`
//! with nothing changed, an open rebuilds anyway (decision 10), and reserves only after its
//! release, which may make the room (`reserve_rebuilt`, R32). These
//! reservations, and the check's for a page it writes again, never raise the pressure when
//! refused (R24, alloc.rs `reserve_quiet`): a cache's writes may wait, kept roots may not go
//! for them. Revision 5 skips rebuilt bitmap pages and all older bitmap pages.
//! Revision 6 diagnosis continues to report a failed replica until its page
//! verifies or the last root referring to it leaves the retained set.
//!
//! **The rebuild's limit (Stage 5 B, supersedes R22).** A missing subtree,
//! blind ring position, invalid holder list or conflicting reference cannot
//! prove a block free. `rebuild_space` leaves allocation unchanged and
//! returns `Disk(Io)` for missing reads or `Damaged` for inconsistent
//! ownership or metadata. Revision 6 requires complete ownership at
//! writable open, even with no snapshots or quarantine. Prove and
//! reconstruct missing bitmaps before discarding any newer slot.
//! Legacy opens hold each affected chunk fully used ([`Event::SpaceHeld`],
//! alloc.rs). Nothing is allocated or freed in that chunk, and no commit
//! writes its page until a later writable open reads it successfully or
//! a complete ownership walk reconstructs the bitmap.

use crate::allocator::{COMMIT_RESERVE, Need, Purpose};
use crate::btree::{decode_node, node_ptr_ok};
use crate::chunks::{ChunkKind, ChunkMap};
use crate::data::decode_extent;
use crate::dir::decode_entry;
use crate::format::history::{
    DEAD_TREE, HISTORY_BITS, SNAPSHOT_RO, Shared, TY_HOLD, TY_RANGE, TY_REMOVAL, TY_SET, WORK_RO,
};
use crate::format::{
    BlockPtr, CHUNK_TREE, KIND_BITMAP, Key, MAX_HEIGHT, Node, POOL_TREE, PTR_BLOCKS_MAX, Slot,
    TY_CHUNK, TY_CLONE, TY_DEAD_VOLUME, TY_DEVICE, TY_DIR_ENTRY, TY_EXTENT, TY_INODE, TY_PENDING,
    TY_SNAPSHOT, TY_SPACE, TY_VOLUME, TY_VOLUME_NAME,
};
use crate::pool::{Pool, written_root};
use crate::ring::{COPIES, RING_SLOTS, read_ring_steps};
use crate::space::{bitmap_bytes, decode_pending, decode_ptr, pages};
use crate::store::{ReplicaFault, Store};
use crate::volume::{Catalogue, Named, Volumes, named_tree, tree_id};
use crate::{DamageKind, Disk, DiskError, Error, Event, ObjId, ROOT_OBJ};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

mod authority;
mod history;
mod kept;
mod layout;
mod steps;
pub use steps::CheckSteps;
pub(crate) use steps::{checkpoint, finish};

const FINDING_LIMIT: usize = 256;

/// Observation of a physical replica in one retained root. This is
/// evidence for a new check and never authorizes a repair on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicaFinding {
    pub commit: u64,
    pub pointer: BlockPtr,
    pub fault: ReplicaFault,
    /// The first verified file identity reaching this physical allocation.
    /// Additional holders must be discovered again before any repair.
    pub file: Option<FileRange>,
}

/// Private evidence from the owning tree, independent of path lookup.
/// The pointer gives the whole verification unit even for partial reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileRange {
    pub volume: crate::Guid,
    pub object: ObjId,
    pub owner: u32,
    pub data_generation: u64,
    /// Logical byte offset of the entire checksummed extent.
    pub offset: u64,
    /// File size at this generation, including any sparse regions.
    pub length: u64,
    pub snapshot: Option<u64>,
}

/// What [`Pool::check`] found (module header). Bitmap pages are a cache and never in `damaged`.
/// In read-only mode a chunk whose bitmap could not be read at open holds only what open marks:
/// it is left out of `leaked`, `doubly_used`, `free_recorded` and `free_recomputed` (R20).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckReport {
    /// Distinct blocks read and checked against their checksum (not copies).
    pub blocks_verified: u64,
    /// Revision 5 reports repairs (would repair on read-only opens).
    /// Revision 6 diagnosis never repairs or reports a repair.
    pub repaired: Vec<u64>,
    /// Failed physical reads and checksum mismatches, including a bad
    /// replica whose twin still supplied the requested bytes.
    pub replica_faults: Vec<ReplicaFinding>,
    /// More observations than the bounded report can describe.
    pub faults_truncated: bool,
    /// What could not be read, named once.
    pub damaged: Vec<DamagedItem>,
    /// Free blocks as the pool records them (read-only: not counting a chunk without a
    /// readable bitmap).
    pub free_recorded: u64,
    /// Free blocks as the kept roots and the pending lists need them.
    pub free_recomputed: u64,
    /// Blocks allocated that nothing needs.
    pub leaked: u64,
    /// Blocks needed and free, or needed twice.
    pub doubly_used: u64,
    /// Live volumes whose `next_obj` is at or below their highest object: the next create would
    /// meet an object in use (item 30).
    pub next_obj_behind: u64,
}

impl CheckReport {
    /// Nothing damaged, nothing leaked or used twice, and the free counts agree.
    pub fn is_clean(&self) -> bool {
        self.damaged.is_empty()
            && self.replica_faults.is_empty()
            && !self.faults_truncated
            && self.leaked == 0
            && self.doubly_used == 0
            && self.next_obj_behind == 0
            && self.free_recorded == self.free_recomputed
    }
}

/// Something the check could not read (module header "Damage, named once").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamagedItem {
    /// The volume's name; empty for the pool's own trees; `#` and the id for a removed volume.
    pub volume: String,
    /// The path from the volume's root directory (no leading `/`), when one leads to it.
    pub path: Option<Vec<u8>>,
    /// The object, when one can be named.
    pub obj: Option<ObjId>,
    /// How it is bad.
    pub what: DamageKind,
}

/// A kept root to walk.
struct Root {
    slot: Option<Slot>,
    commit: u64,
    history: u64,
    chunk: BlockPtr,
    pool: BlockPtr,
}

impl From<&Slot> for Root {
    fn from(slot: &Slot) -> Self {
        Self {
            slot: crate::format::STAGE6.then(|| slot.clone()),
            commit: slot.commit,
            history: slot.ro_compat & HISTORY_BITS,
            chunk: slot.chunk_root,
            pool: slot.pool_root,
        }
    }
}

/// What the walk knows of a block (an extent) it met.
struct Seen {
    ptr: BlockPtr,
    owner: Owner,
    newest: u64,
    root: usize,
    view: u64,
    bad: bool,
}

/// Physical identity alone grants no permission to share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Tree(u64),
    Data(u64),
    Bitmap(u64, u64),
    List(u64, u64),
}

/// What a parent says of a child before it is read: its level (`None` for a root) and the
/// bounds of its keys (`lo` inclusive, `hi` exclusive).
#[derive(Debug, Clone, Copy)]
struct Exp {
    level: Option<u8>,
    lo: Option<Key>,
    hi: Option<Key>,
}

impl Exp {
    const ROOT: Exp = Exp {
        level: None,
        lo: None,
        hi: None,
    };
}

/// A node that did not read: its key range and how it is bad.
struct Hurt {
    lo: Option<Key>,
    hi: Option<Key>,
    what: DamageKind,
}

/// What one tree's walk gives: its leaves in key order and
/// the nodes that did not read.
#[derive(Default)]
struct TreeOut {
    nodes: Vec<BlockPtr>,
    cursor_found: bool,
    leaves: Vec<Vec<(Key, Vec<u8>)>>,
    hurt: Vec<Hurt>,
    /// An earlier view already reported a shared subtree it could not read.
    missing_shared: bool,
}

/// What [`Walk::meet`] says of a pointer.
enum Meet {
    /// Not met before: read it.
    New,
    /// Met before (or refused): leave it.
    Shared,
    /// An identical pointer in a different view. Validate this occurrence too.
    Again,
}

/// A pending list of the newest root: the commit it was freed in, its extents.
type List = (u64, Vec<(u64, u16, u16)>);

/// A kept commit whose slot no longer reads, and how (`Unreadable` or `Checksum`).
type Missing = (u64, DamageKind);

/// A [`DamagedItem`] as a set orders it: volume, path, object, damage.
type ItemKey = (String, Option<Vec<u8>>, Option<u64>, u8);

/// The blocks of `a..a + n` inside `lo..hi`.
fn overlap(a: u64, n: u16, lo: u64, hi: u64) -> u64 {
    let end = a.saturating_add(u64::from(n)).min(hi);
    end.saturating_sub(a.max(lo))
}

/// Whether object `o`'s keys, `(o, TY_INODE, 0)` up to `(o + 1, 0, 0)`, meet `lo..hi`.
fn span_meets(o: u64, lo: Option<Key>, hi: Option<Key>) -> bool {
    let first = Key {
        obj: o,
        ty: TY_INODE,
        off: 0,
    };
    let below_hi = hi.is_none_or(|h| first < h);
    let above_lo = match (lo, o.checked_add(1)) {
        (Some(l), Some(next)) => {
            Key {
                obj: next,
                ty: 0,
                off: 0,
            } > l
        }
        _ => true,
    };
    below_hi && above_lo
}

/// One walk over the kept roots: the check's, or a rebuild's.
struct Walk {
    /// The chunk size: a logical address's chunk is `addr / cb`.
    cb: u64,
    /// Verify file contents during diagnosis, including revision 6 history.
    read_data: bool,
    search: Option<crate::repair::fallback::Search>,
    view: u64,
    allow_clones: bool,
    layout: Option<ChunkMap>,
    uncertain: bool,
    list: Option<(u64, u64)>,
    /// The bitmaps were rebuilt since the last commit: the newest root's bitmap pages are a
    /// cache nothing reads any more (the next commit replaces them), reached and not read.
    stale_bitmaps: bool,
    /// The chunks whose newest bitmap page did not read: a cache, never damage (R20).
    bad_pages: BTreeSet<u64>,
    /// A node of a tree, or a kept root's slot, the disk could not read (`Unreadable`): what is
    /// below it is not known, so a rebuild may free nothing on this walk (R25).
    unreadable: bool,
    /// A kept root's slot the disk could not read: that root is kept and cannot be walked, so
    /// nothing allocated counts as leaked (it may reach it) (R25).
    blind_root: bool,
    /// Place in the walk (0 = newest). For identical consecutive trees
    /// validate against the earliest cut, retain the latest for ownership.
    root: usize,
    commit: u64,
    latest: u64,
    /// Read this root's file data.
    data: bool,
    /// Highest verified live key per selected volume, excluding detached and saved trees.
    last_objects: BTreeMap<u64, u64>,
    seen: BTreeMap<u64, Seen>,
    /// Nodes that read and decoded, for a walk that does not read file data.
    kept: kept::Kept,
    /// The recomputed set, per chunk (bit layout of alloc.rs).
    bits: BTreeMap<u64, Vec<u8>>,
    /// Recomputed blocks in no chunk of the map.
    outside: BTreeSet<u64>,
    doubly: u64,
    verified: u64,
    repaired: BTreeSet<u64>,
    faults: BTreeMap<(u64, u8), ReplicaFinding>,
    faults_truncated: bool,
    damaged: Vec<DamagedItem>,
    /// The items in `damaged`, to report each once.
    named: BTreeSet<ItemKey>,
}

impl Walk {
    fn proven(&self) -> bool {
        !self.uncertain
            && !self.unreadable
            && self.damaged.is_empty()
            && self.doubly == 0
            && self.outside.is_empty()
    }

    /// Only the selected live volumes can allocate new object numbers.
    fn valid_object_numbers(&self, vols: &Volumes) -> bool {
        self.last_objects
            .iter()
            .all(|(id, obj)| vols.live.get(id).is_some_and(|v| *obj < v.next_obj))
    }

    fn new(cb: u64, read_data: bool) -> Walk {
        Walk {
            cb,
            read_data,
            search: None,
            view: 0,
            allow_clones: false,
            layout: None,
            uncertain: false,
            list: None,
            stale_bitmaps: false,
            bad_pages: BTreeSet::new(),
            unreadable: false,
            blind_root: false,
            root: 0,
            commit: 0,
            latest: 0,
            data: false,
            last_objects: BTreeMap::new(),
            seen: BTreeMap::new(),
            kept: kept::Kept::default(),
            bits: BTreeMap::new(),
            outside: BTreeSet::new(),
            doubly: 0,
            verified: 0,
            repaired: BTreeSet::new(),
            faults: BTreeMap::new(),
            faults_truncated: false,
            damaged: Vec::new(),
            named: BTreeSet::new(),
        }
    }

    fn item(&mut self, volume: &str, path: Option<Vec<u8>>, obj: Option<u64>, what: DamageKind) {
        let key = (String::from(volume), path.clone(), obj, what as u8);
        if self.named.insert(key) {
            self.damaged.push(DamagedItem {
                volume: String::from(volume),
                path,
                obj: obj.map(ObjId),
                what,
            });
        }
    }

    /// Damage of the pool's own metadata.
    fn pool_item(&mut self, what: DamageKind) {
        self.item("", None, None, what);
    }

    /// Adds `addr..addr + blocks` to the recomputed set; returns how many of them were in it.
    fn mark(&mut self, map: &ChunkMap, addr: u64, blocks: u16) -> u64 {
        let len = bitmap_bytes(self.cb);
        let mut again = 0;
        for i in 0..u64::from(blocks) {
            let Some(b) = addr.checked_add(i) else { break };
            let (index, off) = (b / self.cb, b % self.cb);
            if map.get(index).is_none() {
                if !self.outside.insert(b) {
                    again += 1;
                }
                continue;
            }
            let bits = self.bits.entry(index).or_insert_with(|| vec![0; len]);
            let bit = 1u8 << (off % 8);
            if let Some(x) = usize::try_from(off / 8).ok().and_then(|i| bits.get_mut(i)) {
                if *x & bit != 0 {
                    again += 1;
                }
                *x |= bit;
            }
        }
        again
    }

    /// One visit per distinct extent per view. Revisit the children of shared
    /// nodes with this parent's bounds. A global visited bit would lose the
    /// multiplicity of data references in the older view.
    fn meet(&mut self, map: &ChunkMap, ptr: &BlockPtr, owner: Owner) -> Meet {
        let index = ptr.addr / self.cb;
        let expected = match owner {
            Owner::Tree(CHUNK_TREE) => ChunkKind::System,
            Owner::Data(_) => ChunkKind::Data,
            _ => ChunkKind::Meta,
        };
        // Each map is injective over both stripes (ChunkMap::insert).
        // If a reachable mapping changed, this walk cannot prove ownership.
        if ptr.birth > self.commit
            || map.locate(ptr.addr, ptr.blocks).is_err()
            || map.get(index).is_none_or(|c| {
                c.kind != expected && !(expected == ChunkKind::Data && c.kind.is_data())
            })
            || self
                .layout
                .as_ref()
                .is_some_and(|m| m.get(index) != map.get(index))
        {
            self.uncertain = true;
            if self.layout.is_some() {
                return Meet::Shared;
            }
        }
        let Some(s) = self.seen.get_mut(&ptr.addr) else {
            self.seen.insert(
                ptr.addr,
                Seen {
                    ptr: *ptr,
                    owner,
                    newest: self.latest,
                    root: self.root,
                    view: self.view,
                    bad: false,
                },
            );
            self.doubly += self.mark(map, ptr.addr, ptr.blocks);
            return Meet::New;
        };
        if s.ptr != *ptr || s.owner != owner || (s.root == self.root && s.view == self.view) {
            self.doubly += u64::from(ptr.blocks);
            return Meet::Shared;
        }
        if s.bad {
            return Meet::Shared;
        }
        s.root = self.root;
        s.view = self.view;
        Meet::Again
    }

    /// Reads every copy of the block `ptr` names. Count distinct blocks once.
    async fn block<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        ptr: &BlockPtr,
        first: bool,
    ) -> Result<Result<Vec<u8>, DamageKind>, Error> {
        checkpoint().await;
        // meet() has already checked that a reachable retained mapping
        // agrees with the selected owner. Read through the referring map.
        let c = if crate::format::STAGE6 {
            let map = self.layout.as_ref().ok_or(Error::Invalid)?;
            store.inspect_replicas(ptr, Some(map))?
        } else {
            store.read_all(ptr)?
        };
        if crate::format::STAGE6 && self.read_data {
            for fault in c.faults.into_iter().flatten() {
                let key = (ptr.addr, fault.replica);
                if self.faults.contains_key(&key) {
                    continue;
                }
                if self.faults.len() == FINDING_LIMIT {
                    self.faults_truncated = true;
                    break;
                }
                self.faults.insert(
                    key,
                    ReplicaFinding {
                        commit: self.latest,
                        pointer: *ptr,
                        fault,
                        file: None,
                    },
                );
            }
        }
        if first && (!crate::format::STAGE6 || c.bytes.is_ok()) {
            self.verified = self.verified.saturating_add(u64::from(ptr.blocks));
        }
        // An evicted node can encounter a newly failed twin on a later
        // read. Remember that repair too, including for the final flush.
        if c.repaired {
            self.repaired.insert(ptr.addr);
        }
        Ok(c.bytes)
    }

    /// The node `ptr` names in tree `tree`, with every check of a tree read.
    async fn node<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        tree: u64,
        ptr: &BlockPtr,
        exp: Exp,
        first: bool,
    ) -> Result<Result<Node, DamageKind>, Error> {
        if let Err(what) = node_ptr_ok(ptr, exp.level) {
            return Ok(Err(what));
        }
        // Re-decoding is intentional. A shared node in a second root
        // has new key bounds and contributes its own references. meet()
        // has already checked owner, physical mapping and birth for it.
        if !self.read_data
            && !first
            && let Some(block) = self.kept.get(ptr)
        {
            return Ok(decode_node(&block, ptr, tree, exp.lo, exp.hi));
        }
        let bytes = match self.block(store, ptr, first).await? {
            Ok(bytes) => bytes,
            Err(what) => return Ok(Err(what)),
        };
        let mut node = decode_node(&bytes, ptr, tree, exp.lo, exp.hi);
        if !self.read_data
            && let Ok(node) = &mut node
        {
            kept::strip(node);
            if !self.repaired.contains(&ptr.addr) {
                self.kept.put(ptr, node);
            }
        }
        Ok(node)
    }

    /// Walks the subtree of `ptr` in tree `tree`, from `cursor` on for a dead tree.
    #[allow(clippy::too_many_arguments)]
    async fn tree<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        tree: u64,
        ptr: &BlockPtr,
        exp: Exp,
        cursor: Option<Key>,
        depth: usize,
        out: &mut TreeOut,
    ) -> Result<(), Error> {
        checkpoint().await;
        let owner = self
            .list
            .map_or(Owner::Tree(tree), |(v, n)| Owner::List(v, n));
        let first = match self.meet(store.chunks(), ptr, owner) {
            Meet::New => true,
            Meet::Shared => {
                out.missing_shared |= self.seen.get(&ptr.addr).is_some_and(|s| s.bad);
                return Ok(());
            }
            Meet::Again => false,
        };
        let node = match self.node(store, tree, ptr, exp, first).await? {
            Ok(node) if depth < MAX_HEIGHT => node,
            got => {
                if let Some(s) = self.seen.get_mut(&ptr.addr) {
                    s.bad = true;
                }
                let what = got.err().unwrap_or(DamageKind::Tree);
                if what == DamageKind::Unreadable {
                    self.unreadable = true;
                }
                out.hurt.push(Hurt {
                    lo: exp.lo,
                    hi: exp.hi,
                    what,
                });
                return Ok(());
            }
        };
        out.nodes.push(*ptr);
        match node {
            Node::Leaf { items, .. } => {
                out.leaves.push(items);
            }
            Node::Interior { level, items, .. } => {
                let Some(below) = level.checked_sub(1) else {
                    return Ok(());
                };
                for (i, (lo, child)) in items.iter().enumerate() {
                    let hi = items.get(i + 1).map(|e| e.0).or(exp.hi);
                    if cursor == Some(*lo) {
                        out.cursor_found = true;
                    }
                    // Released by the walk already: maybe free and written over.
                    if cursor.is_some_and(|c| hi.is_some_and(|h| h <= c)) {
                        continue;
                    }
                    // Only a child whose range holds the cursor is partly released.
                    let from = cursor.filter(|c| c > lo && below > 0);
                    let exp = Exp {
                        level: Some(below),
                        lo: Some(*lo),
                        hi,
                    };
                    alloc::boxed::Box::pin(self.tree(
                        store,
                        tree,
                        child,
                        exp,
                        from,
                        depth + 1,
                        out,
                    ))
                    .await?;
                }
            }
        }
        Ok(())
    }

    /// Makes room after a root. A block is in use from its birth until it is
    /// freed, so an older root hardly ever reaches what this one does not.
    fn forget_unreached(&mut self) {
        let (seen, root) = (&self.seen, self.root);
        self.kept
            .retain(|addr| seen.get(&addr).is_some_and(|s| s.root == root));
    }

    /// Walks one kept root. Read its own chunk table before interpreting
    /// any volume address through the selected pool's mapping.
    async fn walk_root<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        r: &Root,
        i: usize,
        lists: &mut Vec<List>,
        pool_uuid: [u8; 16],
    ) -> Result<(), Error> {
        let newest = i == 0;
        self.root = i;
        self.view = 0;
        self.commit = r.commit;
        self.data = self.read_data && (newest || crate::format::STAGE6);
        self.allow_clones = r.history
            & (crate::format::history::HISTORY_RO | crate::format::history::CLONE_RO)
            != 0;
        let size = store.chunks().pool_blocks();
        self.layout = None;
        if let Some(slot) = &r.slot {
            match layout::bootstrap(size, self.cb, slot) {
                Ok(map) => self.layout = Some(map),
                Err(what) => {
                    self.uncertain = true;
                    self.pool_item(what);
                    return Ok(());
                }
            }
        }
        let mut chunks = TreeOut::default();
        self.tree(store, CHUNK_TREE, &r.chunk, Exp::ROOT, None, 0, &mut chunks)
            .await?;
        for h in &chunks.hurt {
            checkpoint().await;
            self.pool_item(h.what);
        }
        // A partial map may still contain the device and every bootstrap
        // stripe. A missing leaf could conceal a second physical owner.
        if crate::format::STAGE6 && (!chunks.hurt.is_empty() || chunks.missing_shared) {
            self.uncertain = true;
            self.pool_item(DamageKind::Tree);
            return Ok(());
        }
        let map = store.chunks();
        let items = chunks.leaves.into_iter().flatten();
        let layout = if let (Some(slot), Some(bootstrap)) = (&r.slot, &self.layout) {
            match layout::decode(size, self.cb, slot, bootstrap, items).await {
                Ok(map) => map,
                Err(what) => {
                    self.uncertain = true;
                    self.pool_item(what);
                    return Ok(());
                }
            }
        } else {
            let mut layout = ChunkMap::for_pool(size, self.cb)?;
            for (k, v) in items {
                checkpoint().await;
                match k.ty {
                    TY_CHUNK if k.off == 0 => {
                        if crate::space::decode_chunk(k.obj, &v)
                            .and_then(|c| layout.insert(c))
                            .is_err()
                        {
                            self.pool_item(DamageKind::Decode);
                        }
                    }
                    TY_DEVICE if k.off == 0 && crate::space::device_value_ok(&v) => {}
                    _ => self.pool_item(DamageKind::Decode),
                }
            }
            layout
        };
        for p in chunks.nodes {
            checkpoint().await;
            if layout.get(p.addr / self.cb) != map.get(p.addr / self.cb) {
                self.uncertain = true;
            }
        }
        self.layout = Some(layout);
        let mut out = TreeOut::default();
        self.tree(store, POOL_TREE, &r.pool, Exp::ROOT, None, 0, &mut out)
            .await?;
        for h in &out.hurt {
            checkpoint().await;
            self.pool_item(h.what);
        }
        let mut vols = Vec::new();
        let mut table = Vec::new();
        let mut catalogue = Catalogue::default();
        let mut records = crate::snapshot::Records::default();
        for (k, v) in out.leaves.into_iter().flatten() {
            checkpoint().await;
            match k.ty {
                TY_SPACE => match decode_ptr(&v) {
                    Ok(p) if p.kind == KIND_BITMAP && p.blocks == 1 && p.level == 0 => {
                        if let Meet::New =
                            self.meet(store.chunks(), &p, Owner::Bitmap(k.obj, k.off))
                            && ((newest && !self.stale_bitmaps)
                                || (crate::format::STAGE6 && self.read_data))
                            && self.block(store, &p, true).await?.is_err()
                            && newest
                        {
                            self.bad_pages.insert(k.obj);
                        }
                    }
                    _ => self.pool_item(DamageKind::Decode),
                },
                TY_PENDING => {
                    if k.obj == 0 || k.obj > r.commit {
                        self.pool_item(DamageKind::Decode);
                    }
                    if newest {
                        match decode_pending(&v) {
                            Ok(extents) => lists.push((k.obj, extents)),
                            Err(what) => self.pool_item(what),
                        }
                    }
                }
                TY_VOLUME | TY_DEAD_VOLUME => {
                    match named_tree(&k, &v) {
                        Ok(Some(n)) => vols.push(n),
                        Ok(None) => {}
                        Err(what) => self.pool_item(what),
                    }
                    if r.history != 0 {
                        table.push((k, v, r.pool.addr));
                    }
                }
                crate::integrity::TY_INTEGRITY
                    if crate::format::STAGE6
                        && r.history & crate::format::history::POLICY_RO != 0 =>
                {
                    if let Err(what) = records.add_integrity(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                crate::scrub::TY_SCRUB
                    if crate::format::STAGE6
                        && r.history & crate::format::history::POLICY_RO != 0 =>
                {
                    if let Err(what) = records.add_scrub(k, &v, pool_uuid, r.slot.as_ref()) {
                        self.pool_item(what);
                    }
                }
                crate::protection::TY_CONVERSION
                    if crate::format::STAGE6
                        && r.history & crate::format::history::POLICY_RO != 0 =>
                {
                    if let Err(what) = records.add_conversion(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                crate::format::history::TY_STAGE
                    if r.history & crate::format::history::CLONE_RO != 0
                        && records.stage.is_none() =>
                {
                    match crate::clone::Stage::decode(k, &v) {
                        Ok(s) => records.stage = Some(s),
                        Err(what) => self.pool_item(what),
                    }
                }
                crate::snapshot::timing::TY_CLOCK..=crate::snapshot::timing::TY_NOTICE
                    if r.history & crate::format::history::TIME_RO != 0 =>
                {
                    if let Err(what) = records.load_time(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                crate::recovery::TY_RECOVERY if r.history & crate::recovery::RECOVERY_RO != 0 => {
                    if let Err(what) = records.add_recovery(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                crate::snapshot::spans::TY_TRACE
                    if r.history & crate::snapshot::spans::PURGE_RO != 0 =>
                {
                    if let Err(what) = catalogue.add_trace(k, &v) {
                        self.pool_item(what);
                    }
                }
                crate::snapshot::spans::TY_SPAN
                    if r.history & crate::snapshot::spans::PURGE_RO != 0 =>
                {
                    if let Err(what) = catalogue.add_span(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                crate::snapshot::TY_RESULT
                    if r.history & crate::format::history::POLICY_RO != 0 =>
                {
                    if let Err(what) = records.add_result(k, &v, r.commit) {
                        self.pool_item(what);
                    }
                }
                TY_RANGE | TY_REMOVAL if r.history & WORK_RO != 0 => {
                    if let Err(what) = records.add_work(k, &v) {
                        self.pool_item(what);
                    }
                }
                TY_SET | TY_HOLD if r.history & SNAPSHOT_RO != 0 => {
                    if let Err(what) = records.add(k, &v) {
                        self.pool_item(what);
                    }
                }
                TY_SNAPSHOT
                    if r.history & (crate::format::history::HISTORY_RO | SNAPSHOT_RO) != 0 =>
                {
                    if let Err(what) = catalogue.add(k, &v) {
                        self.pool_item(what);
                    }
                }
                TY_VOLUME_NAME => {}
                #[cfg(test)]
                crate::pool::TY_TEST => {}
                _ => self.pool_item(DamageKind::Decode),
            }
        }
        let mut holders = history::Holders::default();
        let mut eligible = BTreeSet::new();
        if r.history != 0 {
            match Volumes::load(&table) {
                Ok(vs) => {
                    if let Err(what) = records.validate_integrity(&vs) {
                        self.pool_item(what);
                    }
                    if let Err(what) = records.validate_conversions(pool_uuid, &vs) {
                        self.pool_item(what);
                    }
                    if r.history & crate::pool::KNOWN_RO_COMPAT != 0
                        && let Err(what) = records.validate_work(&catalogue, &vs, r.commit)
                    {
                        self.pool_item(what);
                    }
                    if r.history & crate::format::history::TIME_RO != 0
                        && let Err(what) = records.check_time(&vs, &catalogue)
                    {
                        self.pool_item(what);
                    }
                    if r.history & SNAPSHOT_RO != 0
                        && let Err(what) = records.validate(&catalogue, &vs)
                    {
                        self.pool_item(what);
                    }
                    if let Err(what) = catalogue.validate(&vs, r.commit, size) {
                        self.pool_item(what);
                    }
                    eligible.extend(vs.live.iter().filter_map(|(&id, v)| {
                        (v.kind != crate::VolumeKind::Service).then_some(id)
                    }));
                }
                Err(_) => self.pool_item(DamageKind::Decode),
            }
        }
        for n in &vols {
            let tracked = matches!(n, Named::Live{id,..} if eligible.contains(id));
            self.volume(
                store,
                n,
                newest,
                tracked.then_some(&mut holders),
                Some(&records),
            )
            .await?;
        }
        self.history(store, &catalogue, &mut holders).await?;
        if self.uncertain {
            self.pool_item(DamageKind::Tree);
        }
        Ok(())
    }

    /// Count data references in this view even if another root already
    /// verified their bytes. Clone records sort before all ordinary objects.
    async fn volume<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        n: &Named,
        newest: bool,
        mut holders: Option<&mut history::Holders>,
        records: Option<&crate::snapshot::Records>,
    ) -> Result<(), Error> {
        let start = Key {
            obj: 0,
            ty: 0,
            off: 0,
        };
        let (id, root, cursor, name, can_share) = match n {
            Named::Live { id, name, root, .. } => (*id, *root, None, Some(name), holders.is_some()),
            Named::Dead {
                id,
                root,
                cursor,
                kind,
            } => (
                *id,
                *root,
                Some(*cursor).filter(|c| *c > start),
                None,
                *kind != crate::VolumeKind::Service && *cursor == start,
            ),
        };
        let tree = tree_id(id)?;
        let mut out = TreeOut::default();
        self.tree(store, tree, &root, Exp::ROOT, cursor, 0, &mut out)
            .await?;
        if cursor.is_some() && !out.cursor_found && out.hurt.is_empty() {
            self.pool_item(DamageKind::Tree);
        }
        // Observe the verified tree directly. A second lookup through the
        // live cache could hide damage and enqueue a foreground repair.
        if crate::format::STAGE6
            && newest
            && name.is_some()
            && self.view == 0
            && let Some((key, _)) = out.leaves.last().and_then(|leaf| leaf.last())
        {
            self.last_objects.insert(id, key.obj);
        }
        // Detached and privately staged extents still contribute to the
        // live table. A saved root always supplies its own table instead.
        let stage = records.and_then(|r| r.stage).filter(|s| s.vol.0 == id);
        let mut staged = 0u64;
        let mut last_staged = None;
        let mut sources = BTreeMap::new();
        let mut same_revision = false;
        let mut ranges = Vec::new();
        if let Some(records) = records {
            for (_, work) in records.ranges.range((id, 0)..=(id, u64::MAX)) {
                let mut part = TreeOut::default();
                self.tree(store, tree, &work.root, Exp::ROOT, None, 0, &mut part)
                    .await?;
                if part.leaves.iter().all(Vec::is_empty) {
                    self.pool_item(DamageKind::Tree);
                }
                out.nodes.append(&mut part.nodes);
                out.hurt.append(&mut part.hurt);
                ranges.push((Some(*work), part.leaves));
            }
        }
        if let Some(h) = holders.as_deref_mut() {
            for ptr in &out.nodes {
                checkpoint().await;
                h.record(id, self.view, *ptr);
            }
        }
        let mut entries = Vec::new();
        let mut bad = Vec::new();
        let mut candidate = self.search.as_ref().and_then(|s| s.begin(n));
        let mut claims = BTreeMap::new();
        for (work, leaves) in core::iter::once((None, out.leaves)).chain(ranges) {
            let mut last_end = None;
            let mut file = None;
            let mut identity = None;
            for (k, v) in leaves.into_iter().flatten() {
                checkpoint().await;
                // An invalid inode is damage even if all file contents are
                // inline and there is no extent to expose a missing owner.
                let named = work.is_none() && name.is_some();
                if k.ty == TY_INODE && (crate::format::STAGE6 || self.allow_clones && named) {
                    file = None;
                    identity = None;
                    match crate::object::Inode::decode(&v) {
                        _ if crate::format::STAGE6 && k.off != 0 => {
                            bad.push((k.obj, DamageKind::Decode))
                        }
                        Err(what) if crate::format::STAGE6 => bad.push((k.obj, what)),
                        Ok(inode) if inode.kind == crate::ObjKind::File => {
                            file = Some(k.obj);
                            if named && let Some(src) = &mut candidate {
                                src.inode(k.obj, &inode);
                            }
                            if crate::format::STAGE6
                                && self.read_data
                                && named
                                && let Named::Live { uuid, .. } = n
                            {
                                identity = Some((*uuid, k.obj, inode));
                            }
                        }
                        _ => {}
                    }
                }
                // Detached work can start after its former inode. In a named
                // view only the private staging prefix may omit its owner.
                if named
                    && ((self.allow_clones && k.ty == TY_EXTENT)
                        || crate::format::STAGE6
                            && !out.missing_shared
                            && out.hurt.is_empty()
                            && matches!(k.ty, TY_EXTENT | crate::format::TY_INLINE))
                    && file != Some(k.obj)
                    && !stage.is_some_and(|s| s.obj.0 == k.obj)
                {
                    self.pool_item(DamageKind::Tree);
                }
                if let Some(stage) = stage
                    && work.is_none()
                {
                    if k.obj == stage.obj.0 {
                        if k.ty != TY_EXTENT
                            || k.off > stage.last
                            || (same_revision && sources.get(&k.off) != Some(&v))
                        {
                            self.pool_item(DamageKind::Tree);
                        }
                        last_staged = Some(k.off);
                        staged += 1;
                    } else if k.obj == stage.source.0 {
                        if k.ty == TY_INODE {
                            same_revision = crate::object::Inode::decode(&v).is_ok_and(|i| {
                                i.data_gen == stage.revision
                                    && i.size == stage.size
                                    && i.kind == crate::ObjKind::File
                            });
                        } else if same_revision && k.ty == TY_EXTENT && k.off <= stage.last {
                            sources.insert(k.off, v.clone());
                        }
                    }
                }
                if work.is_some_and(|r| !r.accepts(k)) {
                    self.pool_item(DamageKind::Tree);
                }
                match k.ty {
                    TY_DIR_ENTRY => match decode_entry(&v) {
                        Some((o, _, name)) => {
                            if stage.is_some_and(|s| s.obj == o) {
                                self.pool_item(DamageKind::Tree);
                            }
                            // Only a diagnosis says which path is damaged.
                            if self.read_data {
                                entries.push((k.obj, name.to_vec(), o.0));
                            }
                        }
                        None => bad.push((k.obj, DamageKind::Decode)),
                    },
                    TY_CLONE if self.allow_clones && can_share && work.is_none() => {
                        match Shared::decode(k, &v) {
                            Ok(c) => {
                                if claims.insert(k.off, (c, BTreeSet::new())).is_some() {
                                    self.pool_item(DamageKind::Tree);
                                }
                            }
                            Err(what) => self.pool_item(what),
                        }
                    }
                    TY_EXTENT => match decode_extent(k.off, &v) {
                        Ok(p) => {
                            if work.is_some_and(|r| p.birth >= r.retired) {
                                self.pool_item(DamageKind::Tree);
                            }
                            if last_end.is_some_and(|(o, end)| k.obj == o && k.off < end) {
                                bad.push((k.obj, DamageKind::Tree));
                            }
                            last_end =
                                Some((k.obj, k.off + u64::from(p.blocks) * crate::BLOCK as u64));
                            if named && let Some(src) = &mut candidate {
                                src.extent(k.obj, k.off, p);
                            }
                            if let Some((claim, objects)) = claims.get_mut(&p.addr) {
                                if claim.ptr != p
                                    || !objects.insert(k.obj)
                                    || objects.len() > claim.count as usize
                                {
                                    bad.push((k.obj, DamageKind::Tree));
                                    self.doubly += u64::from(p.blocks);
                                } else if objects.len() > 1 {
                                    continue;
                                }
                            }
                            if let Some(h) = holders.as_deref_mut() {
                                h.record(id, self.view, p);
                            }
                            if let Meet::New = self.meet(store.chunks(), &p, Owner::Data(id))
                                && self.data
                            {
                                if let Err(what) = self.block(store, &p, true).await? {
                                    bad.push((k.obj, what));
                                }
                                if let Some((uuid, object, inode)) = &identity
                                    && *object == k.obj
                                {
                                    for replica in 0..2 {
                                        if let Some(f) = self.faults.get_mut(&(p.addr, replica)) {
                                            f.file = Some(FileRange {
                                                volume: *uuid,
                                                object: ObjId(k.obj),
                                                owner: inode.uid,
                                                data_generation: inode.data_gen,
                                                offset: k.off,
                                                length: inode.size,
                                                snapshot: (self.view != 0).then_some(self.view),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        Err(what) => bad.push((k.obj, what)),
                    },
                    crate::format::TY_INLINE
                        if crate::format::STAGE6 && (k.off != 0 || v.len() > crate::INLINE_MAX) =>
                    {
                        bad.push((k.obj, DamageKind::Decode));
                    }
                    TY_INODE | crate::format::TY_INLINE => {}
                    _ => bad.push((k.obj, DamageKind::Decode)),
                }
            }
        }
        if let (Some(search), Some(src)) = (&mut self.search, candidate)
            && out.hurt.is_empty()
            && !out.missing_shared
            && bad.is_empty()
            && !self.uncertain
        {
            search.consider(store, src).await?;
        }
        if let Some(s) = stage
            && (s.count != staged
                || last_staged != Some(s.last)
                || same_revision && sources.len() as u64 != staged)
        {
            self.pool_item(DamageKind::Tree);
        }
        if claims
            .values()
            .any(|(c, objects)| c.count as usize != objects.len())
        {
            self.pool_item(DamageKind::Tree);
        }
        match name {
            Some(name) if newest => self.name_damage(name, &entries, &out.hurt, &bad).await,
            _ => {
                let label = name.cloned().unwrap_or_else(|| format!("#{id}"));
                for h in &out.hurt {
                    checkpoint().await;
                    self.item(&label, None, None, h.what);
                }
                for &(o, what) in &bad {
                    checkpoint().await;
                    self.item(&label, None, Some(o), what);
                }
            }
        }
        Ok(())
    }

    /// Names the damage of a live volume's tree in the newest root (module header).
    async fn name_damage(
        &mut self,
        volume: &str,
        entries: &[(u64, Vec<u8>, u64)],
        hurt: &[Hurt],
        bad: &[(u64, DamageKind)],
    ) {
        if bad.is_empty() && hurt.is_empty() {
            return;
        }
        let mut kids: BTreeMap<u64, Vec<(&[u8], u64)>> = BTreeMap::new();
        let mut led = BTreeSet::from([ROOT_OBJ.0]);
        for (d, name, o) in entries {
            checkpoint().await;
            kids.entry(*d).or_default().push((name, *o));
            led.insert(*o);
        }
        // Paths from the root directory, each directory once, shortest first.
        let mut paths: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        paths.insert(ROOT_OBJ.0, Vec::new());
        let mut todo = VecDeque::from([ROOT_OBJ.0]);
        let mut walked = BTreeSet::new();
        while let Some(d) = todo.pop_front() {
            checkpoint().await;
            if !walked.insert(d) {
                continue;
            }
            let base = paths.get(&d).cloned().unwrap_or_default();
            for &(name, o) in kids.get(&d).map(Vec::as_slice).unwrap_or(&[]) {
                checkpoint().await;
                if paths.contains_key(&o) {
                    continue;
                }
                let mut p = base.clone();
                if !p.is_empty() {
                    p.push(b'/');
                }
                p.extend_from_slice(name);
                paths.insert(o, p);
                if kids.contains_key(&o) {
                    todo.push_back(o);
                }
            }
        }
        // What a readable entry leads to, and the root directory.
        for h in hurt {
            checkpoint().await;
            let from = h.lo.map_or(0, |k| k.obj);
            let to = h.hi.map_or(u64::MAX, |k| k.obj);
            let mut found = false;
            if from <= to {
                for &o in led.range(from..=to) {
                    checkpoint().await;
                    if span_meets(o, h.lo, h.hi) {
                        found = true;
                        self.item(volume, paths.get(&o).cloned(), Some(o), h.what);
                    }
                }
            }
            if !found {
                self.item(volume, None, None, h.what);
            }
        }
        for &(o, what) in bad {
            checkpoint().await;
            self.item(volume, paths.get(&o).cloned(), Some(o), what);
        }
    }

    /// The newest root's pending lists (module header): each block pending once and reached by
    /// no kept root at or after the commit that released it; those not released yet
    /// (`freed_in > oldest`, or still in the allocator's pending set `still`: a wipe that
    /// failed, R26, or a chunk held, R25) are recomputed.
    async fn pending(
        &mut self,
        map: &ChunkMap,
        lists: &[List],
        oldest: u64,
        still: &BTreeMap<(u64, u64), u16>,
    ) {
        let mut at: BTreeMap<u64, u16> = BTreeMap::new();
        for (freed_in, extents) in lists {
            for &(addr, blocks, _) in extents {
                checkpoint().await;
                let end = addr.saturating_add(u64::from(blocks));
                let lo = addr.saturating_sub(u64::from(PTR_BLOCKS_MAX));
                for (&a, &n) in at.range(lo..end) {
                    self.doubly += overlap(a, n, addr, end);
                }
                at.insert(addr, blocks);
                for (&a, s) in self.seen.range(lo..end) {
                    if s.newest >= *freed_in {
                        self.doubly += overlap(a, s.ptr.blocks, addr, end);
                    }
                }
                if *freed_in > oldest || still.contains_key(&(*freed_in, addr)) {
                    self.mark(map, addr, blocks);
                }
            }
        }
    }

    /// Recorded against recomputed over the chunks of the map but those in `skip` (read-only:
    /// no bitmap read at open, R20): (leaked, doubly used, free recomputed, free recorded).
    async fn compare<D: Disk>(
        &self,
        store: &Store<D>,
        skip: &BTreeSet<u64>,
    ) -> (u64, u64, u64, u64) {
        let map = store.chunks();
        let cb = map.chunk_blocks();
        let zeros = vec![0u8; bitmap_bytes(cb)];
        let mut leaked = 0u64;
        let mut doubly = self.outside.len() as u64;
        let mut free = map.device_free();
        let mut recorded = store.free_blocks();
        for c in map.iter() {
            checkpoint().await;
            let rec = store.space().bitmap(c.index).unwrap_or(&[]);
            if skip.contains(&c.index) {
                let used: u64 = rec.iter().map(|x| u64::from(x.count_ones())).sum();
                if !map.retired(c.index) && !map.is_claim(c) {
                    recorded = recorded.saturating_sub(cb.saturating_sub(used));
                }
                continue;
            }
            let new = self.bits.get(&c.index).unwrap_or(&zeros);
            let mut used = 0u64;
            for (i, &n) in new.iter().enumerate() {
                let r = rec.get(i).copied().unwrap_or(0);
                // A kept root that cannot be walked may reach every block allocated (R25).
                let n = if self.blind_root { n | r } else { n };
                leaked += u64::from((r & !n).count_ones());
                doubly += u64::from((!r & n).count_ones());
                used += u64::from(n.count_ones());
            }
            // Compare all ownership bits, even when no new allocation
            // may consume the unused positions in this chunk.
            if !map.retired(c.index) && !map.is_claim(c) {
                free += cb.saturating_sub(used);
            }
        }
        (leaked, doubly, free, recorded)
    }
}

impl<D: Disk> Pool<D> {
    /// Verifies everything the kept roots reach, names what cannot be read and compares the
    /// allocation with what is needed (module header). Returns `Invalid` for uncommitted changes,
    /// `Failed` for a failed pool and `Disk(Gone)` for a lost disk. A read-only pool writes nothing.
    pub fn check(&mut self) -> Result<CheckReport, Error> {
        finish(self.check_inner())
    }

    /// Drive the same diagnosis in bounded units, holding this view for
    /// the lifetime of the cursor. Dropping the cursor cancels the walk.
    /// In revision 6 one unit reads at most two physical copies of one
    /// extent (256 KiB combined), one metadata pair or one slot. Legacy
    /// read-only checks may also descend one tree path per unit. Budgets
    /// bound disk work, not elapsed time or the memory for the report.
    /// Legacy writable checks can repair and must finish synchronously.
    pub fn check_steps(&mut self) -> Result<CheckSteps<'_>, Error> {
        self.usable()?;
        if !crate::format::STAGE6 && !self.store.is_read_only() {
            return Err(Error::ReadOnly);
        }
        Ok(CheckSteps::new(self.check_inner()))
    }

    pub(crate) async fn check_inner(&mut self) -> Result<CheckReport, Error> {
        self.usable()?;
        if self.uncommitted() {
            return Err(Error::Invalid);
        }
        let w = self.walk_all(true).await?;
        let mut skip = self.unread_bitmaps.clone();
        skip.extend(self.store.space().held());
        let (leaked, doubly, free_recomputed, free_recorded) = w.compare(&self.store, &skip).await;
        if !crate::format::STAGE6 && !self.store.is_read_only() {
            if !w.repaired.is_empty() {
                self.store.flush()?;
            }
            if w.proven() && !self.ring.blind() {
                self.rewrite_pages(&w.bad_pages);
            }
        }
        let mut next_obj_behind = 0u64;
        for (&id, v) in &mut self.vols.live {
            checkpoint().await;
            // A tree that does not read is named by the walk; here it counts as not behind.
            let last = if crate::format::STAGE6 {
                w.last_objects.get(&id).copied()
            } else {
                v.tree
                    .last_key(&mut self.cache, &mut self.store)
                    .ok()
                    .flatten()
                    .map(|k| k.obj)
            };
            if last.is_some_and(|obj| obj >= v.next_obj) {
                next_obj_behind += 1;
            }
        }
        Ok(CheckReport {
            blocks_verified: w.verified,
            repaired: w.repaired.iter().copied().collect(),
            replica_faults: w.faults.into_values().collect(),
            faults_truncated: w.faults_truncated,
            damaged: w.damaged,
            free_recorded,
            free_recomputed,
            leaked,
            doubly_used: doubly.saturating_add(w.doubly),
            next_obj_behind,
        })
    }

    /// Replaces every bitmap with the one recomputed from the kept roots and the pending lists
    /// (module header "Free space is a cache"); the next commit writes them. `ReadOnly` in
    /// read-only mode; `Failed` on a failed pool; `Invalid` with changes not committed (the
    /// rebuild reads the last commit, as the check does); `Disk(Io)` when the walk met a node or
    /// a kept root's slot the disk could not read (what is below it is not known to be free,
    /// R25), `Damaged` for an inconsistent walk, `NoSpace` if the bitmap writes cannot be reserved. Nothing is
    /// changed on an error but a gone disk's.
    pub fn rebuild_space(&mut self) -> Result<(), Error> {
        self.writable()?;
        if self.uncommitted() {
            return Err(Error::Invalid);
        }
        let w = finish(self.walk_all(false))?;
        if w.unreadable || self.ring.blind() {
            return Err(Error::Disk(DiskError::Io));
        }
        if !w.proven() {
            let what = w.damaged.first().map_or(DamageKind::Tree, |d| d.what);
            return Err(crate::pool::damaged(0, what));
        }
        let all: BTreeSet<u64> = self.store.chunks().iter().map(|c| c.index).collect();
        // What the check reserved for pages it found bad counts (`rewrite_pages`).
        let need = self.rebuild_need(all.len()).meta;
        let have = self.space_rebuilt.unwrap_or(0);
        if need > have {
            let more = Need {
                meta: need - have,
                data: 0,
                dup: 0,
            };
            self.store
                .space_mut()
                .reserve_quiet(more, Purpose::Freeing)?;
            self.space_rebuilt = Some(need);
        }
        // A reconstruction supersedes the captured allocator state.
        self.invalidate_scrub();
        let r = self.replace_bits(&w, &all);
        self.settled(r)
    }

    /// Read-write: the chunks whose newest bitmap page did not read are written again at the
    /// next commit from the bitmap in memory (it is right: read at open, or rebuilt), with one
    /// `Freeing` metadata block reserved per page. A chunk whose reservation does not fit is
    /// left: the next read-write open rebuilds it.
    fn rewrite_pages(&mut self, chunks: &BTreeSet<u64>) {
        let per = pages(self.store.chunks().chunk_blocks());
        for &index in chunks {
            // A chunk held fully used keeps its page as it is (R25, alloc.rs).
            let held = self.store.chunks().iter().any(|c| c.index == index)
                && !self.store.space().held().contains(&index);
            let need = Need {
                meta: per,
                data: 0,
                dup: 0,
            };
            if held
                && self
                    .store
                    .space_mut()
                    .reserve_quiet(need, Purpose::Freeing)
                    .is_ok()
            {
                self.store.space_mut().touch(index);
                self.space_rebuilt = Some(self.space_rebuilt.unwrap_or(0).saturating_add(per));
            }
        }
    }

    /// Legacy rebuild on open (`chunks`: those whose bitmap page did not read): only their
    /// bitmaps are replaced and [`Event::SpaceRebuilt`] recorded. Returns what the next commit's
    /// writes of them need, for [`Pool::reserve_rebuilt`] once the open's release has run (R32).
    /// When the walk met a block the disk could not read, what is below it is not known: each
    /// of those chunks is held fully used instead ([`Event::SpaceHeld`], R25, alloc.rs), and
    /// nothing is needed (no commit writes them): `None`.
    pub(crate) fn rebuild_at_open(
        &mut self,
        chunks: &BTreeSet<u64>,
    ) -> Result<Option<Need>, Error> {
        let w = finish(self.walk_all(false))?;
        if !w.proven() || self.ring.blind() {
            for &chunk in chunks {
                self.store.space_mut().hold(chunk);
                self.events.push(Event::SpaceHeld { chunk });
            }
            return Ok(None);
        }
        self.install_rebuilt(&w, chunks).map(Some)
    }

    fn install_rebuilt(&mut self, w: &Walk, chunks: &BTreeSet<u64>) -> Result<Need, Error> {
        self.replace_bits(w, chunks)?;
        self.events.push(Event::SpaceRebuilt);
        Ok(self.rebuild_need(chunks.len()))
    }

    /// Reserves, quietly as `Freeing` (R24), what open's rebuild needs for the next commit's
    /// writes of the rebuilt bitmaps, and marks the bitmaps rebuilt (`space_rebuilt`): with the
    /// blocks reserved, or 0 when they do not fit. Nothing for `None` (no rebuild, or chunks
    /// held). Open runs it after its release, which may make the room (R32).
    pub(crate) fn reserve_rebuilt(&mut self, need: Option<Need>) {
        let Some(need) = need else {
            return;
        };
        let reserved = self
            .store
            .space_mut()
            .reserve_quiet(need, Purpose::Freeing)
            .is_ok();
        self.space_rebuilt = Some(if reserved { need.meta } else { 0 });
    }

    /// One metadata block per bitmap page of `chunks` chunks: what the next commit rewrites.
    fn rebuild_need(&self, chunks: usize) -> Need {
        Need {
            meta: pages(self.store.chunks().chunk_blocks()).saturating_mul(chunks as u64),
            data: 0,
            dup: 0,
        }
    }

    /// Replaces the bitmaps of `chunks` (those the map holds) with the walk's recomputed bits.
    fn replace_bits(&mut self, w: &Walk, chunks: &BTreeSet<u64>) -> Result<(), Error> {
        let zeros = vec![0u8; bitmap_bytes(self.store.chunks().chunk_blocks())];
        let indexes: Vec<u64> = self
            .store
            .chunks()
            .iter()
            .map(|c| c.index)
            .filter(|i| chunks.contains(i))
            .collect();
        for index in indexes {
            let bits = w.bits.get(&index).unwrap_or(&zeros);
            self.store.space_mut().replace_bits(index, bits)?;
        }
        Ok(())
    }

    /// Changes since the last commit: dirty trees or pages, or reservations above the
    /// commit's own (and the rebuilt bitmaps', and the bitmap pages reserved after the last
    /// release: R32).
    pub(crate) fn uncommitted(&self) -> bool {
        let r = self.store.space().reserved();
        let own = COMMIT_RESERVE
            .saturating_add(self.history.submission_meta())
            .saturating_add(self.history.audit_meta())
            .saturating_add(self.space_rebuilt.unwrap_or(0))
            .saturating_add(self.freed_pages);
        self.chunk_tree.is_dirty()
            || self.pool_tree.is_dirty()
            || r.data > 0
            || r.dup > 0
            || r.meta > own
            || self.vols.live.values().any(|v| {
                v.dirty
                    || v.tree.is_dirty()
                    || v.disk_root.is_none()
                    || !v.data.is_empty()
                    || !v.let_go.is_empty()
            })
    }

    /// The kept roots at or below the pool's, newest first (module header, step 1), and the
    /// kept commits whose slot no longer reads, with how: `Unreadable` when every ring copy
    /// that counts and holds it failed with `Io`, else `Checksum` (R25).
    async fn roots(&mut self) -> Result<(Vec<Root>, Vec<Missing>), Error> {
        let mut out = vec![Root {
            slot: None,
            commit: self.last,
            history: self.ro_compat & HISTORY_BITS,
            chunk: written_root(&self.chunk_tree)?,
            pool: written_root(&self.pool_tree)?,
        }];
        let older: Vec<u64> = self
            .ring
            .kept()
            .iter()
            .map(|h| h.commit)
            .filter(|&c| c < self.last)
            .rev()
            .collect();
        let mut missing = Vec::new();
        if crate::format::STAGE6 || !older.is_empty() {
            let found = read_ring_steps(self.store.disk_mut(), self.label.pool_blocks)
                .await
                .map_err(Error::Disk)?;
            if crate::format::STAGE6 {
                let bad = || crate::pool::damaged(0, DamageKind::Tree);
                let current = found.slots.get(&self.last).ok_or_else(bad)?;
                let selected = out.first_mut().ok_or_else(bad)?;
                if found.conflicting_roots
                    || !crate::pool::supports_incompat(found.incompat, found.common_incompat)
                    || found.common_device.as_ref() != Some(self.selected_device()?)
                    || current.pool_root != selected.pool
                    || current.chunk_root != selected.chunk
                    || current.ro_compat & HISTORY_BITS != selected.history
                {
                    return Err(bad());
                }
                selected.slot = Some(current.clone());
            }
            for c in older {
                match found.slots.get(&c) {
                    Some(s) => out.push(Root::from(s)),
                    None => {
                        let mut io = true;
                        for copy in 0..COPIES {
                            for pos in 0..RING_SLOTS {
                                if self.ring.counted(copy, pos).is_some_and(|h| h.commit == c) {
                                    io &= found
                                        .unread
                                        .get(copy)
                                        .and_then(|u| u.get(pos))
                                        .copied()
                                        .unwrap_or(false);
                                }
                            }
                        }
                        let what = if io {
                            DamageKind::Unreadable
                        } else {
                            DamageKind::Checksum
                        };
                        missing.push((c, what));
                    }
                }
            }
        }
        Ok((out, missing))
    }

    /// Check the selected root and all roots that survive a rewind before
    /// dropping slots or releasing pending blocks. Revision 6 reconstructs
    /// missing bitmaps in memory from this same proof. As in revision 5,
    /// the reservation for rewriting those pages follows the release.
    pub(crate) fn validate_ownership_before_write(
        &mut self,
        slots: &BTreeMap<u64, Slot>,
        missing: &[u64],
    ) -> Result<Option<Need>, Error> {
        // Use the same counting slots that selected this view. Later checks
        // and rebuilds still reread the ring to detect changes on disk.
        let roots: Vec<_> = slots
            .range(..=self.last)
            .rev()
            .map(|(_, slot)| Root::from(slot))
            .collect();
        let w = finish(self.walk_roots(&roots, &[], false, None))?;
        // A quarantined view cannot rely on speculative SYSTEM or META
        // room from a missing bitmap. Legacy views keep R12 and R25.
        let quarantined = !self.store.chunks().ledger().exclusions.is_empty();
        if quarantined && (!missing.is_empty() || !w.bad_pages.is_empty()) {
            return Err(Error::ReadOnly);
        }
        if crate::format::STAGE6 || roots.iter().any(|r| r.history != 0) {
            if w.unreadable || self.ring.blind() {
                return Err(Error::Disk(DiskError::Io));
            }
            if !w.proven() {
                return Err(crate::pool::damaged(0, DamageKind::Tree));
            }
        }
        // Never skip comparison of a bitmap that was readable at load,
        // even when a later read of its page fails.
        let mut rebuild: BTreeSet<_> = missing.iter().copied().collect();
        let (leaked, doubly, _, _) = finish(w.compare(&self.store, &rebuild));
        if w.doubly != 0 || w.uncertain || doubly != 0 {
            return Err(crate::pool::damaged(0, DamageKind::Tree));
        }
        if crate::format::STAGE6 {
            if leaked != 0 || !w.valid_object_numbers(&self.vols) {
                return Err(crate::pool::damaged(0, DamageKind::Tree));
            }
            rebuild.extend(&w.bad_pages);
            if !rebuild.is_empty() {
                return self.install_rebuilt(&w, &rebuild).map(Some);
            }
        }
        Ok(None)
    }

    /// Walks the retained roots and pending lists. A full revision 6 diagnosis
    /// reads the data reachable only through historical roots as well.
    async fn walk_all(&mut self, read_data: bool) -> Result<Walk, Error> {
        let (roots, missing) = self.roots().await?;
        self.walk_roots(&roots, &missing, read_data, None).await
    }

    async fn walk_roots(
        &mut self,
        roots: &[Root],
        missing: &[Missing],
        read_data: bool,
        search: Option<crate::repair::fallback::Search>,
    ) -> Result<Walk, Error> {
        let mut w = Walk::new(self.store.chunks().chunk_blocks(), read_data);
        w.search = search;
        w.stale_bitmaps = self.space_rebuilt.is_some();
        w.blind_root = self.ring.blind();
        for &(_, what) in missing {
            w.pool_item(what);
            if what == DamageKind::Unreadable {
                w.unreadable = true;
                w.blind_root = true;
            }
        }
        let mut lists = Vec::new();
        // R32 can publish the same trees at consecutive cuts. A pointer
        // or retention record must be old enough for *every* such cut.
        let mut i = 0;
        for group in roots.chunk_by(|a, b| {
            a.pool == b.pool
                && a.chunk == b.chunk
                && a.history == b.history
                && a.slot.as_ref().map(|s| (&s.bootstrap, &s.devices))
                    == b.slot.as_ref().map(|s| (&s.bootstrap, &s.devices))
        }) {
            let latest = group.first().ok_or(Error::Invalid)?;
            w.latest = latest.commit;
            let root = if crate::format::STAGE6 {
                group.last().ok_or(Error::Invalid)?
            } else {
                latest
            };
            w.walk_root(&mut self.store, root, i, &mut lists, self.label.pool_uuid)
                .await?;
            i += group.len();
            w.forget_unreached();
        }
        w.kept = kept::Kept::default();
        let oldest = self.ring.oldest().unwrap_or(0);
        w.pending(
            self.store.chunks(),
            &lists,
            oldest,
            self.store.space().pending(),
        )
        .await;
        Ok(w)
    }
}

/// The four places the walk counts a block used twice (A6), on a `Walk` without a pool: a block
/// another extent has (`mark`), two pointers to one block in one root or one address with two
/// checksums (`meet`), a block in two pending lists, and a pending block a kept root reaches.
#[cfg(test)]
mod detectors {
    use super::*;
    use crate::chunks::{Chunk, ChunkKind};
    use crate::format::{KIND_NODE, PROFILE_DUP};

    /// A map of 256-block chunks holding META chunk 1 (pool blocks 256..512 in one stripe).
    fn map() -> ChunkMap {
        let mut m = ChunkMap::new(16_384, 256).unwrap();
        m.insert(Chunk {
            index: 1,
            kind: ChunkKind::Meta,
            profile: PROFILE_DUP,
            stripes: [256, 8_192],
        })
        .unwrap();
        m
    }

    #[cfg(feature = "stage6-fixtures")]
    #[test]
    fn bounded_replica_report_coalesces_shared_faults_before_truncating() {
        use crate::allocator::Purpose;
        use crate::sim::SimDisk;
        use crate::{BLOCK, MIN_POOL_BYTES};
        let m = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, 256).unwrap();
        let mut store = Store::new(SimDisk::new(MIN_POOL_BYTES), m).unwrap();
        let mut walk = Walk::new(256, true);
        let mut pointers = Vec::new();
        for _ in 0..=FINDING_LIMIT / 2 {
            pointers.push(
                store
                    .write_new(
                        ChunkKind::Meta,
                        &[1; BLOCK],
                        1,
                        0,
                        KIND_NODE,
                        Purpose::Normal,
                    )
                    .unwrap(),
            );
        }
        store.flush().unwrap();
        walk.layout = Some(store.chunks().clone());
        let last = pointers.pop().unwrap();
        for ptr in pointers.iter().chain([&last]) {
            for at in store
                .chunks()
                .locate(ptr.addr, 1)
                .unwrap()
                .into_iter()
                .flatten()
            {
                store.disk_mut().corrupt(at * BLOCK as u64, &[1]);
            }
        }
        for _ in 0..2 {
            for ptr in &pointers {
                assert_eq!(
                    finish(walk.block(&mut store, ptr, true)).unwrap(),
                    Err(DamageKind::Checksum)
                );
            }
            assert_eq!(walk.faults.len(), FINDING_LIMIT);
            assert!(!walk.faults_truncated);
        }
        let prior = walk.faults.clone();
        assert_eq!(
            finish(walk.block(&mut store, &last, true)).unwrap(),
            Err(DamageKind::Checksum)
        );
        assert_eq!(walk.faults, prior);
        assert!(walk.faults_truncated);
        assert_eq!(walk.verified, 0);
    }

    /// A pointer to the block at logical address 300, whose checksum is `sum`.
    fn ptr(sum: u8) -> BlockPtr {
        BlockPtr {
            addr: 300,
            blocks: 1,
            kind: KIND_NODE,
            checksum: [sum; 32],
            ..BlockPtr::NULL
        }
    }

    fn walk(commit: u64, root: usize) -> Walk {
        let mut w = Walk::new(256, false);
        w.commit = commit;
        w.latest = commit;
        w.root = root;
        w
    }

    #[test]
    fn a_changed_second_stripe_invalidates_the_walk() {
        let map = map();
        let mut old = ChunkMap::new(16_384, 256).unwrap();
        old.insert(Chunk {
            stripes: [256, 8448],
            ..*map.get(1).unwrap()
        })
        .unwrap();
        let mut w = walk(9, 0);
        w.layout = Some(old);
        w.meet(&map, &ptr(1), Owner::Tree(2));
        assert!(!w.proven());
    }

    #[test]
    fn two_pointers_in_one_root() {
        let m = map();
        let mut w = walk(9, 0);
        assert!(matches!(
            w.meet(&m, &ptr(1), super::Owner::Tree(2)),
            Meet::New
        ));
        assert_eq!(w.doubly, 0);
        assert!(matches!(
            w.meet(&m, &ptr(1), super::Owner::Tree(2)),
            Meet::Shared
        ));
        assert_eq!(w.doubly, 1);
    }

    #[test]
    fn one_address_two_checksums() {
        let m = map();
        // A kept block written over: the older root's pointer says another checksum.
        let mut w = walk(9, 0);
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        w.root = 1;
        w.commit = 8;
        w.meet(&m, &ptr(2), super::Owner::Tree(2));
        assert_eq!(w.doubly, 1);
        // The same block in two roots is shared, as every kept block is.
        let mut w = walk(9, 0);
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        w.root = 1;
        w.commit = 8;
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        assert_eq!(w.doubly, 0);
    }

    #[test]
    fn a_block_in_two_pending_lists() {
        let m = map();
        let mut w = walk(9, 0);
        finish(w.pending(
            &m,
            &[(5, vec![(300, 1, 0)]), (6, vec![(300, 1, 0)])],
            0,
            &BTreeMap::new(),
        ));
        assert_eq!(w.doubly, 1);
    }

    #[test]
    fn pending_and_reached_at_or_after() {
        let m = map();
        // Met by commit 9's root, then released by commit 9: the root still reaches it.
        let mut w = walk(9, 0);
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        finish(w.pending(&m, &[(9, vec![(300, 1, 0)])], 0, &BTreeMap::new()));
        assert_eq!(w.doubly, 1);
        // Released by commit 10, after the last root that reached it: fine.
        let mut w = walk(9, 0);
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        finish(w.pending(&m, &[(10, vec![(300, 1, 0)])], 0, &BTreeMap::new()));
        assert_eq!(w.doubly, 0);
    }

    #[test]
    fn an_extent_over_another() {
        let m = map();
        let mut w = walk(9, 0);
        w.meet(&m, &ptr(1), super::Owner::Tree(2));
        let over = BlockPtr {
            addr: 299,
            blocks: 2,
            ..ptr(2)
        };
        assert!(matches!(
            w.meet(&m, &over, super::Owner::Tree(2)),
            Meet::New
        ));
        assert_eq!(w.doubly, 1);
        // The same outside every chunk of the map.
        let mut w = walk(9, 0);
        let at = |addr, blocks| BlockPtr {
            addr,
            blocks,
            ..ptr(1)
        };
        w.meet(&m, &at(700, 1), super::Owner::Tree(2));
        w.meet(&m, &at(699, 2), super::Owner::Tree(2));
        assert_eq!(w.doubly, 1);
    }
}
