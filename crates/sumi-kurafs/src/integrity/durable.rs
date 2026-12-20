//! Durable unresolved evidence: format item 38 and its overflow marker.
//! Rows follow the commit that saved them: a rewind to an older root
//! restores that root's rows, so findings saved after it are dropped
//! (owner ruling 2026-12-18). Only unresolved evidence is stored, never
//! coverage or a completion time, and never a path or file bytes.
//!
//! (volume number, 38, object) holds one row per live file object in a
//! file volume (see [`IntegrityRecord::encode`]). (0, 38, 0) holds the
//! loss filter: version 1, seven zero bytes, the commit that last
//! published it (little-endian u64), then the [`MARK_BITS`] bit filter
//! of identities that lost a finding. At least one bit is set.
//! (0, 38, 1) holds the unsaved filter: version 1, seven zero bytes,
//! then a filter of the same shape naming identities whose unresolved
//! evidence was recorded but not yet saved as rows when its commit was
//! made. An open adds it to the loss filter: a restart cannot improve
//! health (design Q3). At least one bit is set.
//! (0, 38, 2) holds the known-fault mark (fault.rs).
#[cfg(doc)]
use super::MARK_BITS;
use super::{IntegrityRecord, ROWS, TY_INTEGRITY, cache::Marks, fault};
use crate::{
    DamageKind, VolumeKind,
    format::{Key, rd64},
    snapshot::Records,
    volume::{Vol, Volumes},
};
use alloc::vec::Vec;

/// Most stored rows. Equal to the live table, which never evicts a row
/// with an unresolved finding, so every such row has room.
pub const LIMIT: usize = ROWS;
pub(crate) const LOST: Key = Key {
    obj: 0,
    ty: TY_INTEGRITY,
    off: 0,
};
pub(crate) const UNSAVED: Key = Key {
    obj: 0,
    ty: TY_INTEGRITY,
    off: 1,
};
const HEADER: usize = 16;
const VERSION: [u8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
const SIZE: usize = HEADER + Marks::BYTES;
const BAD: DamageKind = DamageKind::Decode;
const UNSAVED_SIZE: usize = VERSION.len() + Marks::BYTES;
const _: () = assert!(SIZE <= crate::format::VALUE_MAX);

/// The overflow marker: identities whose findings were not all saved.
/// Their next row starts incomplete, as within the mount that lost them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Loss {
    /// The commit that last published the filter. A clean scrub of a cut
    /// at or after it retires the marker.
    pub(super) commit: u64,
    pub(super) marks: Marks,
}

impl Loss {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(SIZE);
        b.extend_from_slice(&VERSION);
        b.extend_from_slice(&self.commit.to_le_bytes());
        b.extend_from_slice(&self.marks.to_bytes());
        b
    }

    pub(super) fn decode(raw: &[u8], commit: u64) -> Result<Self, DamageKind> {
        let b: &[u8; SIZE] = raw.try_into().map_err(|_| BAD)?;
        let (head, bits) = b.split_first_chunk::<HEADER>().ok_or(BAD)?;
        let at = rd64(head, 8);
        let marks = Marks::from_bytes(bits.try_into().map_err(|_| BAD)?);
        if head[..8] != VERSION || at == 0 || at > commit || marks.is_empty() {
            return Err(BAD);
        }
        Ok(Self { commit: at, marks })
    }
}

/// Identities with unresolved evidence that no stored row held when
/// this commit was made. Ordinary commits only add to it; checkpoint
/// publications set it exactly, and remove it once empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unsaved(pub(super) Marks);

impl Unsaved {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(UNSAVED_SIZE);
        b.extend_from_slice(&VERSION);
        b.extend_from_slice(&self.0.to_bytes());
        b
    }

    pub(super) fn decode(raw: &[u8]) -> Result<Self, DamageKind> {
        let b: &[u8; UNSAVED_SIZE] = raw.try_into().map_err(|_| BAD)?;
        let (head, bits) = b.split_first_chunk::<8>().ok_or(BAD)?;
        let marks = Marks::from_bytes(bits.try_into().map_err(|_| BAD)?);
        if *head != VERSION || marks.is_empty() {
            return Err(BAD);
        }
        Ok(Self(marks))
    }
}

/// Only file volumes keep durable evidence. Service storage (K9) never
/// does, so its retirement wipe has no evidence to cover.
pub(super) fn durable_volume(v: &Vol) -> bool {
    v.kind == VolumeKind::File && !v.name.starts_with("service/")
}

impl Records {
    pub(crate) fn add_integrity(
        &mut self,
        k: Key,
        raw: &[u8],
        commit: u64,
    ) -> Result<(), DamageKind> {
        if k == LOST {
            if self.integrity_loss.is_some() {
                return Err(BAD);
            }
            self.integrity_loss = Some(Loss::decode(raw, commit)?);
            return Ok(());
        }
        if k == fault::FAULT {
            if self.integrity_fault.is_some() {
                return Err(BAD);
            }
            self.integrity_fault = Some(fault::decode(raw, commit)?);
            return Ok(());
        }
        if k == UNSAVED {
            if self.integrity_unsaved.is_some() {
                return Err(BAD);
            }
            self.integrity_unsaved = Some(Unsaved::decode(raw)?);
            return Ok(());
        }
        let id = (k.obj, k.off);
        if self.integrity.len() >= LIMIT || self.integrity.contains_key(&id) {
            return Err(BAD);
        }
        let row = IntegrityRecord::decode(k, raw)?;
        if !row.valid_at(commit) || !row.is_durable() {
            return Err(BAD);
        }
        self.integrity.insert(id, row);
        Ok(())
    }

    /// A row names a live file volume by number and UUID, and an object
    /// that volume has allocated. A pending home keeps its rows until
    /// its removal retires them.
    pub(crate) fn validate_integrity(&self, vols: &Volumes) -> Result<(), DamageKind> {
        for (&(id, obj), row) in &self.integrity {
            let v = vols.live.get(&id).ok_or(BAD)?;
            if !durable_volume(v) || v.uuid != row.file().volume || obj >= v.next_obj {
                return Err(BAD);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
