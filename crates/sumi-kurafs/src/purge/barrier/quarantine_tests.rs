//! Quarantine is part of each purge decision, including crash recovery.
use super::*;
use crate::{
    FormatOptions, Owner,
    format::ledger::{Exclusion, Reason},
    sim::{Attempt, SimDisk, Step},
};

const PAGE: u64 = BLOCK as u64;
const DEVICE: Device = Device {
    pool: [11; 16],
    device: [22; 16],
    blocks: MIN_POOL_BYTES / PAGE,
};

fn hold(at: u64) -> Ledger {
    Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: at,
            blocks: 1,
            incident: 21,
            occurrences: 2,
            reason: Reason::Io,
        }],
    }
}

fn install(disk: &mut SimDisk, ledger: &Ledger) {
    for at in DEVICE.pages().unwrap() {
        put(disk, at, &ledger.encode(DEVICE, at).unwrap()).unwrap();
        disk.flush().unwrap();
    }
}

fn fixture() -> (SimDisk, u64, u64) {
    let owner = Owner {
        uid: 501,
        gid: 501,
        mode: 0o700,
    };
    let mut pool = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: DEVICE.pool,
            device_uuid: DEVICE.device,
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let v = pool
        .create_volume("v", [33; 16], VolumeKind::File, owner, 2)
        .unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner, 2)
        .unwrap();
    pool.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    pool.commit(2).unwrap();
    let ptr = pool.file_reference(v, f, 0).unwrap().unwrap().0;
    let map = pool.store.chunks();
    let target = map.locate(ptr.addr, 1).unwrap()[0].unwrap();
    let free = map
        .free_extents()
        .into_iter()
        .find(|&(a, b)| b - a >= 2)
        .unwrap()
        .0;
    (pool.into_disk(), target, free)
}

fn purge<D: Disk>(pool: &mut Pool<D>, review: &Review) -> Result<u64, Error> {
    let mut op = [37; 16];
    op[..8].copy_from_slice(&review.newest.to_le_bytes());
    pool.purge_authorized(Authorized {
        volume: "v",
        path: "a",
        review,
        actor: 501,
        op,
        now: 3,
        request_hash: [39; 32],
    })
}

fn only_reads(disk: &mut SimDisk) {
    let ops = disk.take_attempts();
    assert!(!ops.is_empty());
    assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
}

fn safe_writes(disk: &mut SimDisk, excluded: u64) {
    let ops = disk.take_attempts();
    assert!(ops.iter().any(|op| matches!(op, Attempt::Write(..))));
    for op in ops {
        if let Attempt::Write(off, len) = op {
            assert!(off + len as u64 <= excluded * PAGE || off >= (excluded + 1) * PAGE);
        }
    }
}

#[test]
fn purge_review_refuses_claimed_data_or_metadata_before_confirmation() {
    use crate::chunks::ChunkKind;
    for data in [false, true] {
        let (mut disk, _, free) = fixture();
        install(&mut disk, &hold(free));
        let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        let [_, end] = scratch_bounds(&pool.label).unwrap();
        let v = pool.volume("v").unwrap().unwrap();
        let f = pool.lookup(v, ROOT_OBJ, b"a").unwrap().unwrap();
        let old = pool.file_reference(v, f, 0).unwrap().unwrap().0;
        // Put only one class of the wipe set in the reserve. The
        // quarantine itself touches neither the file nor its metadata.
        let mut trial = pool.trial();
        let kind = ChunkKind::Data;
        if data {
            trial.store.space_mut().begin_emergency(kind).unwrap();
        }
        trial
            .replace_extent(v, f, 0, old, kind, &[7; BLOCK])
            .unwrap();
        if data {
            trial.store.space_mut().end_emergency();
        } else {
            trial.store.space_mut().begin_emergency(kind).unwrap();
        }
        trial.commit(3).unwrap();
        let writes = trial.into_disk().into_writes();
        let mut disk = pool.into_disk();
        for (off, bytes) in writes {
            disk.write(off, &bytes).unwrap();
        }
        disk.flush().unwrap();

        let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        pool.disk_mut().start_attempts();
        let review = inspect(pool.disk_mut(), "v", "a").unwrap();
        assert_eq!(review.data.range(end..).next().is_some(), data);
        assert_eq!(review.metadata.range(end..).next().is_some(), !data);
        assert_eq!(pool.review_purge("v", "a"), Err(Error::ReadOnly));
        assert_eq!(purge(&mut pool, &review), Err(Error::ReadOnly));
        only_reads(pool.disk_mut());
    }
}

#[test]
fn an_excluded_wipe_refuses_before_staging_or_guard_writes() {
    let (mut disk, target, _) = fixture();
    install(&mut disk, &hold(target));
    let review = inspect(&mut disk, "v", "a").unwrap();
    assert!(review.data.contains(&target));
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    pool.disk_mut().start_attempts();
    assert_eq!(purge(&mut pool, &review), Err(Error::ReadOnly));
    only_reads(pool.disk_mut());
    assert_eq!(read(pool.disk_mut(), target).unwrap(), [7; BLOCK]);
}

#[test]
fn changing_only_the_incident_invalidates_both_the_review_and_the_mounted_allocator() {
    let (mut disk, _, free) = fixture();
    let mut ledger = hold(free);
    install(&mut disk, &ledger);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let old = pool.review_purge("v", "a").unwrap();
    ledger.exclusions[0].incident += 1;
    install(pool.disk_mut(), &ledger);
    let changed = inspect(pool.disk_mut(), "v", "a").unwrap();
    assert_ne!(old.selection, changed.selection);
    pool.disk_mut().start_attempts();
    assert_eq!(purge(&mut pool, &changed), Err(Error::ReadOnly));
    assert!(pool.is_failed());
    only_reads(pool.disk_mut());
    let mut pool = Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap();
    pool.disk_mut().start_attempts();
    assert_eq!(purge(&mut pool, &old), Err(Error::Busy));
    only_reads(pool.disk_mut());
}

#[test]
fn a_matching_pair_survives_staging_and_replay_but_a_changed_hold_stops_replay() {
    let (mut disk, target, free) = fixture();
    let ledger = hold(free);
    install(&mut disk, &ledger);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let review = pool.review_purge("v", "a").unwrap();
    let mut replay = SimDisk::from_image(pool.disk_mut().image().to_vec());
    pool.disk_mut().start_trace();
    pool.disk_mut().start_attempts();
    let generation = purge(&mut pool, &review).unwrap();
    let mut disk = pool.into_disk();
    safe_writes(&mut disk, free);
    let guard = fence_blocks(DEVICE.blocks)[0];
    for step in disk.take_trace() {
        replay.replay(&step);
        if matches!(step, Step::Flush)
            && read(&mut replay, guard).unwrap() != clear_fence(DEVICE.pool, guard)
        {
            break;
        }
    }
    let label = pool_label(&mut replay).unwrap();
    let mark = Marker::parse(&label, guard, &read(&mut replay, guard).unwrap())
        .unwrap()
        .unwrap();
    let pages = mark.load(&mut replay).unwrap();
    let first = read(&mut replay, DEVICE.pages().unwrap()[0]).unwrap();
    assert_eq!(&pages[0][80..112], blake3::hash(&first).as_bytes());
    // Even an internally consistent digest cannot license an excluded
    // scratch address or a wipe. Probe both proofs without publishing.
    let mut scratch = mark;
    scratch.location[1] = free;
    let manifest = Manifest::parse(&label, scratch, &pages).unwrap();
    replay.start_attempts();
    assert_eq!(manifest.prove(&mut replay), Err(Error::Invalid));
    only_reads(&mut replay);
    install(&mut replay, &hold(target));
    let first_page = read(&mut replay, DEVICE.pages().unwrap()[0]).unwrap();
    let mut altered = pages.clone();
    altered[0][80..112].copy_from_slice(blake3::hash(&first_page).as_bytes());
    let mut sealed = mark;
    sealed.digest = *blake3::hash(altered.as_flattened()).as_bytes();
    let manifest = Manifest::parse(&label, sealed, &altered).unwrap();
    assert!(manifest.wipe.contains(&target));
    replay.start_attempts();
    manifest.check_ledger(&mut replay).unwrap();
    assert_eq!(manifest.prove(&mut replay), Err(Error::ReadOnly));
    only_reads(&mut replay);

    // The alternate hold is outside the actual write set too. The full
    // identity frozen by the manifest must independently stop progress.
    let mut changed = ledger.clone();
    changed.exclusions[0].incident += 1;
    install(&mut replay, &changed);
    replay.start_attempts();
    assert_eq!(resume(&mut replay), Err(Error::ReadOnly));
    only_reads(&mut replay);
    install(&mut replay, &ledger);
    replay.start_attempts();
    assert_eq!(resume(&mut replay), Ok(true));
    safe_writes(&mut replay, free);
    assert_eq!(read(&mut replay, target).unwrap(), [0; BLOCK]);
    assert_eq!(
        read(&mut replay, DEVICE.pages().unwrap()[0]).unwrap(),
        first
    );
    let mut opened = Pool::open(replay, Mode::ReadOnly).unwrap();
    assert_eq!(opened.last_commit(), generation);
    assert!(opened.check().unwrap().is_clean());
}

#[test]
fn mirrored_manifests_skip_retired_holes_on_both_stripes_and_unmapped_exclusions() {
    use crate::chunks::ChunkKind;
    let cb = 256;
    let label = Label {
        version: FORMAT_VERSION,
        pool_uuid: DEVICE.pool,
        pool_blocks: DEVICE.blocks,
        chunk_blocks: cb,
        created_ns: 0,
    };
    let mut map = ChunkMap::for_pool(DEVICE.blocks, cb).unwrap();
    let chunk = map.place(ChunkKind::DataDup).unwrap();
    map.insert(chunk).unwrap();
    let [a, b] = chunk.stripes;
    let free = a + cb;
    let mut ledger = hold(free);
    ledger
        .exclusions
        .push(hold(b + cb - 1).exclusions.remove(0));
    map.set_ledger(ledger);
    let len = BASE as u64;
    let [lo, hi] = scratch_bounds(&label).unwrap();
    let mut used: Blocks = (lo + 1..hi).collect();
    for at in [a, b, free, free + cb, free + 2 * cb] {
        for block in at..at + len {
            used.remove(&block);
        }
    }
    hold_quarantine(&map, &mut used);
    assert_eq!(
        free_pair(&label, len, &used),
        Ok([free + cb, free + 2 * cb])
    );
    used.insert(free + cb);
    assert_eq!(free_pair(&label, len, &used), Err(Error::NoSpace));
}

struct Loss {
    disk: SimDisk,
    fail_after: Option<usize>,
    on_flush: bool,
}
impl Disk for Loss {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if off == DEVICE.pages().unwrap()[0] * PAGE
            && let Some(n) = self.fail_after
        {
            if n == 0 {
                // Even a single failed observation invalidates the review.
                self.fail_after = None;
                return Err(DiskError::Io);
            }
            self.fail_after = Some(n - 1);
        }
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()?;
        if self.on_flush {
            self.fail_after = Some(0);
            self.on_flush = false;
        }
        Ok(())
    }
}

#[test]
fn ledger_loss_during_review_or_after_staging_stops_the_writer() {
    for fail_after in [Some(1), Some(2), None] {
        let (disk, _, _) = fixture();
        let mut pool = Pool::open(
            Loss {
                disk,
                fail_after: None,
                on_flush: false,
            },
            Mode::ReadWrite,
        )
        .unwrap();
        assert_eq!(pool.review_purge("v", "").err(), Some(Error::InvalidName));
        let review = pool.review_purge("v", "a").unwrap();
        let d = pool.disk_mut();
        d.fail_after = fail_after;
        d.on_flush = fail_after.is_none();
        d.disk.start_attempts();
        assert!(purge(&mut pool, &review).is_err());
        let d = pool.disk_mut();
        assert_eq!(d.fail_after, None);
        if fail_after.is_some() {
            only_reads(&mut d.disk);
        } else {
            assert!(d.disk.take_attempts().contains(&Attempt::Flush));
        }
        d.disk.start_attempts();
        assert_eq!(pool.commit(4), Err(Error::Failed), "{fail_after:?}");
        assert!(pool.disk_mut().disk.take_attempts().is_empty());
    }
}
