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
    assert_eq!(found.incompat, 1);
    assert_eq!(found.common_incompat, 1);
    Pool::open(&mut d, Mode::ReadWrite).unwrap();
    let at = slot_block(DEVICE.blocks, 1, 0);
    let mut slot = Slot::decode(&page(&mut d, at)).unwrap();
    slot.devices[0].uuid = [44; 16];
    d.write(at * PAGE, &slot.encode().unwrap()).unwrap();
    d.flush().unwrap();
    rejects_writes(&mut d);
}

#[test]
fn interrupted_ledger_publication_and_quarantine_stop_rewind() {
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
        rejects_writes(&mut d);
    }
    // A verified, nonempty ledger allows inspection, never mutation until 6F.
    Pool::open(&mut d, Mode::ReadOnly).unwrap();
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
    // So does a matching, nonempty pair, even though read-only opens
    // of the candidate image are permitted.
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
