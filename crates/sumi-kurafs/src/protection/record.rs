//! Revision 6 pool item (volume id, 36, 0), one active conversion per
//! volume. The 136-byte value lives in checksummed DUP metadata.
//!
//! Byte 0 is version 1, 1 is the target copies, 2 is paused (0 or 1),
//! 3..8 are zero. Pool, volume and operation UUIDs occupy 8..24, 24..40,
//! 40..56. The starting cut digest occupies 56..88. Six little-endian
//! u64s follow at 88, 96, 104, 112, 120 and 128 in the order below.
//!
//! The cursor records past work. It grants no authority over a file, an
//! allocation, or a later root. On resume the caller must check identity
//! and policy, rebuild ownership and revisit the live mappings.

use crate::{
    BIG, BLOCK, DamageKind, Error, MAX_FILE, ObjId, ROOT_OBJ, VolId,
    format::{Key, rd64},
};

pub(crate) const TY_CONVERSION: u8 = 36;
const SIZE: usize = 136;
const PAGE: u64 = BLOCK as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conversion {
    pub pool: [u8; 16],
    pub volume: [u8; 16],
    pub operation: [u8; 16],
    /// Digest of the original selection, including its chunk map.
    pub root: [u8; 32],
    pub copies: u8,
    pub paused: bool,
    pub generation: u64,
    pub started: u64,
    /// Last replaced extent's key. Both fields are zero before the first.
    pub object: ObjId,
    pub offset: u64,
    pub extents: u64,
    /// Whole logical blocks, in bytes, over all successful replacements.
    pub bytes: u64,
}

impl Conversion {
    pub(crate) fn key(v: VolId) -> Key {
        Key {
            obj: v.0,
            ty: TY_CONVERSION,
            off: 0,
        }
    }

    fn valid_at(&self, commit: u64) -> bool {
        // Each replacement and a separate pause require a commit. Skipped
        // commit numbers and intervening foreground work are allowed.
        let earliest = self
            .started
            .checked_add(self.extents)
            .and_then(|n| n.checked_add(u64::from(self.paused)));
        if self.pool == [0; 16]
            || self.volume == [0; 16]
            || self.operation == [0; 16]
            || self.root == [0; 32]
            || !matches!(self.copies, 1 | 2)
            || self.generation == 0
            || self.started == 0
            || earliest.is_none_or(|n| n > commit)
        {
            return false;
        }
        if self.extents == 0 {
            return self.object.0 == 0 && self.offset == 0 && self.bytes == 0;
        }
        // Every extent accounts for one block plus BIG - 1 more for
        // each large extent. Only the cursor offset has a per-file bound.
        let Some(extra) = (self.bytes / PAGE).checked_sub(self.extents) else {
            return false;
        };
        let stride = u64::from(BIG) - 1;
        let large = extra / stride;
        self.object > ROOT_OBJ
            && self.object.0 != u64::MAX
            && self.offset < MAX_FILE
            && self.offset.is_multiple_of(PAGE)
            && self.bytes.is_multiple_of(PAGE)
            && extra.is_multiple_of(stride)
            && large <= self.extents
            && (large != self.extents || self.offset.is_multiple_of(PAGE * u64::from(BIG)))
    }

    pub(crate) fn encode(&self) -> Result<[u8; SIZE], Error> {
        if !self.valid_at(u64::MAX) {
            return Err(Error::Invalid);
        }
        let mut b = [0; SIZE];
        b[0] = 1;
        b[1] = self.copies;
        b[2] = u8::from(self.paused);
        b[8..24].copy_from_slice(&self.pool);
        b[24..40].copy_from_slice(&self.volume);
        b[40..56].copy_from_slice(&self.operation);
        b[56..88].copy_from_slice(&self.root);
        b[88..96].copy_from_slice(&self.generation.to_le_bytes());
        b[96..104].copy_from_slice(&self.started.to_le_bytes());
        b[104..112].copy_from_slice(&self.object.0.to_le_bytes());
        b[112..120].copy_from_slice(&self.offset.to_le_bytes());
        b[120..128].copy_from_slice(&self.extents.to_le_bytes());
        b[128..136].copy_from_slice(&self.bytes.to_le_bytes());
        Ok(b)
    }

    pub(crate) fn decode(key: Key, raw: &[u8], commit: u64) -> Result<Self, DamageKind> {
        let bad = DamageKind::Decode;
        let b: &[u8; SIZE] = raw.try_into().map_err(|_| bad)?;
        if key.ty != TY_CONVERSION
            || key.obj == 0
            || key.off != 0
            || crate::volume::tree_id(key.obj).is_err()
            || b[0] != 1
            || b[2] > 1
            || b[3..8] != [0; 5]
        {
            return Err(bad);
        }
        let record = Self {
            pool: b[8..24].try_into().map_err(|_| bad)?,
            volume: b[24..40].try_into().map_err(|_| bad)?,
            operation: b[40..56].try_into().map_err(|_| bad)?,
            root: b[56..88].try_into().map_err(|_| bad)?,
            copies: b[1],
            paused: b[2] != 0,
            generation: rd64(b, 88),
            started: rd64(b, 96),
            object: ObjId(rd64(b, 104)),
            offset: rd64(b, 112),
            extents: rd64(b, 120),
            bytes: rd64(b, 128),
        };
        record.valid_at(commit).then_some(record).ok_or(bad)
    }
}

use crate::{snapshot::Records, volume::Volumes};
use alloc::collections::BTreeSet;

impl Records {
    pub(crate) fn add_conversion(
        &mut self,
        key: Key,
        raw: &[u8],
        commit: u64,
    ) -> Result<(), DamageKind> {
        let job = Conversion::decode(key, raw, commit)?;
        if self.conversions.insert(key.obj, job).is_some() {
            return Err(DamageKind::Decode);
        }
        Ok(())
    }

    pub(crate) fn validate_conversions(
        &self,
        pool: [u8; 16],
        vols: &Volumes,
    ) -> Result<(), DamageKind> {
        if self.conversions.is_empty() {
            return Ok(());
        }
        let mut operations = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for (&id, job) in &self.conversions {
            let v = vols.live.get(&id).ok_or(DamageKind::Decode)?;
            if job.pool != pool
                || job.volume != v.uuid
                || v.room.flags != 0
                || job.generation != v.room.policy_generation
                || job.copies != v.room.copies
                || job.object.0 >= v.next_obj
                || !operations.insert(job.operation)
                || !ids.insert(job.volume)
            {
                return Err(DamageKind::Decode);
            }
        }
        // An unconverted volume cannot share the identifier of an active job.
        if vols.live.values().filter(|v| ids.contains(&v.uuid)).count() != ids.len() {
            return Err(DamageKind::Decode);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::VOLUME_TREE_BASE;

    const NEW: Conversion = Conversion {
        pool: [1; 16],
        volume: [2; 16],
        operation: [3; 16],
        root: [4; 32],
        copies: 1,
        paused: false,
        generation: 0x0102,
        started: 7,
        object: ObjId(0),
        offset: 0,
        extents: 0,
        bytes: 0,
    };
    const CURSOR: Conversion = Conversion {
        copies: 2,
        paused: true,
        object: ObjId(23),
        offset: PAGE,
        extents: 2,
        bytes: 33 * PAGE,
        ..NEW
    };
    const KEY: Key = Key {
        obj: 42,
        ty: 36,
        off: 0,
    };
    const BAD: Result<Conversion, DamageKind> = Err(DamageKind::Decode);

    #[test]
    fn golden_conversion_progress_is_bound_to_commit_order() {
        let mut golden = [0u8; 136];
        golden[..3].copy_from_slice(&[1, 2, 1]);
        golden[8..24].fill(1);
        golden[24..40].fill(2);
        golden[40..56].fill(3);
        golden[56..88].fill(4);
        golden[88..90].copy_from_slice(&[2, 1]);
        golden[96] = 7;
        golden[104] = 23;
        golden[113] = 0x10;
        golden[120] = 2;
        golden[129..131].copy_from_slice(&[0x10, 0x02]);
        assert_eq!(Conversion::key(VolId(42)), KEY);
        assert_eq!(CURSOR.encode(), Ok(golden));
        assert_eq!(Conversion::decode(KEY, &golden, 9), BAD);
        assert_eq!(Conversion::decode(KEY, &golden, 10), Ok(CURSOR));
        assert_eq!(Conversion::decode(KEY, &golden, 500), Ok(CURSOR));
        let raw = NEW.encode().unwrap();
        assert_eq!(Conversion::decode(KEY, &raw, 6), BAD);
        assert_eq!(Conversion::decode(KEY, &raw, 7), Ok(NEW));
        let paused = Conversion {
            paused: true,
            ..NEW
        };
        let raw = paused.encode().unwrap();
        assert_eq!(Conversion::decode(KEY, &raw, 7), BAD);
        assert_eq!(Conversion::decode(KEY, &raw, 8), Ok(paused));
    }

    #[test]
    fn malformed_key_length_version_padding_or_identity_refuses_the_item() {
        let raw = CURSOR.encode().unwrap();
        for key in [
            Key { ty: 35, ..KEY },
            Key { off: 1, ..KEY },
            Key { obj: 0, ..KEY },
            Key {
                obj: u64::MAX - VOLUME_TREE_BASE + 1,
                ..KEY
            },
        ] {
            assert_eq!(Conversion::decode(key, &raw, 10), BAD);
        }
        for n in 0..SIZE {
            assert_eq!(Conversion::decode(KEY, &raw[..n], 10), BAD);
        }
        let mut long = [0; SIZE + 1];
        long[..SIZE].copy_from_slice(&raw);
        assert_eq!(Conversion::decode(KEY, &long, 10), BAD);
        for (i, v) in [(0, 0), (0, 2), (1, 0), (1, 3), (2, 2), (3, 1), (7, 1)] {
            let mut b = raw;
            b[i] = v;
            assert_eq!(Conversion::decode(KEY, &b, 10), BAD);
        }
        for range in [
            8..24,
            24..40,
            40..56,
            56..88,
            88..96,
            96..104,
            104..112,
            120..128,
            128..136,
        ] {
            let mut b = raw;
            b[range].fill(0);
            assert_eq!(Conversion::decode(KEY, &b, 10), BAD);
        }
    }

    #[test]
    fn a_cursor_must_describe_possible_extent_shapes_and_totals() {
        for (obj, offset, extents, bytes) in [
            (2, 0, 0, 0),
            (0, PAGE, 0, 0),
            (0, 0, 0, PAGE),
            (1, 0, 1, PAGE),
            (u64::MAX, 0, 1, PAGE),
            (2, MAX_FILE, 1, PAGE),
            (2, 1, 1, PAGE),
            (2, PAGE, 1, 32 * PAGE),
            (2, 0, 1, PAGE - 1),
            (2, 0, 1, PAGE + 1),
            (2, 0, 1, 2 * PAGE),
            (2, 0, 1, 63 * PAGE),
            (2, 0, 2, PAGE),
            (2, 0, u64::MAX, PAGE),
        ] {
            let r = Conversion {
                object: ObjId(obj),
                offset,
                extents,
                bytes,
                ..NEW
            };
            assert_eq!(r.encode(), Err(Error::Invalid), "{r:?}");
        }
        let single = Conversion {
            object: ObjId(2),
            extents: 1,
            bytes: PAGE,
            ..NEW
        };
        let large = Conversion {
            bytes: 32 * PAGE,
            ..single
        };
        for (started, paused) in [(u64::MAX, false), (u64::MAX - 1, true)] {
            let r = Conversion {
                started,
                paused,
                ..single
            };
            assert_eq!(r.encode(), Err(Error::Invalid));
        }
        let mut b = large.encode().unwrap();
        b[113] = 0x10;
        assert_eq!(Conversion::decode(KEY, &b, 8), BAD);
        let mut b = single.encode().unwrap();
        b[129] = 0x20;
        assert_eq!(Conversion::decode(KEY, &b, 8), BAD);
    }

    #[test]
    fn cumulative_work_can_exceed_the_largest_file() {
        let key = Conversion::key(VolId(u64::MAX - VOLUME_TREE_BASE));
        let blocks = u64::MAX / PAGE;
        let window = u64::from(BIG) * PAGE;
        for r in [
            Conversion {
                object: ObjId(u64::MAX - 1),
                offset: MAX_FILE - PAGE,
                extents: blocks,
                bytes: blocks * PAGE,
                ..NEW
            },
            Conversion {
                object: ObjId(2),
                offset: MAX_FILE - window,
                extents: 1,
                bytes: window,
                generation: u64::MAX,
                ..NEW
            },
        ] {
            let raw = r.encode().unwrap();
            assert_eq!(Conversion::decode(key, &raw, r.started + r.extents), Ok(r));
        }
    }
}
