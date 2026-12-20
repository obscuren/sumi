//! Admission and recovery on disposable Stage 6 images.
use super::*;
use crate::{
    ObjKind, Owner, ROOT_OBJ, VolumeKind,
    format::ledger::{Device, Exclusion, Ledger, Reason},
    sim::{Attempt, SimDisk, Step},
};
use alloc::vec;

const PAGE: u64 = BLOCK as u64;
const DEVICE: Device = Device {
    pool: [11; 16],
    device: [22; 16],
    blocks: MIN_POOL_BYTES / PAGE,
};

fn fresh() -> Pool<SimDisk> {
    Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: DEVICE.pool,
            device_uuid: DEVICE.device,
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap()
}

fn page(d: &mut SimDisk, at: u64) -> [u8; BLOCK] {
    let mut b = [0; BLOCK];
    d.read(at * PAGE, &mut b).unwrap();
    b
}

fn only_reads(d: &mut SimDisk) {
    let attempts = d.take_attempts();
    assert!(!attempts.is_empty());
    assert!(attempts.iter().all(|a| matches!(a, Attempt::Read(..))));
}

fn rejects_writes(d: &mut SimDisk) {
    d.start_attempts();
    assert!(Pool::open(&mut *d, Mode::ReadWrite).is_err());
    assert!(Pool::open_at(&mut *d, 0, Mode::ReadWrite).is_err());
    only_reads(d);
}

#[test]
fn format_seals_both_ledgers_and_every_counting_copy() {
    let mut p = fresh();
    p.commit(2).unwrap();
    let mut d = p.into_disk();
    let [a, b] = DEVICE.pages().unwrap();
    let ledger = Ledger::decode_pair(DEVICE, &page(&mut d, a), &page(&mut d, b)).unwrap();
    assert_eq!(ledger.generation, 1);
    assert!(ledger.exclusions.is_empty());
    let found = read_ring(&mut d, DEVICE.blocks).unwrap();
    // Bit 0 (revision 6) and bit 1 (installation record, 6L-1).
    assert_eq!(found.incompat, 3);
    assert_eq!(found.common_incompat, 3);
    Pool::open(&mut d, Mode::ReadWrite).unwrap();
    let at = slot_block(DEVICE.blocks, 1, 0);
    let mut slot = Slot::decode(&page(&mut d, at)).unwrap();
    slot.devices[0].uuid = [44; 16];
    d.write(at * PAGE, &slot.encode().unwrap()).unwrap();
    d.flush().unwrap();
    rejects_writes(&mut d);
}

#[test]
fn interrupted_ledger_publication_stops_rewind_until_both_copies_agree() {
    let mut p = fresh();
    p.commit(2).unwrap();
    let mut d = p.into_disk();
    let updated = Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: DATA_START,
            blocks: 1,
            incident: 3,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &updated.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
        if at == DEVICE.pages().unwrap()[0] {
            rejects_writes(&mut d);
        }
    }
    let mut blind = SimDisk::from_image(d.image().to_vec());
    for copy in 0..2 {
        blind.fail_reads(slot_block(DEVICE.blocks, copy, RING_SLOTS - 1) * PAGE, PAGE);
    }
    rejects_writes(&mut blind);
    d.start_attempts();
    let mut p = Pool::open_at(&mut d, 0, Mode::ReadWrite).unwrap();
    assert_eq!(p.store.chunks().ledger(), &updated);
    p.test_put(
        Key {
            obj: 42,
            ty: TY_TEST,
            off: 0,
        },
        b"after rewind",
    )
    .unwrap();
    let next = p.commit(3).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.last_commit(), next);
    assert_eq!(p.store.chunks().ledger(), &updated);
    assert!(p.check().unwrap().is_clean());
    for op in d.take_attempts() {
        if let Attempt::Write(off, len) = op {
            assert!(off + len as u64 <= DATA_START * PAGE || off >= (DATA_START + 1) * PAGE);
        }
    }
}

#[test]
fn exhausted_exclusions_or_generation_never_admit_writers() {
    let mut p = fresh();
    let latest = p.commit(2).unwrap();
    let mut d = p.into_disk();
    for (generation, count) in [(u64::MAX, 0), (2, crate::format::ledger::CAPACITY)] {
        let q = Ledger {
            generation,
            exclusions: (0..count as u64)
                .map(|i| Exclusion {
                    start: DATA_START + i,
                    blocks: 1,
                    incident: i + 1,
                    occurrences: 2,
                    reason: Reason::Io,
                })
                .collect(),
        };
        for at in DEVICE.pages().unwrap() {
            d.write(at * PAGE, &q.encode(DEVICE, at).unwrap()).unwrap();
            d.flush().unwrap();
        }
        rejects_writes(&mut d);
        // The pool is intact: the refusal says it opens only read-only, not
        // that it is damaged, and the read-only open it points to works.
        d.start_attempts();
        assert_eq!(
            Pool::open(&mut d, Mode::ReadWrite).err(),
            Some(OpenError::ReadOnly)
        );
        assert_eq!(
            Pool::open_at(&mut d, latest, Mode::ReadWrite).err(),
            Some(OpenError::ReadOnly)
        );
        only_reads(&mut d);
        Pool::open(&mut d, Mode::ReadOnly).unwrap();
    }
}

#[test]
fn a_quarantine_without_commit_room_opens_read_only() {
    let mut p = fresh();
    let latest = p.commit(2).unwrap();
    // One bad block in each chunk retires it for placement, and the free
    // extents leave nowhere for a successor: the next commit has no room.
    let mut ranges: Vec<(u64, u64)> = p
        .store
        .chunks()
        .iter()
        .flat_map(|c| c.used_stripes().iter().map(|&s| (s, 1)))
        .chain(
            p.store
                .chunks()
                .free_extents()
                .into_iter()
                .map(|(start, end)| (start, end - start)),
        )
        .collect();
    ranges.sort_unstable();
    let ledger = Ledger {
        generation: 2,
        exclusions: ranges
            .into_iter()
            .enumerate()
            .map(|(i, (start, blocks))| Exclusion {
                start,
                blocks,
                incident: i as u64 + 1,
                occurrences: 2,
                reason: Reason::Io,
            })
            .collect(),
    };
    assert!(!ledger.exhausted());
    let mut d = p.into_disk();
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
    }
    d.start_attempts();
    assert_eq!(
        Pool::open(&mut d, Mode::ReadWrite).err(),
        Some(OpenError::ReadOnly)
    );
    assert_eq!(
        Pool::open_at(&mut d, latest, Mode::ReadWrite).err(),
        Some(OpenError::ReadOnly)
    );
    only_reads(&mut d);
    let view = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert!(!view.store.space().publication_room());
    assert_eq!(view.last_commit(), latest);
}

#[test]
fn purge_scratch_preserves_ledgers_and_replay_checks_them_first() {
    let owner = Owner {
        uid: 501,
        gid: 501,
        mode: 0o700,
    };
    let mut p = fresh();
    let v = p
        .create_volume("v", [33; 16], VolumeKind::File, owner, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner, 2)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    let prior = p.commit(2).unwrap();
    let review = p.review_purge("v", "a").unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&prior.to_le_bytes());
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    let [a, b] = DEVICE.pages().unwrap();
    let before = [page(&mut replay, a), page(&mut replay, b)];
    p.disk_mut().start_trace();
    p.purge_authorized(crate::purge::Authorized {
        volume: "v",
        path: "a",
        review: &review,
        actor: 501,
        op,
        now: 3,
        request_hash: [39; 32],
    })
    .unwrap();
    let mut disk = p.into_disk();
    assert_eq!([page(&mut disk, a), page(&mut disk, b)], before);
    let mut active = false;
    for step in disk.take_trace() {
        replay.replay(&step);
        if matches!(step, Step::Flush) {
            let at = fence_blocks(DEVICE.blocks)[0];
            if page(&mut replay, at) != clear_fence(DEVICE.pool, at) {
                active = true;
                break;
            }
        }
    }
    assert!(active);
    rejects_writes(&mut replay);
    // A single unreadable ledger blocks the interrupted operation.
    replay.corrupt(a * PAGE + 3, &[1]);
    replay.start_attempts();
    assert!(crate::purge::resume(&mut replay).is_err());
    only_reads(&mut replay);
    replay.write(a * PAGE, &before[0]).unwrap();
    replay.flush().unwrap();
    // A replacement pair can agree internally while disagreeing with
    // the ledger bound to the interrupted operation.
    let ledger = Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: DATA_START,
            blocks: 1,
            incident: 3,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    for at in [a, b] {
        replay
            .write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
    }
    replay.flush().unwrap();
    replay.start_attempts();
    assert!(crate::purge::resume(&mut replay).is_err());
    only_reads(&mut replay);
    for (at, bytes) in [a, b].into_iter().zip(before) {
        replay.write(at * PAGE, &bytes).unwrap();
    }
    replay.flush().unwrap();
    assert!(crate::purge::resume(&mut replay).unwrap());
    assert_eq!([page(&mut replay, a), page(&mut replay, b)], before);
    let mut p = Pool::open(replay, Mode::ReadWrite).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"a").unwrap(), None);
}

#[test]
fn noncanonical_counting_twin_never_permits_fallback() {
    let mut p = fresh();
    p.commit(2).unwrap();
    let mut d = p.into_disk();
    let at = slot_block(DEVICE.blocks, 1, 0);
    let mut b = page(&mut d, at);
    b[1024] = 3;
    let sum = *blake3::hash(&b[..BLOCK - 32]).as_bytes();
    b[BLOCK - 32..].copy_from_slice(&sum);
    assert!(Slot::decode(&b).is_ok());
    d.write(at * PAGE, &b).unwrap();
    d.flush().unwrap();
    rejects_writes(&mut d);
}

#[test]
fn old_bitmaps_do_not_restore_excluded_free_space() {
    let mut p = fresh();
    let early = p.last_commit();
    let original = p.capacity(early).unwrap();
    let owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    let v = p
        .create_volume("service", [31; 16], VolumeKind::Service, owner, 1)
        .unwrap();
    let obj = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, owner, 1)
        .unwrap();
    p.write(v, obj, 0, &[0x84; BLOCK], 1).unwrap();
    let latest = p.commit(2).unwrap();
    let initial = p.capacity(latest).unwrap();
    let ptr = p.file_reference(v, obj, 0).unwrap().unwrap().0;
    let map = p.store.chunks();
    let cb = map.chunk_blocks();
    let affected = map.locate(ptr.addr, 1).unwrap()[1].unwrap();
    let free = map
        .free_extents()
        .into_iter()
        .find(|&(a, b)| b - a >= 3)
        .unwrap()
        .0;
    let mut d = p.into_disk();
    let entries = [(affected, 1), (free, 3)];
    let mut exclusions: Vec<_> = entries
        .into_iter()
        .map(|(start, blocks)| Exclusion {
            start,
            blocks,
            incident: start,
            occurrences: 2,
            reason: Reason::Io,
        })
        .collect();
    exclusions.sort_by_key(|e| e.start);
    let ledger = Ledger {
        generation: 2,
        exclusions,
    };
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
    }
    d.start_attempts();
    for (cut, before, loss) in [(latest, initial, 2 * (cb - 1) + 3), (early, original, 4)] {
        let mut view = Pool::open_at(&mut d, cut, Mode::ReadOnly).unwrap();
        let now = view.capacity(cut).unwrap();
        assert_eq!(before.available, now.raw_available);
        assert_eq!(before.available - now.available, loss * PAGE);
        assert_eq!(now.quarantined, 4 * PAGE);
        let report = view.check().unwrap();
        assert_eq!(report.free_recorded, report.free_recomputed);
        assert!(report.is_clean(), "{report:?}");
        if cut == latest {
            let mut out = [0; BLOCK];
            assert_eq!(view.read(v, obj, 0, &mut out), Ok(BLOCK));
            assert_eq!(out, [0x84; BLOCK]);
        }
    }
    only_reads(&mut d);
}

#[test]
fn a_retired_bootstrap_without_replacement_space_refuses_even_rewind() {
    let mut p = fresh();
    p.commit(2).unwrap();
    let (lo, hi) = p.store.chunks().data_region();
    let mut d = p.into_disk();
    let ledger = Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: lo,
            blocks: hi - lo,
            incident: 9,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
    }
    rejects_writes(&mut d);
    let view = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(view.usage().free_blocks, 0);
}

// A successful initial load cannot stand in for the later ownership proof.
struct FadingBitmap {
    disk: SimDisk,
    offsets: [u64; 2],
    good: usize,
    attempts: usize,
}
impl Disk for FadingBitmap {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if self.offsets.contains(&off) {
            self.attempts += 1;
            if self.attempts > self.good {
                return Err(DiskError::Io);
            }
        }
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}

fn single_file() -> (Pool<SimDisk>, crate::VolId, crate::ObjId, BlockPtr) {
    let owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    let mut p = fresh();
    let v = p
        .create_volume("v", [19; 16], VolumeKind::File, owner, 1)
        .unwrap();
    let obj = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner, 1)
        .unwrap();
    p.write(v, obj, 0, &[7; BLOCK], 1).unwrap();
    p.commit(2).unwrap();
    let ptr = p.file_reference(v, obj, 0).unwrap().unwrap().0;
    (p, v, obj, ptr)
}

fn bitmap_offsets(p: &mut Pool<SimDisk>, ptr: BlockPtr) -> [u64; 2] {
    let item = p
        .test_read(&space_key(ptr.addr / p.store.chunks().chunk_blocks(), 0))
        .unwrap()
        .unwrap();
    let bitmap = decode_ptr(&item).unwrap();
    p.store
        .chunks()
        .locate(bitmap.addr, 1)
        .unwrap()
        .map(|b| b.unwrap() * PAGE)
}

#[test]
fn a_late_bitmap_failure_cannot_mask_a_loaded_leak() {
    for leak in [false, true] {
        let (mut p, v, obj, ptr) = single_file();
        if leak {
            inject_leak(&mut p, ptr);
            p.commit(3).unwrap();
        }
        let offsets = bitmap_offsets(&mut p, ptr);
        let mut reader = FadingBitmap {
            disk: p.into_disk(),
            offsets,
            good: 1,
            attempts: 0,
        };
        reader.disk.start_attempts();
        let opened = Pool::open(&mut reader, Mode::ReadWrite);
        if leak {
            assert!(matches!(opened, Err(OpenError::Damaged(_))));
        } else {
            // Complete ownership of a plain pool still permits an in-memory
            // reconstruction. The new bitmap is written on the next commit.
            let mut view = opened.unwrap();
            assert!(view.take_events().contains(&crate::Event::SpaceRebuilt));
            let mut bytes = [0; BLOCK];
            assert_eq!(view.read(v, obj, 0, &mut bytes), Ok(BLOCK));
            assert_eq!(bytes, [7; BLOCK]);
        }
        assert!(reader.attempts >= 3);
        only_reads(&mut reader.disk);
    }
}

#[test]
fn quarantine_requires_readable_bitmaps_at_load_and_during_proof() {
    let (mut p, _, _, ptr) = single_file();
    let chosen = p.last_commit();
    let offsets = bitmap_offsets(&mut p, ptr);
    p.commit(3).unwrap();
    let at = p.store.chunks().free_extents()[0].0;
    let ledger = Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: at,
            blocks: 1,
            incident: 7,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    let mut d = p.into_disk();
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
    }
    for good in [0, 1] {
        for rewind in [false, true] {
            let mut reader = FadingBitmap {
                disk: SimDisk::from_image(d.image().to_vec()),
                offsets,
                good,
                attempts: 0,
            };
            reader.disk.start_attempts();
            let refused = if rewind {
                Pool::open_at(&mut reader, chosen, Mode::ReadWrite).is_err()
            } else {
                Pool::open(&mut reader, Mode::ReadWrite).is_err()
            };
            assert!(reader.attempts >= good + 2);
            assert!(refused, "{good} prior reads, rewind {rewind}");
            only_reads(&mut reader.disk);
        }
    }
}

#[test]
fn diagnosis_cannot_borrow_space_from_the_release_after_admission() {
    // Replace a group of pool items until its still-pending versions
    // leave less than a commit's room in the sole META chunk.
    let mut p = fresh();
    let mut tight = false;
    for round in 1..=16 {
        for obj in 1..=48 {
            p.test_put(
                Key {
                    obj,
                    ty: TY_TEST,
                    off: 0,
                },
                &[round; 960],
            )
            .unwrap();
        }
        p.commit(round as u64).unwrap();
        let map = p.store.chunks();
        let meta = map
            .iter()
            .find(|c| c.kind == ChunkKind::Meta)
            .unwrap()
            .index;
        let used: u64 = p
            .store
            .space()
            .bitmap(meta)
            .unwrap()
            .iter()
            .map(|b| u64::from(b.count_ones()))
            .sum();
        assert_eq!(map.count(ChunkKind::Meta), 1);
        if map.chunk_blocks() - used < crate::allocator::COMMIT_RESERVE {
            tight = true;
            break;
        }
    }
    assert!(tight);
    // Idle slots let earlier roots expire without replacing the allocation
    // trees. The open-time release is needed to recover the pending room.
    for n in 1..=80 {
        p.commit(n * 10_000_000_000).unwrap();
    }
    let exclusions = p
        .store
        .chunks()
        .free_extents()
        .into_iter()
        .map(|(start, end)| Exclusion {
            start,
            blocks: end - start,
            incident: start,
            occurrences: 2,
            reason: Reason::Io,
        })
        .collect();
    let ledger = Ledger {
        generation: 2,
        exclusions,
    };
    let mut d = p.into_disk();
    for at in DEVICE.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        d.flush().unwrap();
    }
    d.start_attempts();
    assert!(Pool::open(&mut d, Mode::ReadWrite).is_err());
    let view = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert!(view.store.space().publication_room());
    assert_eq!(
        crate::health::diagnose(&mut d).state(),
        crate::health::State::ReadOnly
    );
    only_reads(&mut d);
}

fn inject_leak(p: &mut Pool<SimDisk>, data: BlockPtr) {
    // A fresh data chunk has just one allocated block. Preserve
    // checksums and put an extra allocation in the next bitmap.
    let other = data.addr ^ 1;
    assert!(p.flip_bit(other).unwrap());
    p.test_put(
        Key {
            obj: 1,
            ty: TY_TEST,
            off: 0,
        },
        b"leak",
    )
    .unwrap();
}

fn require_safe_ownership(leak: bool) {
    let (mut p, v, f, ptr) = single_file();
    if leak {
        inject_leak(&mut p, ptr);
    } else {
        let volume = p.vol_mut(v).unwrap();
        volume.next_obj = f.0;
        volume.dirty = true;
    }
    let cut = p.commit(3).unwrap();
    let latest = p.commit(4).unwrap();
    let free = p.store.chunks().free_extents()[0].0;
    let mut disk = p.into_disk();
    for quarantined in [false, true] {
        if quarantined {
            let ledger = Ledger {
                generation: 2,
                exclusions: vec![Exclusion {
                    start: free,
                    blocks: 1,
                    incident: 5,
                    occurrences: 2,
                    reason: Reason::Io,
                }],
            };
            for at in DEVICE.pages().unwrap() {
                disk.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
                    .unwrap();
                disk.flush().unwrap();
            }
        }
        disk.start_attempts();
        let diagnosis = crate::health::diagnose(&mut disk);
        assert_eq!(diagnosis.state(), crate::health::State::ReadOnly);
        let report = diagnosis.report().unwrap();
        assert_eq!(
            (report.leaked, report.next_obj_behind),
            (u64::from(leak), u64::from(!leak))
        );
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
        assert!(matches!(
            Pool::open_at(&mut disk, cut, Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
        assert_eq!(
            Pool::open(&mut disk, Mode::ReadOnly).unwrap().last_commit(),
            latest
        );
        only_reads(&mut disk);
    }
}

#[test]
fn a_leak_cannot_authorize_open_or_rewind() {
    require_safe_ownership(true);
}

#[test]
fn a_colliding_object_counter_cannot_authorize_open_or_rewind() {
    require_safe_ownership(false);
}

#[test]
fn a_blind_position_alone_prevents_open_and_rewind() {
    let mut p = fresh();
    p.commit(2).unwrap();
    let mut disk = p.into_disk();
    for copy in 0..2 {
        disk.fail_reads(slot_block(DEVICE.blocks, copy, RING_SLOTS - 1) * PAGE, PAGE);
    }
    assert_eq!(
        crate::health::diagnose(&mut disk).state(),
        crate::health::State::ReadOnly
    );
    rejects_writes(&mut disk);
}
