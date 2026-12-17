//! Establish a retained root's map from its own slot before following any
//! pool-tree pointers. Current-root addresses cannot fill bootstrap gaps.

use crate::DamageKind;
use crate::chunks::{Chunk, ChunkKind, ChunkMap};
use crate::format::{BOOTSTRAP_MAX, CHUNK_SYSTEM, DeviceEntry, Key, Slot, TY_CHUNK};
use crate::space::{DEVICE_ID, decode_chunk, device_key, encode_device};
use alloc::vec::Vec;

fn device(n: u64, slot: &Slot) -> Result<&DeviceEntry, DamageKind> {
    match slot.devices.as_slice() {
        [d] if d.id == DEVICE_ID && d.blocks == n => Ok(d),
        _ => Err(DamageKind::Decode),
    }
}

/// Only SYSTEM chunks named by this slot may resolve its chunk tree.
pub(super) fn bootstrap(n: u64, cb: u64, slot: &Slot) -> Result<ChunkMap, DamageKind> {
    device(n, slot)?;
    if slot.bootstrap.len() > BOOTSTRAP_MAX {
        return Err(DamageKind::Decode);
    }
    let mut map = ChunkMap::for_pool(n, cb).map_err(|_| DamageKind::Decode)?;
    for b in &slot.bootstrap {
        if b.kind != CHUNK_SYSTEM {
            return Err(DamageKind::Decode);
        }
        // insert enforces DUP, disjoint stripes and the physical bounds.
        map.insert(Chunk {
            index: b.index,
            kind: ChunkKind::System,
            profile: b.profile,
            stripes: b.stripes,
        })?;
    }
    map.locate(slot.chunk_root.addr, slot.chunk_root.blocks)?;
    Ok(map)
}

/// Decode the independently verified chunk tree. Every SYSTEM entry must
/// agree with its bootstrap copy, even entries unused by the current walk.
pub(super) async fn decode(
    n: u64,
    cb: u64,
    slot: &Slot,
    bootstrap: &ChunkMap,
    items: impl Iterator<Item = (Key, Vec<u8>)>,
) -> Result<ChunkMap, DamageKind> {
    let expected = encode_device(device(n, slot)?);
    let mut matched = false;
    let mut map = ChunkMap::for_pool(n, cb).map_err(|_| DamageKind::Decode)?;
    for (key, value) in items {
        super::checkpoint().await;
        if key.ty == TY_CHUNK && key.off == 0 {
            let chunk = decode_chunk(key.obj, &value)?;
            if chunk.kind == ChunkKind::System && bootstrap.get(chunk.index) != Some(&chunk) {
                return Err(DamageKind::Decode);
            }
            map.insert(chunk)?;
        } else if !matched && key == device_key(DEVICE_ID) && value.as_slice() == expected {
            matched = true;
        } else {
            return Err(DamageKind::Decode);
        }
    }
    if !matched || bootstrap.iter().any(|c| map.get(c.index) != Some(c)) {
        return Err(DamageKind::Decode);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{
        BlockPtr, BootstrapChunk, CHUNK_META, CSUM_BLAKE3, KIND_NODE, PROFILE_DUP, PROFILE_SINGLE,
    };
    use crate::space::{chunk_key, encode_chunk};
    use alloc::vec;

    const N: u64 = 8192;
    const CB: u64 = 256;
    const SYSTEM: Chunk = Chunk {
        index: 1,
        kind: ChunkKind::System,
        profile: PROFILE_DUP,
        stripes: [256, 4096],
    };
    const META: Chunk = Chunk {
        index: 2,
        kind: ChunkKind::Meta,
        profile: PROFILE_DUP,
        stripes: [512, 4352],
    };
    const DEVICE: DeviceEntry = DeviceEntry {
        id: DEVICE_ID,
        uuid: [7; 16],
        blocks: N,
    };

    fn slot() -> Slot {
        let root = BlockPtr {
            addr: CB,
            kind: KIND_NODE,
            blocks: 1,
            csum_alg: CSUM_BLAKE3,
            ..BlockPtr::NULL
        };
        Slot {
            commit: 1,
            time_ns: 1,
            compat: 0,
            ro_compat: 0,
            incompat: u64::from(crate::format::STAGE6),
            chunk_root: root,
            pool_root: BlockPtr {
                addr: 2 * CB,
                ..root
            },
            bootstrap: vec![BootstrapChunk {
                index: SYSTEM.index,
                kind: CHUNK_SYSTEM,
                profile: PROFILE_DUP,
                stripes: SYSTEM.stripes,
            }],
            devices: vec![DEVICE],
        }
    }

    fn item(c: Chunk) -> (Key, Vec<u8>) {
        (chunk_key(c.index), encode_chunk(&c).to_vec())
    }

    fn device_item() -> (Key, Vec<u8>) {
        (device_key(DEVICE_ID), encode_device(&DEVICE).to_vec())
    }

    #[test]
    fn bootstrap_cannot_borrow_a_missing_mapping_from_the_current_root() {
        let valid = slot();
        let sys = valid.bootstrap[0];
        let bad = Err(DamageKind::Decode);
        for entries in [
            vec![],
            vec![sys, sys],
            vec![BootstrapChunk { index: 2, ..sys }],
            vec![BootstrapChunk {
                kind: CHUNK_META,
                ..sys
            }],
            vec![BootstrapChunk {
                profile: PROFILE_SINGLE,
                stripes: [256, 0],
                ..sys
            }],
            vec![BootstrapChunk {
                stripes: [256, N - 255],
                ..sys
            }],
            vec![
                sys,
                BootstrapChunk {
                    index: 2,
                    stripes: [512, 4097],
                    ..sys
                },
            ],
        ] {
            let mut s = valid.clone();
            s.bootstrap = entries;
            assert_eq!(bootstrap(N, CB, &s), bad);
        }
        for devices in [
            vec![],
            vec![DEVICE, DEVICE],
            vec![DeviceEntry { id: 2, ..DEVICE }],
            vec![DeviceEntry {
                blocks: N - 1,
                ..DEVICE
            }],
        ] {
            let mut s = valid.clone();
            s.devices = devices;
            assert_eq!(bootstrap(N, CB, &s), bad);
        }
    }

    #[test]
    fn require_the_same_system_chunks_and_both_stripes_in_each_direction() {
        let s = slot();
        let boot = bootstrap(N, CB, &s).unwrap();
        let read =
            |items: Vec<_>| crate::check::finish(decode(N, CB, &s, &boot, items.into_iter()));
        let valid = read(vec![item(SYSTEM), device_item(), item(META)]).unwrap();
        assert_eq!(valid.get(1), Some(&SYSTEM));
        assert_eq!(valid.get(2), Some(&META));
        let changed = Chunk {
            stripes: [256, 4864],
            ..SYSTEM
        };
        let extra = Chunk {
            index: 3,
            stripes: [768, 4864],
            ..SYSTEM
        };
        for records in [
            vec![device_item(), item(META)],
            vec![item(changed), device_item(), item(META)],
            vec![item(SYSTEM), device_item(), item(META), item(extra)],
            vec![item(SYSTEM), item(SYSTEM), device_item(), item(META)],
            vec![
                item(SYSTEM),
                device_item(),
                item(Chunk {
                    stripes: [512, 4097],
                    ..META
                }),
            ],
        ] {
            assert_eq!(read(records), Err(DamageKind::Decode));
        }
    }

    #[test]
    fn require_one_canonical_device_and_reject_unknown_chunk_tree_items() {
        let s = slot();
        let boot = bootstrap(N, CB, &s).unwrap();
        let read =
            |items: Vec<_>| crate::check::finish(decode(N, CB, &s, &boot, items.into_iter()));
        let bad = Err(DamageKind::Decode);
        assert_eq!(read(vec![item(SYSTEM), item(META)]), bad);
        assert_eq!(
            read(vec![item(SYSTEM), device_item(), device_item(), item(META)]),
            bad
        );
        let (key, bytes) = device_item();
        for offset in [0, 16] {
            let mut wrong = bytes.clone();
            wrong[offset] ^= 1;
            assert_eq!(read(vec![item(SYSTEM), (key, wrong), item(META)]), bad);
        }
        for key in [device_key(2), Key { off: 1, ..key }] {
            assert_eq!(
                read(vec![item(SYSTEM), (key, bytes.clone()), item(META)]),
                bad
            );
        }
        let (key, bytes) = item(META);
        for key in [Key { off: 1, ..key }, Key { ty: 255, ..key }] {
            assert_eq!(
                read(vec![item(SYSTEM), device_item(), (key, bytes.clone())]),
                bad
            );
        }
    }
}
