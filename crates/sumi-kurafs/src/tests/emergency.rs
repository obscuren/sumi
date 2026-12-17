//! Measure physical placement separately from logical free space.
use super::*;
use crate::{
    MIN_POOL_BYTES,
    allocator::{Alloc, Need, Purpose},
};

const N: u64 = MIN_POOL_BYTES / BLOCK as u64;
const CB: u64 = CHUNK_MIN;

#[test]
fn emergency_geometry_keeps_the_tail_out_of_every_class() {
    let raw = ChunkMap::new(N, CB).unwrap();
    let mut m = ChunkMap::for_pool(N, CB).unwrap();
    if !STAGE6 {
        assert_eq!(m, raw);
        return;
    }
    let end = N - DATA_TAIL - 4 * CB;
    assert_eq!(m.pool_blocks(), N);
    assert_eq!(m.gross_region_blocks(), raw.data_region_blocks());
    assert_eq!(m.data_region(), (DATA_START, end));
    assert_eq!(m.free_extents(), [(DATA_START, end)]);
    assert_eq!(m.device_free(), raw.device_free() - 4 * CB);
    for kind in [
        ChunkKind::Data,
        ChunkKind::DataDup,
        ChunkKind::Meta,
        ChunkKind::System,
    ] {
        let mut c = m.place(kind).unwrap();
        let copy = c.used_stripes().len() - 1;
        c.stripes[copy] = end - CB + 1;
        let before = m.clone();
        assert_eq!(m.insert(c), Err(DamageKind::Decode));
        assert_eq!(m, before);
        c.stripes[copy] -= 1;
        m.insert(c).unwrap();
        m.remove(c.index).unwrap();
        assert_eq!(m, before);
    }
    for n in [DATA_START + DATA_TAIL + 1, DATA_START + DATA_TAIL + 4 * CB] {
        assert_eq!(ChunkMap::for_pool(n, CB), Err(Error::Invalid));
    }
}

#[test]
fn delegated_and_freeing_calls_cannot_claim_emergency_space() {
    let mut a = Alloc::new(ChunkMap::for_pool(N, CB).unwrap());
    let places = if STAGE6 { 26 } else { 30 };
    assert_eq!(a.free_blocks(), places * CB);
    a.protect(CB);
    assert_eq!(a.margin(), 230);
    assert_eq!(a.system_blocks(), (30 * CB).div_ceil(50));
    for _ in 0..places / 2 {
        let c = a.new_chunk(ChunkKind::Meta).unwrap();
        a.load_bitmap(c, &[0xff; 32]).unwrap();
    }
    assert_eq!(a.free_blocks(), 0);
    let need = Need {
        meta: 1,
        ..Need::default()
    };
    let before = a.reserved();
    for purpose in [Purpose::Normal, Purpose::Freeing] {
        assert_eq!(a.reserve_for(need, purpose, CB, true), Err(Error::NoSpace));
        assert_eq!(a.reserved(), before);
        assert_eq!(a.alloc(ChunkKind::Meta, 1, purpose), Err(Error::NoSpace));
    }
    for kind in [ChunkKind::System, ChunkKind::Meta, ChunkKind::Data] {
        assert_eq!(a.new_chunk(kind), Err(Error::NoSpace));
    }
    if STAGE6 {
        assert_eq!(a.new_chunk(ChunkKind::DataDup), Err(Error::NoSpace));
    }
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn one_big_replacement_needs_four_fresh_stripes() {
    use crate::{BIG, allocator::COMMIT_RESERVE};

    // Measure the allocator on the raw minimum-pool geometry. No recovery
    // operation can yet borrow the excluded space of a formatted pool.
    for fragmented in [false, true] {
        let mut a = Alloc::new(ChunkMap::new(N, CB).unwrap());
        a.new_chunk(ChunkKind::System).unwrap();
        if fragmented {
            // Alternating holes leave 128 logical DUP blocks but no BIG run.
            let data = a.new_chunk(ChunkKind::DataDup).unwrap();
            a.load_bitmap(data, &[0x55; 32]).unwrap();
            let meta = a.new_chunk(ChunkKind::Meta).unwrap();
            a.load_bitmap(meta, &[0xff; 32]).unwrap();
            while a.chunks().device_free() > 4 * CB {
                let c = a.new_chunk(ChunkKind::Data).unwrap();
                a.load_bitmap(c, &[0xff; 32]).unwrap();
            }
            let mut short = a.clone();
            short.new_chunk(ChunkKind::Data).unwrap();
            assert!(!short.big_fits_for(ChunkKind::DataDup, BIG));
            assert_eq!(short.chunks().device_free(), 3 * CB);
        }
        let before = a.chunks().device_free();
        assert!(a.big_fits_for(ChunkKind::DataDup, BIG));
        let data = a.alloc(ChunkKind::DataDup, BIG, Purpose::Normal).unwrap();
        // The metadata pair can take the entire call and commit budget.
        let budget = Need::call(u64::from(BIG), 1).meta + COMMIT_RESERVE;
        let meta = a.alloc(ChunkKind::Meta, 1, Purpose::Normal).unwrap();
        for _ in 1..budget {
            let at = a.alloc(ChunkKind::Meta, 1, Purpose::Normal).unwrap();
            assert_eq!(at / CB, meta / CB);
        }
        let map = a.chunks();
        let cost = before - map.device_free();
        assert_eq!(cost, 1_024);
        assert_eq!(cost, crate::format::emergency_blocks(CB).unwrap());
        let mut stripes = [0; 4];
        stripes[..2].copy_from_slice(map.get(data / CB).unwrap().used_stripes());
        stripes[2..].copy_from_slice(map.get(meta / CB).unwrap().used_stripes());
        stripes.sort_unstable();
        assert!(stripes.windows(2).all(|s| s[0] + CB <= s[1]));
        if fragmented {
            assert_eq!(map.device_free(), 0);
        }
    }
}
