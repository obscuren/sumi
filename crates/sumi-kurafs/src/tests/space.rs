//! Space (Task 8, K7): every mutating call reserves before it changes anything, a call that does
//! not fit is `NoSpace` with nothing changed, a commit never runs out halfway, and a full pool can
//! always free. Pools of 32 MiB unless a test says otherwise: a data region of 7 680 blocks, 30
//! chunk places of 256 blocks, a margin of 230 blocks. Commits 10 s apart, so blocks released in
//! one are free again 64 commits later (64 × 10 s is past the five minutes).

use super::data::checked_newest;
use super::pool::{MIB, S, opts};
use super::volume::ROOT;
use crate::allocator::{Alloc, COMMIT_RESERVE, Need, Purpose, RESERVE_PER_OP};
use crate::chunks::{CHUNK_MAX, ChunkKind, ChunkMap};
use crate::format::BlockPtr;
use crate::pool::Pool;
use crate::sim::{Rng, SimDisk};
use crate::{BIG, BLOCK, Error, Event, Mode, ObjId, ObjKind, ROOT_OBJ, VolId, VolumeKind};
use std::collections::BTreeMap;
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

const POOL: u64 = 32 * MIB;
const PAGE: u64 = BLOCK as u64;
const WINDOW: u64 = PAGE * BIG as u64;
const STEP: u64 = 10 * S;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn reopen(p: Pool<SimDisk>) -> Pool<SimDisk> {
    Pool::open(p.into_disk(), Mode::ReadWrite).unwrap()
}

fn need(meta: u64, data: u64) -> Need {
    Need { meta, data }
}

/// Commits at `*t`, then moves `*t` on by [`STEP`]. The commit must go through without
/// shortening the keep (the last resort) and without drawing more blocks of a kind than were
/// reserved for it.
fn commit(p: &mut Pool<SimDisk>, t: &mut u64) {
    let at = *t / S;
    let r = p.commit(*t);
    assert!(r.is_ok(), "commit at {at} s: {r:?}");
    let events = p.take_events();
    assert!(
        !events.contains(&Event::KeepShortened { floor: 4 }),
        "commit at {at} s: {events:?}"
    );
    assert_eq!(
        p.overruns(),
        0,
        "commit at {at} s drew more than was reserved"
    );
    *t += STEP;
}

/// A 32 MiB pool with one file volume, committed.
fn pool(t: &mut u64) -> (Pool<SimDisk>, VolId) {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("space", [5; 16], VolumeKind::File, ROOT, *t)
        .unwrap();
    commit(&mut p, t);
    (p, v)
}

/// Non-zero bytes that differ from one `seed` to the next.
fn body(seed: u64, len: u64) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u8).wrapping_mul(31) ^ seed as u8) | 1)
        .collect()
}

fn contents(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> Vec<u8> {
    let size = p.stat(v, o).unwrap().size as usize;
    let mut buf = vec![0xEE; size + 7];
    assert_eq!(p.read(v, o, 0, &mut buf).unwrap(), size);
    buf.truncate(size);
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

fn extents(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> Vec<BlockPtr> {
    p.file_extents(v, o)
        .unwrap()
        .into_iter()
        .map(|(_, e)| e)
        .collect()
}

/// Whether no block of extent `e` is allocated (its chunk may have been given back).
fn is_free(p: &Pool<SimDisk>, e: &BlockPtr) -> bool {
    let cb = p.store.chunks().chunk_blocks();
    (e.addr..e.addr + u64::from(e.blocks)).all(|b| {
        p.store
            .space()
            .bitmap(b / cb)
            .is_none_or(|bits| bits[((b % cb) / 8) as usize] & (1 << (b % 8)) == 0)
    })
}

/// A file [`fill`] made: its name, object and bytes.
type Made = (Vec<u8>, ObjId, Vec<u8>);

/// Fills the pool with files of `len` bytes (none written when 0) named `{prefix}{i}` in `v`,
/// a commit after every `per` files, until a call is `NoSpace` right after a commit (one refused
/// while calls since the last commit hold reservations is tried again after one). Returns the
/// files made: the last one empty if its write was the call refused.
fn fill(
    p: &mut Pool<SimDisk>,
    v: VolId,
    prefix: &str,
    len: u64,
    per: u64,
    t: &mut u64,
) -> Vec<Made> {
    let mut made = Vec::new();
    let mut since = 0u64;
    for i in 0u64..5_000 {
        let name = format!("{prefix}{i:05}").into_bytes();
        let o = loop {
            match p.create(v, ROOT_OBJ, &name, ObjKind::File, ROOT, *t) {
                Ok(o) => break o,
                Err(Error::NoSpace) if since > 0 => {
                    commit(p, t);
                    since = 0;
                }
                Err(Error::NoSpace) => return made,
                Err(e) => panic!("create {i}: {e:?}"),
            }
        };
        since += 1;
        let data = body(i, len);
        loop {
            match p.write(v, o, 0, &data, *t) {
                Ok(_) => break,
                Err(Error::NoSpace) if since > 0 => {
                    commit(p, t);
                    since = 0;
                }
                Err(Error::NoSpace) => {
                    made.push((name, o, Vec::new()));
                    return made;
                }
                Err(e) => panic!("write {i}: {e:?}"),
            }
        }
        since += 1;
        made.push((name, o, data));
        if since >= 2 * per {
            commit(p, t);
            since = 0;
        }
    }
    panic!("the pool never filled ({} files)", made.len());
}

#[test]
fn full_pool_still_frees() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    // 128 KiB files until a write is refused, then empty ones until a create is: no normal call
    // fits any more.
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    assert!(files.len() > 100, "{} files", files.len());
    fill(&mut p, v, "e", 0, 8, &mut t);
    commit(&mut p, &mut t);
    assert_eq!(
        p.create(v, ROOT_OBJ, b"more", ObjKind::File, ROOT, t),
        Err(Error::NoSpace)
    );

    // An unlink still goes through (K7), and so does its commit.
    let (name, gone, _) = files[files.len() / 2].clone();
    let held = extents(&mut p, v, gone);
    assert_eq!(held.len(), 1, "one BIG extent");
    p.unlink(v, ROOT_OBJ, &name, t).unwrap();
    commit(&mut p, &mut t);
    let mut p = reopen(p);
    assert_eq!(p.lookup(v, ROOT_OBJ, &name).unwrap(), None);
    assert!(
        held.iter().all(|e| !is_free(&p, e)),
        "freed before the wait"
    );

    // After the release wait its blocks are free again.
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    for e in &held {
        assert!(is_free(&p, e), "block {} is still held", e.addr);
    }
    let mut p = checked_newest(p, "after the wait");
    for (n, o, want) in files.iter().filter(|f| f.1 != gone) {
        assert!(
            contents(&mut p, v, *o) == *want,
            "{}",
            String::from_utf8_lossy(n)
        );
    }
}

#[test]
fn no_space_changes_nothing() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    commit(&mut p, &mut t);
    let (_, o, want) = files[3].clone();
    let st = p.stat(v, o).unwrap();
    let held = p.store.space().reserved();
    // Over the file's last page and two windows past its end: refused, and nothing changed.
    let data = body(99, 2 * WINDOW);
    assert_eq!(
        p.write(v, o, WINDOW - PAGE, &data, t + S),
        Err(Error::NoSpace)
    );
    assert!(contents(&mut p, v, o) == want);
    assert_eq!(p.stat(v, o).unwrap(), st);
    assert_eq!(p.store.space().reserved(), held);
    // The same once committed and reopened.
    commit(&mut p, &mut t);
    let mut p = reopen(p);
    assert!(contents(&mut p, v, o) == want);
    assert_eq!(p.stat(v, o).unwrap(), st);

    // A create refused for room leaves the directory as it was.
    fill(&mut p, v, "e", 0, 8, &mut t);
    commit(&mut p, &mut t);
    let list = p.read_dir(v, ROOT_OBJ, 0, usize::MAX).unwrap();
    let dir = p.stat(v, ROOT_OBJ).unwrap();
    let held = p.store.space().reserved();
    assert_eq!(
        p.create(v, ROOT_OBJ, b"refused", ObjKind::File, ROOT, t + S),
        Err(Error::NoSpace)
    );
    assert_eq!(p.read_dir(v, ROOT_OBJ, 0, usize::MAX).unwrap(), list);
    assert_eq!(p.stat(v, ROOT_OBJ).unwrap(), dir);
    assert_eq!(p.store.space().reserved(), held);
    commit(&mut p, &mut t);
}

/// The files of [`churn`]: name -> (object, bytes).
type Files = BTreeMap<Vec<u8>, (ObjId, Vec<u8>)>;

/// `ops` random calls on a nearly full pool, a commit after every 20: every commit goes through
/// (none shortens the keep or draws more than was reserved), a call refused for room leaves its
/// file as it was, and the files read back as the model has them. The pool is filled until a
/// write is refused, then a third of the files go and their blocks come free again.
fn churn(ops: u64, seed: u64) {
    let mut rng = Rng::new(seed);
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let mut m: Files = fill(&mut p, v, "f", WINDOW, 8, &mut t)
        .into_iter()
        .map(|(n, o, b)| (n, (o, b)))
        .collect();
    let third: Vec<Vec<u8>> = m.keys().step_by(3).cloned().collect();
    for n in third {
        while p.unlink(v, ROOT_OBJ, &n, t) == Err(Error::NoSpace) {
            commit(&mut p, &mut t);
        }
        m.remove(&n);
    }
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    let mut scratch: Option<VolId> = None;
    let mut tally: BTreeMap<&str, [u64; 2]> = BTreeMap::new();
    let mut fresh = 0u64;
    let mut commits = 0u64;
    for op in 0..ops {
        let what = format!("op {op}");
        let names: Vec<Vec<u8>> = m.keys().cloned().collect();
        let pick = names.get(rng.below(names.len() as u64) as usize).cloned();
        let roll = rng.below(100);
        let (kind, r) = match (roll, pick) {
            (0..=34, Some(n)) => {
                let (o, bytes) = m[&n].clone();
                let off = rng.below(3 * WINDOW);
                let len = 1 + match rng.below(3) {
                    0 => rng.below(2 * PAGE),
                    1 => rng.below(16 * PAGE),
                    _ => rng.below(40 * PAGE),
                };
                let data = body(rng.next_u64(), len);
                let r = p.write(v, o, off, &data, t).map(|_| ());
                if r.is_ok() {
                    let f = &mut m.get_mut(&n).unwrap().1;
                    let end = (off + len) as usize;
                    if f.len() < end {
                        f.resize(end, 0);
                    }
                    f[off as usize..end].copy_from_slice(&data);
                } else {
                    assert_eq!(p.stat(v, o).unwrap().size, bytes.len() as u64, "{what}");
                }
                ("write", r)
            }
            (35..=44, Some(n)) => {
                let (o, bytes) = m[&n].clone();
                let size = bytes.len() as u64;
                let to = if rng.below(2) == 0 {
                    rng.below(size + 1)
                } else {
                    size + rng.below(WINDOW)
                };
                let r = p.set_size(v, o, to, t);
                if r.is_ok() {
                    m.get_mut(&n).unwrap().1.resize(to as usize, 0);
                } else {
                    assert_eq!(p.stat(v, o).unwrap().size, size, "{what}");
                }
                ("set_size", r)
            }
            (45..=56, _) => {
                fresh += 1;
                let n = format!("n{fresh:05}").into_bytes();
                let r = p.create(v, ROOT_OBJ, &n, ObjKind::File, ROOT, t);
                if let Ok(o) = r {
                    m.insert(n, (o, Vec::new()));
                }
                ("create", r.map(|_| ()))
            }
            (57..=66, Some(n)) => {
                let r = p.unlink(v, ROOT_OBJ, &n, t);
                if r.is_ok() {
                    m.remove(&n);
                }
                ("unlink", r)
            }
            (67..=74, Some(n)) => {
                let to = if rng.below(2) == 0 {
                    names[rng.below(names.len() as u64) as usize].clone()
                } else {
                    fresh += 1;
                    format!("r{fresh:05}").into_bytes()
                };
                let r = p.rename(v, ROOT_OBJ, &n, ROOT_OBJ, &to, t);
                if r.is_ok() && to != n {
                    let f = m.remove(&n).unwrap();
                    m.insert(to, f);
                }
                ("rename", r)
            }
            (75..=82, Some(n)) => {
                let r = p.set_mode(v, m[&n].0, rng.below(0o10000) as u32, t);
                ("set_mode", r)
            }
            (83..=85, _) => match scratch {
                Some(s) => {
                    let r = p.remove_volume(s);
                    if r.is_ok() {
                        scratch = None;
                    }
                    ("remove_volume", r)
                }
                None => {
                    let r = p.create_volume("scratch", [9; 16], VolumeKind::Service, ROOT, t);
                    if let Ok(s) = r {
                        scratch = Some(s);
                        for i in 0..3u64 {
                            let n = format!("s{i}").into_bytes();
                            if let Ok(o) = p.create(s, ROOT_OBJ, &n, ObjKind::File, ROOT, t) {
                                let _ = p.write(s, o, 0, &body(i, 5 * PAGE), t);
                            }
                        }
                    }
                    ("create_volume", r.map(|_| ()))
                }
            },
            (_, Some(n)) => {
                let (o, want) = m[&n].clone();
                assert!(contents(&mut p, v, o) == want, "{what}: read");
                continue;
            }
            _ => continue,
        };
        match r {
            Ok(()) => tally.entry(kind).or_default()[0] += 1,
            Err(Error::NoSpace) => tally.entry(kind).or_default()[1] += 1,
            Err(e) => panic!("{what}: {kind}: {e:?}"),
        }
        if op % 20 == 19 {
            commit(&mut p, &mut t);
            commits += 1;
            if commits.is_multiple_of(25) {
                p = reopen(p);
                for (o, want) in m.values() {
                    assert_eq!(p.stat(v, *o).unwrap().size, want.len() as u64, "{what}");
                }
            }
        }
    }
    commit(&mut p, &mut t);
    let mut p = checked_newest(p, "the end");
    for (n, (o, want)) in &m {
        assert!(
            contents(&mut p, v, *o) == *want,
            "{}",
            String::from_utf8_lossy(n)
        );
    }
    // The pool was full: calls were refused for room, and freeing calls still went through.
    let ok = |kind: &str| tally.get(kind).map_or(0, |c| c[0]);
    let refused: u64 = tally.values().map(|c| c[1]).sum();
    assert!(ok("unlink") > 0 && refused > 0, "{tally:?}");
}

#[test]
fn commit_never_runs_out() {
    churn(env_u64("KURAFS_ITERS", 2_000), env_u64("KURAFS_SEED", 1));
}

#[test]
#[ignore = "5 seeds of 10 000 calls; run in release"]
fn commit_never_runs_out_long() {
    for seed in 2..7 {
        churn(10_000, seed);
    }
}

#[test]
fn margin_matches_the_spec() {
    // max(64, min(3 % of the data region, 1 << 20)) blocks; the data region is the pool less
    // 256 blocks at each end.
    let spec = |bytes: u64| {
        let region = bytes / PAGE - 512;
        (region * 3 / 100).clamp(64, 1 << 20)
    };
    let p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    assert_eq!(p.usage().margin_blocks, 230);
    assert_eq!(spec(POOL), 230);
    // Larger pools, computed from their geometry with no disk: the allocator the pool's
    // `usage()` asks.
    for (bytes, want) in [(8u64 << 30, 62_899), (200 << 30, 1 << 20)] {
        let map = ChunkMap::new(bytes / PAGE, CHUNK_MAX).unwrap();
        assert_eq!(Alloc::new(map).margin(), want, "{bytes} bytes");
        assert_eq!(spec(bytes), want, "{bytes} bytes");
    }
}

#[test]
fn data_reservations_count_new_pages() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let f = p
        .create(v, ROOT_OBJ, b"big", ObjKind::File, ROOT, t)
        .unwrap();
    p.write(v, f, 0, &body(1, WINDOW), t).unwrap();
    let g = p
        .create(v, ROOT_OBJ, b"small", ObjKind::File, ROOT, t)
        .unwrap();
    commit(&mut p, &mut t);
    assert_eq!(shape(&mut p, v, f), vec![(0, BIG)]);
    let reserved = |p: &Pool<SimDisk>| p.store.space().reserved();
    // After a commit only the commit's own reserve is held.
    assert_eq!(reserved(&p), need(COMMIT_RESERVE, 0));
    // A byte inside the BIG extent: its window is read and kept whole, BIG data blocks (and one
    // metadata block for every 15 pages, ceil(32 / 15) = 3).
    p.write(v, f, 5000, b"x", t).unwrap();
    let mut want = need(COMMIT_RESERVE + RESERVE_PER_OP + 3, 32);
    assert_eq!(reserved(&p), want);
    // More in the same window: no data block more.
    p.write(v, f, 70_000, &[1; 3], t).unwrap();
    want.meta += RESERVE_PER_OP;
    assert_eq!(reserved(&p), want);
    // Three pages over a hole, then three of which two are dirty already.
    p.write(v, g, 0, &[2; 3 * BLOCK], t).unwrap();
    want.meta += RESERVE_PER_OP + 1;
    want.data += 3;
    assert_eq!(reserved(&p), want);
    p.write(v, g, PAGE, &[3; 3 * BLOCK], t).unwrap();
    want.meta += RESERVE_PER_OP + 1;
    want.data += 1;
    assert_eq!(reserved(&p), want);
    // Growing over a hole dirties nothing.
    p.set_size(v, g, 100 * WINDOW, t).unwrap();
    want.meta += RESERVE_PER_OP;
    assert_eq!(reserved(&p), want);
    // The commit gives back what it did not use.
    commit(&mut p, &mut t);
    assert_eq!(reserved(&p), need(COMMIT_RESERVE, 0));
}

/// A file of `windows` windows of 31 one-block extents each (no window is ever whole).
fn small_extents(p: &mut Pool<SimDisk>, v: VolId, name: &[u8], windows: u64, t: &mut u64) -> ObjId {
    let o = p
        .create(v, ROOT_OBJ, name, ObjKind::File, ROOT, *t)
        .unwrap();
    for w in 0..windows {
        p.write(v, o, w * WINDOW, &body(w, 31 * PAGE), *t).unwrap();
    }
    commit(p, t);
    assert_eq!(extents(p, v, o).len() as u64, 31 * windows);
    o
}

#[test]
fn freeing_calls_reserve_their_pending_lists() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let other = p
        .create_volume("other", [6; 16], VolumeKind::File, ROOT, t)
        .unwrap();
    let a = small_extents(&mut p, v, b"a", 8, &mut t);
    let b = small_extents(&mut p, v, b"b", 8, &mut t);
    small_extents(&mut p, v, b"c", 8, &mut t);
    let g = p.create(v, ROOT_OBJ, b"g", ObjKind::File, ROOT, t).unwrap();
    p.write(v, g, 0, &body(7, 2 * WINDOW), t).unwrap();
    p.create(v, ROOT_OBJ, b"x", ObjKind::File, ROOT, t).unwrap();
    p.create(v, ROOT_OBJ, b"d", ObjKind::Dir, ROOT, t).unwrap();
    commit(&mut p, &mut t);
    let reserved = |p: &Pool<SimDisk>| p.store.space().reserved();
    let mut want = need(COMMIT_RESERVE, 0);
    assert_eq!(reserved(&p), want);
    // An unlink: one metadata block more for every 100 extents it lets go (248: 3).
    assert_eq!(extents(&mut p, v, a).len(), 248);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    want.meta += RESERVE_PER_OP + 3;
    assert_eq!(reserved(&p), want);
    // A cut on a window's edge lets go of the six windows past it (186 extents: 2).
    p.set_size(v, b, 2 * WINDOW, t).unwrap();
    want.meta += RESERVE_PER_OP + 2;
    assert_eq!(reserved(&p), want);
    // A cut inside a page: that page is kept dirty (1 data block, 1 metadata block for it), and
    // the extents from it on go (page 1's, 29 more in window 0, 31 in window 1: 61, so 1).
    p.set_size(v, b, PAGE + 100, t).unwrap();
    want.meta += RESERVE_PER_OP + 1 + 1;
    want.data += 1;
    assert_eq!(reserved(&p), want);
    // A cut inside a BIG extent keeps its window whole: BIG data blocks (3 metadata blocks for
    // its pages), and the extent it lets go of.
    assert_eq!(shape(&mut p, v, g), vec![(0, BIG), (WINDOW, BIG)]);
    p.set_size(v, g, WINDOW + 100, t).unwrap();
    want.meta += RESERVE_PER_OP + 3 + 1;
    want.data += 32;
    assert_eq!(reserved(&p), want);
    // A rename over a file: its 248 extents.
    p.rename(v, ROOT_OBJ, b"x", ROOT_OBJ, b"c", t).unwrap();
    want.meta += RESERVE_PER_OP + 3;
    assert_eq!(reserved(&p), want);
    // An unlink of a directory, a rename to a new name, a volume's removal: the flat amount.
    p.unlink(v, ROOT_OBJ, b"d", t).unwrap();
    p.rename(v, ROOT_OBJ, b"c", ROOT_OBJ, b"e", t).unwrap();
    p.remove_volume(other).unwrap();
    want.meta += 3 * RESERVE_PER_OP;
    assert_eq!(reserved(&p), want);
    commit(&mut p, &mut t);
    assert_eq!(reserved(&p), need(COMMIT_RESERVE, 0));
}

#[test]
fn full_pool_takes_every_freeing_call() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let other = p
        .create_volume("other", [6; 16], VolumeKind::Service, ROOT, t)
        .unwrap();
    let mut theirs = Vec::new();
    for i in 0..8u64 {
        let n = format!("o{i}").into_bytes();
        let o = p
            .create(other, ROOT_OBJ, &n, ObjKind::File, ROOT, t)
            .unwrap();
        p.write(other, o, 0, &body(i, 4 * WINDOW), t).unwrap();
        theirs.push(o);
    }
    commit(&mut p, &mut t);
    let mut held: Vec<BlockPtr> = Vec::new();
    for &o in &theirs {
        held.extend(extents(&mut p, other, o));
    }
    // Files of two BIG extents.
    let files = fill(&mut p, v, "f", 2 * WINDOW, 8, &mut t);
    fill(&mut p, v, "e", 0, 8, &mut t);
    commit(&mut p, &mut t);
    let file = |i: usize| (files[i].0.clone(), files[i].1);

    // Normal calls are refused.
    let (n0, o0) = file(0);
    assert_eq!(p.set_mode(v, o0, 0o600, t), Err(Error::NoSpace));
    assert_eq!(
        p.rename(v, ROOT_OBJ, &n0, ROOT_OBJ, b"new", t),
        Err(Error::NoSpace)
    );
    assert_eq!(p.set_size(v, o0, 3 * WINDOW, t), Err(Error::NoSpace));

    // Freeing calls go through, each with its commit: a cut to nothing, a cut on a window's
    // edge, a rename over a file, a volume's removal. (A cut inside a BIG extent needs its
    // window's data blocks: the limit in pool.rs "Space".)
    let (_, o1) = file(1);
    held.extend(extents(&mut p, v, o0));
    p.set_size(v, o0, 0, t).unwrap();
    commit(&mut p, &mut t);
    held.push(extents(&mut p, v, o1)[1]);
    p.set_size(v, o1, WINDOW, t).unwrap();
    commit(&mut p, &mut t);
    let (n2, _) = file(2);
    let (n3, o3) = file(3);
    held.extend(extents(&mut p, v, o3));
    p.rename(v, ROOT_OBJ, &n2, ROOT_OBJ, &n3, t).unwrap();
    commit(&mut p, &mut t);
    p.remove_volume(other).unwrap();
    commit(&mut p, &mut t);

    // The walk and the release wait: everything let go is free again, and the rest reads back.
    for _ in 0..80 {
        commit(&mut p, &mut t);
    }
    assert!(p.dead_volumes().is_empty());
    for e in &held {
        assert!(is_free(&p, e), "block {} is still held", e.addr);
    }
    let mut p = checked_newest(p, "after the wait");
    assert_eq!(contents(&mut p, v, o0), Vec::<u8>::new());
    let mut want = files[1].2.clone();
    want.truncate(WINDOW as usize);
    assert!(contents(&mut p, v, o1) == want);
    assert_eq!(p.lookup(v, ROOT_OBJ, &n2).unwrap(), None);
    let moved = p.lookup(v, ROOT_OBJ, &n3).unwrap().unwrap();
    assert!(contents(&mut p, v, moved) == files[2].2);
    for (_, o, bytes) in &files[4..] {
        assert!(contents(&mut p, v, *o) == *bytes);
    }
}

/// An allocator for a 32 MiB pool (30 chunk places of 256 blocks) with a SYSTEM and a META
/// chunk, both empty: 26 places left.
fn alloc_32() -> Alloc {
    let mut a = Alloc::new(ChunkMap::new(POOL / PAGE, 256).unwrap());
    a.new_chunk(ChunkKind::System).unwrap();
    a.new_chunk(ChunkKind::Meta).unwrap();
    a
}

#[test]
fn metadata_room_is_not_data_room() {
    // Every place but the two kept for one more META chunk is a DATA chunk, and the META chunk
    // is full: nearly every free block is a DATA block.
    let mut a = alloc_32();
    let mut data_chunks = 0;
    while a.new_chunk(ChunkKind::Data).is_ok() {
        data_chunks += 1;
    }
    assert_eq!(data_chunks, 24);
    for _ in 0..256 {
        a.alloc(ChunkKind::Meta, 1, Purpose::Freeing).unwrap();
    }
    // As after the commit that drew them.
    a.reset_reserved();
    assert_eq!(a.chunks().count(ChunkKind::Meta), 1);
    let margin = a.margin();
    assert_eq!(margin, 230);
    assert!(a.free_blocks() > COMMIT_RESERVE + RESERVE_PER_OP + margin + 6000);
    assert_eq!(a.reserved(), need(COMMIT_RESERVE, 0));

    // Metadata has the two places: 256 blocks, 64 of them held for the commit. A normal call no
    // longer fits; a freeing one does, up to what exists.
    assert_eq!(
        a.reserve(need(RESERVE_PER_OP, 0), Purpose::Normal),
        Err(Error::NoSpace)
    );
    a.reserve(need(RESERVE_PER_OP, 0), Purpose::Freeing)
        .unwrap();
    assert_eq!(
        a.reserve(need(157, 0), Purpose::Freeing),
        Err(Error::NoSpace)
    );
    a.reserve(need(156, 0), Purpose::Freeing).unwrap();
    assert_eq!(a.reserved(), need(256, 0));
    assert_eq!(a.reserve(need(1, 0), Purpose::Freeing), Err(Error::NoSpace));

    // Data has the DATA chunks' 6 144 blocks, never the two places.
    a.reserve(need(0, 6144 - margin), Purpose::Normal).unwrap();
    assert_eq!(a.reserve(need(0, 1), Purpose::Normal), Err(Error::NoSpace));
    a.reserve(need(0, margin), Purpose::Freeing).unwrap();
    assert_eq!(a.reserve(need(0, 1), Purpose::Freeing), Err(Error::NoSpace));
    assert_eq!(a.reserved(), need(256, 6144));

    // A commit gives back everything but the commit's own reserve.
    a.reset_reserved();
    assert_eq!(a.reserved(), need(COMMIT_RESERVE, 0));
}

#[test]
fn reservations_share_the_device_room() {
    // 256 free metadata blocks in the META chunk, 26 free places, no DATA chunk.
    let mut a = alloc_32();
    // Data may take every place but two; those two and the META chunk's own blocks are what
    // metadata has left (a commit writes its data before its metadata).
    a.reserve(need(0, 24 * 256), Purpose::Freeing).unwrap();
    assert_eq!(a.reserve(need(0, 1), Purpose::Freeing), Err(Error::NoSpace));
    a.reserve(need(512 - COMMIT_RESERVE, 0), Purpose::Freeing)
        .unwrap();
    assert_eq!(a.reserve(need(1, 0), Purpose::Freeing), Err(Error::NoSpace));

    // The other way round: metadata needing three new META chunks (six places) leaves data
    // twenty.
    a.reset_reserved();
    a.reserve(need(4 * 256 - COMMIT_RESERVE, 0), Purpose::Freeing)
        .unwrap();
    a.reserve(need(0, 20 * 256), Purpose::Freeing).unwrap();
    assert_eq!(a.reserve(need(0, 1), Purpose::Freeing), Err(Error::NoSpace));

    // A SYSTEM chunk short of a commit's room may need a new one: its two places are not
    // metadata's (13 META chunks' worth, then 12).
    a.reset_reserved();
    let most = 256 + 13 * 256 - COMMIT_RESERVE;
    assert_eq!(
        a.reserve(need(most + 1, 0), Purpose::Freeing),
        Err(Error::NoSpace)
    );
    for _ in 0..256 - COMMIT_RESERVE + 1 {
        a.alloc(ChunkKind::System, 1, Purpose::Freeing).unwrap();
    }
    a.reset_reserved();
    assert_eq!(a.chunks().count(ChunkKind::System), 1);
    assert_eq!(
        a.reserve(need(most - 256 + 1, 0), Purpose::Freeing),
        Err(Error::NoSpace)
    );
    a.reserve(need(most - 256, 0), Purpose::Freeing).unwrap();
}

#[test]
fn a_big_extent_leaves_metadata_its_room() {
    // 22 DATA chunks, every block taken: four places left, no run of 32 free DATA blocks.
    let mut a = alloc_32();
    for _ in 0..22 {
        a.new_chunk(ChunkKind::Data).unwrap();
    }
    for _ in 0..22 * 256 {
        a.alloc(ChunkKind::Data, 1, Purpose::Freeing).unwrap();
    }
    a.reset_reserved();
    assert_eq!(a.chunks().count(ChunkKind::Data), 22);
    // A new DATA chunk for a BIG extent leaves three places: one META chunk more, so 512
    // metadata blocks with the META chunk's own.
    assert!(a.big_fits(BIG));
    a.reserve(need(512 - COMMIT_RESERVE, 0), Purpose::Freeing)
        .unwrap();
    assert!(a.big_fits(BIG));
    a.reserve(need(1, 0), Purpose::Freeing).unwrap();
    assert!(!a.big_fits(BIG), "the extent's blocks must go one by one");
    // A run in a DATA chunk needs no new chunk.
    let cb = a.chunks().chunk_blocks();
    let first = a
        .chunks()
        .iter()
        .find(|c| c.kind == ChunkKind::Data)
        .unwrap()
        .index;
    for b in 0..u64::from(BIG) {
        let addr = first * cb + 100 + b;
        a.release(addr, 1, 1).unwrap();
        a.make_free(addr, 1).unwrap();
    }
    assert!(a.big_fits(BIG));
}

#[test]
fn big_windows_fall_back_to_blocks() {
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    // Files of 16 one-block extents until the pool is full of data; then every other one goes,
    // so the DATA chunks' free blocks lie in runs of 16 and no window fits.
    let files = fill(&mut p, v, "f", 16 * PAGE, 8, &mut t);
    for (n, _, _) in files.iter().skip(1).step_by(2) {
        let mut tries = 0;
        while p.unlink(v, ROOT_OBJ, n, t) == Err(Error::NoSpace) {
            tries += 1;
            assert!(tries < 100, "no room to unlink");
            commit(&mut p, &mut t);
        }
    }
    commit(&mut p, &mut t);
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    // Whole windows written now: into a new DATA chunk while one may be made, then their
    // blocks one by one into the free runs. Every commit goes through.
    let mut fell = 0;
    let mut written = Vec::new();
    for i in 0..64u64 {
        let n = format!("w{i}").into_bytes();
        let o = p.create(v, ROOT_OBJ, &n, ObjKind::File, ROOT, t).unwrap();
        let data = body(1000 + i, WINDOW);
        p.write(v, o, 0, &data, t).unwrap();
        commit(&mut p, &mut t);
        let s = shape(&mut p, v, o);
        if s != vec![(0, BIG)] {
            assert_eq!(s, (0..32).map(|k| (k * PAGE, 1)).collect::<Vec<_>>());
            fell += 1;
        }
        written.push((o, data));
        if fell == 3 {
            break;
        }
    }
    assert_eq!(fell, 3, "no window fell back to one-block extents");
    let mut p = checked_newest(p, "after the windows");
    for (o, data) in &written {
        assert!(contents(&mut p, v, *o) == *data);
    }
}

#[test]
fn commits_draw_below_the_margin() {
    // Decision 3: a commit allocates as `Freeing`, on what was reserved, so it goes through
    // even when the pool's free blocks are under the margin. Every place, the DATA chunks, most
    // of the SYSTEM chunk and of two META chunks are taken by hand (blocks no tree holds; the
    // commit that records them in the bitmaps reserved nothing for that, and is not checked),
    // and the pool is reopened.
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, t).unwrap();
    p.write(v, f, 0, &body(1, WINDOW), t).unwrap();
    commit(&mut p, &mut t);
    let a = p.store.space_mut();
    while a.alloc(ChunkKind::Data, 1, Purpose::Freeing).is_ok() {}
    while free_in(a, ChunkKind::System) > COMMIT_RESERVE + 2 {
        a.alloc(ChunkKind::System, 1, Purpose::Freeing).unwrap();
    }
    while a.chunks().count(ChunkKind::Meta) < 2 || free_in(a, ChunkKind::Meta) > 180 {
        a.alloc(ChunkKind::Meta, 1, Purpose::Freeing).unwrap();
    }
    p.commit(t).unwrap();
    t += STEP;
    let mut p = reopen(p);
    let margin = p.usage().margin_blocks;
    assert!(p.usage().free_blocks < margin, "{:?}", p.usage());

    // A normal call is refused; an unlink fits, and its commit goes through.
    assert_eq!(p.set_mode(v, f, 0o600, t), Err(Error::NoSpace));
    p.unlink(v, ROOT_OBJ, b"f", t).unwrap();
    commit(&mut p, &mut t);
    assert!(p.usage().free_blocks < margin);
    let mut p = reopen(p);
    assert_eq!(p.lookup(v, ROOT_OBJ, b"f").unwrap(), None);
}

/// The free blocks inside the chunks of `kind`.
fn free_in(a: &Alloc, kind: ChunkKind) -> u64 {
    let cb = a.chunks().chunk_blocks();
    a.chunks()
        .iter()
        .filter(|c| c.kind == kind)
        .map(|c| {
            let bits = a.bitmap(c.index).unwrap();
            cb - bits.iter().map(|x| u64::from(x.count_ones())).sum::<u64>()
        })
        .sum()
}
