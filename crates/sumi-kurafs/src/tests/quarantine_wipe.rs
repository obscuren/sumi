//! An excluded copy is still an outstanding service wipe, even after history expires.
use super::*;
use crate::{
    BIG, ObjKind, Owner, ROOT_OBJ, VolumeKind,
    format::ledger::{Exclusion, Reason},
    sim::{Attempt, SimDisk},
};
use alloc::vec;

const PAGE: u64 = BLOCK as u64;
const LEN: usize = BIG as usize * BLOCK;
const DEVICE: Device = Device {
    pool: [11; 16],
    device: [22; 16],
    blocks: MIN_POOL_BYTES / PAGE,
};

fn retired() -> (Pool<SimDisk>, u64, BlockPtr) {
    let owner = Owner {
        uid: 7,
        gid: 7,
        mode: 0o700,
    };
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: DEVICE.pool,
            device_uuid: DEVICE.device,
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let v = p
        .create_volume("service", [33; 16], VolumeKind::Service, owner, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, owner, 2)
        .unwrap();
    p.write(v, f, 0, &vec![0x47; LEN], 2).unwrap();
    p.commit(2).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, BIG);
    p.set_size(v, f, 0, 3).unwrap();
    let cut = p.commit(3).unwrap();
    assert_pending(&p, cut, ptr);
    (p, cut, ptr)
}

fn assert_pending(p: &Pool<SimDisk>, cut: u64, ptr: BlockPtr) {
    let space = p.store.space();
    assert_eq!(space.pending().get(&(cut, ptr.addr)), Some(&ptr.blocks));
    assert!(space.wipes(ptr.addr));
    let cb = p.store.chunks().chunk_blocks();
    let bits = space.bitmap(ptr.addr / cb).unwrap();
    for off in 0..u64::from(ptr.blocks) {
        let bit = ptr.addr % cb + off;
        assert_ne!(bits[(bit / 8) as usize] & (1 << (bit % 8)), 0);
    }
}

fn blocked_wipe() -> (SimDisk, u64, BlockPtr, [u64; 2]) {
    let (mut p, cut, ptr) = retired();
    let stripes = p
        .store
        .chunks()
        .locate(ptr.addr, BIG)
        .unwrap()
        .map(Option::unwrap);
    let failed = Event::WipeFailed { addr: ptr.addr };
    // Advance the actual keep until the wipe comes due, refusing the first
    // write so both old copies are still observable when the pool reopens.
    p.disk_mut().fail_writes(stripes[0] * PAGE, LEN as u64);
    let mut due = false;
    for tick in 1..=80 {
        p.commit(tick * 10_000_000_000).unwrap();
        if p.take_events().contains(&failed) {
            due = true;
            break;
        }
    }
    assert!(due);
    assert_pending(&p, cut, ptr);
    let mut disk = p.into_disk();
    disk.heal_writes();
    let ledger = Ledger {
        generation: 2,
        exclusions: vec![Exclusion {
            start: stripes[1] + u64::from(BIG) - 1,
            blocks: 1,
            incident: 3,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    for at in DEVICE.pages().unwrap() {
        disk.write(at * PAGE, &ledger.encode(DEVICE, at).unwrap())
            .unwrap();
        disk.flush().unwrap();
    }

    (disk, cut, ptr, stripes)
}

#[test]
fn excluded_tail_of_second_stripe_prevents_either_wipe_and_keeps_the_whole_extent_pending() {
    let (mut disk, cut, ptr, stripes) = blocked_wipe();
    let failed = Event::WipeFailed { addr: ptr.addr };
    for mode in [Mode::ReadOnly, Mode::ReadWrite, Mode::ReadOnly] {
        disk.start_attempts();
        let mut p = Pool::open(disk, mode).unwrap();
        assert_pending(&p, cut, ptr);
        if mode == Mode::ReadWrite {
            assert!(p.take_events().contains(&failed));
            // The blocked wipe is the only pending data. A refused data
            // reservation cannot reclaim it by throwing away older roots.
            let keep = p.kept_roots();
            assert!(keep.len() >= 6);
            let need = crate::allocator::Need {
                dup: DEVICE.blocks,
                ..Default::default()
            };
            assert_eq!(
                p.store
                    .space_mut()
                    .reserve(need, crate::allocator::Purpose::Normal),
                Err(Error::NoSpace)
            );
            assert!(!p.store.space().pressure().data);
            // Force publication of the reduced pending lists and a retry.
            p.test_put(
                Key {
                    obj: 1,
                    ty: TY_TEST,
                    off: 0,
                },
                &[1],
            )
            .unwrap();
            p.commit(900_000_000_000).unwrap();
            assert!(
                keep.iter()
                    .rev()
                    .take(6)
                    .all(|root| p.kept_roots().iter().any(|r| r.commit == root.commit))
            );
            assert!(!p.take_events().contains(&failed));
            assert_pending(&p, cut, ptr);
        }
        disk = p.into_disk();
        let ops = disk.take_attempts();
        assert!(!ops.is_empty());
        for attempt in ops {
            if mode == Mode::ReadOnly {
                assert!(matches!(attempt, Attempt::Read(..)));
            }
            if let Attempt::Write(off, len) = attempt {
                for start in stripes.map(|at| at * PAGE) {
                    assert!(off + len as u64 <= start || off >= start + LEN as u64);
                }
            }
        }
        for start in stripes.map(|at| at as usize * BLOCK) {
            assert_eq!(
                blake3::hash(&disk.image()[start..start + LEN]).as_bytes(),
                &ptr.checksum
            );
        }
    }
}

#[test]
fn unknown_flag_on_a_pending_service_wipe_refuses_open_before_any_write() {
    let (mut p, cut, ptr) = retired();
    // Keep parent checksums valid so failure depends on pending entry validation.
    let key = pending_key(cut, 0);
    let raw = p.test_read(&key).unwrap().unwrap();
    let mut list = decode_pending(&raw).unwrap();
    let item = list.iter_mut().find(|e| e.0 == ptr.addr).unwrap();
    assert_eq!(item.2, PENDING_WIPE);
    item.2 |= 0x8000;
    p.pool_tree
        .insert(&mut p.cache, &mut p.store, key, &encode_pending(&list))
        .unwrap();
    p.commit(4).unwrap();
    let mut disk = p.into_disk();
    disk.start_attempts();
    assert!(matches!(
        Pool::open(&mut disk, Mode::ReadWrite),
        Err(OpenError::Damaged(Damage {
            what: DamageKind::Decode,
            ..
        }))
    ));
    let ops = disk.take_attempts();
    assert!(!ops.is_empty());
    assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
}

#[test]
fn idle_history_ticks_report_a_blocked_wipe_once_and_keep_the_hold() {
    let (disk, cut, ptr, _) = blocked_wipe();
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let start = p.last_commit();
    let now = 1_800_000_000_000_000_000;
    let mut timer = crate::Cadence::default();
    for tick in 0..4 {
        let mono = tick * 60_000_000_000;
        p.record_pending_diagnostics(now + mono).unwrap();
        assert_eq!(
            p.schedule(&mut timer, Some(now + mono), mono, || Err(Error::Invalid)),
            Ok(None)
        );
        assert_eq!(p.last_commit(), start + 1);
        assert_eq!(p.dropped_diagnostics(), 0);
        assert_eq!(
            p.events_since(0)
                .filter(|a| a.reason == crate::Reason::Damage)
                .count(),
            1
        );
        assert_pending(&p, cut, ptr);
    }
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_pending(&p, cut, ptr);
    assert_eq!(
        p.events_since(0)
            .filter(|a| a.reason == crate::Reason::Damage)
            .count(),
        1
    );
    // There may be many foreground commits before the next timer tick.
    // The fresh mount queues a single warning for the still-pending hold.
    for i in 1..=10 {
        p.commit(now + 600_000_000_000 + i).unwrap();
    }
    assert_pending(&p, cut, ptr);
    assert_eq!(p.take_events(), [Event::WipeFailed { addr: ptr.addr }]);
}

#[test]
fn declined_diagnostic_does_not_consume_the_blocked_wipe_warning() {
    let (disk, cut, ptr, _) = blocked_wipe();
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let start = p.last_commit();
    let mut timer = crate::Cadence::default();
    for now in 1..=3 {
        // Keep ordinary reservations blocked across calendar transitions.
        p.store.space_mut().protect(DEVICE.blocks);
        assert_eq!(p.record_pending_diagnostics(now), Ok(()));
        assert_eq!(p.last_commit(), start + u64::from(now > 1));
        assert_eq!(
            p.schedule(&mut timer, Some(now), now, || Err(Error::Invalid)),
            Ok((now == 1).then_some(crate::Reason::InvalidTime))
        );
        assert_pending(&p, cut, ptr);
    }
    p.store.space_mut().protect(0);
    p.record_pending_diagnostics(4).unwrap();
    p.record_pending_diagnostics(5).unwrap();
    assert_eq!(p.last_commit(), start + 2);
    assert_eq!(
        p.events_since(0).map(|a| a.reason).collect::<Vec<_>>(),
        [crate::Reason::InvalidTime, crate::Reason::Damage]
    );
    assert_pending(&p, cut, ptr);
}

#[test]
fn an_uncertain_diagnostic_commit_still_stops_the_writer() {
    let (disk, _, _, _) = blocked_wipe();
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    p.disk_mut().fail_flush_after(0);
    assert!(p.record_pending_diagnostics(1).is_err());
    assert!(p.is_failed());
}
