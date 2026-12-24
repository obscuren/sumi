//! File data (Task 7): reads, writes and `set_size` against a model; inline files, big and small
//! extents, holes, the zeros after a cut, all-or-nothing writes and replacements; and how file
//! data is let go: a service volume's wiped, a removed volume's freed in the background. Pools of
//! 64 MiB unless a test says otherwise.

use super::check::clean;
use super::pool::{MIB, S, allocated, allocation_matches, copies, opts, tkey, verify_kept_roots};
use super::space;
use super::volume::ROOT;
use crate::chunks::ChunkKind;
use crate::format::BlockPtr;
use crate::pool::Pool;
use crate::quota::Limits;
use crate::sim::{Rng, SimDisk};
use crate::volume::VOLUME_FREE_PER_COMMIT;
use crate::{
    BIG, BLOCK, Damage, DamageKind, Disk, Error, Event, INLINE_MAX, MAX_FILE, Mode, ObjId, ObjKind,
    Owner, ROOT_OBJ, SnapshotKind, SnapshotRequest, Stat, VolId, VolumeKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

const KIB: u64 = 1024;
const PAGE: u64 = BLOCK as u64;
const WINDOW: u64 = PAGE * BIG as u64;
const POOL: u64 = 64 * MIB;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn reopen(p: Pool<SimDisk>) -> Pool<SimDisk> {
    Pool::open(p.into_disk(), Mode::ReadWrite).unwrap()
}

/// A pool of `bytes` with one volume of `kind`.
fn pool(bytes: u64, kind: VolumeKind) -> (Pool<SimDisk>, VolId) {
    let mut p = Pool::format(SimDisk::new(bytes), &opts(0)).unwrap();
    let v = p.create_volume("data", [7; 16], kind, ROOT, S).unwrap();
    (p, v)
}

fn file(p: &mut Pool<SimDisk>, v: VolId, name: &str, now: u64) -> ObjId {
    p.create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, ROOT, now)
        .unwrap()
}

#[test]
fn generation_never_wraps_into_an_existing_identity() {
    let (mut p, v) = pool(32 * MIB, VolumeKind::File);
    let f = file(&mut p, v, "full", S);
    let mut inode = p.inode(v, f).unwrap();
    inode.data_gen = u64::MAX;
    p.put_inode(v, f, &inode).unwrap();
    p.commit(S).unwrap();
    assert_eq!(p.set_size(v, f, 1, S), Err(Error::TooBig));
    assert_eq!(p.write(v, f, 0, b"x", S), Err(Error::TooBig));
    assert_eq!(p.replace_contents(v, f, b"x", S), Err(Error::TooBig));
    assert_eq!(p.replace_contents(v, f, b"", S), Err(Error::TooBig));
    assert_eq!(p.write(v, f, 0, b"", S), Ok(0));
    assert_eq!(p.stat(v, f).unwrap().data_gen, u64::MAX);
    assert!(!p.dirty());
}

/// The whole file, read with a buffer longer than it.
fn contents(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> Vec<u8> {
    let size = p.stat(v, o).unwrap().size as usize;
    let mut buf = vec![0xEE; size + 7];
    assert_eq!(p.read(v, o, 0, &mut buf).unwrap(), size);
    buf.truncate(size);
    buf
}

/// `len` bytes at `off`.
fn read_at(p: &mut Pool<SimDisk>, v: VolId, o: ObjId, off: u64, len: usize) -> Vec<u8> {
    let mut buf = vec![0xEE; len];
    let n = p.read(v, o, off, &mut buf).unwrap();
    buf.truncate(n);
    buf
}

/// A file's extents as (offset, blocks).
fn shape(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> Vec<(u64, u16)> {
    p.file_extents(v, o)
        .unwrap()
        .iter()
        .map(|(off, b)| (*off, b.blocks))
        .collect()
}

/// Blocks allocated in DATA chunks (pending ones included).
fn data_blocks(p: &Pool<SimDisk>) -> u64 {
    let map = p.store.chunks();
    let cb = map.chunk_blocks();
    map.iter()
        .filter(|c| c.kind == ChunkKind::Data)
        .map(|c| {
            let bits = p.store.space().bitmap(c.index).unwrap();
            (0..cb)
                .filter(|b| bits[(b / 8) as usize] & (1 << (b % 8)) != 0)
                .count() as u64
        })
        .sum()
}

/// Non-zero bytes that differ from one `seed` to the next.
fn body(seed: u8, len: u64) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u8).wrapping_mul(31) ^ seed) | 1)
        .collect()
}

/// Verifies every kept root of the pool's disk and that the allocator holds exactly what they
/// need, then gives the pool back reopened.
fn checked(p: Pool<SimDisk>, what: &str) -> Pool<SimDisk> {
    let mut disk = p.into_disk();
    let reached = verify_kept_roots(&mut disk);
    let q = Pool::open(disk, Mode::ReadWrite).unwrap();
    allocation_matches(&q, &reached, what);
    q
}

/// [`checked`] for pools holding much data: only the newest root is read (every copy of every
/// block, file data included, against its checksum). Enough for the allocation: what only an
/// older kept root reaches was released after it, so it is pending.
pub(super) fn checked_newest(p: Pool<SimDisk>, what: &str) -> Pool<SimDisk> {
    let mut disk = p.into_disk();
    let mut reached = BTreeSet::new();
    {
        let mut q = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        for ptr in q.reachable().unwrap() {
            for at in copies(&q, &ptr) {
                let mut buf = vec![0u8; usize::from(ptr.blocks) * BLOCK];
                q.store
                    .disk_mut()
                    .read(at * BLOCK as u64, &mut buf)
                    .unwrap();
                assert_eq!(
                    blake3::hash(&buf).as_bytes(),
                    &ptr.checksum,
                    "{what}: block {} (pool block {at})",
                    ptr.addr
                );
                reached.extend(at..at + u64::from(ptr.blocks));
            }
        }
    }
    let q = Pool::open(disk, Mode::ReadWrite).unwrap();
    allocation_matches(&q, &reached, what);
    q
}

#[test]
fn small_files_live_inline() {
    let (mut p, v) = pool(POOL, VolumeKind::File);
    let f = file(&mut p, v, "small", S);
    p.commit(2 * S).unwrap();
    assert_eq!(data_blocks(&p), 0);

    // 1 000 bytes: inline, no data block.
    let mut want = body(1, 1000);
    p.write(v, f, 0, &want, 3 * S).unwrap();
    assert_eq!(contents(&mut p, v, f), want, "before the commit");
    p.commit(4 * S).unwrap();
    assert_eq!(data_blocks(&p), 0, "a 1 000-byte file takes no data block");
    assert_eq!(shape(&mut p, v, f), vec![]);
    assert_eq!(p.inline_bytes(v, f).unwrap(), Some(want.clone()));
    let mut p = checked(p, "1 000 bytes");
    assert_eq!(contents(&mut p, v, f), want);

    // INLINE_MAX bytes are still inline.
    p.write(v, f, 1000, &[0x11; 24], 5 * S).unwrap();
    want.extend([0x11; 24]);
    assert_eq!(want.len(), INLINE_MAX);
    p.commit(6 * S).unwrap();
    assert_eq!(data_blocks(&p), 0);
    assert_eq!(p.inline_bytes(v, f).unwrap(), Some(want.clone()));

    // One byte more: one 1-block extent, and the inline item is gone.
    p.write(v, f, 1024, &[0x22], 7 * S).unwrap();
    want.push(0x22);
    assert_eq!(contents(&mut p, v, f), want, "before the commit");
    p.commit(8 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), vec![(0, 1)]);
    assert_eq!(p.inline_bytes(v, f).unwrap(), None);
    assert_eq!(data_blocks(&p), 1);
    let mut p = checked(p, "1 025 bytes");
    assert_eq!(contents(&mut p, v, f), want);
    assert_eq!(p.stat(v, f).unwrap().size, 1025);

    // Cut back to 1 000 bytes: inline again, the extent released.
    let old = p.file_extents(v, f).unwrap()[0].1;
    p.set_size(v, f, 1000, 9 * S).unwrap();
    want.truncate(1000);
    let c = p.commit(10 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), vec![]);
    assert_eq!(p.inline_bytes(v, f).unwrap(), Some(want.clone()));
    assert!(p.store.space().pending().contains_key(&(c, old.addr)));
    let mut p = checked(p, "cut back");
    assert_eq!(contents(&mut p, v, f), want);
}

#[test]
fn sequential_writes_make_big_extents() {
    let (mut p, v) = pool(POOL, VolumeKind::File);
    let f = file(&mut p, v, "seq", S);
    let mut want = body(3, MIB);
    for (i, step) in want.chunks(BLOCK).enumerate() {
        p.write(v, f, i as u64 * PAGE, step, 2 * S).unwrap();
        // A commit per window (each call reserves its metadata: Task 8): every window's 32
        // pages are still dirty together when it is written.
        if i % 32 == 31 {
            p.commit(2 * S).unwrap();
        }
    }
    p.commit(3 * S).unwrap();
    let eight: Vec<(u64, u16)> = (0..8).map(|w| (w * WINDOW, BIG)).collect();
    assert_eq!(shape(&mut p, v, f), eight);
    assert_eq!(data_blocks(&p), 256);
    let before = p.file_extents(v, f).unwrap();

    // One page rewritten: its window is read, changed and written whole again.
    let page = body(4, PAGE);
    p.write(v, f, 37 * PAGE, &page, 4 * S).unwrap();
    want[37 * BLOCK..38 * BLOCK].copy_from_slice(&page);
    assert_eq!(contents(&mut p, v, f), want, "before the commit");
    let c = p.commit(5 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), eight);
    let after = p.file_extents(v, f).unwrap();
    for w in 0..8 {
        if w == 1 {
            assert_ne!(after[w].1.addr, before[w].1.addr, "window 1 is new");
        } else {
            assert_eq!(after[w], before[w], "window {w} is untouched");
        }
    }
    // The old one is released: pending under this commit.
    let old = before[1].1;
    assert_eq!(p.store.space().pending().get(&(c, old.addr)), Some(&BIG));
    assert_eq!(data_blocks(&p), 256 + 32);
    let mut p = checked(p, "after the rewrite");
    assert_eq!(contents(&mut p, v, f), want);

    // A few bytes inside a page of another window: read, changed, written whole.
    p.write(v, f, 5 * WINDOW + 100, b"xyz", 6 * S).unwrap();
    want[5 * WINDOW as usize + 100..5 * WINDOW as usize + 103].copy_from_slice(b"xyz");
    p.commit(7 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), eight);
    let mut p = checked(p, "after the small write");
    assert_eq!(contents(&mut p, v, f), want);
}

#[test]
fn sparse_files_take_no_space() {
    let (mut p, v) = pool(POOL, VolumeKind::File);
    let f = file(&mut p, v, "sparse", S);
    let g = 1u64 << 30;
    p.write(v, f, g, &[0x5A], 2 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().size, g + 1);
    for round in 0..2 {
        assert_eq!(read_at(&mut p, v, f, 0, BLOCK), vec![0; BLOCK], "{round}");
        let mut tail = vec![0; 10];
        tail.push(0x5A);
        assert_eq!(read_at(&mut p, v, f, g - 10, 100), tail, "{round}");
        assert_eq!(read_at(&mut p, v, f, g + 1, 100), Vec::<u8>::new());
        let mut rng = Rng::new(5);
        for _ in 0..50 {
            let off = rng.below(g - 300 * KIB);
            assert_eq!(
                read_at(&mut p, v, f, off, 300 * KIB as usize),
                vec![0; 300 * KIB as usize]
            );
        }
        p.commit((3 + round) * S).unwrap();
        assert_eq!(shape(&mut p, v, f), vec![(g, 1)]);
        assert_eq!(data_blocks(&p), 1);
        p = checked(p, "a byte at 1 GiB");
    }
    // Growing it more takes nothing either.
    p.set_size(v, f, 2 * g, 5 * S).unwrap();
    p.commit(6 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), vec![(g, 1)]);
    assert_eq!(data_blocks(&p), 1);
    assert_eq!(read_at(&mut p, v, f, 2 * g - 5, 100), vec![0; 5]);
}

#[derive(Debug, Clone, Copy)]
enum Regrow {
    SetSize,
    Write,
}

#[test]
fn shrink_then_grow_reads_zeros() {
    // Small extents (or inline): written, cut (before or after a commit), committed, grown by
    // `set_size` or by a write past the end.
    for cut in [5u64, 5000] {
        for committed in [false, true] {
            for regrow in [Regrow::SetSize, Regrow::Write] {
                let what = format!("cut {cut}, committed {committed}, {regrow:?}");
                let (mut p, v) = pool(POOL, VolumeKind::File);
                let f = file(&mut p, v, "f", S);
                p.write(v, f, 0, &[0xAB; 10_000], S).unwrap();
                if committed {
                    p.commit(2 * S).unwrap();
                }
                p.set_size(v, f, cut, 3 * S).unwrap();
                let mut want = vec![0xAB; cut as usize];
                assert_eq!(contents(&mut p, v, f), want, "{what}: cut");
                p.commit(4 * S).unwrap();
                match regrow {
                    Regrow::SetSize => {
                        p.set_size(v, f, 10_000, 5 * S).unwrap();
                        want.resize(10_000, 0);
                    }
                    Regrow::Write => {
                        p.write(v, f, 9_000, &[0xCD; 7], 5 * S).unwrap();
                        want.resize(9_000, 0);
                        want.extend([0xCD; 7]);
                    }
                }
                assert_eq!(contents(&mut p, v, f), want, "{what}: grown");
                p.commit(6 * S).unwrap();
                let mut p = checked(p, &what);
                assert_eq!(contents(&mut p, v, f), want, "{what}: reopened");
            }
        }
    }
    // A big extent cut inside its window stays big; the bytes after the cut read zeros.
    for cut in [200_000u64, 3 * 64 * KIB, WINDOW + 1] {
        let what = format!("big, cut {cut}");
        let (mut p, v) = pool(POOL, VolumeKind::File);
        let f = file(&mut p, v, "f", S);
        p.write(v, f, 0, &vec![0xAB; 300 * KIB as usize], S)
            .unwrap();
        p.commit(2 * S).unwrap();
        p.set_size(v, f, cut, 3 * S).unwrap();
        let mut want = vec![0xAB; cut as usize];
        assert_eq!(contents(&mut p, v, f), want, "{what}");
        p.commit(4 * S).unwrap();
        assert_eq!(shape(&mut p, v, f), vec![(0, BIG), (WINDOW, BIG)], "{what}");
        p.set_size(v, f, 300 * KIB, 5 * S).unwrap();
        want.resize(300 * KIB as usize, 0);
        assert_eq!(contents(&mut p, v, f), want, "{what}: grown");
        p.write(v, f, 290 * KIB, &[0xCD; 3], 6 * S).unwrap();
        want[290 * KIB as usize..290 * KIB as usize + 3].copy_from_slice(&[0xCD; 3]);
        p.commit(7 * S).unwrap();
        let mut p = checked(p, &what);
        assert_eq!(contents(&mut p, v, f), want, "{what}: reopened");
    }
}

#[test]
fn writes_are_all_or_nothing() {
    let (mut p, v) = pool(POOL, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    let mut want = body(9, 5000);
    p.write(v, f, 0, &want, S).unwrap();
    p.commit(2 * S).unwrap();
    let st = p.stat(v, f).unwrap();
    let blocks = data_blocks(&p);
    assert_eq!(blocks, 2);

    // Past MAX_FILE: TooBig, nothing changed.
    let refused = [
        (MAX_FILE - 10, 20),
        (MAX_FILE, 1),
        (MAX_FILE - PAGE, 2 * PAGE),
        (u64::MAX, 1),
        (u64::MAX - 3, 8),
    ];
    for (off, len) in refused {
        assert_eq!(
            p.write(v, f, off, &vec![7; len as usize], 3 * S),
            Err(Error::TooBig),
            "{off} {len}"
        );
    }
    assert_eq!(p.set_size(v, f, MAX_FILE + 1, 3 * S), Err(Error::TooBig));
    // Not a file, or not there: refused too.
    assert_eq!(p.write(v, ROOT_OBJ, 0, b"x", 3 * S), Err(Error::IsDir));
    assert_eq!(p.set_size(v, ROOT_OBJ, 9, 3 * S), Err(Error::IsDir));
    assert_eq!(p.read(v, ROOT_OBJ, 0, &mut [0; 4]), Err(Error::IsDir));
    assert_eq!(p.write(v, ObjId(999), 0, b"x", 3 * S), Err(Error::NotFound));
    assert_eq!(p.stat(v, f).unwrap(), st);
    assert_eq!(contents(&mut p, v, f), want);
    p.commit(4 * S).unwrap();
    assert_eq!(data_blocks(&p), blocks, "nothing was written");
    assert_eq!(p.stat(v, f).unwrap(), st);

    // A damaged extent a write must read: the error, nothing changed; the file's other pages
    // still read, and a write over the whole page needs no read.
    let page1 = p.file_extents(v, f).unwrap()[1].1;
    for at in copies(&p, &page1) {
        p.disk_mut().corrupt(at * BLOCK as u64 + 9, &[0xFF]);
    }
    let damaged: Result<(), Error> = Err(Error::Damaged(Damage {
        addr: page1.addr,
        what: DamageKind::Checksum,
        vol: Some(v),
        obj: Some(f),
    }));
    assert_eq!(p.write(v, f, PAGE + 4, b"abc", 5 * S), damaged.map(|()| 3));
    assert_eq!(p.set_size(v, f, PAGE + 10, 5 * S), damaged);
    assert_eq!(p.stat(v, f).unwrap(), st);
    assert_eq!(read_at(&mut p, v, f, 0, BLOCK), want[..BLOCK]);
    assert_eq!(p.read(v, f, PAGE, &mut [0; 8]), damaged.map(|()| 8));
    let fresh = body(10, PAGE);
    p.write(v, f, PAGE, &fresh, 6 * S).unwrap();
    want.resize(2 * BLOCK, 0);
    want[BLOCK..].copy_from_slice(&fresh);
    p.commit(7 * S).unwrap();
    assert_eq!(contents(&mut p, v, f), want);

    // The last bytes a file can hold.
    p.write(v, f, MAX_FILE - 3, b"end", 8 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().size, MAX_FILE);
    p.commit(9 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(read_at(&mut p, v, f, MAX_FILE - 5, 100), b"\0\0end");
    assert_eq!(read_at(&mut p, v, f, MAX_FILE, 100), Vec::<u8>::new());
    assert_eq!(read_at(&mut p, v, f, u64::MAX, 100), Vec::<u8>::new());
    assert_eq!(
        shape(&mut p, v, f),
        vec![(0, 1), (PAGE, 1), (MAX_FILE - PAGE, 1)]
    );
    p.set_size(v, f, 0, 10 * S).unwrap();
    p.commit(11 * S).unwrap();
    assert_eq!(shape(&mut p, v, f), vec![]);
    assert_eq!(contents(&mut p, v, f), Vec::<u8>::new());
}

/// The sizes a replacement is tried with: around every edge of how a file is kept, and the most
/// one save carries.
const REPLACED_BY: [u64; 7] = [
    0,
    1,
    INLINE_MAX as u64,
    INLINE_MAX as u64 + 1,
    PAGE,
    PAGE + 1,
    96 * KIB,
];

#[test]
fn replacing_changes_everything_but_who_and_what_the_file_is() {
    // Every old file (empty, inline, small extents, one BIG extent, 24 of them) by every new
    // size, with and without changes of the same file since the last commit.
    let owner = Owner {
        uid: 501,
        gid: 20,
        mode: 0o640,
    };
    for old in [0, 100, 5000, WINDOW, 3 * MIB] {
        for new in REPLACED_BY {
            for dirty in [false, true] {
                let what = format!("{old} bytes by {new}, dirty {dirty}");
                let (mut p, v) = pool(32 * MIB, VolumeKind::File);
                let f = p
                    .create(v, ROOT_OBJ, b"f", ObjKind::File, owner, S)
                    .unwrap();
                let other = file(&mut p, v, "other", S);
                p.write(v, f, 0, &body(1, old), S).unwrap();
                p.write(v, other, 0, &body(2, 9000), S).unwrap();
                p.commit(2 * S).unwrap();
                if dirty {
                    // In the middle (of a BIG extent's window, where there is one) and past the
                    // end.
                    p.write(v, f, old / 2, b"changed", 3 * S).unwrap();
                    p.write(v, f, old + 6000, b"longer", 3 * S).unwrap();
                }
                let before = p.stat(v, f).unwrap();
                let bytes = body(3, new);
                let writes = p.disk_mut().writes();
                p.replace_contents(v, f, &bytes, 4 * S).unwrap();
                assert_eq!(
                    p.disk_mut().writes(),
                    writes,
                    "{what}: only a commit writes"
                );
                let want = Stat {
                    size: new,
                    mtime_ns: 4 * S,
                    ctime_ns: 4 * S,
                    data_gen: before.data_gen + 1,
                    ..before
                };
                assert_eq!((want.uid, want.gid, want.mode), (501, 20, 0o640), "{what}");
                assert_eq!(p.stat(v, f), Ok(want), "{what}");
                assert!(contents(&mut p, v, f) == bytes, "{what}: before the commit");
                p.commit(5 * S).unwrap();
                assert_eq!(p.overruns(), 0, "{what}");
                assert_eq!(p.stat(v, f), Ok(want), "{what}: committed");
                assert!(contents(&mut p, v, f) == bytes, "{what}: committed");
                // It is kept as any file of its size: inline, or a block for each page.
                let inline = new <= INLINE_MAX as u64;
                let blocks = if inline { 0 } else { new.div_ceil(PAGE) };
                assert_eq!(shape(&mut p, v, f).len() as u64, blocks, "{what}");
                let item = p.inline_bytes(v, f).unwrap();
                assert_eq!(item, (inline && new > 0).then(|| bytes.clone()), "{what}");
                let mut p = reopen(p);
                assert_eq!(p.lookup(v, ROOT_OBJ, b"f"), Ok(Some(f)), "{what}");
                assert_eq!(p.stat(v, f), Ok(want), "{what}: reopened");
                assert!(contents(&mut p, v, f) == bytes, "{what}: reopened");
                assert!(contents(&mut p, v, other) == body(2, 9000), "{what}");
                clean(&mut p, &what);
            }
        }
    }
}

#[test]
fn replacing_by_the_same_bytes_or_by_nothing_is_a_change() {
    // Unlike a write of nothing or a cut to the same size: who replaces a file has saved it.
    let (mut p, v) = pool(32 * MIB, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    let bytes = body(1, 5000);
    let mut t = 2 * S;
    let mut generation = p.stat(v, f).unwrap().data_gen;
    for data in [&bytes[..], &bytes, &[], &[]] {
        p.replace_contents(v, f, data, t).unwrap();
        generation += 1;
        p.commit(t).unwrap();
        let st = p.stat(v, f).unwrap();
        assert_eq!((st.data_gen, st.mtime_ns, st.ctime_ns), (generation, t, t));
        assert_eq!(contents(&mut p, v, f), data);
        t += S;
    }
    // Several between two commits: each counts, the last one stands.
    for seed in 0..5 {
        p.replace_contents(v, f, &body(seed, 9000 - u64::from(seed)), t)
            .unwrap();
    }
    assert_eq!(p.stat(v, f).unwrap().data_gen, generation + 5);
    p.commit(t).unwrap();
    assert_eq!(p.overruns(), 0);
    let mut p = checked(p, "several between two commits");
    assert_eq!(contents(&mut p, v, f), body(4, 8996));
}

#[test]
fn nothing_of_the_old_contents_comes_back() {
    // Growing a replaced file reads zeros after the new bytes, whatever the old one held there:
    // in the same page, in the same window, in later ones; before a commit and after it.
    for old in [900, 3 * PAGE, 2 * WINDOW] {
        for new in [0, 10, 5000] {
            for committed in [false, true] {
                let what = format!("{old} by {new}, committed {committed}");
                let (mut p, v) = pool(32 * MIB, VolumeKind::File);
                let f = file(&mut p, v, "f", S);
                p.write(v, f, 0, &body(1, old), S).unwrap();
                p.commit(2 * S).unwrap();
                p.replace_contents(v, f, &body(2, new), 3 * S).unwrap();
                if committed {
                    p.commit(3 * S).unwrap();
                }
                p.set_size(v, f, 3 * WINDOW, 4 * S).unwrap();
                let mut want = body(2, new);
                want.resize(3 * WINDOW as usize, 0);
                assert!(contents(&mut p, v, f) == want, "{what}");
                p.commit(5 * S).unwrap();
                assert_eq!(p.overruns(), 0, "{what}");
                let mut p = checked(p, &what);
                assert!(contents(&mut p, v, f) == want, "{what}: reopened");
            }
        }
    }
}

#[test]
fn a_damaged_file_can_be_replaced() {
    // Nothing of the old contents is read, so a file whose data is lost can be saved over.
    let (mut p, v) = pool(32 * MIB, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    p.write(v, f, 0, &body(1, WINDOW + 5000), S).unwrap();
    p.commit(2 * S).unwrap();
    for (_, e) in p.file_extents(v, f).unwrap() {
        for at in copies(&p, &e) {
            p.disk_mut().corrupt(at * BLOCK as u64 + 9, &[0xFF]);
        }
    }
    assert!(p.read(v, f, 0, &mut [0; 8]).is_err());
    let bytes = body(2, 70 * KIB);
    p.replace_contents(v, f, &bytes, 3 * S).unwrap();
    assert!(contents(&mut p, v, f) == bytes);
    p.commit(4 * S).unwrap();
    let mut p = reopen(p);
    assert!(contents(&mut p, v, f) == bytes);
}

#[test]
fn a_folder_is_refused() {
    let (mut p, v) = pool(32 * MIB, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    p.commit(S).unwrap();
    let root = p.stat(v, ROOT_OBJ).unwrap();
    for data in [&b"x"[..], b""] {
        assert_eq!(
            p.replace_contents(v, ROOT_OBJ, data, 2 * S),
            Err(Error::IsDir)
        );
        assert_eq!(
            p.replace_contents(v, ObjId(999), data, 2 * S),
            Err(Error::NotFound)
        );
    }
    assert_eq!(p.stat(v, ROOT_OBJ), Ok(root));
    assert!(!p.dirty());
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(p.replace_contents(v, f, b"x", 3 * S), Err(Error::ReadOnly));
}

#[test]
fn replacing_leaves_snapshots_and_clones_alone() {
    // Old files the replacement lets go of extent by extent (BIG and small ones, 32 at most) and
    // as a range split off the tree (more), each shared with a clone and held by a snapshot.
    for (name, pages, gap) in [
        ("whole", 40, 1),
        ("32", 32, 2),
        ("33", 33, 2),
        ("300", 300, 2),
    ] {
        for new in [0, 100, 96 * KIB] {
            let what = format!("{name} by {new}");
            let (mut p, v) = pool(POOL, VolumeKind::File);
            let f = file(&mut p, v, "f", S);
            for i in 0..pages {
                p.write(v, f, i * gap * PAGE, &body(i as u8, PAGE), S)
                    .unwrap();
                if i % 64 == 63 {
                    p.commit(S).unwrap();
                }
            }
            p.commit(2 * S).unwrap();
            let old = contents(&mut p, v, f);
            let g = p.clone_file(v, f, ROOT_OBJ, b"g", ROOT, 3 * S).unwrap();
            let point = p
                .create_snapshot_set(
                    SnapshotRequest {
                        members: &[v],
                        principal: 501,
                        set: [4; 16],
                        kind: SnapshotKind::Manual,
                        utc_ns: Some(4 * S),
                        bucket: 0,
                        label: b"",
                    },
                    4 * S,
                    || Ok([5; 16]),
                )
                .unwrap()
                .members[0];
            let saved = |p: &mut Pool<SimDisk>, o: ObjId| {
                let reader = p.open_snapshot(point).unwrap();
                let mut buf = vec![0; old.len() + 1];
                assert_eq!(p.snapshot_read(&reader, o, 0, &mut buf), Ok(old.len()));
                buf.truncate(old.len());
                assert!(buf == old, "{what}: the snapshot of {o:?}");
            };
            let bytes = body(0xA5, new);
            p.replace_contents(v, f, &bytes, 5 * S).unwrap();
            // Before the commit, after it, and while later commits let go of a split range.
            for round in 0..60 {
                assert!(contents(&mut p, v, f) == bytes, "{what}: {round}");
                assert!(contents(&mut p, v, g) == old, "{what}: the clone, {round}");
                saved(&mut p, f);
                p.commit((6 + round) * S).unwrap();
                assert_eq!(p.overruns(), 0, "{what}: {round}");
                if !p.has_background_work() && round > 1 {
                    break;
                }
            }
            assert!(!p.has_background_work(), "{what}");
            // The clone replaced too: the snapshot alone still has the old bytes.
            p.replace_contents(v, g, &bytes, 70 * S).unwrap();
            for round in 0..60 {
                p.commit((71 + round) * S).unwrap();
                assert_eq!(p.overruns(), 0, "{what}: {round}");
            }
            let mut p = reopen(p);
            assert!(
                contents(&mut p, v, g) == bytes,
                "{what}: the clone replaced"
            );
            saved(&mut p, f);
            saved(&mut p, g);
            clean(&mut p, &what);
        }
    }
}

/// [`Pool::replace_contents`] refused for room: the error, and nothing changed.
fn replacement_refused(p: &mut Pool<SimDisk>, v: VolId, o: ObjId, len: u64, what: &str) {
    let (st, old) = (p.stat(v, o).unwrap(), contents(p, v, o));
    let (held, dirty) = (p.store.space().reserved(), p.dirty_blocks());
    let now = st.mtime_ns + S;
    assert_eq!(
        p.replace_contents(v, o, &body(0x77, len), now),
        Err(Error::NoSpace),
        "{what}: {len} bytes"
    );
    assert!(!p.is_failed(), "{what}");
    assert_eq!(p.stat(v, o), Ok(st), "{what}: {len} bytes");
    assert!(contents(p, v, o) == old, "{what}: {len} bytes");
    assert_eq!(p.store.space().reserved(), held, "{what}: {len} bytes");
    assert_eq!(p.dirty_blocks(), dirty, "{what}: {len} bytes");
}

#[test]
fn a_replacement_that_does_not_fit_changes_nothing() {
    // The volume at its quota.
    let (mut p, v) = pool(32 * MIB, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    p.write(v, f, 0, &body(1, 20 * PAGE), S).unwrap();
    p.commit(2 * S).unwrap();
    let set = |p: &mut Pool<SimDisk>, limit| {
        let limits = Limits {
            limit,
            ..Default::default()
        };
        p.set_limits(v, limits, 3 * S).unwrap()
    };
    let charged = set(&mut p, 0).charged();
    set(&mut p, charged);
    replacement_refused(&mut p, v, f, 24 * PAGE, "quota");
    assert!(p.take_quota_refusal());
    // With changes of the file not committed yet, which stay.
    p.write(v, f, 100, b"typed", 4 * S).unwrap();
    replacement_refused(&mut p, v, f, 24 * PAGE, "quota, dirty");
    p.commit(5 * S).unwrap();
    let mut want = body(1, 20 * PAGE);
    want[100..105].copy_from_slice(b"typed");
    let mut p = reopen(p);
    assert!(contents(&mut p, v, f) == want);
    // The old contents make room for as many new ones: they are not charged twice.
    want = body(2, 20 * PAGE);
    p.replace_contents(v, f, &want, 6 * S).unwrap();
    p.commit(6 * S).unwrap();
    // Over a lowered limit, one that takes less still goes through.
    assert!(set(&mut p, charged / 2).over_limit());
    want.truncate(15 * BLOCK);
    p.replace_contents(v, f, &want, 7 * S).unwrap();
    p.commit(7 * S).unwrap();
    // A snapshot goes on holding the old contents, so now they are.
    set(&mut p, 0);
    let request = SnapshotRequest {
        members: &[v],
        principal: 501,
        set: [4; 16],
        kind: SnapshotKind::Manual,
        utc_ns: Some(8 * S),
        bucket: 0,
        label: b"",
    };
    p.create_snapshot_set(request, 8 * S, || Ok([5; 16]))
        .unwrap();
    let charged = set(&mut p, 0).charged();
    set(&mut p, charged + 10 * PAGE);
    replacement_refused(&mut p, v, f, 15 * PAGE, "quota, snapshot");
    let mut p = reopen(p);
    assert!(contents(&mut p, v, f) == want);
    clean(&mut p, "quota");

    // The pool full, to the last block a normal call may take.
    let mut t = S;
    let (mut p, v) = space::pool(&mut t);
    let files = space::fill(&mut p, v, "big", WINDOW, 8, &mut t);
    space::fill(&mut p, v, "page", PAGE, 8, &mut t);
    let small = space::fill(&mut p, v, "none", 0, 8, &mut t);
    for len in [0, 1, PAGE, 96 * KIB] {
        replacement_refused(&mut p, v, files[3].1, len, "full");
        replacement_refused(&mut p, v, small[0].1, len, "full, an empty file");
    }
    space::commit(&mut p, &mut t);
    let mut p = reopen(p);
    assert!(contents(&mut p, v, files[3].1) == files[3].2);
    clean(&mut p, "full");
    // Files deleted and their blocks free again, it goes through.
    for (name, _, _) in &files[4..40] {
        p.unlink(v, ROOT_OBJ, name, t).unwrap();
        space::commit(&mut p, &mut t);
    }
    for _ in 0..70 {
        space::commit(&mut p, &mut t);
    }
    let bytes = body(9, 96 * KIB);
    p.replace_contents(v, files[3].1, &bytes, t).unwrap();
    space::commit(&mut p, &mut t);
    let mut p = checked_newest(p, "room again");
    assert!(contents(&mut p, v, files[3].1) == bytes);
}

#[test]
fn replacing_the_same_file_forever_uses_no_more_space() {
    // What the file and its volume take is the same after every commit. The pool's free blocks
    // are not: what a replacement lets go of waits 64 commits (K4), so they fall until the first
    // of it comes back and stand still from then on, but for a few of the pool's own metadata.
    // Losing one block a replacement would show as 400.
    let (mut p, v) = pool(POOL, VolumeKind::File);
    let f = file(&mut p, v, "f", S);
    let mut live = BTreeMap::new();
    let mut free = BTreeMap::new();
    for i in 1..=500u64 {
        let now = 10 * i * S;
        p.replace_contents(v, f, &body(i as u8, 96 * KIB), now)
            .unwrap();
        let n = p.commit(now).unwrap();
        assert_eq!(p.overruns(), 0, "{i}");
        live.insert(i, p.volume_usage(v, n).unwrap().charged());
        free.insert(i, (p.usage().free_blocks, unheld(&p)));
    }
    assert!(live.range(10..).all(|(_, &x)| x == live[&10]), "{live:?}");
    let settled = free[&100];
    for (i, now) in free.range(100..) {
        assert!(now.0.abs_diff(settled.0) <= 32, "{i}: {now:?} {settled:?}");
        assert!(now.1.abs_diff(settled.1) <= 4, "{i}: {now:?} {settled:?}");
    }
    let mut p = checked_newest(p, "500 replacements");
    assert!(contents(&mut p, v, f) == body(500u64 as u8, 96 * KIB));
    clean(&mut p, "500 replacements");
}

/// A model of the files: (volume, object) -> bytes.
type Files = BTreeMap<(VolId, ObjId), Vec<u8>>;

fn check_files(p: &mut Pool<SimDisk>, m: &Files, what: &str) {
    for (&(v, o), want) in m {
        assert_eq!(
            p.stat(v, o).unwrap().size,
            want.len() as u64,
            "{what}: {o:?}"
        );
        assert!(contents(p, v, o) == *want, "{what}: {o:?} differs");
    }
}

/// `ops` random writes, cuts, growths, replacements, reads and unlinks on 20 files in two volumes
/// (one a service volume), with offsets up to `max_off`; commits 10 s apart every 25 operations,
/// a reopen every 10 commits and a full check every 40.
pub(super) fn model_run(ops: u64, seed: u64, max_off: u64) {
    let mut rng = Rng::new(seed);
    let mut p = Pool::format(SimDisk::new(512 * MIB), &opts(0)).unwrap();
    let vols = [
        p.create_volume("files", [1; 16], VolumeKind::File, ROOT, S)
            .unwrap(),
        p.create_volume("service", [2; 16], VolumeKind::Service, ROOT, S)
            .unwrap(),
    ];
    let mut m = Files::new();
    let mut names: BTreeMap<(VolId, ObjId), String> = BTreeMap::new();
    for i in 0..20u64 {
        let v = vols[(i % 2) as usize];
        let name = format!("f{i}");
        let o = file(&mut p, v, &name, S);
        m.insert((v, o), Vec::new());
        names.insert((v, o), name);
    }
    let mut t = 10 * S;
    let mut commits = 0u64;
    let mut done = [0u64; 6];
    for op in 0..ops {
        let keys: Vec<(VolId, ObjId)> = m.keys().copied().collect();
        let (v, o) = keys[rng.below(keys.len() as u64) as usize];
        let size = m[&(v, o)].len() as u64;
        let what = format!("seed {seed} op {op}");
        match rng.below(100) {
            0..=54 => {
                let len = match rng.below(10) {
                    0..=3 => rng.below(2 * PAGE + 1),
                    4..=6 => rng.below(64 * KIB + 1),
                    _ => rng.below(300 * KIB + 1),
                };
                let off = match rng.below(4) {
                    0 => rng.below(max_off / WINDOW) * WINDOW,
                    1 => rng.below(max_off / PAGE) * PAGE,
                    2 => size.saturating_sub(rng.below(8 * KIB)),
                    _ => rng.below(max_off),
                };
                let mut data = vec![0u8; len as usize];
                rng.fill(&mut data);
                assert_eq!(p.write(v, o, off, &data, t), Ok(data.len()), "{what}");
                let f = m.get_mut(&(v, o)).unwrap();
                let end = (off + len) as usize;
                if f.len() < end {
                    f.resize(end, 0);
                }
                f[off as usize..end].copy_from_slice(&data);
                done[0] += 1;
            }
            55..=64 => {
                let to = match rng.below(6) {
                    0 => rng.below(INLINE_MAX as u64 + 1),
                    1 => size + rng.below(256 * KIB),
                    2 => rng.below(size + 1),
                    _ => size - rng.below(size / 8 + 1),
                };
                p.set_size(v, o, to, t).unwrap();
                m.get_mut(&(v, o)).unwrap().resize(to as usize, 0);
                done[1] += 1;
            }
            65..=94 => {
                let off = rng.below(size + 8 * KIB);
                let len = rng.below(300 * KIB) as usize;
                let got = read_at(&mut p, v, o, off, len);
                let f = &m[&(v, o)];
                let lo = (off as usize).min(f.len());
                let hi = (off as usize + len).min(f.len());
                assert!(got == f[lo..hi], "{what}: read {off} +{len} of {o:?}");
                done[2] += 1;
            }
            95..=96 => {
                let name = names.remove(&(v, o)).unwrap();
                p.unlink(v, ROOT_OBJ, name.as_bytes(), t).unwrap();
                m.remove(&(v, o));
                let n = file(&mut p, v, &name, t);
                m.insert((v, n), Vec::new());
                names.insert((v, n), name);
                done[3] += 1;
            }
            97..=98 => {
                let len = match rng.below(4) {
                    0 => rng.below(INLINE_MAX as u64 + 1),
                    1 => rng.below(2 * PAGE + 1),
                    2 => rng.below(96 * KIB + 1),
                    _ => rng.below(300 * KIB + 1),
                };
                let mut data = vec![0u8; len as usize];
                rng.fill(&mut data);
                assert_eq!(p.replace_contents(v, o, &data, t), Ok(()), "{what}");
                m.insert((v, o), data);
                done[5] += 1;
            }
            _ => {
                assert_eq!(p.stat(v, o).unwrap().size, size, "{what}");
                done[4] += 1;
            }
        }
        if op % 25 == 24 {
            p.commit(t).unwrap();
            // No commit draws more blocks of a kind (data blocks included) than the calls
            // since the last one reserved.
            assert_eq!(p.overruns(), 0, "{what}: commit {commits}");
            t += 10 * S;
            commits += 1;
            clean(&mut p, &format!("commit {commits}"));
            if commits.is_multiple_of(40) {
                p = checked_newest(p, &format!("commit {commits}"));
                check_files(&mut p, &m, &format!("commit {commits}"));
            } else if commits.is_multiple_of(10) {
                p = reopen(p);
                clean(&mut p, &format!("reopen at commit {commits}"));
                check_files(&mut p, &m, &format!("reopen at commit {commits}"));
            }
        }
    }
    p.commit(t).unwrap();
    assert_eq!(p.overruns(), 0, "the last commit");
    let mut p = checked_newest(p, "the end");
    check_files(&mut p, &m, "the end");
    // Each kind of operation ran often enough to matter.
    assert!(
        done[0] > ops / 3 && done[1] > ops / 20 && done[2] > ops / 5 && done[3] > 0 && done[5] > 0,
        "{done:?}"
    );
}

#[test]
fn data_matches_a_model() {
    model_run(
        env_u64("KURAFS_ITERS", 3_000),
        env_u64("KURAFS_SEED", 1),
        8 * MIB,
    );
}

#[test]
#[ignore = "5 seeds of 20 000 operations; run in release"]
fn data_matches_a_model_long() {
    for seed in 2..7 {
        std::println!("data model seed {seed}");
        model_run(20_000, seed, 8 * MIB);
    }
}

/// For every released extent that is free now (just made free: nothing has been written since),
/// checks each copy on the durable image: zeros for a service volume, its old bytes otherwise;
/// drops the checked ones.
fn check_freed(p: &Pool<SimDisk>, released: &mut Vec<(BlockPtr, Vec<u64>)>, kind: VolumeKind) {
    let pending: BTreeSet<u64> = p.store.space().pending().keys().map(|&(_, a)| a).collect();
    let cb = p.store.chunks().chunk_blocks();
    let used = |addr: u64| match p.store.space().bitmap(addr / cb) {
        Some(bits) => {
            let b = addr % cb;
            bits[(b / 8) as usize] & (1 << (b % 8)) != 0
        }
        None => false,
    };
    let mut left = Vec::new();
    for (b, at_copies) in released.drain(..) {
        let span = b.addr..b.addr + u64::from(b.blocks);
        if pending.contains(&b.addr) || span.clone().any(used) {
            left.push((b, at_copies));
            continue;
        }
        for &at in &at_copies {
            let off = (at * BLOCK as u64) as usize;
            let bytes = &p.store.disk().image()[off..off + usize::from(b.blocks) * BLOCK];
            if kind == VolumeKind::Service {
                assert!(
                    bytes.iter().all(|&x| x == 0),
                    "extent {} (pool block {at}) was freed unwiped",
                    b.addr
                );
            } else {
                assert_eq!(
                    blake3::hash(bytes).as_bytes(),
                    &b.checksum,
                    "extent {} (pool block {at}) was written",
                    b.addr
                );
            }
        }
    }
    *released = left;
}

/// Data a volume of `kind` lets go of in each way (overwritten, cut by `set_size`, unlinked,
/// replaced),
/// followed until every released extent is free; returns how many it checked.
fn data_wipe(kind: VolumeKind) -> usize {
    let (mut p, v) = pool(POOL, kind);
    let files = [
        file(&mut p, v, "rewritten", S),
        file(&mut p, v, "cut", S),
        file(&mut p, v, "unlinked", S),
        file(&mut p, v, "replaced", S),
    ];
    for (i, &o) in files.iter().enumerate() {
        p.write(v, o, 0, &body(i as u8, 300 * KIB), S).unwrap();
    }
    p.commit(10 * S).unwrap();
    let old: Vec<BlockPtr> = files
        .iter()
        .flat_map(|&o| p.file_extents(v, o).unwrap())
        .map(|e| e.1)
        .collect();
    // 300 KiB: two big extents and 11 small ones each.
    assert_eq!(old.len(), 4 * 13);
    p.write(v, files[0], 0, &body(7, 300 * KIB), 11 * S)
        .unwrap();
    p.set_size(v, files[1], 5000, 11 * S).unwrap();
    p.unlink(v, ROOT_OBJ, b"unlinked", 11 * S).unwrap();
    p.replace_contents(v, files[3], &body(8, 5000), 11 * S)
        .unwrap();
    let c = p.commit(20 * S).unwrap();
    let pending = p.store.space().pending().clone();
    for b in &old {
        assert_eq!(
            pending.get(&(c, b.addr)),
            Some(&b.blocks),
            "{} is released",
            b.addr
        );
    }
    let mut released: Vec<(BlockPtr, Vec<u64>)> =
        old.into_iter().map(|b| (b, copies(&p, &b))).collect();
    let total = released.len();
    let mut t = 30 * S;
    for c in 0..120 {
        if c == 30 {
            // The wipe flags come back from disk.
            p = reopen(p);
            check_freed(&p, &mut released, kind);
        }
        p.commit(t).unwrap();
        t += 10 * S;
        check_freed(&p, &mut released, kind);
        if released.is_empty() {
            return total;
        }
    }
    panic!("{} released extents never became free", released.len());
}

#[test]
fn service_blocks_are_zeroed_on_release() {
    assert_eq!(data_wipe(VolumeKind::Service), 52);
    assert_eq!(data_wipe(VolumeKind::File), 52);
}

/// Extents with the pool blocks of their copies.
type Placed = Vec<(BlockPtr, Vec<u64>)>;

/// M-3: `dirty_blocks` counts what the next commit writes from memory: the dirty data pages
/// plus the dirty tree nodes, 0 right after a commit, and it still answers on a failed pool.
#[test]
fn dirty_blocks_counts_what_the_next_commit_writes() {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    assert_eq!(p.dirty_blocks(), 0);
    let v = p
        .create_volume("data", [7; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let o = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    assert!(p.dirty_blocks() > 0);
    p.commit(S).unwrap();
    assert_eq!(p.dirty_blocks(), 0);
    // Five pages: five data pages, and the inode's leaf with the nodes above it.
    p.write(v, o, 0, &body(1, 5 * PAGE), S).unwrap();
    let d = p.dirty_blocks();
    assert!(d > 5, "{d}");
    // Five more pages of the same file: only the pages are new.
    p.write(v, o, 10 * PAGE, &body(2, 5 * PAGE), S).unwrap();
    assert_eq!(p.dirty_blocks(), d + 5);
    p.commit(2 * S).unwrap();
    assert_eq!(p.dirty_blocks(), 0);
    // Read-only: nothing is ever dirty.
    let mut q = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(contents(&mut q, v, o).len() as u64, 15 * PAGE);
    assert_eq!(q.dirty_blocks(), 0);
}

/// A service volume's file of 300 KiB (two big extents, 11 small ones) written over in commit
/// `c`: its old extents are pending under `c`, to be wiped. Returns the pool, `c`, the old
/// extents with every mapped stripe, and the next commit's time.
fn released_service_data() -> (Pool<SimDisk>, u64, Placed, u64) {
    let (mut p, v) = pool(POOL, VolumeKind::Service);
    let o = file(&mut p, v, "f", S);
    p.write(v, o, 0, &body(1, 300 * KIB), S).unwrap();
    p.commit(10 * S).unwrap();
    let old: Placed = p
        .file_extents(v, o)
        .unwrap()
        .into_iter()
        .map(|e| (e.1, copies(&p, &e.1)))
        .collect();
    assert_eq!(old.len(), 13);
    let count = if crate::format::STAGE6 { 2 } else { 1 };
    assert!(old.iter().all(|(_, at)| at.len() == count));
    p.write(v, o, 0, &body(2, 300 * KIB), 11 * S).unwrap();
    let c = p.commit(20 * S).unwrap();
    (p, c, old, 30 * S)
}

/// Commits 10 s apart from `*t` until every extent of `free` is no longer pending under `c`;
/// every commit must go through. Returns the last commit's events.
fn commit_until_free(
    p: &mut Pool<SimDisk>,
    c: u64,
    free: &[(BlockPtr, Vec<u64>)],
    t: &mut u64,
) -> Vec<Event> {
    for _ in 0..100 {
        p.commit(*t).unwrap();
        *t += 10 * S;
        let events = p.take_events();
        let pending = p.store.space().pending();
        if free
            .iter()
            .all(|(b, _)| !pending.contains_key(&(c, b.addr)))
        {
            return events;
        }
    }
    panic!("the list of {c} never came due");
}

/// Whether this copy still holds the old bytes on the durable image.
fn unwiped(p: &Pool<SimDisk>, b: &BlockPtr, at: u64) -> bool {
    let off = (at * PAGE) as usize;
    let bytes = &p.store.disk().image()[off..off + usize::from(b.blocks) * BLOCK];
    blake3::hash(bytes).as_bytes() == &b.checksum
}

/// R26 (I-1): the zero write of one released service extent fails when it comes due. The
/// commit goes through and the pool stays usable; that extent stays pending with its wipe
/// flag, its old bytes unwiped (never freed unzeroed), and its list holds it alone; the rest
/// come free, zeroed. Every commit tries again; once the disk takes writes, one frees it zeroed.
#[test]
fn a_wipe_that_fails_at_commit_stays_pending() {
    failed_service_stripe(0);
    if crate::format::STAGE6 {
        failed_service_stripe(1);
    }
}

fn failed_service_stripe(copy: usize) {
    let (mut p, c, mut old, mut t) = released_service_data();
    let (stuck, at) = old.pop().unwrap();
    assert_eq!(stuck.blocks, 1);
    p.disk_mut().fail_writes(at[copy] * PAGE, PAGE);
    let events = commit_until_free(&mut p, c, &old, &mut t);
    assert!(!p.is_failed());
    assert!(
        events.contains(&Event::WipeFailed { addr: stuck.addr }),
        "{events:?}"
    );
    assert_eq!(p.store.space().pending().get(&(c, stuck.addr)), Some(&1));
    assert!(p.store.space().wipes(stuck.addr));
    assert!(unwiped(&p, &stuck, at[copy]));
    check_freed(&p, &mut old, VolumeKind::Service);
    assert!(old.is_empty(), "{} not freed", old.len());
    clean(&mut p, "the wipe failed");

    // Still refused: the next commit tries again, and its list now holds only that extent.
    p.commit(t).unwrap();
    t += 10 * S;
    let events = p.take_events();
    assert!(events.contains(&Event::WipeFailed { addr: stuck.addr }));
    assert_eq!(p.store.space().pending().get(&(c, stuck.addr)), Some(&1));
    assert!(unwiped(&p, &stuck, at[copy]));
    clean(&mut p, "the wipe failed twice");
    let mut p = reopen(p);
    clean(&mut p, "the wipe failed, reopened");
    assert_eq!(p.store.space().pending().get(&(c, stuck.addr)), Some(&1));
    assert!(p.store.space().wipes(stuck.addr));

    // Writes work again: the next commit wipes it, then frees it.
    p.disk_mut().heal_writes();
    p.take_events();
    p.commit(t).unwrap();
    assert!(p.take_events().is_empty());
    let mut left = vec![(stuck, at)];
    check_freed(&p, &mut left, VolumeKind::Service);
    assert!(left.is_empty(), "the stuck extent was not freed");
    clean(&mut p, "wiped at last");
    let mut p = reopen(p);
    clean(&mut p, "wiped at last, reopened");
}

/// R26 (I-1): the same at open. The open finds the list of `c` pending again (released after
/// the last commit, its items go in the next one) and releases it at once; one extent's zero
/// write fails. The read-write open goes through, the extent stays pending; once the disk takes
/// writes, a commit frees it zeroed.
#[test]
fn a_wipe_that_fails_at_open_never_fails_it() {
    let (mut p, c, mut old, mut t) = released_service_data();
    commit_until_free(&mut p, c, &old, &mut t);
    let (stuck, at) = old.pop().unwrap();
    let mut disk = p.into_disk();
    disk.fail_writes(at[0] * PAGE, PAGE);
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let events = p.take_events();
    assert!(
        events.contains(&Event::WipeFailed { addr: stuck.addr }),
        "{events:?}"
    );
    assert!(!p.is_failed());
    assert_eq!(p.store.space().pending().get(&(c, stuck.addr)), Some(&1));
    assert!(p.store.space().wipes(stuck.addr));
    clean(&mut p, "opened, the wipe failed");
    p.commit(t).unwrap();
    t += 10 * S;
    assert!(
        p.take_events()
            .contains(&Event::WipeFailed { addr: stuck.addr })
    );
    clean(&mut p, "opened, the wipe failed, one commit on");

    p.disk_mut().heal_writes();
    p.commit(t).unwrap();
    let mut left = vec![(stuck, at)];
    check_freed(&p, &mut left, VolumeKind::Service);
    assert!(left.is_empty(), "the stuck extent was not freed");
    clean(&mut p, "wiped at last");
}

/// R26 (I-1): the flush after the wipes' zero writes fails. The commit goes through; every
/// extent of that batch stays pending with its wipe flag (whether its zeros landed is not
/// known); the next commit wipes them again and frees them.
#[test]
fn a_flush_that_fails_after_the_wipes_keeps_them_pending() {
    let (mut p, c, mut old, mut t) = released_service_data();
    // Commits 10 s apart: the list of `c` comes due in commit (c - 1) + 64 (R13). That commit
    // writes no tree, only its slot (R32), so its second flush (after its slot) is the wipes'.
    let due = c - 1 + 64;
    loop {
        let n = p.next_commit().unwrap();
        if n == due {
            p.disk_mut().fail_flush_after(1);
        }
        assert_eq!(p.commit(t), Ok(n));
        t += 10 * S;
        let events = p.take_events();
        let pending = p.store.space().pending().clone();
        if n < due {
            assert!(old.iter().all(|(b, _)| pending.contains_key(&(c, b.addr))));
            continue;
        }
        for (b, _) in &old {
            assert!(
                events.contains(&Event::WipeFailed { addr: b.addr }),
                "{}: {events:?}",
                b.addr
            );
            assert_eq!(pending.get(&(c, b.addr)), Some(&b.blocks));
            assert!(p.store.space().wipes(b.addr));
        }
        break;
    }
    assert!(!p.is_failed());
    clean(&mut p, "the wipes' flush failed");
    p.commit(t).unwrap();
    assert!(p.take_events().is_empty());
    check_freed(&p, &mut old, VolumeKind::Service);
    assert!(old.is_empty(), "{} not freed", old.len());
    clean(&mut p, "wiped at last");
}

/// Idle commits `gap` seconds apart from `t`: returns the next time.
fn idle(p: &mut Pool<SimDisk>, mut t: u64, count: u64, gap: u64) -> u64 {
    for _ in 0..count {
        p.commit(t).unwrap();
        t += gap * S;
    }
    t
}

/// The blocks (nodes and file data) dead volume `v` still holds; 0 once it is gone.
fn held(p: &mut Pool<SimDisk>, v: VolId) -> u64 {
    if !p.dead_volumes().contains(&v) {
        return 0;
    }
    let ptrs = p.dead_held(v).unwrap();
    ptrs.iter().map(|b| u64::from(b.blocks)).sum()
}

/// The blocks the newest root does not hold: free, or released and waiting.
fn unheld(p: &Pool<SimDisk>) -> u64 {
    let u = p.usage();
    u.free_blocks + u.pending_blocks
}

/// A volume of `kind` holding `files` files of `blocks` data blocks each is removed. Each commit
/// releases at most `VOLUME_FREE_PER_COMMIT` blocks, nodes and data together, and every released
/// data extent, once free, holds zeros (service) or its old bytes (file). Returns what the
/// newest root did not hold before the volume was made and after the release wait ([`unheld`]),
/// and the walk's commits.
fn background_free(kind: VolumeKind, files: u64, blocks: u64) -> (u64, u64, u64) {
    let mut p = Pool::format(SimDisk::new(256 * MIB), &opts(0)).unwrap();
    // Idle commits first: they write only their slots (R32), and nothing is pending after them.
    let mut t = idle(&mut p, 10 * S, 80, 10);
    let before = unheld(&p);
    let v = p.create_volume("doomed", [9; 16], kind, ROOT, t).unwrap();
    let mut window = vec![0u8; WINDOW as usize];
    let mut extents = Vec::new();
    for f in 0..files {
        let o = file(&mut p, v, &format!("f{f}"), t);
        for w in 0..blocks / u64::from(BIG) {
            window.fill(((f * 131 + w) % 255 + 1) as u8);
            p.write(v, o, w * WINDOW, &window, t).unwrap();
        }
        p.commit(t).unwrap();
        t += 10 * S;
        extents.extend(p.file_extents(v, o).unwrap().into_iter().map(|e| e.1));
    }
    let data: u64 = extents.iter().map(|b| u64::from(b.blocks)).sum();
    assert_eq!(data, files * blocks);
    let mut released: Vec<(BlockPtr, Vec<u64>)> =
        extents.into_iter().map(|b| (b, copies(&p, &b))).collect();

    p.remove_volume(v).unwrap();
    p.commit(t).unwrap();
    t += 10 * S;
    let mut left = held(&mut p, v);
    assert!(left > data, "{left} blocks held");
    let mut walk = 0;
    while left > 0 {
        walk += 1;
        assert!(walk < 100, "the walk does not end");
        p.commit(t).unwrap();
        t += 10 * S;
        let now = held(&mut p, v);
        let freed = left.checked_sub(now).filter(|&f| f > 0);
        assert!(
            freed.is_some_and(|f| f <= VOLUME_FREE_PER_COMMIT),
            "walk commit {walk}: {left} blocks held before, {now} after"
        );
        left = now;
        check_freed(&p, &mut released, kind);
    }
    // The walk's blocks come free, which empties the DATA chunks, given back at once. The
    // commits that follow write no tree (R32): the deletion of the walk's pending lists, and
    // of the given-back chunks' items and bitmap pages, waits for one that does.
    for _ in 0..200 {
        p.commit(t).unwrap();
        t += 10 * S;
        check_freed(&p, &mut released, kind);
    }
    assert!(released.is_empty(), "{} extents still held", released.len());
    p.test_put(tkey(1), b"after the wait").unwrap();
    p.commit(t).unwrap();
    let p = checked_newest(p, "after the wait");
    (before, unheld(&p), walk)
}

#[test]
fn removed_volume_frees_in_the_background() {
    // 40 000 blocks of file data: at most 4 096 a commit, so ten commits or more; a file
    // volume's freed blocks keep their bytes. Afterwards the pool holds what it held before,
    // within 64 blocks (tree shapes may differ; the allocation is checked exact). Free plus
    // pending is compared, not free alone: what the last commit replaced (the bitmap pages of
    // the given-back chunks, the nodes that held the walk's pending lists) is pending (measured:
    // free 63 998 before, nothing pending; free 63 898 and 98 pending after).
    let (before, after, walk) = background_free(VolumeKind::File, 10, 4000);
    assert!(walk >= 10, "{walk} commits");
    assert!(
        after.abs_diff(before) <= 64,
        "free and pending blocks before the volume {before}, after it was freed {after}"
    );
    // A service volume's are zeroed before they are free.
    let (before, after, walk) = background_free(VolumeKind::Service, 2, 4000);
    assert!(walk >= 2, "{walk} commits");
    assert!(after.abs_diff(before) <= 64, "{before} {after}");
}

/// Every block a dead volume still holds is allocated and not released yet: its walk releases
/// each once.
fn dead_hold_unreleased(p: &mut Pool<SimDisk>, what: &str) {
    let (used, pending) = allocated(p);
    for v in p.dead_volumes() {
        for b in p.dead_held(v).unwrap() {
            for a in b.addr..b.addr + u64::from(b.blocks) {
                assert!(
                    used.contains(&a) && !pending.contains(&a),
                    "{what}: block {a} of dead volume {v:?} is released already"
                );
            }
        }
    }
}

#[test]
fn removed_volume_releases_its_data_once() {
    // Data let go since the last commit (an overwrite, a cut, an unlink) is still in the root
    // the volume last committed, which its walk releases: removing the volume before the
    // commit must not release that data a second time.
    for kind in [VolumeKind::File, VolumeKind::Service] {
        let (mut p, v) = pool(64 * MIB, kind);
        let a = file(&mut p, v, "a", S);
        let b = file(&mut p, v, "b", S);
        let c = file(&mut p, v, "c", S);
        for f in [a, b, c] {
            p.write(v, f, 0, &body(3, 3 * PAGE), 2 * S).unwrap();
        }
        p.write(v, a, WINDOW, &body(4, WINDOW), 2 * S).unwrap();
        p.commit(3 * S).unwrap();
        p.write(v, a, 0, &body(5, PAGE), 4 * S).unwrap();
        p.write(v, a, WINDOW + 7, b"x", 4 * S).unwrap();
        p.set_size(v, b, 10, 4 * S).unwrap();
        p.unlink(v, ROOT_OBJ, b"c", 4 * S).unwrap();
        p.remove_volume(v).unwrap();
        let mut t = 5 * S;
        p.commit(t).unwrap();
        dead_hold_unreleased(&mut p, "removed");
        while p.dead_volumes().contains(&v) {
            t += 10 * S;
            p.commit(t).unwrap();
            dead_hold_unreleased(&mut p, "walking");
        }
        let t = idle(&mut p, t + 10 * S, 80, 10);
        p.commit(t).unwrap();
        let mut p = checked(p, "after the walk");
        assert_eq!(data_blocks(&p), 0, "{kind:?}");
        dead_hold_unreleased(&mut p, "after the walk");
    }
}

#[test]
fn a_live_extent_that_cannot_be_released_is_reported() {
    // A file's extent the allocator does not hold as allocated (its bit flipped) is not released
    // when the file lets it go: `DataSkipped`, the commit goes on, and the check is clean (item 47).
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("v", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    // A second file keeps the DATA chunk in use when the first lets go.
    let g = p.create(v, ROOT_OBJ, b"g", ObjKind::File, ROOT, S).unwrap();
    p.write(v, g, 0, &body(4, PAGE), S).unwrap();
    p.write(v, f, 0, &body(3, PAGE), S).unwrap();
    p.commit(2 * S).unwrap();
    let ext = p.file_extents(v, f).unwrap()[0].1;
    assert_eq!(ext.blocks, 1);
    p.flip_bit(ext.addr).unwrap();
    p.take_events();
    p.set_size(v, f, 0, 3 * S).unwrap();
    p.commit(4 * S).unwrap();
    let events = p.take_events();
    assert!(
        events.contains(&Event::DataSkipped { addr: ext.addr }),
        "{events:?}"
    );
    // Put the bit back (the older roots still need the block, and nothing released it), and the
    // check agrees with the pool.
    p.flip_bit(ext.addr).unwrap();
    p.test_put(tkey(1), b"x").unwrap();
    p.commit(5 * S).unwrap();
    clean(&mut p, "after the skip");
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn lost_second_service_stripe_wipe_stays_pending_after_zero_flush() {
    let (mut p, c, mut old, mut t) = released_service_data();
    let (stuck, at) = old.pop().unwrap();
    p.disk_mut().lose_next_write_at = Some(at[1] * PAGE);
    let events = commit_until_free(&mut p, c, &old, &mut t);
    assert!(events.contains(&Event::WipeFailed { addr: stuck.addr }));
    assert!(p.store.space().wipes(stuck.addr));
    assert_eq!(
        p.store.space().pending().get(&(c, stuck.addr)),
        Some(&stuck.blocks)
    );
    assert!(unwiped(&p, &stuck, at[1]));
    assert!(!unwiped(&p, &stuck, at[0]));
    let mut p = reopen(p);
    p.commit(t).unwrap();
    let mut left = vec![(stuck, at)];
    check_freed(&p, &mut left, VolumeKind::Service);
    assert!(left.is_empty());
}
