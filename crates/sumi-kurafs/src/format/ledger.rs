//! Paired physical exclusions outside rewindable trees. Each page sits one
//! block inward from a maintenance fence. A torn page, different generations
//! or different exclusions stop mutation. Never select the newer or older
//! page alone, even for rewind. No disk writes are performed by this codec.
//!
//! Page v1 (little endian): magic 0..8, revision 8..10, count 10..12,
//! reserved 12..16, pool and device UUIDs 16..48, device blocks 48..56,
//! page address 56..64, generation 64..72, entries from 72, zero padding,
//! BLAKE3 in the final 32 bytes. Each 32-byte entry stores physical start,
//! block count, incident ID, recurrence count (u32), reason and state (u8
//! each), then two zero bytes. State 1 always excludes the physical range.

use super::{SUM_AT, check_seal, history::fence_blocks, rd16, rd32, rd64, seal};
use crate::{
    BLOCK, DamageKind, Guid, MIN_POOL_BYTES,
    chunks::{DATA_START, DATA_TAIL},
};
use alloc::vec::Vec;

pub(crate) mod publish;

const HEADER: usize = 72;
const ENTRY: usize = 32;
pub const CAPACITY: usize = (SUM_AT - HEADER) / ENTRY;
type Page = [u8; BLOCK];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub pool: Guid,
    pub device: Guid,
    pub blocks: u64,
}

impl Device {
    pub fn pages(self) -> Result<[u64; 2], DamageKind> {
        if self.blocks < MIN_POOL_BYTES / BLOCK as u64
            || self.blocks.checked_mul(BLOCK as u64).is_none()
        {
            return Err(DamageKind::Decode);
        }
        let [first, last] = fence_blocks(self.blocks);
        let pages = [first + 1, last - 1];
        if pages[0] >= DATA_START || pages[1] < self.blocks - DATA_TAIL {
            return Err(DamageKind::Decode);
        }
        Ok(pages)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    Checksum = 1,
    Io = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exclusion {
    pub start: u64,
    pub blocks: u64,
    pub incident: u64,
    pub occurrences: u32,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ledger {
    pub generation: u64,
    pub exclusions: Vec<Exclusion>,
}

impl Ledger {
    pub(crate) fn exhausted(&self) -> bool {
        self.exclusions.len() >= CAPACITY || self.generation == u64::MAX
    }

    pub fn encode(&self, device: Device, at: u64) -> Result<Page, DamageKind> {
        if !device.pages()?.contains(&at)
            || self.generation == 0
            || self.exclusions.len() > CAPACITY
        {
            return Err(DamageKind::Decode);
        }
        let mut b = [0; BLOCK];
        b[..8].copy_from_slice(b"KURAFS\0Q");
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(self.exclusions.len() as u16).to_le_bytes());
        b[16..32].copy_from_slice(&device.pool);
        b[32..48].copy_from_slice(&device.device);
        b[48..56].copy_from_slice(&device.blocks.to_le_bytes());
        b[56..64].copy_from_slice(&at.to_le_bytes());
        b[64..72].copy_from_slice(&self.generation.to_le_bytes());
        let mut end = DATA_START;
        for (e, dst) in self
            .exclusions
            .iter()
            .zip(b[HEADER..SUM_AT].as_chunks_mut::<ENTRY>().0)
        {
            if e.start < end || e.blocks == 0 || e.incident == 0 || e.occurrences == 0 {
                return Err(DamageKind::Decode);
            }
            end = e.start.checked_add(e.blocks).ok_or(DamageKind::Decode)?;
            if end > device.blocks - DATA_TAIL {
                return Err(DamageKind::Decode);
            }
            dst[..8].copy_from_slice(&e.start.to_le_bytes());
            dst[8..16].copy_from_slice(&e.blocks.to_le_bytes());
            dst[16..24].copy_from_slice(&e.incident.to_le_bytes());
            dst[24..28].copy_from_slice(&e.occurrences.to_le_bytes());
            dst[28] = e.reason as u8;
            dst[29] = 1;
        }
        seal(&mut b);
        Ok(b)
    }

    /// Check both seals and require canonical serialization at both addresses.
    /// The caller must supply independently read pages in Device::pages order.
    pub fn decode_pair(device: Device, first: &Page, last: &Page) -> Result<Self, DamageKind> {
        let [a, b] = device.pages()?;
        check_seal(first)?;
        check_seal(last)?;
        let count = rd16(first, 10) as usize;
        if count > CAPACITY {
            return Err(DamageKind::Decode);
        }
        let mut exclusions = Vec::with_capacity(count);
        for src in first[HEADER..SUM_AT]
            .as_chunks::<ENTRY>()
            .0
            .iter()
            .take(count)
        {
            exclusions.push(Exclusion {
                start: rd64(src, 0),
                blocks: rd64(src, 8),
                incident: rd64(src, 16),
                occurrences: rd32(src, 24),
                reason: match src[28] {
                    1 => Reason::Checksum,
                    2 => Reason::Io,
                    _ => return Err(DamageKind::Decode),
                },
            });
        }
        let ledger = Self {
            generation: rd64(first, 64),
            exclusions,
        };
        if ledger.encode(device, a)? != *first || ledger.encode(device, b)? != *last {
            return Err(DamageKind::Decode);
        }
        Ok(ledger)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{RING_SLOTS, slot_block};
    const D: Device = Device {
        pool: [1; 16],
        device: [2; 16],
        blocks: 8192,
    };
    fn ledger(n: usize) -> Ledger {
        Ledger {
            generation: 1,
            exclusions: (0..n)
                .map(|i| Exclusion {
                    start: DATA_START + i as u64,
                    blocks: 1,
                    incident: 1 + i as u64,
                    occurrences: 2,
                    reason: Reason::Io,
                })
                .collect(),
        }
    }

    #[test]
    fn geometry_and_capacity() {
        for blocks in [8192, 1 << 28, u64::MAX / BLOCK as u64] {
            let device = Device { blocks, ..D };
            let [a, b] = device.pages().unwrap();
            assert!(0 < a && a < DATA_START && b >= blocks - DATA_TAIL && b < blocks - 1);
            for p in [a, b] {
                assert!(!fence_blocks(blocks).contains(&p));
                for copy in 0..2 {
                    assert!((0..RING_SLOTS).all(|s| slot_block(blocks, copy, s) != p));
                }
            }
            for n in [0, CAPACITY] {
                let l = ledger(n);
                let [x, y] = [a, b].map(|p| l.encode(device, p).unwrap());
                assert_eq!(Ledger::decode_pair(device, &x, &y).unwrap(), l);
            }
            assert!(ledger(CAPACITY + 1).encode(device, a).is_err());
        }
        for blocks in [0, 8191, u64::MAX] {
            assert!(Device { blocks, ..D }.pages().is_err());
        }
    }

    #[test]
    fn interruption_alias_damage_and_wrong_identity_stop_admission() {
        let [a, b] = D.pages().unwrap();
        let l = ledger(1);
        let [x, y] = [a, b].map(|p| l.encode(D, p).unwrap());
        assert!(Ledger::decode_pair(D, &x, &x).is_err());
        assert!(
            Ledger::decode_pair(
                Device {
                    device: [3; 16],
                    ..D
                },
                &x,
                &y
            )
            .is_err()
        );
        let newer = Ledger { generation: 2, ..l };
        let z = newer.encode(D, b).unwrap();
        assert!(Ledger::decode_pair(D, &x, &z).is_err());
        let mut damaged = y;
        damaged[HEADER] ^= 1;
        assert_eq!(
            Ledger::decode_pair(D, &x, &damaged),
            Err(DamageKind::Checksum)
        );
        for offset in [0, 8, 11, 12, HEADER + 28, HEADER + 29, SUM_AT - 1] {
            let [bad1, bad2] = [x, y].map(|mut p| {
                p[offset] = 255;
                seal(&mut p);
                p
            });
            assert!(Ledger::decode_pair(D, &bad1, &bad2).is_err());
        }
    }

    #[test]
    fn exclusions_are_ordered_disjoint_and_inside_data() {
        let a = D.pages().unwrap()[0];
        for (start, blocks) in [
            (0, 1),
            (DATA_START, 1),
            (DATA_START + 1, 0),
            (D.blocks - DATA_TAIL, 1),
            (u64::MAX, 1),
        ] {
            let mut l = ledger(2);
            l.exclusions[1].start = start;
            l.exclusions[1].blocks = blocks;
            assert!(l.encode(D, a).is_err());
        }
    }
}
