//! Last, serialized part of an in-place repair. The caller has already
//! verified the retained owners and maintenance guards for this cut.

use super::{ReplicaFault, Store, byte_offset};
use crate::format::{BlockPtr, CSUM_BLAKE3, STAGE6};
use crate::{BLOCK, DamageKind, Disk, Error};
use alloc::vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rewrite {
    /// The failed replica is durable and verified by a fresh read.
    Verified(Option<ReplicaFault>),
    /// The write and flush were acknowledged, but the same physical
    /// range failed two direct reads. Only the ledger may be updated.
    Repeated(DamageKind),
    /// The target already verified. Nothing was written.
    AlreadyGood(Option<ReplicaFault>),
    /// No independent source supplied the bytes. Nothing was written.
    NoSource,
}

impl<D: Disk> Store<D> {
    /// A finding selects a candidate, never the address to write. Do not
    /// release publication serialization between this check and readback.
    pub(crate) fn rewrite_replica(
        &mut self,
        ptr: &BlockPtr,
        bad: ReplicaFault,
        source: Option<&crate::repair::fallback::Source>,
    ) -> Result<Rewrite, Error> {
        if !STAGE6 || self.is_read_only() || !self.space().held().is_empty() {
            return Err(Error::ReadOnly);
        }
        if ptr.csum_alg != CSUM_BLAKE3
            || !matches!(bad.what, DamageKind::Checksum | DamageKind::Unreadable)
        {
            return Err(Error::Invalid);
        }
        let placed = self
            .chunks()
            .locate(ptr.addr, ptr.blocks)
            .map_err(|_| Error::Invalid)?;
        let index = usize::from(bad.replica);
        let target = placed.get(index).copied().flatten().ok_or(Error::Invalid)?;
        if target != bad.physical {
            return Err(Error::Invalid);
        }
        if self.chunks().excluded(target, u64::from(ptr.blocks)) {
            return Err(Error::ReadOnly);
        }

        // Re-read both replicas, even if the first one verifies. A transient
        // read error may have cleared since the observation was queued.
        let observed = self.inspect_replicas(ptr, None)?;
        let bytes = match observed.bytes {
            Ok(bytes) => bytes,
            Err(DamageKind::Checksum | DamageKind::Unreadable) => {
                let Some(plan) = source else {
                    return Ok(Rewrite::NoSource);
                };
                // The authority walk checked every holder. Independently
                // re-read up to one window of source extents now, without
                // returning to the dispatcher until verified or refused.
                let Some(bytes) = crate::check::finish(plan.read(self))? else {
                    return Ok(Rewrite::NoSource);
                };
                // The twin may have failed since the original observation.
                // Keep its finding even when retained bytes repaired this copy.
                let other = observed
                    .faults
                    .into_iter()
                    .flatten()
                    .find(|f| f.replica != bad.replica);
                return self.write_verified_replica(ptr, target, &bytes, other);
            }
            Err(what) => return Err(crate::pool::damaged(ptr.addr, what)),
        };
        if observed.faults.get(index) == Some(&None) {
            return Ok(Rewrite::AlreadyGood(
                observed.faults.into_iter().flatten().next(),
            ));
        }
        // Only a disjoint twin can have supplied the verified bytes.
        let [Some(a), Some(b)] = placed else {
            return Ok(Rewrite::NoSource);
        };
        if a.abs_diff(b) < u64::from(ptr.blocks) {
            return Err(Error::Invalid);
        }
        self.write_verified_replica(ptr, target, &bytes, None)
    }

    #[cfg(test)]
    fn rewrite_twin(&mut self, ptr: &BlockPtr, bad: ReplicaFault) -> Result<Rewrite, Error> {
        self.rewrite_replica(ptr, bad, None)
    }

    /// The caller has just confirmed this target is faulty and independent
    /// of the source. Never fall back to another replica during readback.
    fn write_verified_replica(
        &mut self,
        ptr: &BlockPtr,
        target: u64,
        bytes: &[u8],
        other: Option<ReplicaFault>,
    ) -> Result<Rewrite, Error> {
        if bytes.len() != usize::from(ptr.blocks) * BLOCK
            || blake3::hash(bytes).as_bytes() != &ptr.checksum
        {
            return Err(Error::Invalid);
        }
        let off = byte_offset(target).ok_or(Error::Invalid)?;
        let mut readback = vec![0; bytes.len()];
        self.disk.write(off, bytes).map_err(Error::Disk)?;
        self.flush()?;
        let mut verify = || match self.disk.read(off, &mut readback) {
            Ok(()) if readback == bytes && blake3::hash(&readback).as_bytes() == &ptr.checksum => {
                Ok(None)
            }
            Ok(()) => Ok(Some(DamageKind::Checksum)),
            Err(crate::DiskError::Io) => Ok(Some(DamageKind::Unreadable)),
            Err(e) => Err(Error::Disk(e)),
        };
        let Some(first) = verify()? else {
            return Ok(Rewrite::Verified(other));
        };
        // One independent local check. A later good read does not
        // retroactively acknowledge the repair, or justify retirement.
        if let Some(what) = verify()? {
            return Ok(Rewrite::Repeated(what));
        }
        Err(if first == DamageKind::Unreadable {
            Error::Disk(crate::DiskError::Io)
        } else {
            crate::pool::damaged(ptr.addr, first)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIN_POOL_BYTES;
    use crate::allocator::Purpose;
    use crate::chunks::{ChunkKind, ChunkMap};
    use crate::format::{KIND_DATA, KIND_NODE};
    use crate::sim::SimDisk;

    const PAGE: u64 = BLOCK as u64;

    fn fixture(kind: ChunkKind, blocks: u16) -> (Store<SimDisk>, BlockPtr, ReplicaFault) {
        let map = ChunkMap::for_pool(MIN_POOL_BYTES / PAGE, 256).unwrap();
        let mut s = Store::new(SimDisk::new(MIN_POOL_BYTES), map).unwrap();
        let bytes = vec![0x6a; usize::from(blocks) * BLOCK];
        let ty = if kind.is_data() { KIND_DATA } else { KIND_NODE };
        let ptr = s
            .write_new(kind, &bytes, 1, 0, ty, Purpose::Normal)
            .unwrap();
        s.flush().unwrap();
        let first = s.chunks().locate(ptr.addr, blocks).unwrap()[0].unwrap();
        let bad = ReplicaFault {
            replica: 0,
            physical: first,
            what: DamageKind::Checksum,
        };
        (s, ptr, bad)
    }

    #[test]
    fn read_only_and_legacy_stores_refuse_before_io() {
        let (mut s, ptr, bad) = fixture(ChunkKind::Meta, 1);
        s.disk_mut().corrupt(bad.physical * PAGE, &[1]);
        s.disk_mut().start_attempts();
        s.set_read_only(true);
        assert_eq!(s.rewrite_twin(&ptr, bad), Err(Error::ReadOnly));
        s.set_read_only(false);
        if !STAGE6 {
            assert_eq!(s.rewrite_twin(&ptr, bad), Err(Error::ReadOnly));
        }
        assert!(s.disk_mut().take_attempts().is_empty());
    }

    #[cfg(feature = "stage6-fixtures")]
    mod stage6 {
        use super::*;
        use crate::sim::Attempt::{Flush, Read, Write};
        use crate::{BIG, DiskError};

        fn offsets(s: &Store<SimDisk>, ptr: &BlockPtr) -> [u64; 2] {
            s.chunks()
                .locate(ptr.addr, ptr.blocks)
                .unwrap()
                .map(|p| p.unwrap() * PAGE)
        }

        #[test]
        fn rewrite_only_the_bad_stripe_and_reread_it_after_flush() {
            for (kind, blocks) in [
                (ChunkKind::Meta, 1),
                (ChunkKind::DataDup, 1),
                (ChunkKind::DataDup, BIG),
            ] {
                let (mut s, ptr, _) = fixture(kind, blocks);
                let at = offsets(&s, &ptr);
                let len = usize::from(blocks) * BLOCK;
                for (i, target) in at.into_iter().enumerate() {
                    let fault = ReplicaFault {
                        replica: i as u8,
                        physical: target / PAGE,
                        what: DamageKind::Checksum,
                    };
                    s.disk_mut().corrupt(target + len as u64 - 1, &[1]);
                    s.disk_mut().start_attempts();
                    assert_eq!(s.rewrite_twin(&ptr, fault), Ok(Rewrite::Verified(None)));
                    assert_eq!(
                        s.disk_mut().take_attempts(),
                        [
                            Read(at[0], len),
                            Read(at[1], len),
                            Write(target, len),
                            Flush,
                            Read(target, len)
                        ]
                    );
                    for off in at {
                        let start = off as usize;
                        assert_eq!(&s.disk().image()[start..start + len], vec![0x6a; len]);
                    }
                    assert!(s.take_events().is_empty());
                    // The same old report is no reason to write again.
                    s.disk_mut().start_attempts();
                    assert_eq!(s.rewrite_twin(&ptr, fault), Ok(Rewrite::AlreadyGood(None)));
                    assert_eq!(
                        s.disk_mut().take_attempts(),
                        [Read(at[0], len), Read(at[1], len)]
                    );
                }
            }
        }

        #[test]
        fn stale_targets_and_missing_sources_cannot_issue_writes() {
            let (mut s, ptr, bad) = fixture(ChunkKind::Meta, 1);
            let [a, b] = offsets(&s, &ptr);
            s.disk_mut().corrupt(a, &[1]);
            s.disk_mut().start_attempts();
            for wrong in [
                ReplicaFault {
                    physical: b / PAGE,
                    ..bad
                },
                ReplicaFault { replica: 1, ..bad },
                ReplicaFault { replica: 2, ..bad },
            ] {
                assert_eq!(s.rewrite_twin(&ptr, wrong), Err(Error::Invalid));
            }
            assert!(
                s.rewrite_twin(
                    &BlockPtr {
                        csum_alg: u8::MAX,
                        ..ptr
                    },
                    bad
                )
                .is_err()
            );
            assert!(s.disk_mut().take_attempts().is_empty());
            s.disk_mut().fail_reads(b, PAGE);
            s.disk_mut().start_attempts();
            assert_eq!(s.rewrite_twin(&ptr, bad), Ok(Rewrite::NoSource));
            assert_eq!(
                s.disk_mut().take_attempts(),
                [Read(a, BLOCK), Read(b, BLOCK)]
            );

            let (mut s, ptr, bad) = fixture(ChunkKind::Data, 1);
            let a = bad.physical * PAGE;
            s.disk_mut().corrupt(a, &[1]);
            s.disk_mut().start_attempts();
            assert_eq!(s.rewrite_twin(&ptr, bad), Ok(Rewrite::NoSource));
            assert_eq!(s.disk_mut().take_attempts(), [Read(a, BLOCK)]);
        }

        #[test]
        fn transient_readback_neither_certifies_repair_nor_retires_the_target() {
            struct Blink {
                disk: SimDisk,
                written: Option<u64>,
                failures: u32,
            }
            impl Disk for Blink {
                fn size(&self) -> u64 {
                    self.disk.size()
                }
                fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
                    self.disk.read(off, buf)?;
                    if self.written == Some(off) && self.failures == 0 {
                        self.failures += 1;
                        return Err(DiskError::Io);
                    }
                    Ok(())
                }
                fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
                    self.written = Some(off);
                    self.disk.write(off, buf)
                }
                fn flush(&mut self) -> Result<(), DiskError> {
                    self.disk.flush()
                }
            }
            let (mut original, ptr, bad) = fixture(ChunkKind::DataDup, 1);
            let [target, twin] = offsets(&original, &ptr);
            original.disk_mut().corrupt(target, &[1]);
            original.disk_mut().start_attempts();
            let map = original.chunks().clone();
            let mut s = Store::new(
                Blink {
                    disk: original.into_disk(),
                    written: None,
                    failures: 0,
                },
                map,
            )
            .unwrap();
            assert_eq!(s.rewrite_twin(&ptr, bad), Err(Error::Disk(DiskError::Io)));
            assert_eq!(
                s.disk_mut().disk.take_attempts(),
                [
                    Read(target, BLOCK),
                    Read(twin, BLOCK),
                    Write(target, BLOCK),
                    Flush,
                    Read(target, BLOCK),
                    Read(target, BLOCK)
                ]
            );
        }

        #[test]
        fn write_flush_and_readback_failures_never_claim_success_or_touch_the_source() {
            for case in ["cut", "refused", "flush", "lost", "unreadable"] {
                let (mut s, ptr, bad) = fixture(ChunkKind::Meta, 1);
                let [target, source] = offsets(&s, &ptr);
                let d = s.disk_mut();
                d.corrupt(target, &[1; BLOCK]);
                d.start_attempts();
                let mut expected = vec![
                    Read(target, BLOCK),
                    Read(source, BLOCK),
                    Write(target, BLOCK),
                ];
                let io = Error::Disk(DiskError::Io);
                let outcome = match case {
                    "cut" => {
                        d.arm_cut_after(0);
                        Err(Error::Disk(DiskError::Gone))
                    }
                    "refused" => {
                        d.fail_writes(target, PAGE);
                        Err(io)
                    }
                    "flush" => {
                        d.fail_flush_after(0);
                        expected.push(Flush);
                        Err(io)
                    }
                    _ => {
                        // Acknowledged, but the device never installed the bytes.
                        d.lose_next_write_at = Some(target);
                        expected.extend([Flush, Read(target, BLOCK), Read(target, BLOCK)]);
                        if case == "unreadable" {
                            d.fail_reads(target, PAGE);
                            Ok(Rewrite::Repeated(DamageKind::Unreadable))
                        } else {
                            Ok(Rewrite::Repeated(DamageKind::Checksum))
                        }
                    }
                };
                assert_eq!(s.rewrite_twin(&ptr, bad), outcome, "{case}");
                assert_eq!(s.disk_mut().take_attempts(), expected, "{case}");
                let start = source as usize;
                assert_eq!(&s.disk().image()[start..start + BLOCK], &[0x6a; BLOCK]);
                assert!(s.take_events().is_empty());
                if case == "flush" {
                    // Simulate a torn target after the failed flush.
                    let torn = s.disk().cut_single_write(0x55);
                    assert_eq!(&torn.image()[start..start + BLOCK], &[0x6a; BLOCK]);
                    let dest = target as usize;
                    assert_ne!(&torn.image()[dest..dest + BLOCK], &[0x6a; BLOCK]);
                }
            }
        }
    }
}
