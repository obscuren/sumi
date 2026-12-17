//! The block store covers chunk placement, allocation and its margin, DUP writes,
//! verified reads and legacy repair. These tests use a raw 64 MiB map of 16 384
//! blocks with the data region 256..16 128 (15 872 blocks, 62 chunks of 256).
//! Its halves split at 8 192. The margin is 476 blocks.

use crate::allocator::{Purpose, margin_for};
use crate::chunks::{Chunk, ChunkKind, ChunkMap, DATA_START};
use crate::format::{BlockPtr, CSUM_BLAKE3, KIND_DATA, KIND_NODE, PROFILE_DUP, PROFILE_SINGLE};
use crate::sim::{Rng, SimDisk};
use crate::store::Store;
use crate::{BLOCK, Damage, DamageKind, Disk, DiskError, Error, Event};
use std::collections::{BTreeMap, BTreeSet};
use std::vec;
use std::vec::Vec;

const POOL_BYTES: u64 = 64 << 20;
const POOL_BLOCKS: u64 = POOL_BYTES / BLOCK as u64;
const CB: u64 = 256;
const DATA_END: u64 = POOL_BLOCKS - 256;
const MID: u64 = DATA_START + (DATA_END - DATA_START) / 2;
const SLOTS: u64 = (DATA_END - DATA_START) / CB;

use ChunkKind::{Data, Meta, System};
use Purpose::{Freeing, Normal};

#[cfg(feature = "stage6-fixtures")]
#[path = "observation.rs"]
mod observation;

fn store() -> Store<SimDisk> {
    Store::new(
        SimDisk::new(POOL_BYTES),
        ChunkMap::new(POOL_BLOCKS, CB).unwrap(),
    )
    .unwrap()
}

fn random_bytes(rng: &mut Rng, blocks: u16) -> Vec<u8> {
    let mut b = vec![0u8; blocks as usize * BLOCK];
    rng.fill(&mut b);
    b
}

/// The bytes of `blocks` pool blocks from `phys`, as the disk holds them.
fn raw<D: Disk>(s: &mut Store<D>, phys: u64, blocks: u16) -> Vec<u8> {
    let mut b = vec![0u8; blocks as usize * BLOCK];
    s.disk_mut().read(phys * BLOCK as u64, &mut b).unwrap();
    b
}

fn copies<D: Disk>(s: &Store<D>, ptr: &BlockPtr) -> [Option<u64>; 2] {
    s.chunks().locate(ptr.addr, ptr.blocks).unwrap()
}

fn damaged(addr: u64, what: DamageKind) -> Error {
    Error::Damaged(Damage {
        addr,
        what,
        vol: None,
        obj: None,
    })
}

#[test]
fn metadata_is_written_twice_far_apart() {
    let mut s = store();
    let mut rng = Rng::new(1);
    for (kind, blocks) in [(Meta, 1u16), (Meta, 3), (System, 1), (Meta, 32)] {
        let bytes = random_bytes(&mut rng, blocks);
        let ptr = s.write_new(kind, &bytes, 7, 2, KIND_NODE, Normal).unwrap();
        assert_eq!(
            (ptr.blocks, ptr.kind, ptr.level, ptr.birth, ptr.csum_alg),
            (blocks, KIND_NODE, 2, 7, CSUM_BLAKE3)
        );
        assert_eq!(ptr.checksum, *blake3::hash(&bytes).as_bytes());
        let [Some(a), Some(b)] = copies(&s, &ptr) else {
            panic!("{kind:?} is DUP");
        };
        let n = u64::from(blocks);
        assert!(a >= DATA_START && a + n <= MID, "copy 0 at {a}");
        assert!(b >= MID && b + n <= DATA_END, "copy 1 at {b}");
        assert_eq!(raw(&mut s, a, blocks), bytes, "copy 0 of {kind:?}");
        assert_eq!(raw(&mut s, b, blocks), bytes, "copy 1 of {kind:?}");
        assert_eq!(s.read(&ptr).unwrap(), bytes);
    }
    // DATA is written once.
    let bytes = random_bytes(&mut rng, 2);
    let ptr = s.write_new(Data, &bytes, 7, 0, KIND_DATA, Normal).unwrap();
    let [Some(a), None] = copies(&s, &ptr) else {
        panic!("DATA is SINGLE");
    };
    assert_eq!(raw(&mut s, a, 2), bytes);
    assert_eq!(s.read(&ptr).unwrap(), bytes);
    // Nothing, a ragged length or more than 32 blocks is refused.
    for len in [0, 100, BLOCK + 1, 33 * BLOCK] {
        assert_eq!(
            s.write_new(Meta, &vec![1u8; len], 7, 0, KIND_NODE, Normal),
            Err(Error::Invalid),
            "{len} bytes"
        );
    }
    assert!(s.take_events().is_empty());
}

#[test]
fn bad_copy_is_repaired_from_the_other() {
    let mut s = store();
    let bytes = random_bytes(&mut Rng::new(2), 4);
    let ptr = s.write_new(Meta, &bytes, 1, 0, KIND_NODE, Normal).unwrap();
    s.flush().unwrap();
    let [Some(a), Some(b)] = copies(&s, &ptr) else {
        panic!("META is DUP");
    };
    s.disk_mut()
        .corrupt(a * BLOCK as u64 + 3 * 4096 + 17, &[0x5A; 3]);
    let bad = raw(&mut s, a, 4);
    assert_ne!(bad, bytes);
    assert_eq!(s.read(&ptr).unwrap(), bytes);
    if crate::format::STAGE6 {
        assert!(s.take_events().is_empty());
        assert_eq!(raw(&mut s, a, 4), bad);
    } else {
        assert_eq!(s.take_events(), vec![Event::Repaired { addr: ptr.addr }]);
        assert_eq!(raw(&mut s, a, 4), bytes, "copy 0 is whole again");
    }
    assert_eq!(raw(&mut s, b, 4), bytes);
    // Both formats can read again. Only the legacy writer has repaired copy 0.
    assert_eq!(s.read(&ptr).unwrap(), bytes);
    assert!(s.take_events().is_empty());
}

/// A disk whose reads fail inside one byte range.
struct Flaky {
    disk: SimDisk,
    bad: Vec<(u64, u64)>,
}

impl Disk for Flaky {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let end = off + buf.len() as u64;
        if self.bad.iter().any(|&(a, b)| off < b && a < end) {
            return Err(DiskError::Io);
        }
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}

#[test]
fn read_error_falls_back_to_the_other_copy() {
    let disk = Flaky {
        disk: SimDisk::new(POOL_BYTES),
        bad: Vec::new(),
    };
    let mut s = Store::new(disk, ChunkMap::new(POOL_BLOCKS, CB).unwrap()).unwrap();
    let mut rng = Rng::new(3);
    let bytes = random_bytes(&mut rng, 2);
    let ptr = s.write_new(Meta, &bytes, 1, 0, KIND_NODE, Normal).unwrap();
    let [Some(a), Some(b)] = copies(&s, &ptr) else {
        panic!("META is DUP");
    };
    let range = |p: u64| (p * BLOCK as u64, (p + 2) * BLOCK as u64);
    s.disk_mut().bad = vec![range(a)];
    let writes = s.disk().disk.writes();
    assert_eq!(s.read(&ptr).unwrap(), bytes);
    if crate::format::STAGE6 {
        assert!(s.take_events().is_empty());
        assert_eq!(s.disk().disk.writes(), writes);
    } else {
        assert_eq!(s.take_events(), vec![Event::Repaired { addr: ptr.addr }]);
        assert_eq!(s.disk().disk.writes(), writes + 1);
    }
    s.disk_mut().bad.clear();
    assert_eq!(raw(&mut s, a, 2), bytes);
    // Both copies unreadable: the disk's error, not damage.
    s.disk_mut().bad = vec![range(a), range(b)];
    assert_eq!(s.read(&ptr), Err(Error::Disk(DiskError::Io)));
    // Copy 0 unreadable and copy 1 bad: damage.
    s.disk_mut().bad = vec![range(a)];
    s.disk_mut().disk.corrupt(b * BLOCK as u64, &[1]);
    assert_eq!(s.read(&ptr), Err(damaged(ptr.addr, DamageKind::Checksum)));
    // A DATA block (one copy) unreadable.
    let data = random_bytes(&mut rng, 1);
    let dptr = s.write_new(Data, &data, 1, 0, KIND_DATA, Normal).unwrap();
    let [Some(d), None] = copies(&s, &dptr) else {
        panic!("DATA is SINGLE");
    };
    s.disk_mut().bad = vec![range(d)];
    assert_eq!(s.read(&dptr), Err(Error::Disk(DiskError::Io)));
    assert!(s.take_events().is_empty());
}

#[test]
fn both_copies_bad_is_damage() {
    let mut s = store();
    let mut rng = Rng::new(4);
    let bytes = random_bytes(&mut rng, 1);
    let ptr = s.write_new(Meta, &bytes, 1, 0, KIND_NODE, Normal).unwrap();
    let [Some(a), Some(b)] = copies(&s, &ptr) else {
        panic!("META is DUP");
    };
    s.disk_mut().corrupt(a * BLOCK as u64 + 100, &[0x80]);
    s.disk_mut().corrupt(b * BLOCK as u64 + 4095, &[0x01]);
    assert_eq!(s.read(&ptr), Err(damaged(ptr.addr, DamageKind::Checksum)));
    // Neither copy was touched.
    assert_ne!(raw(&mut s, a, 1), bytes);
    assert_ne!(raw(&mut s, b, 1), bytes);
    // A DATA block has one copy: one bad byte is damage.
    let data = random_bytes(&mut rng, 3);
    let dptr = s.write_new(Data, &data, 1, 0, KIND_DATA, Normal).unwrap();
    let [Some(d), None] = copies(&s, &dptr) else {
        panic!("DATA is SINGLE");
    };
    s.disk_mut().corrupt((d + 2) * BLOCK as u64, &[0xFF]);
    assert_eq!(s.read(&dptr), Err(damaged(dptr.addr, DamageKind::Checksum)));
    // A pointer whose checksum is not the block's: the same.
    let mut wrong = ptr;
    s.disk_mut().corrupt(a * BLOCK as u64 + 100, &[0x80]);
    assert_eq!(s.read(&wrong).unwrap(), bytes);
    wrong.checksum[0] ^= 1;
    assert_eq!(s.read(&wrong), Err(damaged(ptr.addr, DamageKind::Checksum)));
    assert!(s.take_events().is_empty());
}

#[test]
fn data_never_takes_the_last_meta_room() {
    let mut s = store();
    // A META chunk, as every pool has: two of the 62 chunk places.
    s.write_new(Meta, &[7u8; BLOCK], 1, 0, KIND_NODE, Normal)
        .unwrap();
    let mut data = 0u64;
    loop {
        match s.alloc(Data, 32, Freeing) {
            Ok(_) => data += 32,
            Err(Error::NoSpace) => break,
            Err(e) => panic!("{e:?}"),
        }
    }
    // 62 places, 2 for the META chunk, 2 kept for one more: 58 DATA chunks, all full.
    assert_eq!(s.chunks().count(Data), 58);
    assert_eq!(data, 58 * CB);
    assert_eq!(s.chunks().device_free(), 2 * CB);
    assert_eq!(s.new_chunk(Data), Err(Error::NoSpace));
    assert_eq!(s.alloc(Data, 1, Freeing), Err(Error::NoSpace));
    // The room is there for metadata, and (the DATA chunks spread over both halves) its two
    // copies are still far apart.
    let meta = s.new_chunk(Meta).unwrap();
    let c = *s.chunks().get(meta).unwrap();
    assert_eq!((c.kind, c.profile), (Meta, PROFILE_DUP));
    assert!(c.stripes[0] < MID && c.stripes[1] >= MID, "{c:?}");
    assert_eq!(s.chunks().device_free(), 0);
    // The first META chunk still has room; fill it, then the next write goes to the new one.
    for _ in 1..CB {
        s.alloc(Meta, 1, Freeing).unwrap();
    }
    let ptr = s
        .write_new(Meta, &[9u8; BLOCK], 2, 0, KIND_NODE, Freeing)
        .unwrap();
    assert_eq!(ptr.addr / CB, meta);
    assert_eq!(s.read(&ptr).unwrap(), vec![9u8; BLOCK]);
}

#[test]
fn margin_is_for_freeing() {
    assert_eq!(margin_for(DATA_END - DATA_START), 476);
    assert_eq!(margin_for(0), 64);
    assert_eq!(margin_for(1_000), 64);
    assert_eq!(margin_for(100_000), 3_000);
    assert_eq!(margin_for(u64::MAX), 1 << 20);
    let mut s = store();
    assert_eq!(s.margin(), 476);
    assert_eq!(s.free_blocks(), DATA_END - DATA_START);
    // Take the whole device: 60 DATA chunks (two places kept), then a META chunk in those.
    while s.new_chunk(Data).is_ok() {}
    s.new_chunk(Meta).unwrap();
    assert_eq!(s.chunks().count(Data), (SLOTS - 2) as usize);
    assert_eq!(s.chunks().device_free(), 0);
    assert_eq!(s.free_blocks(), (SLOTS - 1) * CB);
    // Normal allocations stop at the margin...
    while s.alloc(Data, 32, Normal).is_ok() {
        assert!(s.free_blocks() >= s.margin());
    }
    assert!(s.free_blocks() < s.margin() + 32);
    while s.alloc(Data, 1, Normal).is_ok() {}
    assert_eq!(s.free_blocks(), s.margin());
    assert_eq!(s.alloc(Meta, 1, Normal), Err(Error::NoSpace));
    // ...freeing ones go below it.
    s.alloc(Data, 1, Freeing).unwrap();
    assert_eq!(s.free_blocks(), s.margin() - 1);
    assert_eq!(s.alloc(Data, 1, Normal), Err(Error::NoSpace));
    while s.alloc(Data, 32, Freeing).is_ok() {}
    while s.alloc(Data, 1, Freeing).is_ok() {}
    assert_eq!(s.free_blocks(), CB, "only the META chunk's blocks are left");
    for _ in 0..CB {
        s.alloc(Meta, 1, Freeing).unwrap();
    }
    assert_eq!(s.free_blocks(), 0);
    assert_eq!(s.alloc(Meta, 1, Freeing), Err(Error::NoSpace));
}

#[test]
fn normal_counts_a_new_chunks_second_copy() {
    // A new META chunk takes two chunk places for one chunk of blocks: a Normal allocation that
    // needs one must leave the margin after both.
    let mut s = store();
    while s.new_chunk(Data).is_ok() {}
    assert_eq!(s.chunks().device_free(), 2 * CB);
    let mut last = 0;
    while s.free_blocks() >= s.margin() + CB + 32 {
        last = s.alloc(Data, 32, Freeing).unwrap();
    }
    while s.free_blocks() > s.margin() + CB {
        last = s.alloc(Data, 1, Freeing).unwrap();
    }
    assert_eq!(s.free_blocks(), s.margin() + CB);
    // The chunk and its block would cost CB + 1: one too many.
    assert_eq!(s.alloc(Meta, 1, Normal), Err(Error::NoSpace));
    assert_eq!(s.chunks().count(Meta), 0);
    // One block more and it fits, leaving exactly the margin.
    s.release(last, 1, 1).unwrap();
    s.make_free(last, 1).unwrap();
    let a = s.alloc(Meta, 1, Normal).unwrap();
    assert_eq!(s.chunks().get(a / CB).unwrap().kind, Meta);
    assert_eq!(s.free_blocks(), s.margin());
}

#[test]
fn empty_chunks_go_back() {
    let mut s = store();
    // The chunks a pool always has.
    let sys = s
        .write_new(System, &[1u8; BLOCK], 1, 0, KIND_NODE, Normal)
        .unwrap();
    let meta = s
        .write_new(Meta, &[2u8; BLOCK], 1, 0, KIND_NODE, Normal)
        .unwrap();
    let device = s.chunks().device_free();
    let free = s.free_blocks();
    // Fill a DATA chunk.
    let extents: Vec<u64> = (0..CB / 32)
        .map(|_| s.alloc(Data, 32, Normal).unwrap())
        .collect();
    let index = extents[0] / CB;
    assert!(extents.iter().all(|a| a / CB == index));
    assert_eq!(s.chunks().count(Data), 1);
    let stripe = s.chunks().get(index).unwrap().stripes[0];
    assert_eq!(s.chunks().device_free(), device - CB);
    // Pending blocks hold their chunk.
    for &a in &extents {
        s.release(a, 32, 9).unwrap();
    }
    assert_eq!(s.return_empty_chunks(), Vec::<u64>::new());
    assert!(s.chunks().get(index).is_some());
    for &a in &extents[1..] {
        s.make_free(a, 32).unwrap();
    }
    assert_eq!(s.return_empty_chunks(), Vec::<u64>::new());
    s.make_free(extents[0], 32).unwrap();
    // Now it goes, and with it its device room.
    assert_eq!(s.return_empty_chunks(), vec![index]);
    assert!(s.chunks().get(index).is_none());
    assert_eq!(s.chunks().device_free(), device);
    assert_eq!(s.free_blocks(), free);
    let gone = BlockPtr {
        addr: extents[0],
        blocks: 1,
        kind: KIND_DATA,
        level: 0,
        birth: 1,
        csum_alg: CSUM_BLAKE3,
        checksum: [0; 32],
    };
    assert_eq!(s.read(&gone), Err(damaged(gone.addr, DamageKind::Decode)));
    // The room is used again.
    let again = s.new_chunk(Data).unwrap();
    assert_eq!(s.chunks().get(again).unwrap().stripes[0], stripe);
    // Empty, the only META chunk and the last SYSTEM chunk stay; the empty DATA chunk goes.
    for p in [sys, meta] {
        s.release(p.addr, p.blocks, 10).unwrap();
        s.make_free(p.addr, p.blocks).unwrap();
    }
    assert_eq!(s.return_empty_chunks(), vec![again]);
    assert_eq!((s.chunks().count(System), s.chunks().count(Meta)), (1, 1));
    // With a second one beside it, an empty META chunk goes back.
    let second = s.new_chunk(Meta).unwrap();
    assert_eq!(s.chunks().count(Meta), 2);
    assert_eq!(s.return_empty_chunks().len(), 1);
    assert_eq!(s.chunks().count(Meta), 1);
    // A META chunk in use stays even with an empty one beside it.
    let used = s.alloc(Meta, 1, Normal).unwrap() / CB;
    let other = s.new_chunk(Meta).unwrap();
    assert_eq!(s.return_empty_chunks(), vec![other]);
    assert!(s.chunks().get(used).is_some());
    let _ = second;
}

#[test]
fn locate_refuses_extents_past_a_chunk() {
    let mut m = ChunkMap::new(POOL_BLOCKS, CB).unwrap();
    m.insert(Chunk {
        index: 1,
        kind: Data,
        profile: PROFILE_SINGLE,
        stripes: [DATA_START, 0],
    })
    .unwrap();
    m.insert(Chunk {
        index: 2,
        kind: Meta,
        profile: PROFILE_DUP,
        stripes: [DATA_START + CB, MID],
    })
    .unwrap();
    let d = DamageKind::Decode;
    assert_eq!(m.locate(CB, 1), Ok([Some(DATA_START), None]));
    assert_eq!(m.locate(CB + 250, 6), Ok([Some(DATA_START + 250), None]));
    assert_eq!(
        m.locate(2 * CB + 10, 32),
        Ok([Some(DATA_START + CB + 10), Some(MID + 10)])
    );
    assert_eq!(m.locate(CB + 250, 7), Err(d), "runs into chunk 2");
    assert_eq!(
        m.locate(2 * CB + 255, 2),
        Err(d),
        "runs past the last chunk"
    );
    assert_eq!(m.locate(3 * CB, 1), Err(d), "no chunk 3");
    assert_eq!(m.locate(0, 1), Err(d), "chunk 0 is never used");
    assert_eq!(m.locate(5, 1), Err(d));
    assert_eq!(m.locate(CB, 0), Err(d));
    assert_eq!(m.locate(CB, 33), Err(d));
    assert_eq!(m.locate(u64::MAX, 32), Err(d));
    // A pointer the map refuses is Decode damage, never a read anywhere.
    let mut s = Store::new(SimDisk::new(POOL_BYTES), m).unwrap();
    let mut ptr = s
        .write_new(Data, &[3u8; BLOCK], 1, 0, KIND_DATA, Normal)
        .unwrap();
    assert_eq!(ptr.addr / CB, 1);
    assert_eq!(s.read(&ptr).unwrap(), vec![3u8; BLOCK]);
    for (addr, blocks) in [(2 * CB - 1, 2), (0, 1), (9 * CB, 1), (CB, 0), (CB, 33)] {
        ptr.addr = addr;
        ptr.blocks = blocks;
        assert_eq!(s.read(&ptr), Err(damaged(addr, d)), "{addr} {blocks}");
    }
    // So is a checksum algorithm v1 does not know.
    ptr.addr = CB;
    ptr.blocks = 1;
    ptr.csum_alg = 0;
    assert_eq!(s.read(&ptr), Err(damaged(CB, d)));
}

#[test]
fn chunk_map_refuses_bad_chunks() {
    let mut m = ChunkMap::new(POOL_BLOCKS, CB).unwrap();
    m.insert(Chunk {
        index: 1,
        kind: Meta,
        profile: PROFILE_DUP,
        stripes: [DATA_START, MID],
    })
    .unwrap();
    let free = DATA_START + 4 * CB;
    let data = |index: u64, s0: u64, s1: u64| Chunk {
        index,
        kind: Data,
        profile: PROFILE_SINGLE,
        stripes: [s0, s1],
    };
    let meta = |index: u64, s0: u64, s1: u64| Chunk {
        index,
        kind: Meta,
        profile: PROFILE_DUP,
        stripes: [s0, s1],
    };
    let bad = [
        data(0, free, 0),
        data(1, free, 0),
        Chunk {
            profile: PROFILE_DUP,
            ..data(2, free, free + CB)
        },
        Chunk {
            profile: PROFILE_SINGLE,
            ..meta(2, free, 0)
        },
        Chunk {
            profile: 0,
            ..data(2, free, 0)
        },
        data(2, free, 5),
        data(2, DATA_START - 1, 0),
        data(2, DATA_END - CB + 1, 0),
        data(2, u64::MAX - 3, 0),
        data(2, DATA_START + CB - 1, 0),
        data(2, MID - CB + 1, 0),
        data(2, MID + CB - 1, 0),
        meta(2, free, free + CB - 1),
        meta(2, free, MID),
        data(u64::MAX / CB, free, 0),
        data(u64::MAX, free, 0),
    ];
    for c in bad {
        assert_eq!(m.insert(c), Err(DamageKind::Decode), "{c:?}");
    }
    assert_eq!(m.iter().count(), 1);
    m.insert(data(2, free, 0)).unwrap();
    m.insert(meta(3, free + CB, MID + CB)).unwrap();
    assert_eq!(m.iter().count(), 3);
    // The geometry is checked too.
    for (pool, cb) in [
        (POOL_BLOCKS, 255),
        (POOL_BLOCKS, 384),
        (POOL_BLOCKS, 128),
        (POOL_BLOCKS, 1 << 19),
        (512, 256),
        (100, 256),
        (u64::MAX, 256),
    ] {
        assert_eq!(ChunkMap::new(pool, cb), Err(Error::Invalid), "{pool} {cb}");
    }
    assert!(ChunkMap::new(513, 256).is_ok());
    assert_eq!(ChunkKind::from_u8(1), Some(System));
    assert_eq!(ChunkKind::from_u8(2), Some(Meta));
    assert_eq!(ChunkKind::from_u8(3), Some(Data));
    assert_eq!(ChunkKind::from_u8(0), None);
    assert_eq!(ChunkKind::from_u8(4), None);
    // A disk smaller than the pool is refused.
    let short = SimDisk::new(POOL_BYTES - BLOCK as u64);
    assert!(matches!(
        Store::new(short, ChunkMap::new(POOL_BLOCKS, CB).unwrap()),
        Err(Error::Invalid)
    ));
}

#[test]
fn release_and_free_check_their_extents() {
    let mut s = store();
    let a = s.alloc(Data, 4, Normal).unwrap();
    let index = a / CB;
    let inv = Err(Error::Invalid);
    assert_eq!(s.release(a + 4, 1, 3), inv, "never allocated");
    assert_eq!(s.release(a + 2, 4, 3), inv, "partly allocated");
    assert_eq!(s.make_free(a, 4), inv, "allocated, not pending");
    s.release(a, 2, 3).unwrap();
    assert_eq!(s.release(a + 1, 2, 4), inv, "overlaps a pending extent");
    assert_eq!(s.release(a, 2, 4), inv, "released twice");
    assert_eq!(s.make_free(a, 1), inv, "not the pending extent");
    assert_eq!(s.make_free(a + 1, 1), inv, "inside the pending extent");
    s.release(a + 2, 2, 4).unwrap();
    assert_eq!(s.space().pending_blocks(), 4);
    let pending: BTreeMap<(u64, u64), u16> = [((3, a), 2), ((4, a + 2), 2)].into();
    assert_eq!(s.space().pending(), &pending);
    // Pending blocks count as allocated.
    let free = s.free_blocks();
    s.make_free(a, 2).unwrap();
    assert_eq!(s.free_blocks(), free + 2);
    assert_eq!(s.space().pending_blocks(), 2);
    assert_eq!(s.make_free(a, 2), inv, "freed twice");
    assert_eq!(s.release(a, 1, 5), inv, "free again");
    let bits = s.space().bitmap(index).unwrap();
    let off = a % CB;
    let bit = |b: u64| bits[(b / 8) as usize] >> (b % 8) & 1;
    assert_eq!(
        [bit(off), bit(off + 1), bit(off + 2), bit(off + 3)],
        [0, 0, 1, 1]
    );
    // Extents that are not in one chunk of the map.
    for (addr, blocks) in [
        (0, 1),
        (5, 1),
        (9 * CB, 1),
        ((index + 1) * CB - 1, 2),
        (a, 0),
        (u64::MAX, 1),
    ] {
        assert_eq!(s.release(addr, blocks, 5), inv, "{addr} {blocks}");
        assert_eq!(s.make_free(addr, blocks), inv, "{addr} {blocks}");
    }
    // Allocation requests outside 1..=32 blocks.
    assert_eq!(s.alloc(Data, 0, Normal), Err(Error::Invalid));
    assert_eq!(s.alloc(Data, 33, Normal), Err(Error::Invalid));
}

#[test]
fn changed_chunks_are_tracked() {
    let mut s = store();
    assert!(s.space_mut().take_changed().is_empty());
    let a = s.alloc(Data, 1, Normal).unwrap();
    let i = a / CB;
    assert_eq!(s.space_mut().take_changed(), BTreeSet::from([i]));
    assert!(s.space_mut().take_changed().is_empty());
    s.release(a, 1, 1).unwrap();
    assert!(
        s.space_mut().take_changed().is_empty(),
        "a pending block stays allocated in the bitmap"
    );
    s.make_free(a, 1).unwrap();
    assert_eq!(s.space_mut().take_changed(), BTreeSet::from([i]));
    let m = s.new_chunk(Meta).unwrap();
    assert_eq!(s.space_mut().take_changed(), BTreeSet::from([m]));
    assert_eq!(s.return_empty_chunks(), vec![i]);
    assert_eq!(s.space_mut().take_changed(), BTreeSet::from([i]));
    assert!(s.chunks().get(i).is_none());
}

#[test]
fn loaded_state_is_used() {
    // The pool (Task 5) builds the map from disk, then loads each chunk's bitmap and the
    // pending lists.
    let mut m = ChunkMap::new(POOL_BLOCKS, CB).unwrap();
    m.insert(Chunk {
        index: 1,
        kind: Data,
        profile: PROFILE_SINGLE,
        stripes: [DATA_START, 0],
    })
    .unwrap();
    m.insert(Chunk {
        index: 2,
        kind: Meta,
        profile: PROFILE_DUP,
        stripes: [DATA_START + CB, MID],
    })
    .unwrap();
    let mut s = Store::new(SimDisk::new(POOL_BYTES), m).unwrap();
    let all = DATA_END - DATA_START - 3 * CB + 2 * CB;
    assert_eq!(s.free_blocks(), all);
    assert_eq!(s.space().bitmap(1), Some(&[0u8; (CB / 8) as usize][..]));
    let mut bits = vec![0u8; (CB / 8) as usize];
    bits[0] = 0xFF;
    bits[1] = 0x0F;
    s.space_mut().load_bitmap(1, &bits).unwrap();
    assert_eq!(s.free_blocks(), all - 12);
    assert_eq!(s.space().bitmap(1), Some(&bits[..]));
    assert!(
        s.space_mut().take_changed().is_empty(),
        "loading is not a change"
    );
    assert_eq!(s.alloc(Data, 4, Normal), Ok(CB + 12));
    // A pending list read from disk: release the loaded blocks again.
    s.release(CB, 8, 2).unwrap();
    s.release(CB + 8, 4, 3).unwrap();
    assert_eq!(s.space().pending_blocks(), 12);
    let inv = Err(Error::Invalid);
    assert_eq!(s.space_mut().load_bitmap(1, &bits), inv, "pending blocks");
    assert_eq!(s.space_mut().load_bitmap(2, &bits[..31]), inv, "short");
    assert_eq!(s.space_mut().load_bitmap(2, &[0u8; 33]), inv, "long");
    assert_eq!(s.space_mut().load_bitmap(9, &bits), inv, "no chunk 9");
    s.make_free(CB, 8).unwrap();
    assert_eq!(s.free_blocks(), all - 8);
    // Chunks from the chunk tree join after the bootstrap ones.
    let c = Chunk {
        index: 3,
        kind: Data,
        profile: PROFILE_SINGLE,
        stripes: [DATA_START + 2 * CB, 0],
    };
    s.space_mut().add_chunk(c).unwrap();
    assert_eq!(s.space_mut().add_chunk(c), Err(DamageKind::Decode));
    assert!(s.space_mut().take_changed().contains(&1));
    assert_eq!(s.free_blocks(), all - 8);
    assert_eq!(s.space().bitmap(3), Some(&[0u8; (CB / 8) as usize][..]));
}

#[test]
fn stripes_stay_chunk_aligned() {
    // 63 chunk places: the halves cannot be equal. Their boundary is a chunk boundary, so no
    // stripe straddles two places and no room is lost between them.
    let pool = 63 * CB + 2 * 256;
    let mut s = Store::new(
        SimDisk::new(pool * BLOCK as u64),
        ChunkMap::new(pool, CB).unwrap(),
    )
    .unwrap();
    s.new_chunk(Meta).unwrap();
    while s.new_chunk(Data).is_ok() {}
    while s.new_chunk(Meta).is_ok() {}
    for c in s.chunks().iter() {
        for &stripe in c.used_stripes() {
            assert_eq!((stripe - DATA_START) % CB, 0, "{c:?}");
        }
    }
    assert_eq!(s.chunks().device_free(), 0);
    assert_eq!(s.chunks().count(Data), 59);
    assert_eq!(s.chunks().count(Meta), 2);
}

#[test]
fn stripe_index_agrees_with_a_scan() {
    const POOL: u64 = 1 << 22;
    let data_end = POOL - 256;
    let mut rng = Rng::new(11);
    let mut m = ChunkMap::new(POOL, CB).unwrap();
    // The oracle: the accepted chunks, and every rule checked by comparing every pair.
    let mut held: Vec<Chunk> = Vec::new();
    let used = |c: &Chunk| c.used_stripes().to_vec();
    for step in 0..5_000 {
        if !held.is_empty() && rng.below(3) == 0 {
            let i = rng.below(held.len() as u64) as usize;
            let gone = held.remove(i);
            assert_eq!(m.remove(gone.index), Some(gone), "step {step}");
        } else {
            // Stripes in a narrow span so that overlaps are common: on the grid, off it by a
            // few blocks, now and then outside the data region or the chunk's own twin.
            let pick = |rng: &mut Rng| match rng.below(12) {
                0 => rng.below(300),
                1 => data_end - 200 + rng.below(300),
                n if n < 6 => DATA_START + rng.below(40) * CB,
                _ => DATA_START + rng.below(40) * CB + rng.below(9) * 32 - 128,
            };
            let kind = [System, Meta, Data][rng.below(3) as usize];
            let (s0, s1) = (pick(&mut rng), pick(&mut rng));
            let s1 = if rng.below(8) == 0 { s0 } else { s1 };
            let index = if rng.below(10) == 0 {
                rng.below(held.len() as u64 + 2)
            } else {
                held.iter().map(|c| c.index).max().unwrap_or(0) + 1 + rng.below(3)
            };
            let chunk = Chunk {
                index,
                kind,
                profile: kind.profile(),
                stripes: [s0, if kind == Data { 0 } else { s1 }],
            };
            let mine = used(&chunk);
            let in_range = mine.iter().all(|&s| s >= DATA_START && s + CB <= data_end);
            let all: Vec<u64> = held
                .iter()
                .flat_map(used)
                .chain(mine.iter().copied())
                .collect();
            // Every pair among the held stripes and the new ones; the held pairs are known good.
            let n_held = all.len() - mine.len();
            let mut clash = false;
            for (i, &a) in all.iter().enumerate() {
                for (j, &b) in all.iter().enumerate().skip(i + 1) {
                    if j >= n_held && a < b + CB && b < a + CB {
                        clash = true;
                    }
                }
            }
            let ok = index != 0 && held.iter().all(|c| c.index != index) && in_range && !clash;
            let got = m.insert(chunk);
            assert_eq!(got.is_ok(), ok, "step {step}: {chunk:?}");
            if ok {
                held.push(chunk);
            }
        }
        // The index holds exactly the stripes of the chunks held, whatever was refused.
        let mut starts: Vec<u64> = held.iter().flat_map(used).collect();
        assert_eq!(m.stripes.len(), starts.len(), "step {step}");
        starts.sort_unstable();
        let mut want = Vec::new();
        let mut at = DATA_START;
        for s in starts {
            if s > at {
                want.push((at, s));
            }
            at = at.max(s + CB);
        }
        if at < data_end {
            want.push((at, data_end));
        }
        assert_eq!(m.free_extents(), want, "step {step}");
    }
}
