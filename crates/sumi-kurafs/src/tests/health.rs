//! Offline inspection on disposable images, including the open and teardown.
use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, ObjKind, Owner, ROOT_OBJ, VolumeKind,
    format::history::fence_blocks,
    ring::{RING_SLOTS, slot_block},
    sim::{Attempt, SimDisk},
};

const PAGE: u64 = BLOCK as u64;
const N: u64 = MIN_POOL_BYTES / PAGE;
const OPTIONS: FormatOptions = FormatOptions {
    pool_uuid: [11; 16],
    device_uuid: [22; 16],
    install_uuid: [0x49; 16],
    now_ns: 1,
};
const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o700,
};

fn fresh() -> Pool<SimDisk> {
    Pool::format(SimDisk::new(MIN_POOL_BYTES), &OPTIONS).unwrap()
}

fn inspect(d: &mut SimDisk, state: State) -> Diagnosis {
    let before = blake3::hash(d.image());
    d.start_attempts();
    let result = diagnose(d);
    let status = result.status();
    assert_eq!(result.state(), state, "{status:?}");
    assert_eq!(status, result.status());
    assert_eq!(result.denied_mutations(), 0);
    let attempts = d.take_attempts();
    assert_eq!(result.read_attempts(), attempts.len() as u64);
    assert!(attempts.iter().all(|op| matches!(op, Attempt::Read(..))));
    assert_eq!(blake3::hash(d.image()), before);
    result
}

#[test]
fn offline_disk_denies_writes_and_flush_at_the_boundary() {
    let mut disk = SimDisk::new(PAGE);
    disk.start_attempts();
    let mut source = Source::new(&mut disk);
    assert_eq!(source.write(0, &[1; BLOCK]), Err(DiskError::Io));
    assert_eq!(source.flush(), Err(DiskError::Io));
    assert_eq!(source.denied, 2);
    assert!(disk.take_attempts().is_empty());
}

#[test]
fn inspection_binds_coverage_to_the_observed_cut() {
    let mut pool = fresh();
    let v = pool
        .create_volume("service/accountd", [3; 16], VolumeKind::Service, OWNER, 2)
        .unwrap();
    let obj = pool
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, 2)
        .unwrap();
    pool.write(v, obj, 0, &[4; BLOCK], 2).unwrap();
    let commit = pool.commit(2).unwrap();
    let ptr = pool.file_reference(v, obj, 0).unwrap().unwrap().0;
    let [first, second] = pool.store.chunks().locate(ptr.addr, ptr.blocks).unwrap();
    let mut d = pool.into_disk();
    let result = inspect(
        &mut d,
        if STAGE6 {
            State::Healthy
        } else {
            State::ReadOnly
        },
    );
    assert_eq!(result.complete(), STAGE6);
    assert_eq!(
        result.status().coverage,
        if STAGE6 {
            Coverage::Verified
        } else {
            Coverage::Legacy
        }
    );
    let cut = result.status().cut.unwrap();
    assert_eq!(cut.pool, OPTIONS.pool_uuid);
    assert_eq!(cut.device, OPTIONS.device_uuid);
    assert_eq!(cut.commit, commit);
    assert!(result.into_report().unwrap().is_clean());
    if !STAGE6 {
        return;
    }
    let at = second.unwrap();
    d.corrupt(at * PAGE, &[1]);
    let degraded = inspect(&mut d, State::Degraded);
    assert_eq!(degraded.status().cut, Some(cut));
    assert!(!degraded.complete());
    assert_eq!(degraded.status().coverage, Coverage::Incomplete);
    let report = degraded.report().unwrap();
    assert!(report.repaired.is_empty() && report.damaged.is_empty());
    assert_eq!(report.replica_faults.len(), 1);
    assert_eq!(report.replica_faults[0].fault.physical, at);
    d.fail_reads(first.unwrap() * PAGE, PAGE);
    let failed = inspect(&mut d, State::Degraded);
    assert_eq!(failed.report().unwrap().replica_faults.len(), 2);
    assert!(!failed.report().unwrap().damaged.is_empty());
}

#[test]
fn ambiguous_guard_stops_before_slot_reads_and_loss_is_unavailable() {
    for guard in fence_blocks(N) {
        let mut d = fresh().into_disk();
        d.corrupt(guard * PAGE, &[1]);
        let result = inspect(&mut d, State::Stopped);
        assert!(result.report().is_none() && result.status().cut.is_none());
        assert!(matches!(
            result.failure(),
            Some(Failure::Open(OpenError::Damaged(_)))
        ));
        assert!(result.read_attempts() <= 4);
        d.fail_reads(guard * PAGE, PAGE);
        assert!(inspect(&mut d, State::Stopped).read_attempts() <= 4);
    }
    let mut d = fresh().into_disk();
    d.arm_cut_after(0);
    assert_eq!(d.write(0, &[0; BLOCK]), Err(DiskError::Gone));
    let lost = inspect(&mut d, State::Unavailable);
    assert!(!lost.complete() && lost.report().is_none());
    assert_eq!(lost.read_attempts(), 1);
    assert_eq!(lost.status().coverage, Coverage::Unknown);
}

#[test]
fn loss_during_the_walk_invalidates_the_view() {
    struct LostAt(SimDisk, u64);
    impl Disk for LostAt {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
            if off == self.1 {
                Err(DiskError::Gone)
            } else {
                self.0.read(off, buf)
            }
        }
        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
            panic!("wrote during diagnosis")
        }
        fn flush(&mut self) -> Result<(), DiskError> {
            panic!("flushed during diagnosis")
        }
    }
    let mut p = fresh();
    let v = p
        .create_volume("home/test", [8; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, 2)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    p.commit(2).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let at = p.store.chunks().locate(ptr.addr, 1).unwrap()[0].unwrap();
    let result = diagnose(&mut LostAt(p.into_disk(), at * PAGE));
    assert_eq!(result.state(), State::Unavailable);
    assert_eq!(
        result.failure(),
        Some(Failure::Inspect(Error::Disk(DiskError::Gone)))
    );
    assert!(result.report().is_none() && result.status().cut.is_none());
    assert_eq!(result.denied_mutations(), 0);
}

#[test]
fn both_blind_copies_prevent_a_clean_diagnosis() {
    let mut d = fresh().into_disk();
    for copy in 0..2 {
        d.fail_reads(slot_block(N, copy, RING_SLOTS - 1) * PAGE, PAGE);
    }
    let r = inspect(&mut d, State::ReadOnly);
    assert!(!r.complete());
    assert!(r.report().is_some());
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn unsupported_history_restricts_and_verified_quarantine_degrades_an_intact_view() {
    use crate::{
        chunks::DATA_START,
        format::{
            Slot,
            ledger::{Device, Exclusion, Ledger, Reason},
        },
    };
    use alloc::vec;
    let mut p = fresh();
    p.commit(2).unwrap();
    let mut d = p.into_disk();
    // Only an older counting copy has the unknown read-only requirement.
    let at = slot_block(N, 1, 0) * PAGE;
    let mut previous = [0; BLOCK];
    d.read(at, &mut previous).unwrap();
    let mut slot = Slot::decode(&previous).unwrap();
    slot.ro_compat |= 1 << 60;
    d.write(at, &slot.encode().unwrap()).unwrap();
    d.flush().unwrap();
    let r = inspect(&mut d, State::ReadOnly);
    assert!(!r.complete() && r.report().unwrap().is_clean());
    d.write(at, &previous).unwrap();
    let device = Device {
        pool: OPTIONS.pool_uuid,
        device: OPTIONS.device_uuid,
        blocks: N,
    };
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
    for at in device.pages().unwrap() {
        d.write(at * PAGE, &ledger.encode(device, at).unwrap())
            .unwrap();
    }
    d.flush().unwrap();
    let r = inspect(&mut d, State::Degraded);
    assert!(!r.complete());
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn tolerating_a_lost_header_never_reports_healthy() {
    for at in [0, N - 1, slot_block(N, 1, 0)] {
        let mut d = fresh().into_disk();
        d.corrupt(at * PAGE, &[1]);
        let result = inspect(&mut d, State::Degraded);
        assert!(result.status().damaged_header);
        assert!(!result.complete());
    }
    let mut d = fresh().into_disk();
    d.write(slot_block(N, 1, 0) * PAGE, &[0; BLOCK]).unwrap();
    d.flush().unwrap();
    assert!(inspect(&mut d, State::Degraded).status().damaged_header);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn trusted_twin_and_inaccessible_subtree_are_distinct() {
    let mut p = fresh();
    let v = p
        .create_volume("home/test", [7; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    p.commit(2).unwrap();
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let [Some(a), Some(b)] = p.store.chunks().locate(root.addr, 1).unwrap() else {
        panic!("missing metadata twin")
    };
    let mut d = p.into_disk();
    d.corrupt(a * PAGE, &[1]);
    let first = inspect(&mut d, State::Degraded);
    assert_eq!(first.report().unwrap().replica_faults[0].pointer, root);
    d.corrupt(b * PAGE, &[1]);
    let second = inspect(&mut d, State::ReadOnly);
    assert!(!second.report().unwrap().damaged.is_empty());
}

#[test]
fn inspection_suppresses_due_service_wipes_at_open() {
    let mut p = fresh();
    let v = p
        .create_volume("service/test", [9; 16], VolumeKind::Service, OWNER, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, 2)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    p.commit(2).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let at = p.store.chunks().locate(ptr.addr, 1).unwrap()[0].unwrap();
    p.set_size(v, f, 0, 3).unwrap();
    let cut = p.commit(3).unwrap();
    for i in 1..=80 {
        p.commit(i * 10_000_000_000).unwrap();
        if !p.store.space().pending().contains_key(&(cut, ptr.addr)) {
            break;
        }
    }
    assert!(!p.store.space().pending().contains_key(&(cut, ptr.addr)));
    let mut d = p.into_disk();
    inspect(
        &mut d,
        if STAGE6 {
            State::Healthy
        } else {
            State::ReadOnly
        },
    );
    // The durable replacement bitmap still carries the release. A writable
    // opener would actually issue a wipe to this same service extent.
    d.start_attempts();
    Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert!(
        d.take_attempts()
            .contains(&Attempt::Write(at * PAGE, BLOCK))
    );
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn active_maintenance_is_never_replayed_by_diagnosis() {
    use crate::{format::history::clear_fence, sim::Step};
    let mut p = fresh();
    let v = p
        .create_volume("v", [33; 16], VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, OWNER, 2)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    let prior = p.commit(2).unwrap();
    let review = p.review_purge("v", "a").unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&prior.to_le_bytes());
    let mut d = SimDisk::from_image(p.disk_mut().image().to_vec());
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
    for step in p.disk_mut().take_trace() {
        d.replay(&step);
        if matches!(step, Step::Flush) {
            let at = fence_blocks(N)[0];
            let mut page = [0; BLOCK];
            d.read(at * PAGE, &mut page).unwrap();
            if page != clear_fence(OPTIONS.pool_uuid, at) {
                let r = inspect(&mut d, State::Stopped);
                assert!(r.read_attempts() <= 4 && r.report().is_none());
                return;
            }
        }
    }
    panic!("expected an active purge guard");
}
