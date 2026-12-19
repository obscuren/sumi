//! The block read of a salvage read (6K-2, `Pool::read_salvage`): the first
//! copy that verifies, else why none does. Unlike [`Store::read_for`] it
//! never notes evidence, never queues a repair and never writes, whatever
//! the store's switches say, and a copy the disk cannot read is a failed
//! copy, not a failed call. Only a lost device fails it.
use super::{Store, byte_offset};
use crate::format::{BlockPtr, CSUM_BLAKE3};
use crate::{BLOCK, DamageKind, Disk, DiskError, Error};
use alloc::vec;
use alloc::vec::Vec;

impl<D: Disk> Store<D> {
    /// The bytes of the first copy of `ptr` that verifies against its
    /// checksum, copy 0 first. Else `Ok(Err(what))`: `Checksum` when a copy
    /// read with the wrong checksum, `Unreadable` when every copy was a disk
    /// error (R9, R21: not corruption), `Decode` for a pointer the map
    /// cannot place or with an unknown checksum algorithm. `Disk(Gone)` when
    /// the device is lost: the twin is not tried, as for a check
    /// ([`Store::inspect_replicas`]).
    pub(crate) fn salvage(&mut self, ptr: &BlockPtr) -> Result<Result<Vec<u8>, DamageKind>, Error> {
        if ptr.csum_alg != CSUM_BLAKE3 {
            return Ok(Err(DamageKind::Decode));
        }
        let placed = match self.alloc.chunks().locate(ptr.addr, ptr.blocks) {
            Ok(placed) => placed,
            Err(what) => return Ok(Err(what)),
        };
        let mut buf = vec![0u8; usize::from(ptr.blocks) * BLOCK];
        let mut what = DamageKind::Unreadable;
        for physical in placed.into_iter().flatten() {
            let Some(off) = byte_offset(physical) else {
                return Ok(Err(DamageKind::Decode));
            };
            match self.disk.read(off, &mut buf) {
                Ok(()) if blake3::hash(&buf).as_bytes() == &ptr.checksum => return Ok(Ok(buf)),
                Ok(()) => what = DamageKind::Checksum,
                Err(DiskError::Gone) => return Err(Error::Disk(DiskError::Gone)),
                Err(_) => {}
            }
        }
        Ok(Err(what))
    }
}
