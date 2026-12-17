//! A foreground read can report a damaged replica without repairing it.
//! These tests stop at the queue boundary, before any worker runs.
#![cfg(feature = "stage6-fixtures")]

use super::pool::{S, copies, opts};
use super::volume::ROOT;
use crate::{
    BIG, BLOCK, DamageKind, FileRange, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, Pool, ROOT_OBJ,
    ReplicaFault, ReplicaFinding, SnapshotKind, SnapshotRequest, VolId, VolumeKind,
    format::BlockPtr,
    health::Cut,
    pool::written_root,
    sim::{Attempt, SimDisk},
};
use std::vec;

type P = Pool<SimDisk>;
const PAGE: u64 = BLOCK as u64;
const WINDOW: usize = BIG as usize * BLOCK;
const OFFSET: u64 = WINDOW as u64;
const UUID: [u8; 16] = [3; 16];
const OWNER: Owner = Owner {
    uid: 501,
    gid: 20,
    mode: 0o600,
};

fn fixture() -> (P, VolId, ObjId, BlockPtr) {
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap();
    let v = p
        .create_volume("home", UUID, VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, S)
        .unwrap();
    // Select DUP on a snapshot-capable volume before writing any file data.
    let vol = p.vol_mut(v).unwrap();
    vol.room.copies = 2;
    vol.room.policy_generation += 1;
    vol.dirty = true;
    p.commit(S).unwrap();
    p.write(v, f, OFFSET, &vec![7; WINDOW], 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let ptr = p.file_reference(v, f, OFFSET).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, BIG);
    assert_eq!(copies(&p, &ptr).len(), 2);
    assert_eq!(p.repair_status().pending, 0);
    (p, v, f, ptr)
}

fn damage_first(p: &mut P, ptr: &BlockPtr) -> u64 {
    let at = copies(p, ptr)[0];
    p.disk_mut()
        .corrupt(at * PAGE + u64::from(ptr.blocks) * PAGE - 1, &[1]);
    at
}

fn read_verified(p: &mut P, v: VolId, f: ObjId) {
    let mut partial = [0; 8];
    assert_eq!(
        p.read(v, f, OFFSET + WINDOW as u64 - 8, &mut partial),
        Ok(8)
    );
    assert_eq!(partial, [7; 8]);
}

fn reads_only(p: &mut P) {
    let operations = p.disk_mut().take_attempts();
    assert!(!operations.is_empty());
    assert!(operations.iter().all(|op| matches!(op, Attempt::Read(..))));
}

#[test]
fn fallback_returns_verified_bytes_and_coalesces_the_whole_damaged_extent() {
    let (mut p, v, f, ptr) = fixture();
    let stat = p.stat(v, f).unwrap();
    let physical = damage_first(&mut p, &ptr);
    let locations = copies(&p, &ptr);
    p.disk_mut().start_attempts();
    for _ in 0..2 {
        read_verified(&mut p, v, f);
        assert_eq!(p.repair_status().pending, 1);
    }
    let attempts = p.disk_mut().take_attempts();
    assert!(attempts.iter().all(|op| matches!(op, Attempt::Read(..))));
    for at in locations {
        assert_eq!(
            attempts
                .iter()
                .filter(|op| **op == Attempt::Read(at * PAGE, WINDOW))
                .count(),
            2
        );
    }
    let request = p.store.repairs.pop().unwrap();
    assert!(p.store.repairs.pop().is_none());
    assert_eq!(
        request.cut,
        Cut {
            pool: opts(0).pool_uuid,
            device: opts(0).device_uuid,
            commit: p.last_commit(),
            chunk_root: written_root(&p.chunk_tree).unwrap(),
            pool_root: written_root(&p.pool_tree).unwrap(),
        }
    );
    assert_eq!(
        request.finding,
        ReplicaFinding {
            commit: p.last_commit(),
            pointer: ptr,
            fault: ReplicaFault {
                replica: 0,
                physical,
                what: DamageKind::Checksum
            },
            file: Some(FileRange {
                volume: UUID,
                object: f,
                owner: OWNER.uid,
                data_generation: stat.data_gen,
                offset: OFFSET,
                length: stat.size,
                snapshot: None,
            }),
        }
    );
}

#[test]
fn both_failed_replicas_remain_distinct_when_no_bytes_can_be_returned() {
    let (mut p, v, f, ptr) = fixture();
    let at = copies(&p, &ptr);
    damage_first(&mut p, &ptr);
    p.disk_mut().fail_reads(at[1] * PAGE, PAGE);
    p.disk_mut().start_attempts();
    assert!(p.read(v, f, OFFSET, &mut [0; 1]).is_err());
    reads_only(&mut p);
    assert_eq!(p.repair_status().pending, 2);
    for (i, what) in [DamageKind::Checksum, DamageKind::Unreadable]
        .into_iter()
        .enumerate()
    {
        let finding = p.store.repairs.pop().unwrap().finding;
        assert_eq!(finding.pointer, ptr);
        assert_eq!(finding.file.unwrap().object, f);
        assert_eq!(
            finding.fault,
            ReplicaFault {
                replica: i as u8,
                physical: at[i],
                what
            }
        );
    }
}

#[test]
fn saved_read_queues_the_snapshot_generation_after_live_replacement() {
    let (mut p, v, f, ptr) = fixture();
    let saved = p
        .create_snapshot_set(
            SnapshotRequest {
                members: &[v],
                principal: 501,
                set: [10; 16],
                kind: SnapshotKind::Manual,
                utc_ns: Some(3 * S),
                bucket: 0,
                label: b"",
            },
            3 * S,
            || Ok([110; 16]),
        )
        .unwrap()
        .members[0];
    let reader = p.open_snapshot(saved).unwrap();
    let stat = p.snapshot_stat(&reader, f).unwrap();
    p.write(v, f, OFFSET, &vec![9; WINDOW], 4 * S).unwrap();
    p.commit(4 * S).unwrap();
    assert_ne!(p.stat(v, f).unwrap().data_gen, stat.data_gen);
    damage_first(&mut p, &ptr);
    p.disk_mut().start_attempts();
    let mut first = [0; 1];
    assert_eq!(p.snapshot_read(&reader, f, OFFSET, &mut first), Ok(1));
    assert_eq!(first, [7]);
    reads_only(&mut p);
    let finding = p.store.repairs.pop().unwrap().finding;
    assert_eq!(finding.pointer, ptr);
    assert_eq!(
        finding.file,
        Some(FileRange {
            volume: UUID,
            object: f,
            owner: stat.uid,
            data_generation: stat.data_gen,
            offset: OFFSET,
            length: stat.size,
            snapshot: Some(saved.number),
        })
    );
}

#[test]
fn neither_diagnosis_nor_read_only_fallback_requests_a_repair() {
    let (mut p, v, f, ptr) = fixture();
    damage_first(&mut p, &ptr);
    p.disk_mut().start_attempts();
    assert_eq!(p.check().unwrap().replica_faults[0].pointer, ptr);
    assert_eq!(p.repair_status().pending, 0);
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    read_verified(&mut p, v, f);
    assert_eq!(p.check().unwrap().replica_faults[0].pointer, ptr);
    assert_eq!(p.repair_status().pending, 0);
    reads_only(&mut p);
}

#[test]
fn speculative_reads_stay_isolated_and_diagnosis_preserves_queued_work() {
    let (mut p, v, f, ptr) = fixture();
    damage_first(&mut p, &ptr);
    p.disk_mut().start_attempts();
    {
        let mut trial = p.trial();
        let mut first = [0; 1];
        assert_eq!(trial.read(v, f, OFFSET, &mut first), Ok(1));
        assert_eq!(first, [7]);
        assert_eq!(trial.repair_status().pending, 0);
    }
    assert_eq!(p.repair_status(), crate::RepairStatus::default());
    read_verified(&mut p, v, f);
    let status = p.repair_status();
    assert_eq!(status.pending, 1);
    assert!(!status.needs_rescan);
    assert_eq!(p.check().unwrap().replica_faults[0].pointer, ptr);
    assert_eq!(p.repair_status(), status);
    assert_eq!(p.store.repairs.pop().unwrap().finding.pointer, ptr);
    reads_only(&mut p);
}

#[test]
fn publication_and_restart_forget_stale_requests_but_require_rescan() {
    let (mut p, v, f, ptr) = fixture();
    damage_first(&mut p, &ptr);
    read_verified(&mut p, v, f);
    assert_eq!(p.repair_status().pending, 1);
    // Even an idle commit moves the cut while the exact pointer survives.
    p.commit(3 * S).unwrap();
    assert_eq!(p.repair_status().pending, 0);
    assert!(p.repair_status().needs_rescan);
    read_verified(&mut p, v, f);
    assert_eq!(p.repair_status().pending, 1);
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.repair_status().pending, 0);
    assert!(p.repair_status().needs_rescan);
    read_verified(&mut p, v, f);
    assert_eq!(p.repair_status().pending, 1);
}

#[test]
fn metadata_fallback_keeps_the_parent_pointer_without_guessing_a_file() {
    let (mut p, v, _, _) = fixture();
    let ptr = p.vol(v).unwrap().disk_root.unwrap();
    let physical = damage_first(&mut p, &ptr);
    p.disk_mut().start_attempts();
    let bytes = p.store.read(&ptr).unwrap();
    assert_eq!(blake3::hash(&bytes).as_bytes(), &ptr.checksum);
    reads_only(&mut p);
    assert_eq!(p.repair_status().pending, 1);
    let request = p.store.repairs.pop().unwrap();
    assert_eq!(
        request.finding,
        ReplicaFinding {
            commit: p.last_commit(),
            pointer: ptr,
            fault: ReplicaFault {
                replica: 0,
                physical,
                what: DamageKind::Checksum
            },
            file: None,
        }
    );
}
