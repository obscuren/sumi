//! Quarantine affects placement and capacity even when a retained bitmap has holes.
#![cfg(feature = "stage6-fixtures")]

use super::*;
use crate::format::ledger::{Exclusion, Ledger, Reason};
use crate::{BIG, BLOCK, MIN_POOL_BYTES};

const CB: u64 = 256;

fn retained(kind: ChunkKind) -> Chunk {
    Chunk {
        index: 1,
        kind,
        profile: kind.profile(),
        stripes: [2 * CB, if kind == ChunkKind::Data { 0 } else { 20 * CB }],
    }
}

fn reopen(chunk: Chunk, ranges: &[(u64, u64)]) -> Alloc {
    let mut map = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, CB).unwrap();
    map.set_ledger(Ledger {
        generation: 2,
        exclusions: ranges
            .iter()
            .map(|&(start, end)| Exclusion {
                start,
                blocks: end - start,
                reason: Reason::Io,
                incident: 1,
                occurrences: 2,
            })
            .collect(),
    });
    let mut a = Alloc::new(map);
    a.add_chunk(chunk).unwrap();
    a
}

#[test]
fn one_bad_block_in_a_hole_retires_the_whole_chunk_for_placement() {
    for kind in [
        ChunkKind::DataDup,
        ChunkKind::Meta,
        ChunkKind::System,
        ChunkKind::Data,
    ] {
        let old = retained(kind);
        let copies = old.used_stripes().len() as u64;
        let bad = old.used_stripes().last().unwrap() + 137;
        for purpose in [Purpose::Normal, Purpose::Freeing] {
            let mut a = reopen(old, &[(bad, bad + 1)]);
            let mut bits = [0u8; 32];
            bits[0] = 1;
            a.load_bitmap(1, &bits).unwrap();
            assert!(a.releasable(kind, CB, 1));
            assert_eq!(
                a.chunks().locate(CB, 1).unwrap(),
                [Some(2 * CB), (copies == 2).then_some(20 * CB)]
            );
            let region = a.chunks().data_region_blocks();
            assert_eq!(a.free_blocks(), region - copies * CB);
            assert_eq!(a.physical_free(), region - copies * CB);
            let f = a.free_by_kind();
            assert_eq!((f.data, f.dup, f.meta, f.system), (0, 0, 0, 0));

            assert_ne!(a.alloc(kind, 1, purpose).unwrap() / CB, 1);
            assert_eq!(a.bitmap(1), Some(bits.as_slice()));
            a.replace_bits(1, &[0; 32]).unwrap();
            assert_ne!(a.alloc(kind, 1, purpose).unwrap() / CB, 1);
            assert_eq!(a.return_empty_chunks(), [1]);

            // Only the excluded physical block stays unavailable once the mapping goes away.
            assert_eq!(a.chunks().device_free(), region - copies * CB - 1);
            assert_eq!(a.physical_free(), region - 2 * copies - 1);
            assert!(
                a.chunks()
                    .free_extents()
                    .iter()
                    .all(|&(lo, hi)| !(lo..hi).contains(&bad))
            );
            // Fill the remaining places, including those near the returned stripes.
            for _ in 0..region / CB {
                match a.new_chunk(ChunkKind::Data) {
                    Ok(index) => {
                        let start = a.chunks().get(index).unwrap().stripes[0];
                        assert!(!(start..start + CB).contains(&bad));
                    }
                    Err(Error::NoSpace) => break,
                    Err(error) => panic!("unexpected placement failure {error:?}"),
                }
            }
        }
    }
}

#[test]
fn quarantined_holes_cannot_back_a_reservation_or_big_extent() {
    let kind = ChunkKind::DataDup;
    let bad = 20 * CB + 137;
    let map = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, CB).unwrap();
    let (lo, hi) = map.data_region();
    assert_eq!(lo, CB);
    let mut a = reopen(
        retained(kind),
        &[(6 * CB, 20 * CB), (bad, bad + 1), (21 * CB, hi)],
    );
    for (index, kind, stripes) in [
        (2, ChunkKind::System, [CB, 3 * CB]),
        (3, ChunkKind::Meta, [4 * CB, 5 * CB]),
    ] {
        a.add_chunk(Chunk {
            index,
            kind,
            profile: kind.profile(),
            stripes,
        })
        .unwrap();
    }
    assert_eq!(a.chunks().device_free(), 0);
    assert_eq!(a.free_blocks(), 2 * CB);
    assert_eq!(a.physical_free(), 4 * CB);
    assert!(!a.big_fits_for(kind, BIG));
    let before = a.reserved();
    let need = Need {
        dup: 1,
        ..Need::default()
    };
    assert_eq!(a.reserve(need, Purpose::Freeing), Err(Error::NoSpace));
    assert_eq!(a.reserved(), before);
    assert_eq!(a.alloc(kind, 1, Purpose::Freeing), Err(Error::NoSpace));
    assert_eq!(a.bitmap(1).unwrap(), &[0; 32]);
}

#[test]
fn exclusions_crossing_stripe_edges_reduce_device_space_only_once() {
    let mut a = reopen(
        retained(ChunkKind::DataDup),
        &[
            (2 * CB - 5, 2 * CB + 5),
            (21 * CB - 11, 21 * CB + 6),
            (24 * CB, 24 * CB + 7),
        ],
    );
    let (lo, hi) = a.chunks().data_region();
    assert_eq!(
        a.chunks().free_extents(),
        [
            (lo, 2 * CB - 5),
            (3 * CB, 20 * CB),
            (21 * CB + 6, 24 * CB),
            (24 * CB + 7, hi),
        ]
    );
    let usable = hi - lo - 2 * CB - (5 + 6 + 7);
    assert_eq!(a.free_blocks(), usable);
    assert_eq!(a.physical_free(), usable);
    assert!(a.big_fits_for(ChunkKind::DataDup, BIG));
    a.reserve(
        Need {
            dup: u64::from(BIG),
            ..Need::default()
        },
        Purpose::Normal,
    )
    .unwrap();
    assert_ne!(
        a.alloc(ChunkKind::DataDup, BIG, Purpose::Normal).unwrap() / CB,
        1
    );
}

#[test]
fn existing_meta_space_cannot_replace_the_last_system_chunk() {
    for spare in 0..=2 {
        let map = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, CB).unwrap();
        let (_, end) = map.data_region();
        let mut a = reopen(
            retained(ChunkKind::System),
            &[(4 * CB, 20 * CB + 1), (21 * CB + spare * CB, end)],
        );
        a.add_chunk(Chunk {
            index: 2,
            kind: ChunkKind::Meta,
            profile: ChunkKind::Meta.profile(),
            stripes: [CB, 3 * CB],
        })
        .unwrap();
        assert_eq!(a.free_by_kind().system, 0);
        assert_eq!(a.free_by_kind().meta, CB);
        let need = Need {
            meta: 1,
            ..Need::default()
        };
        if spare < 2 {
            assert_eq!(a.reserve(need, Purpose::Freeing), Err(Error::NoSpace));
        } else {
            a.reserve(need, Purpose::Freeing).unwrap();
            assert_ne!(
                a.alloc(ChunkKind::System, 1, Purpose::Freeing).unwrap() / CB,
                1
            );
        }
    }
}

#[test]
fn the_only_ordinary_meta_chunk_survives_an_emergency_claim() {
    for kind in [ChunkKind::Data, ChunkKind::DataDup] {
        let mut a = reopen(retained(ChunkKind::Meta), &[(4 * CB, 4 * CB + 1)]);
        a.new_chunk(ChunkKind::System).unwrap();
        let free = a.free_blocks();
        let raw = a.raw_physical_free();
        a.begin_emergency(kind).unwrap();
        let data = a.alloc(kind, BIG, Purpose::Freeing).unwrap();
        let meta = a.alloc(ChunkKind::Meta, 1, Purpose::Freeing).unwrap();
        a.end_emergency();
        assert!(a.chunks().claimed(data / CB));
        assert!(a.chunks().claimed(meta / CB));
        assert!(a.return_empty_chunks().is_empty());
        assert_eq!(a.free_blocks(), free);
        assert_eq!(a.raw_physical_free(), raw);
        let mut next = a.clone();
        next.begin_emergency(kind).unwrap();
        let second = next.alloc(kind, BIG, Purpose::Freeing).unwrap();
        assert_eq!(second, data + u64::from(BIG));
        assert_eq!(
            next.alloc(ChunkKind::Meta, 1, Purpose::Freeing),
            Ok(meta + 1)
        );
        next.end_emergency();
        assert_eq!(next.free_blocks(), free);
        let other = if kind == ChunkKind::Data {
            ChunkKind::DataDup
        } else {
            ChunkKind::Data
        };
        assert_eq!(a.begin_emergency(other), Err(Error::NoSpace));
        assert!(!a.using_emergency());
    }
}

#[test]
fn emergency_publication_cannot_spend_the_next_system_reserve() {
    // The remaining two places can fund a metadata pair for freeing
    // calls. A SYSTEM successor would take both and strand the margin.
    let mut a = reopen(
        retained(ChunkKind::Meta),
        &[(5 * CB, 12 * CB), (13 * CB, 20 * CB), (21 * CB, 27 * CB)],
    );
    a.add_chunk(Chunk {
        index: 2,
        kind: ChunkKind::System,
        profile: PROFILE_DUP,
        stripes: [CB, 12 * CB],
    })
    .unwrap();
    let mut bits = [0; 32];
    bits[..((CB - COMMIT_RESERVE) / 8) as usize].fill(0xff);
    a.load_bitmap(1, &bits).unwrap();
    a.load_bitmap(2, &bits).unwrap();
    assert_eq!(a.map.free_extents(), [(3 * CB, 5 * CB)]);
    assert_eq!(a.free_by_kind().system, COMMIT_RESERVE);
    assert!(a.left(HELD, None).unwrap().meta >= a.meta_margin());
    a.begin_emergency(ChunkKind::DataDup).unwrap();
    a.reserve(
        Need {
            dup: 1,
            ..Default::default()
        },
        Purpose::Freeing,
    )
    .unwrap();
    let mut enough = a.clone();
    assert_eq!(
        a.alloc(ChunkKind::System, 1, Purpose::Freeing),
        Err(Error::NoSpace)
    );
    assert_eq!(a.free_by_kind().system, COMMIT_RESERVE);
    a.end_emergency();
    assert!(a.left(HELD, None).unwrap().meta >= a.meta_margin());
    // An extra SYSTEM hole is sufficient, with the full margin intact.
    bits[0] &= !1;
    enough.load_bitmap(2, &bits).unwrap();
    enough
        .alloc(ChunkKind::System, 1, Purpose::Freeing)
        .unwrap();
    enough.end_emergency();
    assert_eq!(enough.free_by_kind().system, COMMIT_RESERVE);
    assert!(enough.left(HELD, None).unwrap().meta >= enough.meta_margin());
}
