//! What the trees hold about space and chunks (spec §5.2 items 1 and 2), and its encodings. How
//! the bitmaps are kept in step with the trees across a commit is pool.rs's (its module header).
//!
//! ```text
//! TY_SPACE   pool tree, obj = chunk index, off = page: a BlockPtr (96 bytes) to one KIND_BITMAP
//!            block in a META chunk (DUP): bytes page × 4096 .. of the chunk's allocation bitmap
//!            (Task 3's layout, 1 = allocated, pending blocks 1), zero past the bitmap's end.
//! TY_PENDING pool tree, obj = the commit the extents were freed in, off = 0, 1, ...:
//!            extents of 12 bytes, addr u64, blocks u16, flags u16, at most 85 to an item.
//!            Flags: bit 0 PENDING_WIPE (a service volume's block: every copy is overwritten
//!            with zeros, and that flushed, before it becomes free; Task 6). Other bits: Decode.
//! TY_CHUNK   chunk tree, obj = chunk index, off 0 (32 bytes): 0 kind, 1 profile, 2..8 (0),
//!            8..16 stripe 0, 16..24 stripe 1 (0 for SINGLE), 24..28 device of stripe 0,
//!            28..32 device of stripe 1 (0 when unused).
//! TY_DEVICE  chunk tree, obj = device id, off 0 (24 bytes): uuid [u8; 16], blocks u64.
//! ```
//!
//! v1 has one device, id [`DEVICE_ID`]; the device fields leave room for more.

use crate::chunks::{Chunk, ChunkKind};
use crate::format::{
    BlockPtr, DeviceEntry, Key, PROFILE_DUP, STAGE6, TY_CHUNK, TY_DEVICE, TY_PENDING, TY_SPACE,
    VALUE_MAX,
};
use crate::{BLOCK, DamageKind};
use alloc::vec::Vec;

/// The id of the pool's one device in v1.
pub(crate) const DEVICE_ID: u32 = 1;
/// Bytes of one pending extent.
pub(crate) const PENDING_EXTENT: usize = 12;
/// A pending extent's flag: zero every copy before the extent becomes free.
pub(crate) const PENDING_WIPE: u16 = 1;
/// The pending flags v1 knows.
const PENDING_FLAGS: u16 = PENDING_WIPE;
/// The most extents one `TY_PENDING` item holds.
pub(crate) const PENDING_PER_ITEM: usize = VALUE_MAX / PENDING_EXTENT;
/// Bytes of a `TY_CHUNK` value.
const CHUNK_VALUE: usize = 32;
/// Bytes of a `TY_DEVICE` value.
const DEVICE_VALUE: usize = 24;

/// Bytes of a chunk's bitmap: one bit per block.
pub(crate) fn bitmap_bytes(chunk_blocks: u64) -> usize {
    usize::try_from(chunk_blocks / 8).unwrap_or(0)
}

/// The bitmap pages of a chunk of `chunk_blocks` blocks.
pub(crate) fn pages(chunk_blocks: u64) -> u64 {
    (chunk_blocks / 8).div_ceil(BLOCK as u64)
}

/// Page `page` of `bits`, zero past its end.
pub(crate) fn page(bits: &[u8], page: u64) -> [u8; BLOCK] {
    let mut out = [0u8; BLOCK];
    let from = usize::try_from(page)
        .ok()
        .and_then(|p| p.checked_mul(BLOCK))
        .unwrap_or(usize::MAX);
    if let Some(src) = bits.get(from..) {
        for (o, s) in out.iter_mut().zip(src) {
            *o = *s;
        }
    }
    out
}

pub(crate) fn space_key(chunk: u64, page: u64) -> Key {
    Key {
        obj: chunk,
        ty: TY_SPACE,
        off: page,
    }
}

pub(crate) fn pending_key(freed_in: u64, seq: u64) -> Key {
    Key {
        obj: freed_in,
        ty: TY_PENDING,
        off: seq,
    }
}

pub(crate) fn chunk_key(index: u64) -> Key {
    Key {
        obj: index,
        ty: TY_CHUNK,
        off: 0,
    }
}

pub(crate) fn device_key(id: u32) -> Key {
    Key {
        obj: u64::from(id),
        ty: TY_DEVICE,
        off: 0,
    }
}

/// A pointer as an item's value.
pub(crate) fn encode_ptr(p: &BlockPtr) -> [u8; 96] {
    let mut out = [0u8; 96];
    p.encode(&mut out);
    out
}

/// A pointer item's value; `Decode` for a wrong length or the null pointer.
pub(crate) fn decode_ptr(v: &[u8]) -> Result<BlockPtr, DamageKind> {
    let b: &[u8; 96] = v.try_into().map_err(|_| DamageKind::Decode)?;
    let p = BlockPtr::decode(b)?;
    if p.is_null() {
        return Err(DamageKind::Decode);
    }
    Ok(p)
}

/// Pending extents `(addr, blocks, flags)` as a `TY_PENDING` value (at most
/// [`PENDING_PER_ITEM`] of them).
pub(crate) fn encode_pending(extents: &[(u64, u16, u16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(extents.len() * PENDING_EXTENT);
    for &(addr, blocks, flags) in extents {
        out.extend_from_slice(&addr.to_le_bytes());
        out.extend_from_slice(&blocks.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
    }
    out
}

/// A `TY_PENDING` value's extents `(addr, blocks, flags)`. `Decode` for a length that is not
/// whole extents, an empty list or a flag v1 does not know.
pub(crate) fn decode_pending(v: &[u8]) -> Result<Vec<(u64, u16, u16)>, DamageKind> {
    let (extents, rest) = v.as_chunks::<PENDING_EXTENT>();
    if extents.is_empty() || extents.len() > PENDING_PER_ITEM || !rest.is_empty() {
        return Err(DamageKind::Decode);
    }
    let mut out = Vec::with_capacity(extents.len());
    for &[a0, a1, a2, a3, a4, a5, a6, a7, b0, b1, f0, f1] in extents {
        let flags = u16::from_le_bytes([f0, f1]);
        if flags & !PENDING_FLAGS != 0 {
            return Err(DamageKind::Decode);
        }
        let addr = u64::from_le_bytes([a0, a1, a2, a3, a4, a5, a6, a7]);
        let blocks = u16::from_le_bytes([b0, b1]);
        if addr == 0
            || !(1..=crate::format::PTR_BLOCKS_MAX).contains(&blocks)
            || addr.checked_add(u64::from(blocks)).is_none()
        {
            return Err(DamageKind::Decode);
        }
        out.push((addr, blocks, flags));
    }
    Ok(out)
}

/// A chunk as a `TY_CHUNK` value.
pub(crate) fn encode_chunk(c: &Chunk) -> [u8; CHUNK_VALUE] {
    let mut out = [0u8; CHUNK_VALUE];
    out[0] = c.kind.disk_kind();
    out[1] = c.profile;
    out[8..16].copy_from_slice(&c.stripes[0].to_le_bytes());
    out[16..24].copy_from_slice(&c.stripes[1].to_le_bytes());
    out[24..28].copy_from_slice(&DEVICE_ID.to_le_bytes());
    let second = if c.profile == PROFILE_DUP {
        DEVICE_ID
    } else {
        0
    };
    out[28..32].copy_from_slice(&second.to_le_bytes());
    out
}

/// Chunk `index` from its `TY_CHUNK` value. `Decode` for a wrong length, an unknown kind, a
/// profile not its kind's, reserved bytes set, or a device other than v1's one; where its
/// stripes lie is [`crate::chunks::ChunkMap::insert`]'s to judge.
pub(crate) fn decode_chunk(index: u64, v: &[u8]) -> Result<Chunk, DamageKind> {
    let bad = DamageKind::Decode;
    let v: &[u8; CHUNK_VALUE] = v.try_into().map_err(|_| bad)?;
    let kind = match ChunkKind::from_u8(v[0]).ok_or(bad)? {
        ChunkKind::Data if STAGE6 && v[1] == PROFILE_DUP => ChunkKind::DataDup,
        other => other,
    };
    if v[1] != kind.profile() || v[2..8].iter().any(|&b| b != 0) {
        return Err(bad);
    }
    let rd = |at: usize| -> Result<u64, DamageKind> {
        let a = v.get(at..at + 8).and_then(|s| <[u8; 8]>::try_from(s).ok());
        a.map(u64::from_le_bytes).ok_or(bad)
    };
    let dev = |at: usize| -> Result<u32, DamageKind> {
        let a = v.get(at..at + 4).and_then(|s| <[u8; 4]>::try_from(s).ok());
        a.map(u32::from_le_bytes).ok_or(bad)
    };
    let second = if v[1] == PROFILE_DUP { DEVICE_ID } else { 0 };
    if dev(24)? != DEVICE_ID || dev(28)? != second {
        return Err(bad);
    }
    Ok(Chunk {
        index,
        kind,
        profile: v[1],
        stripes: [rd(8)?, rd(16)?],
    })
}

/// A device as a `TY_DEVICE` value.
pub(crate) fn encode_device(d: &DeviceEntry) -> [u8; DEVICE_VALUE] {
    let mut out = [0u8; DEVICE_VALUE];
    out[0..16].copy_from_slice(&d.uuid);
    out[16..24].copy_from_slice(&d.blocks.to_le_bytes());
    out
}

/// Whether `v` is a `TY_DEVICE` value v1 could have written (its length).
pub(crate) fn device_value_ok(v: &[u8]) -> bool {
    v.len() == DEVICE_VALUE
}
