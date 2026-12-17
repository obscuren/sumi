//! The data profiles share physical space but never logical reservations.
use super::*;
use crate::{BIG, BLOCK, MIN_POOL_BYTES};

const CB: u64 = 256;

fn fresh() -> Alloc {
    let mut a = Alloc::new(ChunkMap::new(MIN_POOL_BYTES / BLOCK as u64, CB).unwrap());
    a.new_chunk(ChunkKind::System).unwrap();
    a.new_chunk(ChunkKind::Meta).unwrap();
    a
}

fn data(single: u64, dup: u64) -> Need {
    Need {
        meta: 0,
        data: single,
        dup,
    }
}

#[test]
fn profiles_compete_for_whole_places_and_preserve_meta() {
    // 26 free places, two kept for META. After 23 SINGLE chunks,
    // a final SINGLE fits but a DUP would need two more places.
    let mut a = fresh();
    a.reserve(data(23 * CB, 0), Purpose::Freeing).unwrap();
    let before = a.reserved();
    assert_eq!(a.reserve(data(0, 1), Purpose::Freeing), Err(Error::NoSpace));
    assert_eq!(a.reserved(), before);
    a.reserve(data(CB, 0), Purpose::Freeing).unwrap();
    a.reset_reserved();

    for order in [
        [data(2 * CB, 0), data(0, 11 * CB)],
        [data(0, 11 * CB), data(2 * CB, 0)],
    ] {
        for need in order {
            a.reserve(need, Purpose::Freeing).unwrap();
        }
        let before = a.reserved();
        for need in [data(1, 0), data(0, 1), data(0, u64::MAX)] {
            assert_eq!(a.reserve(need, Purpose::Freeing), Err(Error::NoSpace));
            assert_eq!(a.reserved(), before);
        }
        a.reserve(
            Need {
                meta: 2 * CB - COMMIT_RESERVE,
                ..Need::default()
            },
            Purpose::Freeing,
        )
        .unwrap();
        assert_eq!(a.room().0, Some(Need::default()));
        a.reset_reserved();
    }
}

#[test]
fn batch_draw_undo_release_and_pressure_follow_the_actual_profile() {
    let mut a = fresh();
    a.reserve(data(1, 1), Purpose::Freeing).unwrap();
    a.start_batch();
    let addr = a.alloc(ChunkKind::DataDup, 1, Purpose::Freeing).unwrap();
    assert!(a.releasable(ChunkKind::Data, addr, 1));
    assert!(!a.releasable(ChunkKind::Meta, addr, 1));
    let before = a.free_blocks();
    assert_eq!(
        a.alloc(ChunkKind::DataDup, 1, Purpose::Freeing),
        Err(Error::NoSpace)
    );
    assert_eq!(a.free_blocks(), before);
    let single = a.alloc(ChunkKind::Data, 1, Purpose::Freeing).unwrap();
    a.undo_alloc(addr, 1);
    let replacement = a.alloc(ChunkKind::DataDup, 1, Purpose::Freeing).unwrap();
    a.reset_reserved();
    assert_eq!(a.overruns(), 0);
    a.release(single, 1, 1).unwrap();
    assert_eq!(a.pending_physical(), 1);
    assert_eq!(
        a.reserve(data(0, 12 * CB), Purpose::Freeing),
        Err(Error::NoSpace)
    );
    assert!(!a.take_pressure(), "pending SINGLE cannot satisfy DUP");
    a.release_wipe(replacement, 1, 1).unwrap();
    assert_eq!(a.pending_by_kind(), data(1, 1));
    assert_eq!(a.pending_physical(), 3);
    assert_eq!(
        a.reserve(data(0, 12 * CB), Purpose::Freeing),
        Err(Error::NoSpace)
    );
    assert!(a.take_pressure());
    a.make_free(replacement, 1).unwrap();
    a.make_free(single, 1).unwrap();
    assert_eq!(a.return_empty_chunks().len(), 2);
    assert_eq!(a.pending_physical(), 0);
}

#[test]
fn dup_margin_and_delegation_charge_two_physical_blocks() {
    let mut a = fresh();
    a.protect(3);
    let hold = (a.system_blocks() + 3).div_ceil(2);
    let full = a.room().0.unwrap().dup;
    let limit = full - a.margin() - hold;
    a.reserve(data(0, limit), Purpose::Normal).unwrap();
    assert!(!a.fits_normal(data(0, 1)));
    assert_eq!(
        a.reserve_for(data(0, hold + 1), Purpose::Normal, 3, true),
        Err(Error::NoSpace)
    );
    a.reserve_for(data(0, hold), Purpose::Normal, 3, true)
        .unwrap();
    assert!(!a.fits_normal(data(0, 1)));
    assert_eq!(a.reserve(data(0, 1), Purpose::Normal), Err(Error::NoSpace));
}

#[test]
fn big_dup_needs_a_disjoint_pair_or_an_existing_dup_run() {
    let mut a = fresh();
    for _ in 0..23 {
        a.new_chunk(ChunkKind::Data).unwrap();
    }
    assert!(a.big_fits_for(ChunkKind::Data, BIG));
    assert!(!a.big_fits_for(ChunkKind::DataDup, BIG));
    let mut b = fresh();
    b.new_chunk(ChunkKind::DataDup).unwrap();
    for _ in 0..22 {
        b.new_chunk(ChunkKind::Data).unwrap();
    }
    assert!(b.big_fits_for(ChunkKind::DataDup, BIG));
}

#[test]
fn single_fragmentation_must_not_consume_protected_dup_places() {
    let mut a = fresh();
    for _ in 0..20 {
        let c = a.new_chunk(ChunkKind::Data).unwrap();
        a.load_bitmap(c, &[0x55; 32]).unwrap();
    }
    // Six places remain including the last two kept for META. Two new
    // DUP chunks can accommodate the system reserve and the margin. A
    // new SINGLE chunk would eliminate one of those placements.
    a.protect(0);
    a.reserve(data(u64::from(BIG), 0), Purpose::Normal).unwrap();
    assert!(!a.big_fits_for(ChunkKind::Data, BIG));
    assert_eq!(
        a.reserve(data(20 * CB / 2, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    for _ in 0..BIG {
        a.alloc(ChunkKind::Data, 1, Purpose::Freeing).unwrap();
    }
    a.reset_reserved();
    assert!(a.can_protect(0, 0, Need::default()));
}
