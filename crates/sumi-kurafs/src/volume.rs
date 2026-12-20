//! Volumes (spec §5.2 item 11, §5.4, §21.2, §22): each volume is a tree of its own, id
//! `VOLUME_TREE_BASE + volume id`, of objects (object.rs) and directory entries (dir.rs). The
//! pool tree names them.
//!
//! # Items
//!
//! ```text
//! TY_VOLUME       pool tree, obj = volume id (from 1), off 0 (306 + L bytes, Stage 6: 322 + L):
//!                 0 L = name length (1..=64)  1..1+L name, then from o = 1 + L:
//!                 o..o+16 uuid (the caller's, spec §22)  o+16 kind (VolumeKind)
//!                 o+17..o+113 root BlockPtr of the volume's tree  o+113..o+121 created_commit
//!                 o+121..o+129 next_obj  o+129..o+137 limit (0)  o+137..o+145 reserve (0)
//!                 o+145..o+153 newest_snapshot (0 if none)  o+153..o+161 pending home (uid << 1 | 1)
//!                 o+161..o+289 key_slot [u8; 128] (0)
//!                 o+289..o+297 next_snapshot (from 1), o+297..o+305 warning (0)
//!                 Stage 6 only: o+305 copies (1 or 2), o+306..o+313 zero,
//!                 o+313..o+321 policy generation (from 1)
//! TY_VOLUME       pool tree, obj 0 (no volume has id 0), off 0 (8 bytes): the id the next
//!                 volume gets. Volume ids are never reused in a pool: this counter only grows.
//!                 (`decode_volume_item` is the one decoder of these items.)
//! TY_VOLUME_NAME  pool tree, obj 0, off = the cookie of the name (dir.rs's rule, `h` from the
//!                 volume name): 0..8 volume id, 8.. the name (1..=64 bytes).
//! TY_DEAD_VOLUME  pool tree, obj = volume id, off 0 (128 bytes): 0 kind, 1..8 (0),
//!                 8..104 root BlockPtr of its tree as last committed, 104..121 cursor Key
//!                 (obj u64, ty u8, off u64: how far the freeing walk got), 121..128 (0).
//! ```
//!
//! # The volume phase
//!
//! A commit writes the volume trees first, before the pool's own metadata (pool.rs
//! `write_trees`), with the allocator's log off: first the files' dirty pages go into the trees
//! as extents or inline items (data.rs), then the trees are written; what they allocate is in
//! the commit's bitmaps. A writable open checks the path to each nonzero removal cursor.
//! Each changed volume's tree is
//! written, its `TY_VOLUME` item updated with the new root, and every node it replaced retired
//! through the same retention decision as file data. Saved volumes cannot
//! be removed. A [`VolumeKind::Service`] volume's
//! blocks are retired with the wipe flag (spec §21.2): every copy is zeroed, and that flushed,
//! before the block becomes free.
//!
//! # Removing a volume
//!
//! `remove_volume` drops the volume's name and its `TY_VOLUME` item and records it as
//! `TY_DEAD_VOLUME` with the root it last committed (a volume never committed leaves nothing).
//! A previously published detached range still needs the volume's kind.
//! Finish those ranges before advancing the dead root. A split made during
//! the removal transaction itself is discarded with the dirty live tree.
//! From the commit after that one, each commit's volume phase walks one dead tree (the lowest
//! id that may be walked) with btree.rs's `drain`, post-order from the persisted cursor,
//! releasing at most [`VOLUME_FREE_PER_COMMIT`] blocks (a service volume's with the wipe flag),
//! and saves the cursor; a node is released only after everything below it, so a resume after a
//! reboot reads only blocks not released yet, however long the walk takes. When the root is
//! released the item goes; the next dead volume waits for the next commit. The walk also releases
//! the file data of the extents in each leaf it visits (data.rs), and its budget counts their
//! blocks: a leaf is weighed (1 + its extents' blocks) before it is visited. A pointer it
//! cannot release (the block is pending already, not allocated, in a chunk of the wrong kind,
//! or reached a second time: a damaged or hostile tree) is skipped and recorded as
//! `Event::DeadSkipped`, so the cursor moves past it and every commit goes on (R27); what that
//! leaves allocated leaks, for the check to report.
//!
//! Only a node that reads as a node of the dead tree is released (R33). One that does not
//! (`Damaged`: no copy checks, or it is another tree's node and fails the tree-id check) is
//! skipped as above, with what is below it: it may be a live tree's. One that reads the disk's
//! `Io` (a bad sector may read later) stops the walk before it, the cursor not past it, and is
//! tried again at each commit while the dead volumes after it wait; after [`DEAD_IO_TRIES`]
//! commits stopped before it at the same cursor in this session, the next commit that meets it
//! gives it up and skips it as damage. Each node counts its own tries: in the commit that gives
//! one up, another node reading `Io` still stops the walk. A step that stops with nothing
//! visited and the cursor where it was changes nothing: no item written, nothing released. File
//! data is released unread (a data block records no owner): a hostile dead leaf naming another
//! file's extent frees it, and the check reports that extent (K8).

use crate::allocator::{Need, Purpose};
use crate::btree::{DrainEnd, OnIo, Tree, drain};
use crate::chunks::ChunkKind;
use crate::data::{Dirt, leaf_extents, weigh};
use crate::dir::{bucket, scan_bucket};
use crate::format::{
    BlockPtr, Key, STAGE6, TY_DEAD_VOLUME, TY_VOLUME, TY_VOLUME_NAME, VOLUME_TREE_BASE,
};
use crate::object::{Inode, inode_key};
use crate::pool::Pool;
use crate::{
    Damage, DamageKind, Disk, Error, Event, ObjId, ObjKind, Owner, ROOT_OBJ, VolId, VolumeKind,
};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// The most blocks of dead volumes one commit releases.
pub(crate) const VOLUME_FREE_PER_COMMIT: u64 = 4096;
/// The commits in one open at which a dead tree's walk stops before a node that reads the disk's
/// `Io`, at the same cursor, before it gives that node up (R33).
const DEAD_IO_TRIES: u32 = 8;
/// The longest volume name.
const VOLUME_NAME_MAX: usize = 64;
/// Bytes of a volume's key slot (the later stages' room).
const KEY_SLOT: usize = 128;
/// Bytes of a `TY_VOLUME` value past its name.
const VOLUME_FIXED: usize = 16 + 1 + 96 + 8 * 8 + KEY_SLOT + if STAGE6 { 16 } else { 0 };
/// Bytes of a `TY_DEAD_VOLUME` value.
const DEAD_VALUE: usize = 128;
/// The cursor of a walk not started: below every key.
const CURSOR_START: Key = Key {
    obj: 0,
    ty: 0,
    off: 0,
};

/// A volume as [`Pool::volumes`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub id: VolId,
    pub uuid: [u8; 16],
    pub name: String,
    pub kind: VolumeKind,
    /// The commit that made it.
    pub created_commit: u64,
}

/// Policy fields and monotone snapshot numbering, preserved across rewrites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) copies: u8,
    pub(crate) policy_generation: u64,
    pub(crate) limit: u64,
    pub(crate) reserve: u64,
    newest_snapshot: u64,
    next_snapshot: u64,
    pub(crate) warning: u64,
    pub(crate) flags: u64,
    key_slot: [u8; KEY_SLOT],
}

impl Room {
    /// Whether `self` and `other` hold the same settings (copies, policy
    /// generation, limit, reserve, warning, flags, key slot): everything but
    /// the snapshot numbering, which moves with every snapshot taken or
    /// removed and is not a setting (the rewind preview counts snapshots on
    /// their own, KuraFS 6L-4).
    pub(crate) fn same_settings(&self, other: &Room) -> bool {
        let Room {
            copies,
            policy_generation,
            limit,
            reserve,
            newest_snapshot: _,
            next_snapshot: _,
            warning,
            flags,
            key_slot,
        } = self;
        (
            copies,
            policy_generation,
            limit,
            reserve,
            warning,
            flags,
            key_slot,
        ) == (
            &other.copies,
            &other.policy_generation,
            &other.limit,
            &other.reserve,
            &other.warning,
            &other.flags,
            &other.key_slot,
        )
    }

    fn new(kind: VolumeKind) -> Self {
        Self {
            copies: if STAGE6 && kind == VolumeKind::Service {
                2
            } else {
                1
            },
            policy_generation: 1,
            limit: 0,
            reserve: 0,
            newest_snapshot: 0,
            next_snapshot: 1,
            warning: 0,
            flags: 0,
            key_slot: [0; KEY_SLOT],
        }
    }
}

/// A live volume.
#[derive(Debug, Clone)]
pub(crate) struct Vol {
    pub(crate) name: String,
    pub(crate) uuid: [u8; 16],
    pub(crate) kind: VolumeKind,
    pub(crate) created: u64,
    /// The id the next object gets.
    pub(crate) next_obj: u64,
    pub(crate) tree: Tree,
    /// The tree's root as the last commit recorded it (`None` before the volume's first).
    pub(crate) disk_root: Option<BlockPtr>,
    /// The item changed since the last commit (`next_obj`).
    pub(crate) dirty: bool,
    /// File data not written yet, by object id (data.rs).
    pub(crate) data: BTreeMap<u64, Dirt>,
    /// Data extents let go since the last commit, which releases them (data.rs). Every one is
    /// in the root last committed, so a removed volume drops them: its walk releases them.
    pub(crate) let_go: Vec<BlockPtr>,
    pub(crate) room: Room,
}

/// A removed volume whose tree is being freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dead {
    kind: VolumeKind,
    root: BlockPtr,
    cursor: Key,
    /// The commit that removed it: its walk starts in the next one (0: read at open).
    removed_in: u64,
}

/// A volume name's item, if there is one (its cookie and volume id), and the cookie a new one
/// would take.
type NameSlot = (Option<(u64, u64)>, Option<u64>);

/// What `create_volume` checked before it changes anything.
#[derive(Debug, Clone, Copy)]
struct NewVolume {
    cookie: u64,
    id: u64,
    next: u64,
    tree: u64,
    created: u64,
}

/// Where the dead walk stopped before a node reading `Io`: the dead volume, the cursor it
/// stopped at, and for each node it stopped before at that cursor, how many commits stopped
/// before it. A node is given up once [`DEAD_IO_TRIES`] commits stopped before it; each node
/// counts its own tries. The nodes that can stop a walk at one cursor lie on the path to it, so
/// the list stays short; it starts again when the volume or the cursor changes.
#[derive(Debug, Clone)]
struct Stalled {
    vol: u64,
    cursor: Key,
    tries: Vec<(u64, u32)>,
}

/// The pool's volumes.
#[derive(Debug, Default, Clone)]
pub(crate) struct Volumes {
    pub(crate) live: BTreeMap<u64, Vol>,
    dead: BTreeMap<u64, Dead>,
    updating: BTreeMap<u64, Tree>,
    /// The id the next volume gets (0 stands for 1).
    next_id: u64,
    /// The commit whose volume phase walked the dead volumes (a retried phase walks once).
    walked: Option<u64>,
    /// Where the dead walk last stopped before a node reading `Io` (this session only: an open
    /// starts counting again).
    stalled: Option<Stalled>,
    /// Tests: every name hashes to this (to force cookie collisions).
    #[cfg(test)]
    pub(crate) hash_hook: Option<u64>,
    /// Tests: blocks released per commit instead of `VOLUME_FREE_PER_COMMIT`.
    #[cfg(test)]
    free_budget: Option<u64>,
}

/// `Damaged(Decode)` at `addr`, in volume `vol`.
fn bad(addr: u64, vol: u64) -> Error {
    Error::Damaged(Damage {
        addr,
        what: DamageKind::Decode,
        vol: Some(VolId(vol)),
        obj: None,
    })
}

/// A damage found in volume `vol` (and object `obj`), so labelled.
pub(crate) fn in_vol(e: Error, vol: VolId, obj: Option<ObjId>) -> Error {
    match e {
        Error::Damaged(mut d) => {
            d.vol = Some(vol);
            if obj.is_some() {
                d.obj = obj;
            }
            Error::Damaged(d)
        }
        e => e,
    }
}

fn volume_kind(b: u8) -> Option<VolumeKind> {
    match b {
        1 => Some(VolumeKind::File),
        2 => Some(VolumeKind::Service),
        3 => Some(VolumeKind::Sealed),
        _ => None,
    }
}

/// A volume name: 1..=64 bytes of `[a-z0-9._-]` and `/`, no leading, trailing or doubled `/`.
pub(crate) fn check_volume_name(name: &str) -> Result<(), Error> {
    let b = name.as_bytes();
    let chars_ok = b.iter().all(|&c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-' | b'/')
    });
    let ok = (1..=VOLUME_NAME_MAX).contains(&b.len())
        && chars_ok
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.contains("//");
    if ok { Ok(()) } else { Err(Error::InvalidName) }
}

fn volume_key(id: u64) -> Key {
    Key {
        obj: id,
        ty: TY_VOLUME,
        off: 0,
    }
}

fn dead_key(id: u64) -> Key {
    Key {
        obj: id,
        ty: TY_DEAD_VOLUME,
        off: 0,
    }
}

fn name_key(cookie: u64) -> Key {
    Key {
        obj: 0,
        ty: TY_VOLUME_NAME,
        off: cookie,
    }
}

/// The volume tree id of volume `id`.
pub(crate) fn tree_id(id: u64) -> Result<u64, Error> {
    VOLUME_TREE_BASE.checked_add(id).ok_or(Error::Invalid)
}

fn rd64(b: &[u8], at: usize) -> Option<u64> {
    let mut a = [0u8; 8];
    a.copy_from_slice(b.get(at..at.checked_add(8)?)?);
    Some(u64::from_le_bytes(a))
}

fn encode_volume(v: &Vol, root: &BlockPtr) -> Result<Vec<u8>, Error> {
    if !matches!(v.room.copies, 1 | 2)
        || v.room.policy_generation == 0
        || (!STAGE6 && (v.room.copies, v.room.policy_generation) != (1, 1))
    {
        return Err(Error::Invalid);
    }
    let name = v.name.as_bytes();
    let mut out = Vec::with_capacity(1 + name.len() + VOLUME_FIXED);
    out.push(name.len() as u8);
    out.extend_from_slice(name);
    out.extend_from_slice(&v.uuid);
    out.push(v.kind as u8);
    let mut p = [0u8; 96];
    root.encode(&mut p);
    out.extend_from_slice(&p);
    for x in [
        v.created,
        v.next_obj,
        v.room.limit,
        v.room.reserve,
        v.room.newest_snapshot,
        v.room.flags,
    ] {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.extend_from_slice(&v.room.key_slot);
    out.extend_from_slice(&v.room.next_snapshot.to_le_bytes());
    out.extend_from_slice(&v.room.warning.to_le_bytes());
    if STAGE6 {
        out.push(v.room.copies);
        out.extend_from_slice(&[0; 7]);
        out.extend_from_slice(&v.room.policy_generation.to_le_bytes());
    }
    Ok(out)
}

/// Volume `id` from its `TY_VOLUME` value. `None` for a wrong length, a bad name or kind, a null
/// root or a `next_obj` below 2.
fn decode_volume(id: u64, v: &[u8]) -> Option<Vol> {
    let len = usize::from(*v.first()?);
    if v.len() != 1 + len + VOLUME_FIXED {
        return None;
    }
    let name = core::str::from_utf8(v.get(1..1 + len)?).ok()?;
    check_volume_name(name).ok()?;
    let o = 1 + len;
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(v.get(o..o + 16)?);
    let kind = volume_kind(*v.get(o + 16)?)?;
    let root = BlockPtr::decode(v.get(o + 17..o + 113)?.try_into().ok()?).ok()?;
    crate::btree::node_ptr_ok(&root, None).ok()?;
    let next_obj = rd64(v, o + 121)?;
    if next_obj <= ROOT_OBJ.0 {
        return None;
    }
    let mut key_slot = [0u8; KEY_SLOT];
    key_slot.copy_from_slice(v.get(o + 161..o + 161 + KEY_SLOT)?);
    let next_snapshot = rd64(v, o + 289)?;
    let newest_snapshot = rd64(v, o + 145)?;
    let flags = rd64(v, o + 153)?;
    let (copies, policy_generation) = if STAGE6 {
        let copies = *v.get(o + 305)?;
        let generation = rd64(v, o + 313)?;
        if !matches!(copies, 1 | 2) || v.get(o + 306..o + 313)? != [0; 7] || generation == 0 {
            return None;
        }
        (copies, generation)
    } else {
        (1, 1)
    };
    if newest_snapshot >= next_snapshot
        || (flags != 0
            && (flags & 1 == 0
                || flags >> 33 != 0
                || kind != VolumeKind::File
                || !name.starts_with("home/")
                || uuid == [0; 16]))
    {
        return None;
    }
    Some(Vol {
        name: String::from(name),
        uuid,
        kind,
        created: rd64(v, o + 113)?,
        next_obj,
        tree: Tree::open(tree_id(id).ok()?, root),
        disk_root: Some(root),
        dirty: false,
        data: BTreeMap::new(),
        let_go: Vec::new(),
        room: Room {
            copies,
            policy_generation,
            limit: rd64(v, o + 129)?,
            reserve: rd64(v, o + 137)?,
            newest_snapshot,
            next_snapshot,
            warning: rd64(v, o + 297)?,
            flags: rd64(v, o + 153)?,
            key_slot,
        },
    })
}

fn encode_dead(d: &Dead) -> [u8; DEAD_VALUE] {
    let mut out = [0u8; DEAD_VALUE];
    out[0] = d.kind as u8;
    let mut p = [0u8; 96];
    d.root.encode(&mut p);
    out[8..104].copy_from_slice(&p);
    let mut k = [0u8; 17];
    d.cursor.encode(&mut k);
    out[104..121].copy_from_slice(&k);
    out
}

fn decode_dead(v: &[u8]) -> Option<Dead> {
    let v: &[u8; DEAD_VALUE] = v.try_into().ok()?;
    let kind = volume_kind(v[0])?;
    let root = BlockPtr::decode(v[8..104].try_into().ok()?).ok()?;
    crate::btree::node_ptr_ok(&root, None).ok()?;
    if v[1..8] != [0; 7] || v[121..] != [0; 7] {
        return None;
    }
    let cursor = Key::decode(v[104..121].try_into().ok()?);
    Some(Dead {
        kind,
        root,
        cursor,
        removed_in: 0,
    })
}

fn encode_name(id: u64, name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + name.len());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(name.as_bytes());
    out
}

/// The name a `TY_VOLUME_NAME` value holds (`None` for one too short or too long).
fn name_of(v: &[u8]) -> Option<&[u8]> {
    v.get(8..)
        .filter(|n| (1..=VOLUME_NAME_MAX).contains(&n.len()))
}

/// A volume tree a root's pool tree names (Task 9's check): a live volume's, or a removed
/// one's still being freed, which that root reaches from its cursor on.
pub(crate) enum Named {
    Live {
        id: u64,
        uuid: [u8; 16],
        name: String,
        root: BlockPtr,
    },
    Dead {
        id: u64,
        root: BlockPtr,
        cursor: Key,
        kind: VolumeKind,
    },
}

/// A pool-tree item that belongs to the volume table (what [`decode_volume_item`] returns).
#[allow(clippy::large_enum_variant)] // a transient value, decoded and consumed at once
pub(crate) enum VolumeItem {
    /// `TY_VOLUME` obj 0: the id the next volume gets.
    Counter(u64),
    /// `TY_VOLUME`, obj = the volume id.
    Live(Vol),
    /// `TY_DEAD_VOLUME`, obj = the volume id.
    Dead(Dead),
}

/// The one decoder of the volume table's items, for [`Volumes::load`] and [`named_tree`]: `None`
/// for every other item type; `Decode` for an item with `off != 0`, a counter that is not 8
/// bytes, a dead item with obj 0, a value that does not decode, or a volume id whose tree id
/// overflows.
pub(crate) fn decode_volume_item(k: &Key, v: &[u8]) -> Result<Option<VolumeItem>, DamageKind> {
    let bad = DamageKind::Decode;
    if k.ty != TY_VOLUME && k.ty != TY_DEAD_VOLUME {
        return Ok(None);
    }
    if k.off != 0 {
        return Err(bad);
    }
    tree_id(k.obj).map_err(|_| bad)?;
    k.obj.checked_add(1).ok_or(bad)?;
    Ok(Some(match k.ty {
        TY_VOLUME if k.obj == 0 => {
            VolumeItem::Counter(rd64(v, 0).filter(|_| v.len() == 8).ok_or(bad)?)
        }
        TY_VOLUME => VolumeItem::Live(decode_volume(k.obj, v).ok_or(bad)?),
        _ if k.obj == 0 => return Err(bad),
        _ => VolumeItem::Dead(decode_dead(v).ok_or(bad)?),
    }))
}

/// The volume tree a `TY_VOLUME` or `TY_DEAD_VOLUME` item names: `None` for the volume id
/// counter (`TY_VOLUME` obj 0) and for every other item; `Decode` for one that does not decode
/// ([`decode_volume_item`], as [`Volumes::load`] would refuse it).
pub(crate) fn named_tree(k: &Key, v: &[u8]) -> Result<Option<Named>, DamageKind> {
    Ok(match decode_volume_item(k, v)? {
        Some(VolumeItem::Live(vol)) => Some(Named::Live {
            id: k.obj,
            uuid: vol.uuid,
            root: vol.disk_root.ok_or(DamageKind::Decode)?,
            name: vol.name,
        }),
        Some(VolumeItem::Dead(d)) => Some(Named::Dead {
            id: k.obj,
            root: d.root,
            cursor: d.cursor,
            kind: d.kind,
        }),
        Some(VolumeItem::Counter(_)) | None => None,
    })
}

impl Volumes {
    pub(crate) fn range_kind(&self, id: u64, retired: u64) -> Option<VolumeKind> {
        self.live
            .get(&id)
            .filter(|v| v.created <= retired)
            .map(|v| v.kind)
            .or_else(|| {
                self.dead
                    .get(&id)
                    // removed_in is a same-transaction guard and is zero on disk.
                    .filter(|d| {
                        (d.removed_in == 0 || d.removed_in > retired) && d.cursor == CURSOR_START
                    })
                    .map(|d| d.kind)
            })
    }
    pub(crate) fn has_dead(&self) -> bool {
        !self.dead.is_empty()
    }
    pub(crate) fn validate_cursors<D: Disk>(
        &self,
        store: &mut crate::store::Store<D>,
    ) -> Result<(), Error> {
        for (&id, d) in &self.dead {
            if d.cursor != CURSOR_START {
                crate::btree::validate_drain_cursor(store, tree_id(id)?, d.root, d.cursor)?;
            }
        }
        Ok(())
    }

    /// The volumes from the pool tree's `TY_VOLUME` and `TY_DEAD_VOLUME` items (with the address
    /// of the leaf each came from). `Damaged(Decode)` for an item that does not decode.
    pub(crate) fn load(items: &[(Key, Vec<u8>, u64)]) -> Result<Volumes, Error> {
        let mut vols = Volumes::default();
        let mut next = 1u64;
        for (k, v, addr) in items {
            let id = k.obj;
            let item = decode_volume_item(k, v)
                .ok()
                .flatten()
                .ok_or_else(|| bad(*addr, id))?;
            match item {
                VolumeItem::Counter(n) => next = next.max(n),
                VolumeItem::Live(vol) => {
                    if vols.live.insert(id, vol).is_some() {
                        return Err(bad(*addr, id));
                    }
                    next = next.max(id.saturating_add(1));
                }
                VolumeItem::Dead(d) => {
                    if vols.dead.insert(id, d).is_some() {
                        return Err(bad(*addr, id));
                    }
                    next = next.max(id.saturating_add(1));
                }
            }
        }
        if let Some(&id) = vols.live.keys().find(|id| vols.dead.contains_key(id)) {
            return Err(bad(0, id));
        }
        vols.next_id = next;
        Ok(vols)
    }

    fn budget(&self) -> u64 {
        #[cfg(test)]
        if let Some(b) = self.free_budget {
            return b;
        }
        VOLUME_FREE_PER_COMMIT
    }
}

impl<D: Disk> Pool<D> {
    /// Makes volume `name` (1..=64 bytes of `[a-z0-9._-]` and `/`, no leading, trailing or
    /// doubled `/`: else `InvalidName`) with the caller's `uuid`; its root directory belongs to
    /// `root`. `Exists` if a volume has the name. Its id is new in this pool.
    pub fn create_volume(
        &mut self,
        name: &str,
        uuid: [u8; 16],
        kind: VolumeKind,
        root: Owner,
        now_ns: u64,
    ) -> Result<VolId, Error> {
        self.writable()?;
        check_volume_name(name)?;
        let (found, free) = self.find_volume(name)?;
        if found.is_some() {
            return Err(Error::Exists);
        }
        if self
            .history
            .records
            .conversions
            .values()
            .any(|job| job.volume == uuid)
        {
            return Err(Error::Invalid);
        }
        if self.ro_compat & crate::format::history::SNAPSHOT_RO != 0
            && (uuid == [0; 16]
                || self.history.records.reserved_id(uuid)
                || self.vols.live.values().any(|v| v.uuid == uuid)
                || self
                    .history
                    .catalogue
                    .rows
                    .values()
                    .any(|s| s.guid == uuid || s.set == uuid))
        {
            return Err(Error::Invalid);
        }
        let id = self.vols.next_id.max(1);
        let plan = NewVolume {
            cookie: free.ok_or(Error::NoSpace)?,
            id,
            next: id.checked_add(1).ok_or(Error::Invalid)?,
            tree: tree_id(id)?,
            created: self.next_commit()?,
        };
        self.reserve(Need::call(0, 0), Purpose::Normal)?;
        let r = self.create_volume_in(name, uuid, kind, root, now_ns, &plan);
        self.settled(r.map(|()| VolId(id)))
    }

    fn create_volume_in(
        &mut self,
        name: &str,
        uuid: [u8; 16],
        kind: VolumeKind,
        root: Owner,
        now_ns: u64,
        plan: &NewVolume,
    ) -> Result<(), Error> {
        let NewVolume {
            cookie,
            id,
            next,
            tree: tree_id,
            created,
        } = *plan;
        self.pool_tree.insert(
            &mut self.cache,
            &mut self.store,
            name_key(cookie),
            &encode_name(id, name),
        )?;
        self.pool_tree.insert(
            &mut self.cache,
            &mut self.store,
            volume_key(0),
            &next.to_le_bytes(),
        )?;
        let mut tree = Tree::new_empty(tree_id, &mut self.cache);
        let inode = Inode::new(ObjKind::Dir, root, 2, now_ns);
        tree.insert(
            &mut self.cache,
            &mut self.store,
            inode_key(ROOT_OBJ),
            &inode.encode(),
        )?;
        self.vols.next_id = next;
        self.vols.live.insert(
            id,
            Vol {
                name: String::from(name),
                uuid,
                kind,
                created,
                next_obj: ROOT_OBJ.0 + 1,
                tree,
                disk_root: None,
                dirty: true,
                data: BTreeMap::new(),
                let_go: Vec::new(),
                room: Room::new(kind),
            },
        );
        Ok(())
    }

    /// The volume named `name` (`InvalidName` for a name no volume can have).
    pub fn volume(&mut self, name: &str) -> Result<Option<VolId>, Error> {
        self.usable()?;
        check_volume_name(name)?;
        let id = self.find_volume(name)?.0.map(|(_, id)| VolId(id));
        if let Some(v) = id {
            self.check_attached(v)?;
        }
        Ok(id)
    }

    /// Every live volume, by id.
    pub fn volumes(&mut self) -> Result<Vec<VolumeInfo>, Error> {
        self.usable()?;
        Ok(self
            .vols
            .live
            .iter()
            .filter(|(_, v)| v.room.flags == 0)
            .map(|(&id, v)| VolumeInfo {
                id: VolId(id),
                uuid: v.uuid,
                name: v.name.clone(),
                kind: v.kind,
                created_commit: v.created,
            })
            .collect())
    }

    /// Removes volume `vol` (`NotFound` if it is not a live volume): its name is free at once;
    /// its blocks are released by the commits after the next one (module header). `Busy` for a
    /// system the installation record selects (the default, an armed or consumed trial, and the
    /// sealed `sys` while no default is set; stage 6L-2, pool/system.rs).
    pub fn remove_volume(&mut self, vol: VolId) -> Result<(), Error> {
        self.writable()?;
        self.check_attached(vol)?;
        if self.stage_on(vol)
            || self.history.records.conversions.contains_key(&vol.0)
            || self.protected_system(self.vol(vol)?)
        {
            return Err(Error::Busy);
        }
        if self.has_history(vol) {
            return Err(Error::Exists);
        }
        let name = self.vol(vol)?.name.clone();
        let cookie = self
            .find_volume(&name)?
            .0
            .filter(|&(_, id)| id == vol.0)
            .map(|(c, _)| c);
        let removed_in = self.next_commit()?;
        // Its blocks are released by the walk, a commit's background work (COMMIT_RESERVE).
        let mut need = Need::call(0, 0);
        need.meta += self.integrity_removal_cost(vol, None);
        if self.has_bucket(vol.0) {
            need.meta += 2 * crate::format::MAX_HEIGHT as u64 + 1;
        }
        self.reserve(need, Purpose::Freeing)?;
        let r = self.remove_volume_in(vol.0, cookie, removed_in);
        self.settled(r)
    }

    fn remove_volume_in(
        &mut self,
        id: u64,
        cookie: Option<u64>,
        removed_in: u64,
    ) -> Result<(), Error> {
        self.retire_integrity(VolId(id), None)?;
        self.forget_bucket(id)?;
        self.policy.owners.discard(VolId(id));
        let v = self.vols.live.remove(&id).ok_or(Error::Invalid)?;
        // Its last durable root still owns uncommitted range splits.
        // Previously committed ranges remain separate until fully drained.
        self.discard_splits(id);
        v.tree.discard(&mut self.cache);
        if let Some(c) = cookie {
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &name_key(c))?;
        }
        if let Some(root) = v.disk_root {
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &volume_key(id))?;
            let dead = Dead {
                kind: v.kind,
                root,
                cursor: CURSOR_START,
                removed_in,
            };
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                dead_key(id),
                &encode_dead(&dead),
            )?;
            self.vols.dead.insert(id, dead);
        }
        Ok(())
    }

    /// The name item of `name`: its cookie and volume id if there is one, and the cookie a new
    /// one would take (`None`: all 256 of its bucket are taken).
    fn find_volume(&mut self, name: &str) -> Result<NameSlot, Error> {
        let h = self.name_hash(name.as_bytes());
        let (from, to) = bucket(0, TY_VOLUME_NAME, h);
        let items = self
            .pool_tree
            .range(&mut self.cache, &mut self.store, &from, &to, 256)?;
        let found =
            scan_bucket(&items, from.off, name.as_bytes(), name_of).map_err(|_| bad(0, 0))?;
        let hit = match found.found {
            Some((cookie, v)) => Some((cookie, rd64(&v, 0).ok_or_else(|| bad(0, 0))?)),
            None => None,
        };
        Ok((hit, found.free))
    }

    /// Live volume `vol` (`NotFound` if there is none).
    pub(crate) fn check_attached(&self, v: VolId) -> Result<(), Error> {
        if self.vol(v)?.room.flags != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
    pub(crate) fn vol(&self, vol: VolId) -> Result<&Vol, Error> {
        self.vols.live.get(&vol.0).ok_or(Error::NotFound)
    }

    /// Live volume `vol`, to change (`NotFound` if there is none).
    pub(crate) fn vol_mut(&mut self, vol: VolId) -> Result<&mut Vol, Error> {
        self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)
    }

    /// The value under `key` in volume `vol`'s tree.
    pub(crate) fn vget(&mut self, vol: VolId, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        self.check_attached(vol)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)?;
        v.tree
            .get(&mut self.cache, &mut self.store, key)
            .map_err(|e| in_vol(e, vol, None))
    }

    /// The greatest object id with an item in volume `vol`'s tree (`None` for an empty tree).
    pub(crate) fn highest_obj(&mut self, vol: VolId) -> Result<Option<u64>, Error> {
        self.check_attached(vol)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)?;
        v.tree
            .last_key(&mut self.cache, &mut self.store)
            .map(|k| k.map(|k| k.obj))
            .map_err(|e| in_vol(e, vol, None))
    }

    /// Sets `key` to `value` in volume `vol`'s tree.
    pub(crate) fn vput(&mut self, vol: VolId, key: Key, value: &[u8]) -> Result<(), Error> {
        self.check_attached(vol)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)?;
        v.tree
            .insert(&mut self.cache, &mut self.store, key, value)
            .map_err(|e| in_vol(e, vol, None))?;
        if key.ty == crate::format::TY_INODE {
            let uuid = v.uuid;
            self.note_inode(vol, uuid, key.obj, false);
        }
        Ok(())
    }

    /// Removes `key` from volume `vol`'s tree; returns its value.
    pub(crate) fn vdel(&mut self, vol: VolId, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        self.check_attached(vol)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)?;
        let removed = v
            .tree
            .remove(&mut self.cache, &mut self.store, key)
            .map_err(|e| in_vol(e, vol, None))?;
        if removed.is_some() && key.ty == crate::format::TY_INODE {
            let uuid = v.uuid;
            self.note_inode(vol, uuid, key.obj, true);
        }
        Ok(removed)
    }

    /// The items of volume `vol`'s tree from `from` (inclusive) to `to` (exclusive), at most
    /// `max`.
    pub(crate) fn vrange(
        &mut self,
        vol: VolId,
        from: &Key,
        to: &Key,
        max: usize,
    ) -> Result<Vec<(Key, Vec<u8>)>, Error> {
        self.check_attached(vol)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::NotFound)?;
        v.tree
            .range(&mut self.cache, &mut self.store, from, to, max)
            .map_err(|e| in_vol(e, vol, None))
    }

    /// The volume phase of commit `n` (module header): the files' dirty data written into their
    /// volume trees (data.rs), every changed volume tree written, its item updated, what it
    /// replaced retired; then the dead volumes' walk.
    pub(crate) fn write_volumes(&mut self, n: u64) -> Result<(), Error> {
        self.write_data(n)?;
        let ids: Vec<u64> = self
            .vols
            .live
            .iter()
            .filter(|(_, v)| v.dirty || v.tree.is_dirty())
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let mut released = Vec::new();
            let v = self.vols.live.get_mut(&id).ok_or(Error::Invalid)?;
            let before = self
                .policy
                .conversion_charge
                .map(|_| self.cache.dirty_len());
            let root = v.tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut released,
                Purpose::Freeing,
            )?;
            v.disk_root = Some(root);
            v.dirty = false;
            let wipe = v.kind == VolumeKind::Service;
            let value = encode_volume(v, &root)?;
            if let Some(before) = before {
                self.conversion_metadata(VolId(id), before, &released, n)?;
            }
            self.pool_tree
                .insert(&mut self.cache, &mut self.store, volume_key(id), &value)?;
            for p in released {
                self.retire_volume(VolId(id), p, n, wipe)?;
            }
        }
        self.free_dead(n)?;
        self.write_dead_counts(n)
    }

    // Detached ranges may outlive the name of their volume. Their
    // ownership changes must still update its last reference table.
    pub(crate) fn drop_reference(&mut self, vol: VolId, ptr: BlockPtr) -> Result<bool, Error> {
        if self.ro_compat & crate::format::history::CLONE_RO == 0 {
            return Ok(false);
        }
        let tree = if let Some(v) = self.vols.live.get_mut(&vol.0) {
            &mut v.tree
        } else {
            let d = self.vols.dead.get(&vol.0).ok_or(Error::Invalid)?;
            if d.cursor != CURSOR_START {
                return Err(Error::Invalid);
            }
            let tree = tree_id(vol.0)?;
            self.vols
                .updating
                .entry(vol.0)
                .or_insert_with(|| Tree::open(tree, d.root))
        };
        crate::clone::decrement(tree, &mut self.cache, &mut self.store, ptr)
    }

    /// Keep the count prefix reachable while consuming a shared dead
    /// tree from its high end. Once there are no counts the ordinary
    /// post-order walk can take over. No already released child is read.
    fn consume_shared_dead(&mut self, id: u64, d: &Dead, n: u64) -> Result<bool, Error> {
        if d.kind == VolumeKind::Service
            || d.cursor != CURSOR_START
            || self.ro_compat & crate::format::history::CLONE_RO == 0
        {
            return Ok(false);
        }
        let mut tree = Tree::open(tree_id(id)?, d.root);
        let first = crate::clone::key(0);
        let after = Key {
            ty: first.ty + 1,
            ..first
        };
        if tree
            .range(&mut self.cache, &mut self.store, &first, &after, 1)?
            .is_empty()
        {
            return Ok(false);
        }
        // A rightmost path and up to four decrement paths, with siblings.
        let need = Need {
            meta: 10 * (u64::from(d.root.level) + 1) + 2 * crate::format::MAX_HEIGHT as u64,
            data: 0,
            dup: 0,
        };
        if let Err(e) = self.reserve(need, Purpose::Freeing) {
            if e != Error::NoSpace {
                return Err(e);
            }
            self.events.push(Event::WorkDeferred {
                volume: VolId(id),
                metadata: need.meta,
            });
            return Ok(true);
        }
        for _ in 0..4 {
            let Some(k) = tree.last_key(&mut self.cache, &mut self.store)? else {
                break;
            };
            if k.obj == 0 {
                return Err(Error::Invalid);
            }
            let raw = tree
                .remove(&mut self.cache, &mut self.store, &k)?
                .ok_or(Error::Invalid)?;
            if k.ty == crate::format::TY_EXTENT {
                let p = crate::data::decode_extent(k.off, &raw)
                    .map_err(|why| crate::pool::damaged(d.root.addr, why))?;
                if !crate::clone::decrement(&mut tree, &mut self.cache, &mut self.store, p)? {
                    self.retire(p, n, false)?;
                }
            }
        }
        self.vols.updating.insert(id, tree);
        Ok(true)
    }

    fn write_dead_counts(&mut self, n: u64) -> Result<(), Error> {
        while let Some((&id, tree)) = self.vols.updating.iter_mut().next() {
            let mut freed = Vec::new();
            let root = tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut freed,
                Purpose::Freeing,
            )?;
            let d = self.vols.dead.get_mut(&id).ok_or(Error::Invalid)?;
            d.root = root;
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                dead_key(id),
                &encode_dead(d),
            )?;
            for p in freed {
                self.retire(p, n, false)?;
            }
            self.vols.updating.remove(&id);
        }
        Ok(())
    }

    /// Releases up to the budget of one dead volume's blocks in commit `n`, once per commit. Only
    /// a node that reads as the dead tree's own is released; one that does not (damaged, or
    /// another tree's: R33) is skipped with [`Event::DeadSkipped`], as is a pointer it cannot
    /// release (pending already, not allocated, in a chunk of the wrong kind, reached twice):
    /// the cursor moves past them (R27). A node that reads the disk's `Io` stops the walk before
    /// it instead, and is tried again at each commit; after [`DEAD_IO_TRIES`] commits stopped
    /// before it at the same cursor in this session, the next one that meets it gives it up and
    /// skips it. Only that node is given up: another node reading `Io` in that commit stops the
    /// walk and counts tries of its own ([`Stalled`]). The step puts or deletes the volume's
    /// `TY_DEAD_VOLUME` item whenever it visits anything or moves the cursor, so the pool tree is
    /// dirty whenever it retired a block (`metadata_due` in pool.rs); a step that stops with
    /// nothing visited and the cursor where it was changes nothing.
    fn free_dead(&mut self, n: u64) -> Result<(), Error> {
        if self.vols.walked == Some(n) {
            return Ok(());
        }
        self.vols.walked = Some(n);
        let Some((&id, d)) = self.vols.dead.iter().find(|(id, d)| {
            d.removed_in < n
                && !self.vols.updating.contains_key(*id)
                && self
                    .history
                    .records
                    .ranges
                    .range((**id, 0)..=(**id, u64::MAX))
                    .next()
                    .is_none()
        }) else {
            return Ok(());
        };
        let d = d.clone();
        if self.consume_shared_dead(id, &d, n)? {
            return Ok(());
        }
        // The nodes stopped before at this cursor in `DEAD_IO_TRIES` commits: given up.
        let give_up: Vec<u64> = match &self.vols.stalled {
            Some(s) if (s.vol, s.cursor) == (id, d.cursor) => s
                .tries
                .iter()
                .filter(|&&(_, k)| k >= DEAD_IO_TRIES)
                .map(|&(addr, _)| addr)
                .collect(),
            _ => Vec::new(),
        };
        let mut cursor = d.cursor;
        let mut visited: Vec<BlockPtr> = Vec::new();
        let mut unread: Vec<u64> = Vec::new();
        let mut data: Vec<BlockPtr> = Vec::new();
        let budget = self.vols.budget();
        let end = drain(
            &mut self.store,
            tree_id(id)?,
            &d.root,
            &mut cursor,
            budget,
            &weigh,
            OnIo::Stall { give_up: &give_up },
            &mut |p, node| {
                match node {
                    Some(node) => {
                        visited.push(*p);
                        data.extend(leaf_extents(node));
                    }
                    None => unread.push(p.addr),
                }
                Ok(())
            },
        )?;
        let wipe = d.kind == VolumeKind::Service;
        // Whether the item is written below: always when a block is retired (`metadata_due`).
        let moved_on = !visited.is_empty() || !unread.is_empty() || cursor != d.cursor;
        // A node that does not read may be another tree's: it is skipped, not released (R33).
        for addr in unread {
            self.events.push(Event::DeadSkipped { addr });
        }
        // What it cannot release is skipped, so the walk always moves (R27).
        let nodes = visited.into_iter().map(|p| (p, ChunkKind::Meta));
        for (p, kind) in nodes.chain(data.into_iter().map(|p| (p, ChunkKind::Data))) {
            let space = self.store.space();
            if space.releasable(kind, p.addr, p.blocks) && !space.is_logged(p.addr, p.blocks) {
                self.retire(p, n, wipe)?;
            } else {
                self.events.push(Event::DeadSkipped { addr: p.addr });
            }
        }
        self.vols.stalled = match end {
            DrainEnd::Stalled { addr } => {
                let mut tries = match self.vols.stalled.take() {
                    Some(s) if (s.vol, s.cursor) == (id, cursor) => s.tries,
                    _ => Vec::new(),
                };
                match tries.iter_mut().find(|(at, _)| *at == addr) {
                    Some((_, k)) => *k = k.saturating_add(1),
                    None => tries.push((addr, 1)),
                }
                Some(Stalled {
                    vol: id,
                    cursor,
                    tries,
                })
            }
            DrainEnd::Done | DrainEnd::More => None,
        };
        if end == DrainEnd::Done {
            self.vols.dead.remove(&id);
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &dead_key(id))?;
        } else if moved_on {
            let moved = Dead { cursor, ..d };
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                dead_key(id),
                &encode_dead(&moved),
            )?;
            self.vols.dead.insert(id, moved);
        }
        Ok(())
    }
}

/// Test access (Task 6's tests).
#[cfg(test)]
impl<D: Disk> Pool<D> {
    pub(crate) fn set_hash_hook(&mut self, h: Option<u64>) {
        self.vols.hash_hook = h;
    }

    pub(crate) fn set_free_budget(&mut self, b: u64) {
        self.vols.free_budget = Some(b);
    }

    pub(crate) fn dead_volumes(&self) -> Vec<VolId> {
        self.vols.dead.keys().map(|&id| VolId(id)).collect()
    }

    /// Every node of live volume `v`'s tree as last written (read and checked).
    pub(crate) fn vol_blocks(&mut self, v: VolId) -> Result<Vec<BlockPtr>, Error> {
        let vol = self.vols.live.get_mut(&v.0).ok_or(Error::NotFound)?;
        let mut out = Vec::new();
        vol.tree.walk(
            &mut self.cache,
            &mut self.store,
            &mut |p, node| match node {
                Some(_) => {
                    out.push(*p);
                    Ok(())
                }
                None => Err(Error::Invalid),
            },
        )?;
        Ok(out)
    }

    /// The file data extents of live volume `v`'s tree as last written.
    pub(crate) fn vol_data(&mut self, v: VolId) -> Result<Vec<BlockPtr>, Error> {
        let vol = self.vols.live.get_mut(&v.0).ok_or(Error::NotFound)?;
        let mut out = Vec::new();
        vol.tree.walk(
            &mut self.cache,
            &mut self.store,
            &mut |_, node| match node {
                Some(node) => {
                    out.extend(leaf_extents(node));
                    Ok(())
                }
                None => Err(Error::Invalid),
            },
        )?;
        Ok(out)
    }

    /// Every node of dead volume `v`'s tree not released yet, and (with `data`) the file data
    /// extents of its leaves.
    fn dead_ptrs(&mut self, v: VolId, data: bool) -> Result<Vec<BlockPtr>, Error> {
        let d = self.vols.dead.get(&v.0).ok_or(Error::NotFound)?.clone();
        let mut cursor = d.cursor;
        let mut out = Vec::new();
        drain(
            &mut self.store,
            tree_id(v.0)?,
            &d.root,
            &mut cursor,
            u64::MAX,
            &|_| 1,
            OnIo::Skip,
            &mut |p, node| {
                let node = node.ok_or(Error::Invalid)?;
                out.push(*p);
                if data {
                    out.extend(leaf_extents(node));
                }
                Ok(())
            },
        )?;
        Ok(out)
    }

    /// Every node of dead volume `v`'s tree not released yet.
    pub(crate) fn dead_blocks(&mut self, v: VolId) -> Result<Vec<BlockPtr>, Error> {
        self.dead_ptrs(v, false)
    }

    /// Everything dead volume `v` still holds: its nodes not released yet and their file data.
    pub(crate) fn dead_held(&mut self, v: VolId) -> Result<Vec<BlockPtr>, Error> {
        self.dead_ptrs(v, true)
    }

    /// Every block the volumes reach: the live trees with their file data, and what the dead
    /// ones hold still.
    pub(crate) fn volume_blocks(&mut self) -> Result<Vec<BlockPtr>, Error> {
        let mut out = Vec::new();
        let live: Vec<u64> = self.vols.live.keys().copied().collect();
        for id in live {
            out.extend(self.vol_blocks(VolId(id))?);
            out.extend(self.vol_data(VolId(id))?);
        }
        for (&(id, _), work) in &self.history.records.ranges {
            Tree::open(tree_id(id)?, work.root).walk(
                &mut self.cache,
                &mut self.store,
                &mut |ptr, node| {
                    out.push(*ptr);
                    out.extend(leaf_extents(node.ok_or(Error::Invalid)?));
                    Ok(())
                },
            )?;
        }
        let dead: Vec<u64> = self.vols.dead.keys().copied().collect();
        for id in dead {
            out.extend(self.dead_held(VolId(id))?);
        }
        Ok(out)
    }
}

/// Keep only bounded headers on the catalogue path. Data and retention trees
/// are walked separately, so a list cannot certify its own reachability.
#[derive(Default, Clone)]
pub(crate) struct Catalogue {
    pub(crate) traces: BTreeMap<(u64, u64), crate::snapshot::spans::Trace>,
    pub(crate) spans: BTreeMap<u64, crate::snapshot::spans::Exception>,
    pub(crate) rows: BTreeMap<(u64, u64), crate::format::history::Snapshot>,
}

impl Catalogue {
    pub(crate) fn add(&mut self, k: Key, value: &[u8]) -> Result<(), DamageKind> {
        use crate::format::history::{MAX_SNAPSHOTS, Snapshot};
        if self.rows.len() >= MAX_SNAPSHOTS || self.rows.contains_key(&(k.obj, k.off)) {
            return Err(DamageKind::Decode);
        }
        self.rows
            .insert((k.obj, k.off), Snapshot::decode(k, value)?);
        Ok(())
    }

    pub(crate) fn validate(
        &self,
        vols: &Volumes,
        commit: u64,
        blocks: u64,
    ) -> Result<(), DamageKind> {
        use alloc::collections::BTreeSet;
        let bad = DamageKind::Decode;
        let mut guids = BTreeSet::new();
        let mut sets = BTreeMap::new();
        if self
            .traces
            .iter()
            .any(|(row, t)| self.rows.get(row).is_none_or(|s| s.guid != t.guid))
        {
            return Err(bad);
        }
        // validate_work checks the shared admission of same-volume removals.
        let mut operations = BTreeSet::new();
        let mut reserved = 0u64;
        let mut previous = BTreeMap::new();
        let mut heads = BTreeMap::new();
        for (&(id, number), s) in &self.rows {
            let v = vols.live.get(&id).ok_or(bad)?;
            if v.kind == VolumeKind::Service
                || s.volume != v.uuid
                || number >= v.room.next_snapshot
                || !(v.created..=commit).contains(&s.cut)
                || s.root.birth > commit
                || s.drain.is_none() && !self.holds(id, s.root, s.cut, u64::MAX)
                || s.drain
                    .and_then(|d| d.cursor)
                    .is_some_and(|k| k.obj > commit)
                || s.list.birth > commit
                || !guids.insert(s.guid)
                || previous.insert(id, s.cut).is_some_and(|c| c >= s.cut)
                || sets.insert(s.set, s.cut).is_some_and(|c| c != s.cut)
            {
                return Err(bad);
            }
            if let Some(d) = s.drain {
                reserved = reserved.checked_add(d.reserved_blocks).ok_or(bad)?;
                if !operations.insert(d.operation) || reserved > blocks {
                    return Err(bad);
                }
            } else {
                heads.insert(id, number);
            }
        }
        for (&id, v) in &vols.live {
            if v.room.newest_snapshot != heads.get(&id).copied().unwrap_or(0) {
                return Err(bad);
            }
        }
        Ok(())
    }
}

impl Vol {
    pub(crate) fn snapshot_number(&self) -> Result<u64, Error> {
        self.room
            .next_snapshot
            .checked_add(1)
            .ok_or(Error::NoSpace)?;
        Ok(self.room.next_snapshot)
    }

    pub(crate) fn set_newest(&mut self, n: u64) {
        self.room.newest_snapshot = n;
        self.dirty = true;
    }
    pub(crate) fn advance_snapshot(&mut self, n: u64) -> Result<(), Error> {
        if self.snapshot_number()? != n {
            return Err(Error::Invalid);
        }
        self.room.newest_snapshot = n;
        self.room.next_snapshot = n.checked_add(1).ok_or(Error::NoSpace)?;
        self.dirty = true;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_test_history(&mut self, newest: u64, next: u64) {
        self.room.newest_snapshot = newest;
        self.room.next_snapshot = next;
        self.dirty = true;
    }
}
