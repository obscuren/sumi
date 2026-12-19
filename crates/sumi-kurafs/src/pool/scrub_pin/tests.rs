use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, ROOT_OBJ, VolId, VolumeKind,
    sim::SimDisk,
};
use alloc::vec;

type P = Pool<SimDisk>;
const GAP: u64 = 10_000_000_000;
fn fixture(service: bool, blocks: usize) -> (P, VolId, ObjId) {
    let owner = Owner {
        uid: 501,
        gid: 501,
        mode: 0o700,
    };
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: 0,
        },
    )
    .unwrap();
    let (name, kind) = if service {
        ("service/accountd", VolumeKind::Service)
    } else {
        ("v", VolumeKind::File)
    };
    let v = p.create_volume(name, [3; 16], kind, owner, 1).unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner, 1)
        .unwrap();
    p.write(v, f, 0, &vec![7; blocks * BLOCK], 1).unwrap();
    p.commit(GAP).unwrap();
    (p, v, f)
}

fn advance(p: &mut P, last: u64) {
    for k in p.last_commit() + 1..=last {
        assert_eq!(p.commit(k * GAP), Ok(k));
    }
}

#[test]
fn old_root_pin_defers_both_wipes_until_drop_or_restart() {
    let (mut p, v, f) = fixture(true, 1);
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let physical = p
        .store
        .chunks()
        .locate(ptr.addr, 1)
        .unwrap()
        .map(|at| at.unwrap() as usize * BLOCK);
    let both = |p: &mut P, byte: u8| {
        for at in physical {
            assert!(
                p.disk_mut().image()[at..at + BLOCK]
                    .iter()
                    .all(|&b| b == byte)
            );
        }
    };
    p.write(v, f, 0, &[8; BLOCK], 2).unwrap();
    advance(&mut p, 2);
    // Only the older root reaches the secret at acquisition.
    p.disk_mut().start_attempts();
    let pin = p.pin_scrub().unwrap();
    assert!(matches!(p.pin_scrub(), Err(Error::Busy)));
    assert!(p.disk_mut().take_attempts().is_empty());
    advance(&mut p, 66);
    assert!(p.kept_roots().iter().all(|r| r.commit > 1));
    p.write(v, f, 0, &[9; BLOCK], 3).unwrap();
    advance(&mut p, 67);
    assert!(pin.valid(&p));
    both(&mut p, 7);
    assert!(p.store.space().pending().contains_key(&(2, ptr.addr)));
    assert!(p.check().unwrap().is_clean());
    // Power loss drops the volatile pin. A fresh writer admits the
    // delayed list and completes its original wipe before reuse.
    let mut fresh = Pool::open(
        SimDisk::from_image(p.disk_mut().image().to_vec()),
        Mode::ReadWrite,
    )
    .unwrap();
    assert!(!pin.valid(&fresh));
    both(&mut fresh, 0);
    assert!(fresh.check().unwrap().is_clean());
    drop(pin);
    advance(&mut p, 68);
    both(&mut p, 0);
    assert!(p.check().unwrap().is_clean());
}

#[test]
fn trial_does_not_cancel_or_extend_the_writers_pin() {
    let (mut p, _, _) = fixture(true, 1);
    advance(&mut p, 6);
    let pin = p.pin_scrub().unwrap();
    {
        let mut trial = p.trial();
        assert!(!pin.valid(&trial));
        trial.store.space_mut().press();
        trial.commit(7 * GAP).unwrap();
    }
    assert!(pin.valid(&p));
    let trial = p.trial();
    assert_eq!(trial.scrub.strong_count(), 1);
    drop(pin);
    assert_eq!(trial.scrub.strong_count(), 0);
    drop(trial);
    let pin = p.pin_scrub().unwrap();
    p.store.space_mut().press();
    advance(&mut p, 7);
    assert_eq!(p.kept_roots().len(), 4);
    assert!(!pin.valid(&p));
    assert!(p.pin_scrub().is_ok());
}

#[test]
fn explicit_reconstruction_revokes_the_prior_view() {
    let (mut p, v, f) = fixture(false, 1);
    p.write(v, f, 0, &[8; BLOCK], 2).unwrap();
    assert!(matches!(p.pin_scrub(), Err(Error::Busy)));
    advance(&mut p, 2);
    let pin = p.pin_scrub().unwrap();
    p.rebuild_space().unwrap();
    assert!(!pin.valid(&p));
    assert!(matches!(p.pin_scrub(), Err(Error::Busy)));
    advance(&mut p, 3);
    assert!(p.pin_scrub().is_ok());
    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert!(matches!(ro.pin_scrub(), Err(Error::ReadOnly)));
}

#[test]
fn idle_commits_expire_even_an_abandoned_pin() {
    let (mut p, _, _) = fixture(false, 1);
    let pin = p.pin_scrub().unwrap();
    advance(&mut p, MAX_ADVANCE);
    assert!(pin.valid(&p));
    advance(&mut p, MAX_ADVANCE + 1);
    assert!(!pin.valid(&p));
    let fresh = p.pin_scrub().unwrap();
    assert!(fresh.valid(&p));
    assert!(!pin.valid(&p));
}

#[test]
fn release_over_budget_invalidates_before_reuse() {
    let (mut p, v, f) = fixture(true, 160);
    let pin = p.pin_scrub().unwrap();
    p.write(v, f, 0, &vec![8; 160 * BLOCK], 2).unwrap();
    advance(&mut p, 64);
    assert!(pin.valid(&p));
    advance(&mut p, 65);
    assert!(!pin.valid(&p));
    assert!(!p.store.space().pending().keys().any(|&(n, _)| n == 2));
    assert!(p.check().unwrap().is_clean());
}

#[test]
fn review_leaves_pin_intact_but_purge_consumes_it() {
    let (mut p, _, _) = fixture(false, 1);
    let pin = p.pin_scrub().unwrap();
    let review = p.review_purge("v", "a").unwrap();
    assert!(pin.valid(&p));
    let mut op = [37; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    p.purge_authorized(crate::purge::Authorized {
        volume: "v",
        path: "a",
        review: &review,
        actor: 501,
        op,
        now: 2 * GAP,
        request_hash: [39; 32],
    })
    .unwrap();
    assert!(!pin.valid(&p));
    assert!(p.pin_scrub().is_ok());
}
