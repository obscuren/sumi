use super::*;
use crate::{
    format::STAGE6,
    space::{decode_chunk, encode_chunk},
};

#[test]
fn dup_data_has_a_revision_specific_profile() {
    // Use the physical record form to ensure that no additional on-disk
    // chunk kind is introduced for a second copy.
    let mut record = encode_chunk(&Chunk {
        index: 1,
        kind: ChunkKind::Meta,
        profile: PROFILE_DUP,
        stripes: [DATA_START, DATA_START + CHUNK_MIN],
    });
    record[0] = CHUNK_DATA;
    let decoded = decode_chunk(1, &record);
    if STAGE6 {
        assert_eq!(encode_chunk(&decoded.unwrap()), record);
    } else {
        assert_eq!(decoded, Err(DamageKind::Decode));
    }
    record[0] = 4;
    assert_eq!(decode_chunk(1, &record), Err(DamageKind::Decode));
}

#[test]
fn dup_data_reserves_both_stripes_and_one_more_meta_chunk() {
    let empty = |n| ChunkMap::new(DATA_START + n * CHUNK_MIN + DATA_TAIL, CHUNK_MIN).unwrap();
    if !STAGE6 {
        let mut m = empty(4);
        assert!(m.place(ChunkKind::DataDup).is_err());
        assert_eq!(
            m.insert(Chunk {
                index: 1,
                kind: ChunkKind::DataDup,
                profile: PROFILE_DUP,
                stripes: [DATA_START, DATA_START + CHUNK_MIN]
            }),
            Err(DamageKind::Decode)
        );
        return;
    }
    for slots in 1..=3 {
        let m = empty(slots);
        assert_eq!(m.place(ChunkKind::DataDup), Err(Error::NoSpace));
        assert_eq!(m, empty(slots));
    }
    let mut m = empty(4);
    let c = m.place(ChunkKind::DataDup).unwrap();
    assert_eq!(c.stripes, [DATA_START, DATA_START + 2 * CHUNK_MIN]);
    assert_eq!(
        m.insert(Chunk {
            stripes: [DATA_START, DATA_START + CHUNK_MIN - 1],
            ..c
        }),
        Err(DamageKind::Decode)
    );
    assert_eq!(m, empty(4));
    m.insert(c).unwrap();
    assert_eq!(m.device_free(), 2 * CHUNK_MIN);
    let meta = m.place(ChunkKind::Meta).unwrap();
    m.insert(meta).unwrap();
    assert_eq!(m.device_free(), 0);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn dup_data_one_remaining_data_stripe_refuses_write_atomically() {
    use crate::{allocator::Purpose, format::KIND_DATA, sim::SimDisk, store::Store};
    // Three places, two of which must stay available for future metadata.
    let blocks = DATA_START + 3 * CHUNK_MIN + DATA_TAIL;
    let map = ChunkMap::new(blocks, CHUNK_MIN).unwrap();
    let mut store = Store::new(SimDisk::new(blocks * BLOCK as u64), map.clone()).unwrap();
    let bytes = [0xa6; BLOCK];
    let free = store.free_blocks();
    let reserved = store.space().reserved();
    let writes = store.disk().writes();
    assert_eq!(
        store.write_new(ChunkKind::DataDup, &bytes, 1, 0, KIND_DATA, Purpose::Normal),
        Err(Error::NoSpace)
    );
    assert_eq!(store.chunks(), &map);
    assert_eq!(store.free_blocks(), free);
    assert_eq!(store.space().reserved(), reserved);
    assert_eq!(store.disk().writes(), writes);
    let ptr = store
        .write_new(ChunkKind::Data, &bytes, 1, 0, KIND_DATA, Purpose::Normal)
        .unwrap();
    assert_eq!(store.chunks().device_free(), 2 * CHUNK_MIN);
    assert_eq!(store.chunks().locate(ptr.addr, 1).unwrap()[1], None);
    assert_eq!(store.read(&ptr).unwrap(), bytes);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn dup_data_failed_second_write_rolls_back_allocation() {
    use crate::{DiskError, allocator::Purpose, format::KIND_DATA, sim::SimDisk, store::Store};
    let blocks = DATA_START + 4 * CHUNK_MIN + DATA_TAIL;
    let mut store = Store::new(
        SimDisk::new(blocks * BLOCK as u64),
        ChunkMap::new(blocks, CHUNK_MIN).unwrap(),
    )
    .unwrap();
    let idx = store.new_chunk(ChunkKind::DataDup).unwrap();
    let before = store.free_blocks();
    let second = store.chunks().get(idx).unwrap().stripes[1];
    store
        .disk_mut()
        .fail_writes(second * BLOCK as u64, BLOCK as u64);
    assert_eq!(
        store.write_new(
            ChunkKind::DataDup,
            &[3; BLOCK],
            1,
            0,
            KIND_DATA,
            Purpose::Normal
        ),
        Err(Error::Disk(DiskError::Io))
    );
    assert_eq!(store.free_blocks(), before);
    assert!(store.space().bitmap(idx).unwrap().iter().all(|&b| b == 0));
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn dup_data_service_and_single_home_share_a_commit() {
    use crate::{
        BIG, FormatOptions, MIN_POOL_BYTES, Mode, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind,
        sim::SimDisk,
    };
    use alloc::vec;
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap();
    let root = Owner {
        uid: 0,
        gid: 0,
        mode: 0o700,
    };
    let v = p
        .create_volume("service/accountd", [3; 16], VolumeKind::Service, root, 2)
        .unwrap();
    let home = p
        .create_volume("home/test", [4; 16], VolumeKind::File, root, 2)
        .unwrap();
    let file = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, root, 2)
        .unwrap();
    let other = p
        .create(home, ROOT_OBJ, b"file", ObjKind::File, root, 2)
        .unwrap();
    p.commit(2).unwrap();
    let buf = vec![0xBC; BLOCK * BIG as usize];
    let last = (buf.len() * 2) as u64;
    p.write(v, file, 0, &buf, 3).unwrap();
    p.write(v, file, last, &[0xCD; BLOCK], 3).unwrap();
    p.write(home, other, 0, &[0xDE; BLOCK], 3).unwrap();
    p.commit(3).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    let data = p.vol_data(v).unwrap();
    assert_eq!(data.len(), 2, "a hole needs no storage");
    let mut sizes: Vec<_> = data.iter().map(|ptr| ptr.blocks).collect();
    sizes.sort();
    assert_eq!(sizes, [1, BIG]);
    let mut addresses = Vec::new();
    for ptr in data {
        let [Some(a), Some(b)] = p.store.chunks().locate(ptr.addr, ptr.blocks).unwrap() else {
            panic!("missing service copy")
        };
        assert!(a.abs_diff(b) >= CHUNK_MIN);
        let len = ptr.blocks as usize * BLOCK;
        for at in [a, b] {
            let start = at as usize * BLOCK;
            let bytes = &p.disk_mut().image()[start..start + len];
            let expected = if ptr.blocks == BIG { 0xBC } else { 0xCD };
            assert!(bytes.iter().all(|&x| x == expected));
        }
        addresses.push(a);
    }
    let home_ptr = p.vol_data(home).unwrap();
    assert_eq!(home_ptr.len(), 1);
    assert!(p.store.chunks().locate(home_ptr[0].addr, 1).unwrap()[1].is_none());
    let mut d = p.into_disk();
    for a in addresses {
        d.corrupt(a * BLOCK as u64, &[1]);
    }
    let mut p = Pool::open(d, Mode::ReadOnly).unwrap();
    let mut out = vec![1; last as usize + BLOCK];
    assert_eq!(p.read(v, file, 0, &mut out).unwrap(), out.len());
    assert_eq!(&out[..buf.len()], &buf);
    assert!(out[buf.len()..last as usize].iter().all(|&x| x == 0));
    assert_eq!(&out[last as usize..], &[0xCD; BLOCK]);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn dup_data_split_keeps_whole_places_on_an_off_grid_map() {
    // The unaligned occupied stripes leave one free run exactly four
    // chunks long. Cutting at the midpoint would lose one whole place.
    let cb = CHUNK_MIN;
    let mut m = ChunkMap::new(DATA_START + 6 * cb + 1 + DATA_TAIL, cb).unwrap();
    m.insert(Chunk {
        index: 1,
        kind: ChunkKind::Data,
        profile: PROFILE_SINGLE,
        stripes: [DATA_START + 1, 0],
    })
    .unwrap();
    m.insert(Chunk {
        index: 2,
        kind: ChunkKind::Data,
        profile: PROFILE_SINGLE,
        stripes: [DATA_START + 5 * cb + 1, 0],
    })
    .unwrap();
    assert_eq!(room(&m.free_extents(), cb), 4);
    let data = m.place(ChunkKind::DataDup).unwrap();
    m.insert(data).unwrap();
    assert_eq!(room(&m.free_extents(), cb), 2);
    m.insert(m.place(ChunkKind::Meta).unwrap()).unwrap();
    assert_eq!(room(&m.free_extents(), cb), 0);
}
