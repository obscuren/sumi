//! The on-disk encodings: block pointers, keys, the pool label, commit slots and tree nodes.
//! Every integer is little-endian; every decoder checks each length, count and offset it reads
//! against the block it came from and answers [`DamageKind::Decode`] (or
//! [`DamageKind::Checksum`]) instead of panicking.
//!
//! # Offsets
//!
//! ```text
//! BlockPtr (96)      0..8 addr  8..10 blocks  10 kind  11 level  12..20 birth  20 csum_alg
//!                    21 compress(0)  22 flags(0)  23 (0)  24..56 checksum  56..68 nonce(0)
//!                    68..84 tag(0)  84..88 key_id(0)  88..96 (0)
//!                    null = all 96 bytes zero (addr 0, blocks 0)
//! Key (17)           0..8 obj  8 ty  9..17 off
//! Label (4096)       0..8 "KURAFS\0L"  8..12 version  12..28 pool_uuid  28..36 pool_blocks
//!                    36..44 chunk_blocks  44..52 created_ns  52..4064 (0)
//!                    4064..4096 BLAKE3(bytes 0..4064)
//! Slot (4096)        0..8 "KURAFS\0S"  8..16 commit  16..24 time_ns  24..32 compat
//!                    32..40 ro_compat  40..48 incompat  48..144 chunk_root  144..240 pool_root
//!                    240 bootstrap count (<= 8)  241..248 (0)
//!                    248..456 bootstrap records, 8 x 26: index u64, kind u8, profile u8,
//!                      stripe0 u64, stripe1 u64
//!                    456 device count (<= 8)  457..464 (0)
//!                    464..688 device records, 8 x 28: id u32, uuid [u8;16], blocks u64
//!                    688..4064 (0)  4064..4096 BLAKE3(bytes 0..4064)
//! Node header (32)   0..4 "KRND"  4 level  5 (0)  6..8 nitems  8..16 tree  16..24 birth  24..32 (0)
//! Leaf               heads at 32 + 21 i: key 17, value offset u16, value length u16;
//!                    values packed down from the block's end in item order
//! Interior           entries at 32 + 113 i: key 17, BlockPtr 96
//! ```
//!
//! Unused records and padding are written as zeros and not checked on decode (the checksum
//! covers them); a decoded slot's `compat`/`ro_compat`/`incompat` are not judged here.

use crate::{BLOCK, DamageKind, Error};
use alloc::vec::Vec;

/// The label's magic.
pub const LABEL_MAGIC: [u8; 8] = *b"KURAFS\0L";
/// A commit slot's magic.
pub const SLOT_MAGIC: [u8; 8] = *b"KURAFS\0S";
/// A tree node's magic.
pub const NODE_MAGIC: [u8; 4] = *b"KRND";

pub mod history;
pub mod install;
pub mod ledger;
pub mod system;

/// Every linked tool and guest uses revision 6. Only a unit-test build
/// with default features disabled can still run the revision 5 fixtures.
pub(crate) const STAGE6: bool = cfg!(any(not(test), feature = "stage6-fixtures"));

/// Development layout revision. This is separate from the KuraFS product version.
pub const FORMAT_VERSION: u32 = if STAGE6 { 0x0001_0006 } else { 0x0001_0005 };

/// One fresh DUP data chunk and one fresh DUP metadata chunk. A pool's
/// emergency budget is fixed at creation and common to all retained maps.
pub(crate) fn emergency_blocks(chunk_blocks: u64) -> Result<u64, Error> {
    if STAGE6 {
        chunk_blocks.checked_mul(4).ok_or(Error::Invalid)
    } else {
        Ok(0)
    }
}
/// Block checksum algorithm: BLAKE3 of all the block's bytes.
pub const CSUM_BLAKE3: u8 = 1;

/// Block kinds in a [`BlockPtr`].
pub const KIND_NODE: u8 = 1;
pub const KIND_DATA: u8 = 2;
pub const KIND_BITMAP: u8 = 3;

/// Item types (the `ty` of a [`Key`]). Volume trees:
pub const TY_INODE: u8 = 1;
pub const TY_DIR_ENTRY: u8 = 2;
pub const TY_INLINE: u8 = 3;
pub const TY_EXTENT: u8 = 4;
/// Live clone evidence lives in the same tree as the extents it counts.
pub const TY_CLONE: u8 = 5;
/// Pool tree. `TY_VOLUME` obj = a volume's id, off 0: the volume; obj 0, off 0: an 8-byte
/// little-endian counter, the id the next volume gets (any other length is damage):
pub const TY_VOLUME: u8 = 16;
pub const TY_VOLUME_NAME: u8 = 17;
/// Catalogue, keyed by volume and local number.
pub const TY_SNAPSHOT: u8 = 18;
/// Only in the retention tree of one snapshot.
pub const TY_RETAINED: u8 = 20;
/// Reserved for stage 5; never written in stage 1.
pub const TY_BOOKMARK: u8 = 19;
pub const TY_SPACE: u8 = 48;
pub const TY_PENDING: u8 = 49;
pub const TY_DEAD_VOLUME: u8 = 50;
/// Chunk tree:
pub const TY_CHUNK: u8 = 32;
pub const TY_DEVICE: u8 = 33;

/// Tree ids: a volume's tree is `VOLUME_TREE_BASE + volume id`.
pub const CHUNK_TREE: u64 = 1;
pub const POOL_TREE: u64 = 2;
pub const VOLUME_TREE_BASE: u64 = 256;

/// The longest value a leaf item holds.
pub const VALUE_MAX: usize = 1024;
/// The most entries of an interior node.
pub const INTERIOR_MAX: usize = 35;
/// A tree of this many levels or more is damaged.
pub const MAX_HEIGHT: usize = 8;
/// The most system chunks a slot names.
pub const BOOTSTRAP_MAX: usize = 8;
/// The most devices a slot lists.
pub const DEVICES_MAX: usize = 8;

/// Chunk kinds and profiles (in [`BootstrapChunk`] and the chunk tree).
pub const CHUNK_SYSTEM: u8 = 1;
pub const CHUNK_META: u8 = 2;
pub const CHUNK_DATA: u8 = 3;
pub const PROFILE_SINGLE: u8 = 1;
pub const PROFILE_DUP: u8 = 2;

/// Bytes of a node's header.
pub const NODE_HEADER: usize = 32;
/// Bytes of a leaf's item head.
pub const ITEM_HEAD: usize = 21;
/// Bytes of an interior entry.
pub const INTERIOR_ENTRY: usize = 17 + 96;
/// The most blocks one pointer covers.
pub const PTR_BLOCKS_MAX: u16 = 32;

/// Where a slot keeps its counts (tests flip them).
pub const SLOT_BOOTSTRAP_COUNT: usize = 240;
pub const SLOT_DEVICE_COUNT: usize = 456;
const SLOT_BOOTSTRAP: usize = 248;
const BOOTSTRAP_REC: usize = 26;
const SLOT_DEVICES: usize = 464;
const DEVICE_REC: usize = 28;
const SUM_AT: usize = BLOCK - 32;

fn rd16(b: &[u8], at: usize) -> u16 {
    let mut a = [0u8; 2];
    a.copy_from_slice(b.get(at..at + 2).unwrap_or(&[0; 2]));
    u16::from_le_bytes(a)
}
fn rd32(b: &[u8], at: usize) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(b.get(at..at + 4).unwrap_or(&[0; 4]));
    u32::from_le_bytes(a)
}
pub(crate) fn rd64(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(b.get(at..at + 8).unwrap_or(&[0; 8]));
    u64::from_le_bytes(a)
}
fn put(b: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = b.get_mut(at..at + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

fn all_zero(b: &[u8]) -> bool {
    b.iter().all(|&x| x == 0)
}

/// A pointer to a run of 1..=32 blocks: where, what, which commit wrote it and the checksum
/// of the bytes at the other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockPtr {
    pub addr: u64,
    pub blocks: u16,
    pub kind: u8,
    pub level: u8,
    pub birth: u64,
    pub csum_alg: u8,
    pub checksum: [u8; 32],
}

impl BlockPtr {
    /// Points nowhere.
    pub const NULL: BlockPtr = BlockPtr {
        addr: 0,
        blocks: 0,
        kind: 0,
        level: 0,
        birth: 0,
        csum_alg: 0,
        checksum: [0; 32],
    };

    pub fn is_null(&self) -> bool {
        self.addr == 0 && self.blocks == 0
    }

    pub fn encode(&self, out: &mut [u8; 96]) {
        *out = [0; 96];
        out[0..8].copy_from_slice(&self.addr.to_le_bytes());
        out[8..10].copy_from_slice(&self.blocks.to_le_bytes());
        out[10] = self.kind;
        out[11] = self.level;
        out[12..20].copy_from_slice(&self.birth.to_le_bytes());
        out[20] = self.csum_alg;
        out[24..56].copy_from_slice(&self.checksum);
    }

    /// Refuses anything v1 does not write: reserved bytes, encryption fields, compression,
    /// flags, a bad block count or an unknown checksum algorithm. The null pointer must be
    /// all zeros.
    pub fn decode(b: &[u8; 96]) -> Result<BlockPtr, DamageKind> {
        if all_zero(b) {
            return Ok(BlockPtr::NULL);
        }
        let addr = rd64(b, 0);
        let blocks = rd16(b, 8);
        if addr == 0 || blocks == 0 || blocks > PTR_BLOCKS_MAX {
            return Err(DamageKind::Decode);
        }
        if b[20] != CSUM_BLAKE3 {
            return Err(DamageKind::Decode);
        }
        // compress, flags, byte 23, nonce, tag, key id, the tail
        if b[21] != 0 || b[22] != 0 || b[23] != 0 || !all_zero(&b[56..96]) {
            return Err(DamageKind::Decode);
        }
        let mut checksum = [0u8; 32];
        checksum.copy_from_slice(&b[24..56]);
        Ok(BlockPtr {
            addr,
            blocks,
            kind: b[10],
            level: b[11],
            birth: rd64(b, 12),
            csum_alg: b[20],
            checksum,
        })
    }
}

/// A tree key, ordered by `(obj, ty, off)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub obj: u64,
    pub ty: u8,
    pub off: u64,
}

impl Key {
    pub fn encode(&self, out: &mut [u8; 17]) {
        out[0..8].copy_from_slice(&self.obj.to_le_bytes());
        out[8] = self.ty;
        out[9..17].copy_from_slice(&self.off.to_le_bytes());
    }

    pub fn decode(b: &[u8; 17]) -> Key {
        Key {
            obj: rd64(b, 0),
            ty: b[8],
            off: rd64(b, 9),
        }
    }

    fn at(b: &[u8], at: usize) -> Key {
        let mut a = [0u8; 17];
        if let Some(src) = b.get(at..at + 17) {
            a.copy_from_slice(src);
        }
        Key::decode(&a)
    }
}

fn seal(b: &mut [u8; BLOCK]) {
    let h = blake3::hash(&b[..SUM_AT]);
    b[SUM_AT..].copy_from_slice(h.as_bytes());
}

fn check_seal(b: &[u8; BLOCK]) -> Result<(), DamageKind> {
    let h = blake3::hash(&b[..SUM_AT]);
    if h.as_bytes()[..] == b[SUM_AT..] {
        Ok(())
    } else {
        Err(DamageKind::Checksum)
    }
}

/// The pool's label: what it is, how big, and its chunk size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label {
    pub version: u32,
    pub pool_uuid: [u8; 16],
    pub pool_blocks: u64,
    pub chunk_blocks: u64,
    pub created_ns: u64,
}

impl Label {
    pub fn encode(&self) -> [u8; BLOCK] {
        let mut b = [0u8; BLOCK];
        b[0..8].copy_from_slice(&LABEL_MAGIC);
        b[8..12].copy_from_slice(&self.version.to_le_bytes());
        b[12..28].copy_from_slice(&self.pool_uuid);
        b[28..36].copy_from_slice(&self.pool_blocks.to_le_bytes());
        b[36..44].copy_from_slice(&self.chunk_blocks.to_le_bytes());
        b[44..52].copy_from_slice(&self.created_ns.to_le_bytes());
        // Canonical label comparison on admission checks both the budget and
        // all remaining padding. Invalid chunk geometry never admits a map.
        if STAGE6 && self.version == FORMAT_VERSION {
            let blocks = emergency_blocks(self.chunk_blocks).unwrap_or(0);
            b[52..60].copy_from_slice(&blocks.to_le_bytes());
        }
        seal(&mut b);
        b
    }

    /// Wrong magic is `Decode`, a wrong checksum `Checksum`. The version is not judged.
    pub fn decode(b: &[u8; BLOCK]) -> Result<Label, DamageKind> {
        if b[0..8] != LABEL_MAGIC {
            return Err(DamageKind::Decode);
        }
        check_seal(b)?;
        let mut pool_uuid = [0u8; 16];
        pool_uuid.copy_from_slice(&b[12..28]);
        Ok(Label {
            version: rd32(b, 8),
            pool_uuid,
            pool_blocks: rd64(b, 28),
            chunk_blocks: rd64(b, 36),
            created_ns: rd64(b, 44),
        })
    }
}

/// A system chunk the slot names, so the chunk tree can be found before it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootstrapChunk {
    pub index: u64,
    pub kind: u8,
    pub profile: u8,
    /// Physical block of each stripe; the second is 0 for SINGLE.
    pub stripes: [u64; 2],
}

/// A device of the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceEntry {
    pub id: u32,
    pub uuid: [u8; 16],
    pub blocks: u64,
}

/// One commit: its number and time, the feature flags, the two tree roots, the bootstrap
/// chunks and the devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub commit: u64,
    pub time_ns: u64,
    pub compat: u64,
    pub ro_compat: u64,
    pub incompat: u64,
    pub chunk_root: BlockPtr,
    pub pool_root: BlockPtr,
    pub bootstrap: Vec<BootstrapChunk>,
    pub devices: Vec<DeviceEntry>,
}

impl Slot {
    /// `TooBig` when there are more than 8 bootstrap chunks or devices.
    pub fn encode(&self) -> Result<[u8; BLOCK], Error> {
        if self.bootstrap.len() > BOOTSTRAP_MAX || self.devices.len() > DEVICES_MAX {
            return Err(Error::TooBig);
        }
        let mut b = [0u8; BLOCK];
        b[0..8].copy_from_slice(&SLOT_MAGIC);
        put(&mut b, 8, &self.commit.to_le_bytes());
        put(&mut b, 16, &self.time_ns.to_le_bytes());
        put(&mut b, 24, &self.compat.to_le_bytes());
        put(&mut b, 32, &self.ro_compat.to_le_bytes());
        put(&mut b, 40, &self.incompat.to_le_bytes());
        let mut p = [0u8; 96];
        self.chunk_root.encode(&mut p);
        put(&mut b, 48, &p);
        self.pool_root.encode(&mut p);
        put(&mut b, 144, &p);
        b[SLOT_BOOTSTRAP_COUNT] = self.bootstrap.len() as u8;
        for (i, c) in self.bootstrap.iter().enumerate() {
            let at = SLOT_BOOTSTRAP + i * BOOTSTRAP_REC;
            put(&mut b, at, &c.index.to_le_bytes());
            put(&mut b, at + 8, &[c.kind, c.profile]);
            put(&mut b, at + 10, &c.stripes[0].to_le_bytes());
            put(&mut b, at + 18, &c.stripes[1].to_le_bytes());
        }
        b[SLOT_DEVICE_COUNT] = self.devices.len() as u8;
        for (i, d) in self.devices.iter().enumerate() {
            let at = SLOT_DEVICES + i * DEVICE_REC;
            put(&mut b, at, &d.id.to_le_bytes());
            put(&mut b, at + 4, &d.uuid);
            put(&mut b, at + 20, &d.blocks.to_le_bytes());
        }
        seal(&mut b);
        Ok(b)
    }

    /// Checks magic, checksum, counts and both pointers; the feature flags are the caller's.
    pub fn decode(b: &[u8; BLOCK]) -> Result<Slot, DamageKind> {
        if b[0..8] != SLOT_MAGIC {
            return Err(DamageKind::Decode);
        }
        check_seal(b)?;
        let nb = b[SLOT_BOOTSTRAP_COUNT] as usize;
        let nd = b[SLOT_DEVICE_COUNT] as usize;
        if nb > BOOTSTRAP_MAX || nd > DEVICES_MAX {
            return Err(DamageKind::Decode);
        }
        let ptr = |at: usize| -> Result<BlockPtr, DamageKind> {
            let mut p = [0u8; 96];
            p.copy_from_slice(b.get(at..at + 96).ok_or(DamageKind::Decode)?);
            BlockPtr::decode(&p)
        };
        let mut bootstrap = Vec::with_capacity(nb);
        for i in 0..nb {
            let at = SLOT_BOOTSTRAP + i * BOOTSTRAP_REC;
            bootstrap.push(BootstrapChunk {
                index: rd64(b, at),
                kind: b.get(at + 8).copied().ok_or(DamageKind::Decode)?,
                profile: b.get(at + 9).copied().ok_or(DamageKind::Decode)?,
                stripes: [rd64(b, at + 10), rd64(b, at + 18)],
            });
        }
        let mut devices = Vec::with_capacity(nd);
        for i in 0..nd {
            let at = SLOT_DEVICES + i * DEVICE_REC;
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(b.get(at + 4..at + 20).ok_or(DamageKind::Decode)?);
            devices.push(DeviceEntry {
                id: rd32(b, at),
                uuid,
                blocks: rd64(b, at + 20),
            });
        }
        Ok(Slot {
            commit: rd64(b, 8),
            time_ns: rd64(b, 16),
            compat: rd64(b, 24),
            ro_compat: rd64(b, 32),
            incompat: rd64(b, 40),
            chunk_root: ptr(48)?,
            pool_root: ptr(144)?,
            bootstrap,
            devices,
        })
    }
}

/// A tree node: a leaf of `(key, value)` items (level 0) or an interior node of
/// `(first key of the child, child pointer)` entries (level 1 and up).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Leaf {
        tree: u64,
        birth: u64,
        items: Vec<(Key, Vec<u8>)>,
    },
    Interior {
        tree: u64,
        birth: u64,
        level: u8,
        items: Vec<(Key, BlockPtr)>,
    },
}

fn ascending<T>(items: &[(Key, T)]) -> bool {
    items.windows(2).all(|w| match w {
        [a, b] => a.0 < b.0,
        _ => true,
    })
}

impl Node {
    pub fn level(&self) -> u8 {
        match self {
            Node::Leaf { .. } => 0,
            Node::Interior { level, .. } => *level,
        }
    }

    pub fn tree(&self) -> u64 {
        match self {
            Node::Leaf { tree, .. } | Node::Interior { tree, .. } => *tree,
        }
    }

    pub fn birth(&self) -> u64 {
        match self {
            Node::Leaf { birth, .. } | Node::Interior { birth, .. } => *birth,
        }
    }

    /// `TooBig` when the items do not fit the block (or a value or the entry count is over its
    /// limit); `Invalid` for keys out of order, an empty or too-deep interior node.
    pub fn encode(&self) -> Result<[u8; BLOCK], Error> {
        let mut b = [0u8; BLOCK];
        b[0..4].copy_from_slice(&NODE_MAGIC);
        match self {
            Node::Leaf { tree, birth, items } => {
                let heads = items
                    .len()
                    .checked_mul(ITEM_HEAD)
                    .and_then(|h| h.checked_add(NODE_HEADER))
                    .ok_or(Error::TooBig)?;
                let mut cursor = BLOCK;
                for (_, v) in items {
                    if v.len() > VALUE_MAX {
                        return Err(Error::TooBig);
                    }
                    cursor = cursor.checked_sub(v.len()).ok_or(Error::TooBig)?;
                }
                if cursor < heads {
                    return Err(Error::TooBig);
                }
                if !ascending(items) {
                    return Err(Error::Invalid);
                }
                put(&mut b, 6, &(items.len() as u16).to_le_bytes());
                put(&mut b, 8, &tree.to_le_bytes());
                put(&mut b, 16, &birth.to_le_bytes());
                let mut cursor = BLOCK;
                for (i, (k, v)) in items.iter().enumerate() {
                    cursor -= v.len();
                    let at = NODE_HEADER + i * ITEM_HEAD;
                    let mut kb = [0u8; 17];
                    k.encode(&mut kb);
                    put(&mut b, at, &kb);
                    put(&mut b, at + 17, &(cursor as u16).to_le_bytes());
                    put(&mut b, at + 19, &(v.len() as u16).to_le_bytes());
                    put(&mut b, cursor, v);
                }
            }
            Node::Interior {
                tree,
                birth,
                level,
                items,
            } => {
                if items.len() > INTERIOR_MAX {
                    return Err(Error::TooBig);
                }
                if items.is_empty()
                    || *level == 0
                    || *level as usize >= MAX_HEIGHT
                    || !ascending(items)
                {
                    return Err(Error::Invalid);
                }
                b[4] = *level;
                put(&mut b, 6, &(items.len() as u16).to_le_bytes());
                put(&mut b, 8, &tree.to_le_bytes());
                put(&mut b, 16, &birth.to_le_bytes());
                for (i, (k, p)) in items.iter().enumerate() {
                    let at = NODE_HEADER + i * INTERIOR_ENTRY;
                    let mut kb = [0u8; 17];
                    k.encode(&mut kb);
                    put(&mut b, at, &kb);
                    let mut pb = [0u8; 96];
                    p.encode(&mut pb);
                    put(&mut b, at + 17, &pb);
                }
            }
        }
        Ok(b)
    }

    /// Checks everything in the module header's node layout, and that the node belongs to
    /// `tree`. The block's checksum is the caller's (it lives in the pointer to it).
    pub fn decode(b: &[u8; BLOCK], tree: u64) -> Result<Node, DamageKind> {
        let bad = DamageKind::Decode;
        if b[0..4] != NODE_MAGIC || b[5] != 0 || !all_zero(&b[24..32]) {
            return Err(bad);
        }
        if rd64(b, 8) != tree {
            return Err(bad);
        }
        let level = b[4];
        if level as usize >= MAX_HEIGHT {
            return Err(bad);
        }
        let n = rd16(b, 6) as usize;
        let birth = rd64(b, 16);
        if level == 0 {
            // every head must fit before the block's end
            let heads_end = n
                .checked_mul(ITEM_HEAD)
                .and_then(|h| h.checked_add(NODE_HEADER))
                .filter(|&e| e <= BLOCK)
                .ok_or(bad)?;
            let mut items = Vec::with_capacity(n);
            let mut spans: Vec<(usize, usize)> = Vec::with_capacity(n);
            for i in 0..n {
                let at = NODE_HEADER + i * ITEM_HEAD;
                let key = Key::at(b, at);
                let off = rd16(b, at + 17) as usize;
                let len = rd16(b, at + 19) as usize;
                let end = off.checked_add(len).ok_or(bad)?;
                if len > VALUE_MAX || off < heads_end || end > BLOCK {
                    return Err(bad);
                }
                if len > 0 {
                    spans.push((off, end));
                }
                let value = b.get(off..end).ok_or(bad)?.to_vec();
                items.push((key, value));
            }
            if !ascending(&items) {
                return Err(bad);
            }
            spans.sort_unstable();
            if spans.windows(2).any(|w| match w {
                [a, b] => a.1 > b.0,
                _ => false,
            }) {
                return Err(bad);
            }
            Ok(Node::Leaf { tree, birth, items })
        } else {
            if n == 0 || n > INTERIOR_MAX {
                return Err(bad);
            }
            let mut items = Vec::with_capacity(n);
            for i in 0..n {
                let at = NODE_HEADER + i * INTERIOR_ENTRY;
                let key = Key::at(b, at);
                let mut pb = [0u8; 96];
                pb.copy_from_slice(b.get(at + 17..at + 113).ok_or(bad)?);
                let ptr = BlockPtr::decode(&pb)?;
                if ptr.is_null() {
                    return Err(bad);
                }
                items.push((key, ptr));
            }
            if !ascending(&items) {
                return Err(bad);
            }
            Ok(Node::Interior {
                tree,
                birth,
                level,
                items,
            })
        }
    }
}
