//! Publish one additional physical exclusion outside the rewindable trees.

#[cfg(all(test, feature = "stage6-fixtures"))]
use super::CAPACITY;
use super::{Device, Exclusion, Ledger, Page};
use crate::{BLOCK, Disk, Error, format::STAGE6};

// Exact equality to the canonical sealed page checks the device, position,
// generation and all prior exclusions, even if a stale pair is itself valid.
fn verify(disk: &mut impl Disk, at: u64, expected: &Page) -> Result<(), Error> {
    let mut buf = [0; BLOCK];
    disk.read(at * BLOCK as u64, &mut buf)
        .map_err(Error::Disk)?;
    if buf != *expected {
        return Err(Error::ReadOnly);
    }
    Ok(())
}

/// Caller holds publication serialization, has checked the maintenance guards
/// and retained ownership, and must fail the session on any error. Never retry
/// a partial publication by picking a surviving page. Only a fresh admission
/// can decide whether a matching, usable pair survived.
pub(crate) fn append(
    disk: &mut impl Disk,
    device: Device,
    current: &Ledger,
    entry: Exclusion,
) -> Result<Ledger, Error> {
    if !STAGE6 || current.exhausted() {
        return Err(Error::ReadOnly);
    }
    if entry.occurrences < 2 || device.blocks > disk.size() / BLOCK as u64 {
        return Err(Error::Invalid);
    }
    let [a, b] = device.pages().map_err(|_| Error::Invalid)?;
    for at in [a, b] {
        let expected = current.encode(device, at).map_err(|_| Error::Invalid)?;
        verify(disk, at, &expected)?;
    }

    let mut next = current.clone();
    next.generation = current.generation.checked_add(1).ok_or(Error::ReadOnly)?;
    let pos = next.exclusions.partition_point(|e| e.start < entry.start);
    next.exclusions.insert(pos, entry);
    // Both encodings must succeed before the first write. The codec rejects
    // overlap with either neighbor, overflow and out-of-region addresses.
    let first = next.encode(device, a).map_err(|_| Error::Invalid)?;
    let last = next.encode(device, b).map_err(|_| Error::Invalid)?;
    let pages = [(a, &first), (b, &last)];
    for (at, page) in pages {
        disk.write(at * BLOCK as u64, page).map_err(Error::Disk)?;
        disk.flush().map_err(Error::Disk)?;
        verify(disk, at, page)?;
    }
    // A write to the second location could also have damaged the first.
    for (at, page) in pages {
        verify(disk, at, page)?;
    }
    // Persist the last possible hold, but never let that authorize reuse.
    if next.exhausted() {
        return Err(Error::ReadOnly);
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MIN_POOL_BYTES,
        chunks::DATA_START,
        format::ledger::Reason,
        sim::{
            Attempt::{Flush, Read, Write},
            Rng, SimDisk,
        },
    };

    const SIZE: u64 = BLOCK as u64;
    const D: Device = Device {
        pool: [1; 16],
        device: [2; 16],
        blocks: MIN_POOL_BYTES / SIZE,
    };

    fn exclusion(i: u64) -> Exclusion {
        Exclusion {
            start: DATA_START + 2 * i,
            blocks: 2,
            incident: 10 + i,
            occurrences: 2,
            reason: Reason::Checksum,
        }
    }

    fn ledger(n: usize) -> Ledger {
        Ledger {
            generation: 1 + n as u64,
            exclusions: (0..n as u64).map(exclusion).collect(),
        }
    }

    fn fixture(old: &Ledger) -> SimDisk {
        let mut disk = SimDisk::new(MIN_POOL_BYTES);
        for at in D.pages().unwrap() {
            disk.write(at * SIZE, &old.encode(D, at).unwrap()).unwrap();
        }
        disk.flush().unwrap();
        disk
    }

    fn pair(disk: &mut SimDisk) -> Result<Ledger, crate::DamageKind> {
        let [a, b] = D.pages()?.map(|at| {
            let mut page = [0; BLOCK];
            disk.read(at * SIZE, &mut page).unwrap();
            page
        });
        Ledger::decode_pair(D, &a, &b)
    }

    fn refused(disk: &mut SimDisk, current: &Ledger, entry: Exclusion) {
        disk.start_attempts();
        assert!(append(disk, D, current, entry).is_err());
        assert!(disk.take_attempts().iter().all(|op| matches!(op, Read(..))));
    }

    #[test]
    fn persisted_in_order_and_verified_before_return() {
        let mut old = ledger(3);
        let entry = old.exclusions.remove(1);
        old.generation -= 1;
        let mut disk = fixture(&old);
        if !STAGE6 {
            refused(&mut disk, &old, entry);
            return;
        }
        let [a, b] = D.pages().unwrap().map(|at| at * SIZE);
        disk.start_attempts();
        assert_eq!(append(&mut disk, D, &old, entry), Ok(ledger(3)));
        assert_eq!(
            disk.take_attempts(),
            [
                Read(a, BLOCK),
                Read(b, BLOCK),
                Write(a, BLOCK),
                Flush,
                Read(a, BLOCK),
                Write(b, BLOCK),
                Flush,
                Read(b, BLOCK),
                Read(a, BLOCK),
                Read(b, BLOCK),
            ]
        );
        assert_eq!(pair(&mut disk.power_cut(&mut Rng::new(1))), Ok(ledger(3)));
    }

    #[test]
    #[cfg(feature = "stage6-fixtures")]
    fn stale_generation_changed_holds_and_invalid_additions_never_write() {
        let old = ledger(1);
        let mut disk = fixture(&old);
        let mut stale = old.clone();
        stale.generation += 1;
        refused(&mut disk, &stale, exclusion(1));
        stale.generation = old.generation;
        stale.exclusions[0].incident += 1;
        refused(&mut disk, &stale, exclusion(1));
        for entry in [
            Exclusion {
                occurrences: 1,
                ..exclusion(1)
            },
            Exclusion {
                start: DATA_START + 1,
                ..exclusion(1)
            },
            Exclusion {
                blocks: u64::MAX,
                ..exclusion(1)
            },
            exclusion(0),
        ] {
            refused(&mut disk, &old, entry);
        }
        assert_eq!(pair(&mut disk), Ok(old.clone()));
        disk.fail_reads(D.pages().unwrap()[1] * SIZE, SIZE);
        refused(&mut disk, &old, exclusion(1));
    }

    #[test]
    #[cfg(feature = "stage6-fixtures")]
    fn last_record_and_generation_persist_then_stop_writes() {
        for mut old in [
            ledger(CAPACITY - 1),
            Ledger {
                generation: u64::MAX - 1,
                ..ledger(1)
            },
        ] {
            let mut disk = fixture(&old);
            let entry = exclusion(old.exclusions.len() as u64);
            assert_eq!(
                append(&mut disk, D, &old, entry.clone()),
                Err(Error::ReadOnly)
            );
            old.exclusions.push(entry);
            old.generation += 1;
            assert_eq!(pair(&mut disk.power_cut(&mut Rng::new(2))), Ok(old.clone()));
            refused(&mut disk, &old, exclusion(CAPACITY as u64));
        }
    }

    #[test]
    #[cfg(feature = "stage6-fixtures")]
    fn lost_or_interrupted_writes_stop_at_the_failed_copy() {
        let old = ledger(1);
        for (i, at) in D.pages().unwrap().into_iter().enumerate() {
            for mode in ["gone", "lost", "refused"] {
                let mut disk = fixture(&old);
                match mode {
                    "gone" => disk.arm_cut_after(i as u64),
                    "lost" => disk.lose_next_write_at = Some(at * SIZE),
                    _ => disk.fail_writes(at * SIZE, SIZE),
                }
                disk.start_attempts();
                assert!(append(&mut disk, D, &old, exclusion(1)).is_err());
                assert_eq!(
                    disk.take_attempts()
                        .iter()
                        .filter(|op| matches!(op, Write(..)))
                        .count(),
                    i + 1
                );
                let mut restart = disk.power_cut(&mut Rng::new(3));
                if i == 0 {
                    assert_eq!(pair(&mut restart), Ok(old.clone()));
                } else {
                    assert!(pair(&mut restart).is_err());
                    refused(&mut restart, &old, exclusion(1));
                    refused(&mut restart, &ledger(2), exclusion(2));
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "stage6-fixtures")]
    fn torn_page_on_either_flush_never_authorizes_a_partial_pair() {
        let old = ledger(1);
        for i in 0..=1 {
            let mut disk = fixture(&old);
            disk.fail_flush_after(i);
            assert_eq!(
                append(&mut disk, D, &old, exclusion(1)),
                Err(Error::Disk(crate::DiskError::Io))
            );
            // Only the header sector (including both entries) and seal sector differ.
            for sectors in [0, 1, 0x80, 0xff] {
                let mut restart = disk.cut_single_write(sectors);
                match (i, sectors) {
                    (0, 0) => assert_eq!(pair(&mut restart), Ok(old.clone())),
                    (1, 0xff) => assert_eq!(pair(&mut restart), Ok(ledger(2))),
                    _ => {
                        assert!(pair(&mut restart).is_err());
                        refused(&mut restart, &old, exclusion(1));
                        refused(&mut restart, &ledger(2), exclusion(2));
                    }
                }
            }
        }
    }
}
