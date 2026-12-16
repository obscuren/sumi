//! Stage 5 catalogue values. Disk integers are little-endian. Fixed-size arrays
//! keep all accesses below checked lengths, including the variable label tail.
//! Writers advertise active sets, resumable work and sharing separately. The
//! original HISTORY_RO fixtures remain inspection-only.
//! Writers must supply fresh nonzero GUIDs from `sumi_rt::random_get` or
//! the host OS, and fail if entropy or a checked counter increment fails.

use super::{BlockPtr, KIND_DATA, Key, TY_CLONE, TY_RETAINED, TY_SNAPSHOT, rd32, rd64};
use crate::{BIG, DamageKind, btree::node_ptr_ok};
use alloc::vec::Vec;

const BAD: DamageKind = DamageKind::Decode;
pub const MAX_LABEL: usize = 64;
/// A pool-wide bound on catalogue rows, including deletion jobs. The heavy
/// part of a snapshot (its dead list) is always a separate paged tree.
pub const MAX_SNAPSHOTS: usize = 4096;
/// Readers understand these records. A build without retention must never
/// publish a replacement for a block a saved root might still reach.
pub const HISTORY_RO: u64 = 1;
/// Active snapshot sets with durable request bindings. B readers reject
/// unknown pool items and cannot open these slots for writing.
pub const SNAPSHOT_RO: u64 = 2;
pub const WORK_RO: u64 = 4;
pub const CLONE_RO: u64 = 8;
pub const POLICY_RO: u64 = 16;
pub const TIME_RO: u64 = 32;
pub const TY_STAGE: u8 = 25;
pub const HISTORY_BITS: u64 = HISTORY_RO
    | SNAPSHOT_RO
    | WORK_RO
    | CLONE_RO
    | POLICY_RO
    | TIME_RO
    | crate::snapshot::spans::PURGE_RO
    | crate::recovery::RECOVERY_RO;
pub const TY_REMOVAL: u8 = 23;
pub const TY_RANGE: u8 = 24;
pub const TY_SET: u8 = 21;
pub const TY_HOLD: u8 = 22;
pub const SNAPSHOT_BYTES: usize = 384;
pub const DEAD_TREE: u64 = 3;

pub type Guid = [u8; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Manual = 1,
    Automatic = 2,
    Protected = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drain {
    pub operation: Guid,
    /// Last completed retention key, absent before the first batch.
    pub cursor: Option<Key>,
    pub reserved_blocks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub volume: Guid,
    pub guid: Guid,
    pub set: Guid,
    pub cut: u64,
    pub utc_ns: Option<u64>,
    pub kind: Kind,
    pub bucket: u64,
    pub holds: u32,
    pub root: BlockPtr,
    pub list: BlockPtr,
    pub drain: Option<Drain>,
    pub label: Vec<u8>,
}

fn data(ptr: &BlockPtr) -> bool {
    ptr.kind == KIND_DATA && ptr.level == 0 && (ptr.blocks == 1 || ptr.blocks == BIG)
}
fn extent(ptr: &BlockPtr) -> bool {
    !ptr.is_null()
        && ptr.addr.checked_add(u64::from(ptr.blocks)).is_some()
        && ptr.birth > 0
        && (node_ptr_ok(ptr, None).is_ok() || data(ptr))
}

fn attributes(
    kind: Kind,
    bucket: u64,
    utc_ns: Option<u64>,
    label: &[u8],
) -> Result<(), DamageKind> {
    if label.len() > MAX_LABEL
        || !label
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        || matches!(label, b"." | b"..")
        || (kind != Kind::Automatic && bucket != 0)
        || (kind == Kind::Automatic && utc_ns.is_none())
    {
        return Err(BAD);
    }
    Ok(())
}
impl Snapshot {
    pub(crate) fn validate_attributes(&self) -> Result<(), DamageKind> {
        attributes(self.kind, self.bucket, self.utc_ns, &self.label)
    }
    pub fn decode(key: Key, value: &[u8]) -> Result<Self, DamageKind> {
        let v: &[u8; SNAPSHOT_BYTES] = value.try_into().map_err(|_| BAD)?;
        let (label, padding) = v[320..].split_at_checked(usize::from(v[3])).ok_or(BAD)?;
        if key.ty != TY_SNAPSHOT
            || key.obj == 0
            || key.off == 0
            || key.off == u64::MAX
            || !super::all_zero(padding)
        {
            return Err(BAD);
        }
        let kind = match v[0] {
            1 => Kind::Manual,
            2 => Kind::Automatic,
            3 => Kind::Protected,
            _ => return Err(BAD),
        };
        let cut = rd64(v, 8);
        let utc_ns = match v[2] {
            0 if rd64(v, 16) == 0 => None,
            1 => Some(rd64(v, 16)),
            _ => return Err(BAD),
        };
        let bucket = rd64(v, 24);
        if cut == 0 {
            return Err(BAD);
        }
        attributes(kind, bucket, utc_ns, label)?;
        let volume: Guid = v[32..48].try_into().map_err(|_| BAD)?;
        let guid: Guid = v[48..64].try_into().map_err(|_| BAD)?;
        let set: Guid = v[64..80].try_into().map_err(|_| BAD)?;
        if [volume, guid, set].contains(&[0; 16]) || guid == set || volume == guid || volume == set
        {
            return Err(BAD);
        }
        let root = BlockPtr::decode(v[80..176].try_into().map_err(|_| BAD)?)?;
        let list = BlockPtr::decode(v[176..272].try_into().map_err(|_| BAD)?)?;
        if !list.is_null() && (!extent(&list) || node_ptr_ok(&list, None).is_err()) {
            return Err(BAD);
        }
        let holds = rd32(v, 4);
        let drain = match v[1] {
            0 if super::all_zero(&v[272..320]) && extent(&root) => {
                node_ptr_ok(&root, None)?;
                None
            }
            1 if root.is_null()
                && holds == 0
                && !list.is_null()
                && super::all_zero(&v[305..312]) =>
            {
                let operation: Guid = v[272..288].try_into().map_err(|_| BAD)?;
                let reserved_blocks = rd64(v, 312);
                if [[0; 16], volume, guid, set].contains(&operation) || reserved_blocks == 0 {
                    return Err(BAD);
                }
                let cursor = if super::all_zero(&v[288..305]) {
                    None
                } else {
                    let k = Key::decode(v[288..305].try_into().map_err(|_| BAD)?);
                    if k.ty != TY_RETAINED || k.obj == 0 || k.off == 0 {
                        return Err(BAD);
                    }
                    Some(k)
                };
                Some(Drain {
                    operation,
                    cursor,
                    reserved_blocks,
                })
            }
            _ => return Err(BAD),
        };
        Ok(Self {
            volume,
            guid,
            set,
            cut,
            utc_ns,
            kind,
            bucket,
            holds,
            root,
            list,
            drain,
            label: label.to_vec(),
        })
    }

    pub fn encode(&self, key: Key) -> Result<[u8; SNAPSHOT_BYTES], DamageKind> {
        if self.label.len() > MAX_LABEL {
            return Err(BAD);
        }
        let mut v = [0; SNAPSHOT_BYTES];
        v[0] = self.kind as u8;
        v[2] = u8::from(self.utc_ns.is_some());
        v[3] = self.label.len() as u8;
        v[4..8].copy_from_slice(&self.holds.to_le_bytes());
        v[8..16].copy_from_slice(&self.cut.to_le_bytes());
        v[16..24].copy_from_slice(&self.utc_ns.unwrap_or_default().to_le_bytes());
        v[24..32].copy_from_slice(&self.bucket.to_le_bytes());
        v[32..48].copy_from_slice(&self.volume);
        v[48..64].copy_from_slice(&self.guid);
        v[64..80].copy_from_slice(&self.set);
        super::put(&mut v, 80, &crate::space::encode_ptr(&self.root));
        super::put(&mut v, 176, &crate::space::encode_ptr(&self.list));
        if let Some(d) = self.drain {
            v[1] = 1;
            v[272..288].copy_from_slice(&d.operation);
            if let Some(k) = d.cursor {
                if k.ty != TY_RETAINED {
                    return Err(BAD);
                }
                let mut key = [0; 17];
                k.encode(&mut key);
                v[288..305].copy_from_slice(&key);
            }
            v[312..320].copy_from_slice(&d.reserved_blocks.to_le_bytes());
        }
        super::put(&mut v, 320, &self.label);
        Self::decode(key, &v)?;
        Ok(v)
    }
}

/// A list is keyed by (birth, TY_RETAINED, address). The record binds it to
/// one particular snapshot and names the exclusive end of the live interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retained {
    pub owner: Guid,
    pub retired: u64,
    pub ptr: BlockPtr,
}
impl Retained {
    pub fn decode(key: Key, value: &[u8]) -> Result<Self, DamageKind> {
        let (v, tag) = value.split_first_chunk::<120>().ok_or(BAD)?;
        let rewritten = match tag {
            [] => false,
            [1] => true,
            _ => return Err(BAD),
        };
        let ptr = crate::space::decode_ptr(&v[24..])?;
        let retired = rd64(v, 16);
        let owner = v[..16].try_into().map_err(|_| BAD)?;
        if key.ty != TY_RETAINED
            || key.obj != ptr.birth
            || key.off != ptr.addr
            || !extent(&ptr)
            || retired < ptr.birth
            || rewritten != (retired == ptr.birth)
            || rewritten && ptr.kind == KIND_DATA
            || owner == [0; 16]
        {
            return Err(BAD);
        }
        Ok(Self {
            owner,
            retired,
            ptr,
        })
    }
    // Only the purge writer can create metadata born at the generation
    // of its own retirement. Keep the ordinary codec strictly increasing.
    pub(crate) fn for_list(self, key: Key) -> Result<Vec<u8>, DamageKind> {
        if self.retired != self.ptr.birth {
            return Ok(self.encode(key)?.to_vec());
        }
        let mut v = self.owner.to_vec();
        v.extend_from_slice(&self.retired.to_le_bytes());
        v.extend_from_slice(&crate::space::encode_ptr(&self.ptr));
        v.push(1);
        Self::decode(key, &v)?;
        Ok(v)
    }
    pub fn encode(self, key: Key) -> Result<[u8; 120], DamageKind> {
        let mut v = [0; 120];
        v[..16].copy_from_slice(&self.owner);
        v[16..24].copy_from_slice(&self.retired.to_le_bytes());
        v[24..].copy_from_slice(&crate::space::encode_ptr(&self.ptr));
        Self::decode(key, &v)?;
        Ok(v)
    }
}

/// Counts file extents within one volume view, never snapshot references.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shared {
    pub count: u32,
    pub ptr: BlockPtr,
}
impl Shared {
    pub fn decode(key: Key, value: &[u8]) -> Result<Self, DamageKind> {
        let v: &[u8; 104] = value.try_into().map_err(|_| BAD)?;
        let count = rd32(v, 0);
        let ptr = crate::space::decode_ptr(&v[8..])?;
        if key.obj != 0
            || key.ty != TY_CLONE
            || key.off != ptr.addr
            || count < 2
            || rd32(v, 4) != 0
            || !extent(&ptr)
            || !data(&ptr)
        {
            return Err(BAD);
        }
        Ok(Self { count, ptr })
    }
    pub fn encode(self, key: Key) -> Result<[u8; 104], DamageKind> {
        let mut v = [0; 104];
        v[..4].copy_from_slice(&self.count.to_le_bytes());
        v[8..].copy_from_slice(&crate::space::encode_ptr(&self.ptr));
        Self::decode(key, &v)?;
        Ok(v)
    }
}

/// Independent of all slot positions. Only the initial clear pair may
/// authorise an ordinary mount in this revision. K owns phase transitions.
pub fn fence_blocks(blocks: u64) -> [u64; 2] {
    let first = 1 + crate::ring::RING_SLOTS as u64;
    [first, blocks.saturating_sub(first + 1)]
}
pub(crate) fn clear_fence(pool: Guid, block: u64) -> [u8; crate::BLOCK] {
    let mut bytes = [0; crate::BLOCK];
    bytes[..8].copy_from_slice(b"KURAFS\0F");
    bytes[8..24].copy_from_slice(&pool);
    bytes[24..32].copy_from_slice(&block.to_le_bytes());
    super::seal(&mut bytes);
    bytes
}
