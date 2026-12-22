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

/// An allocator whose metadata chunks besides the first are wholly pending release (freed in
/// commit 1): their places hold data's room until a shortened keep frees them.
fn metadata_pending() -> Alloc {
    metadata_pending_at().0
}

/// [`metadata_pending`], with the extents pending.
fn metadata_pending_at() -> (Alloc, Vec<u64>) {
    let mut a = fresh();
    a.reserve(
        Need {
            meta: 6 * CB,
            ..Need::default()
        },
        Purpose::Freeing,
    )
    .unwrap();
    let mut held = Vec::new();
    while held.len() < (5 * CB / 32) as usize {
        held.push(a.alloc(ChunkKind::Meta, 32, Purpose::Freeing).unwrap());
    }
    a.reset_reserved();
    for &addr in &held {
        a.release(addr, 32, 1).unwrap();
    }
    (a, held)
}

/// The most SINGLE data one `Normal` reservation could take once a shortened keep has freed
/// what [`metadata_pending`] holds.
fn most_data_freed() -> u64 {
    let (mut a, held) = metadata_pending_at();
    for addr in held {
        a.make_free(addr, 32).unwrap();
    }
    a.return_empty_chunks();
    most_data(&mut a)
}

/// The most SINGLE data blocks one `Normal` reservation can take now, found by trying; the
/// trials leave nothing reserved and no pressure.
fn most_data(a: &mut Alloc) -> u64 {
    let (mut lo, mut hi) = (0, 64 * CB);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if a.reserve(data(mid, 0), Purpose::Normal).is_ok() {
            a.reset_reserved();
            lo = mid;
        } else {
            hi = mid;
        }
    }
    a.take_pressure();
    lo
}

#[test]
fn only_usable_rewind_blocks_count_toward_a_diagnosis() {
    let mut a = fresh();
    let page = |a: &mut Alloc| a.alloc(ChunkKind::Data, 1, Purpose::Freeing).unwrap();
    let due = page(&mut a);
    let held = page(&mut a);
    let recent = page(&mut a);
    let wipe = page(&mut a);
    a.release(due, 1, 1).unwrap();
    a.release(held, 1, 2).unwrap();
    a.release(recent, 1, 3).unwrap();
    a.release_wipe(wipe, 1, 2).unwrap();
    assert_eq!(a.rewind_blocks(1, 2), [(held, 1)]);
    a.hold(held / CB);
    assert!(a.rewind_blocks(1, 2).is_empty());
}

#[test]
fn an_ordinary_pool_is_pressed_by_its_own_kind_alone() {
    // R18 as before 6K-4b: a data call refused while only metadata is pending, and that needs
    // no metadata, raises no pressure on an ordinary pool, though the places it needs are
    // held by that metadata.
    let mut a = metadata_pending();
    a.settle(Some(1));
    let most = most_data(&mut a);
    assert_eq!(
        a.reserve(data(most + 1, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    assert_eq!(a.pressure(), Kinds::default());
    assert!(!a.take_pressure());
}

#[test]
fn a_pool_giving_history_for_room_presses_the_kind_holding_the_places() {
    // Metadata pending release holds the places a data call needs: on a pool that gives
    // history for room the refusal presses metadata, so the next commit shortens the keep.
    let mut a = metadata_pending();
    a.give_history_for_room();
    a.settle(Some(1));
    let most = most_data(&mut a);
    assert_eq!(
        a.reserve(data(most + 1, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    assert!(a.pressure().meta && !a.pressure().data);
    assert!(a.take_pressure());
    // With the places those chunks hold back, it would fit; a call that would not fit even
    // with every block a shortened keep frees raises nothing more than R18 does on an ordinary
    // pool (here metadata's, for the call would break metadata's floor of places).
    let freed = most_data_freed();
    assert!(freed > most + CB, "{most} {freed}");
    let mut ordinary = metadata_pending();
    ordinary.settle(Some(1));
    assert_eq!(
        ordinary.reserve(data(freed + 1, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    assert_eq!(
        a.reserve(data(freed + 1, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    assert_eq!(a.pressure(), ordinary.pressure(), "{most} {freed}");
    a.take_pressure();
    // Blocks pending in commits a shortened keep still holds (above the floor) count for
    // nothing: with the floor below commit 1, or none, the first call presses nothing either.
    for floor in [Some(0), None] {
        a.settle(floor);
        assert_eq!(
            a.reserve(data(most + 1, 0), Purpose::Normal),
            Err(Error::NoSpace)
        );
        assert!(!a.take_pressure(), "{floor:?}");
    }
}

#[test]
fn the_last_metadata_chunk_emptied_stays_as_free_blocks() {
    // return_empty_chunks keeps the last ordinary chunk of a metadata kind: what a shortened
    // keep frees counts it as free metadata blocks, not as places.
    let mut a = fresh();
    a.reserve(
        Need {
            meta: CB,
            ..Need::default()
        },
        Purpose::Freeing,
    )
    .unwrap();
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(a.alloc(ChunkKind::Meta, 32, Purpose::Freeing).unwrap());
    }
    a.reset_reserved();
    let chunks: BTreeSet<u64> = held.iter().map(|addr| addr / CB).collect();
    assert_eq!(chunks.len(), 1, "one metadata chunk");
    for &addr in &held {
        a.release(addr, 32, 1).unwrap();
    }
    let f = a.freed(1);
    assert_eq!(f.places, 0);
    assert_eq!(f.free.meta, 4 * 32);
    assert!(f.meta && !f.data);
}
