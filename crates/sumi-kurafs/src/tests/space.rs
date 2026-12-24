//! Space (Task 8, K7): every mutating call reserves before it changes anything, a call that does
//! not fit is `NoSpace` with nothing changed, a commit never runs out halfway, and a full pool can
//! always free. Pools of 32 MiB unless a test says otherwise: a data region of 7 680 blocks, 30
//! chunk places of 256 blocks, a margin of 230 blocks. Commits 10 s apart, so blocks released in
//! one are free again 64 commits later (64 × 10 s is past the five minutes).

use super::check::clean;
use super::data::checked_newest;
use super::pool::{MIB, S, opts, tkey};
use super::volume::ROOT;
use crate::allocator::{Alloc, COMMIT_RESERVE, Kinds, Need, Purpose, RESERVE_PER_OP};
use crate::chunks::{CHUNK_MAX, ChunkKind, ChunkMap};
use crate::format::BlockPtr;
use crate::pool::Pool;
use crate::sim::{Rng, SimDisk};
use crate::space::pages;
use crate::{
    BIG, BLOCK, Error, Event, MAX_FILE, Mode, ObjId, ObjKind, ROOT_OBJ, SnapshotKind,
    SnapshotRequest, VolId, VolumeKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

const POOL: u64 = 32 * MIB;
const PAGE: u64 = BLOCK as u64;
pub(super) const WINDOW: u64 = PAGE * BIG as u64;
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
    Need { meta, data, dup: 0 }
}

/// Commits at `*t`, then moves `*t` on by [`STEP`]; returns the commit's events. The commit
/// must go through without meeting `NoSpace` (the last resort: a keep shortened under pressure
/// is allowed) and without drawing more blocks of a kind than were reserved for it.
pub(super) fn commit(p: &mut Pool<SimDisk>, t: &mut u64) -> Vec<Event> {
    let at = *t / S;
    let r = p.commit(*t);
    assert!(r.is_ok(), "commit at {at} s: {r:?}");
    assert_eq!(p.fallbacks(), 0, "commit at {at} s met NoSpace");
    assert_eq!(
        p.overruns(),
        0,
        "commit at {at} s drew more than was reserved"
    );
    *t += STEP;
    p.take_events()
}

/// A 32 MiB pool with one file volume, committed.
pub(super) fn pool(t: &mut u64) -> (Pool<SimDisk>, VolId) {
    pool_with_size(t, POOL)
}

fn pool_with_size(t: &mut u64, bytes: u64) -> (Pool<SimDisk>, VolId) {
    let mut p = Pool::format(SimDisk::new(bytes), &opts(0)).unwrap();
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
pub(super) type Made = (Vec<u8>, ObjId, Vec<u8>);

/// Fills the pool with files of `len` bytes (none written when 0) named `{prefix}{i}` in `v`,
/// a commit after every `per` files, until a call is `NoSpace` right after a commit (one refused
/// while calls since the last commit hold reservations is tried again after one: kurafsd's rule).
/// Returns the files made: the last one empty if its write was the call refused. The refusal
/// raises the pressure (R18) if pending blocks hold the room, so the next commit may shorten the
/// keep and make room: a test asserts what a full pool refuses before that commit.
pub(super) fn fill(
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
    // A file of 100 bytes: its inline item, no data block.
    let tiny = p
        .create(v, ROOT_OBJ, b"tiny", ObjKind::File, ROOT, t)
        .unwrap();
    p.write(v, tiny, 0, &body(8, 100), t).unwrap();
    commit(&mut p, &mut t);
    // 128 KiB files until a write is refused, then empty ones until a create is: no normal call
    // fits any more, and the BIG files fill their DATA chunks to the last block.
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    assert!(files.len() > 100, "{} files", files.len());
    fill(&mut p, v, "e", 0, 8, &mut t);
    assert_eq!(
        p.create(v, ROOT_OBJ, b"more", ObjKind::File, ROOT, t),
        Err(Error::NoSpace)
    );
    let (room, _) = p.store.space().room();
    assert!(
        room.unwrap().data <= p.store.space().system_blocks(),
        "only protected data remains"
    );

    // The inline file's cut to nothing needs no data block (K7, R19).
    p.set_size(v, tiny, 0, t).unwrap();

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
    assert!(contents(&mut p, v, tiny).is_empty());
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

/// A call of [`churn`], decided before it is made (so a refused one can be made again).
enum Op {
    Write(Vec<u8>, u64, Vec<u8>),
    SetSize(Vec<u8>, u64),
    Replace(Vec<u8>, Vec<u8>),
    Create(Vec<u8>),
    Unlink(Vec<u8>),
    Rename(Vec<u8>, Vec<u8>),
    SetMode(Vec<u8>, u32),
    /// Removes the scratch volume, or makes it with three files.
    Scratch,
    Read(Vec<u8>),
}

/// What [`churn`] counts per call: made, refused, made on the retry, refused again.
type Tally = BTreeMap<&'static str, [u64; 4]>;

/// Makes `op`, and updates the model `m` when it goes through; a refused write or cut must leave
/// the file's size. `None` for a read (checked here).
fn apply(
    p: &mut Pool<SimDisk>,
    v: VolId,
    m: &mut Files,
    scratch: &mut Option<VolId>,
    op: &Op,
    t: u64,
    what: &str,
) -> Option<(&'static str, Result<(), Error>)> {
    Some(match op {
        Op::Write(n, off, data) => {
            let (o, bytes) = m[n].clone();
            let r = p.write(v, o, *off, data, t).map(|_| ());
            if r.is_ok() {
                let f = &mut m.get_mut(n).unwrap().1;
                let end = *off as usize + data.len();
                if f.len() < end {
                    f.resize(end, 0);
                }
                f[*off as usize..end].copy_from_slice(data);
            } else {
                assert_eq!(p.stat(v, o).unwrap().size, bytes.len() as u64, "{what}");
            }
            ("write", r)
        }
        Op::SetSize(n, to) => {
            let (o, bytes) = m[n].clone();
            let r = p.set_size(v, o, *to, t);
            if r.is_ok() {
                m.get_mut(n).unwrap().1.resize(*to as usize, 0);
            } else {
                assert_eq!(p.stat(v, o).unwrap().size, bytes.len() as u64, "{what}");
            }
            ("set_size", r)
        }
        Op::Replace(n, data) => {
            let o = m[n].0;
            let before = p.stat(v, o).unwrap();
            let r = p.replace_contents(v, o, data, t);
            if r.is_ok() {
                m.get_mut(n).unwrap().1.clone_from(data);
            } else {
                assert_eq!(p.stat(v, o).unwrap(), before, "{what}");
                assert!(contents(p, v, o) == m[n].1, "{what}");
            }
            ("replace", r)
        }
        Op::Create(n) => {
            let r = p.create(v, ROOT_OBJ, n, ObjKind::File, ROOT, t);
            if let Ok(o) = r {
                m.insert(n.clone(), (o, Vec::new()));
            }
            ("create", r.map(|_| ()))
        }
        Op::Unlink(n) => {
            let r = p.unlink(v, ROOT_OBJ, n, t);
            if r.is_ok() {
                m.remove(n);
            }
            ("unlink", r)
        }
        Op::Rename(n, to) => {
            let r = p.rename(v, ROOT_OBJ, n, ROOT_OBJ, to, t);
            if r.is_ok() && to != n {
                let f = m.remove(n).unwrap();
                m.insert(to.clone(), f);
            }
            ("rename", r)
        }
        Op::SetMode(n, mode) => ("set_mode", p.set_mode(v, m[n].0, *mode, t)),
        Op::Scratch => match *scratch {
            Some(s) => {
                let r = p.remove_volume(s);
                if r.is_ok() {
                    *scratch = None;
                }
                ("remove_volume", r)
            }
            None => {
                let r = p.create_volume("scratch", [9; 16], VolumeKind::Service, ROOT, t);
                if let Ok(s) = r {
                    *scratch = Some(s);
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
        Op::Read(n) => {
            let (o, want) = m[n].clone();
            assert!(contents(p, v, o) == want, "{what}: read");
            return None;
        }
    })
}

/// `ops` random calls on a nearly full pool, a commit after every 20: every commit goes through
/// (none meets `NoSpace` or draws more than was reserved), a call refused for room leaves its
/// file as it was, and the files read back as the model has them. The pool is filled until a
/// write is refused, then a third of the files go and their blocks come free again. With
/// `retry`, a refused call is made once more after a commit (kurafsd's rule, pool.rs "Space");
/// with `replace`, most of the calls that would read a file replace its contents.
fn churn(ops: u64, seed: u64, retry: bool, replace: bool) -> Tally {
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
    let mut tally = Tally::new();
    let mut fresh = 0u64;
    let mut commits = 0u64;
    for i in 0..ops {
        let what = format!("op {i}");
        let names: Vec<Vec<u8>> = m.keys().cloned().collect();
        let pick = names.get(rng.below(names.len() as u64) as usize).cloned();
        let roll = rng.below(100);
        let op = match (roll, pick) {
            (0..=34, Some(n)) => {
                let off = rng.below(3 * WINDOW);
                let len = 1 + match rng.below(3) {
                    0 => rng.below(2 * PAGE),
                    1 => rng.below(16 * PAGE),
                    _ => rng.below(40 * PAGE),
                };
                Op::Write(n, off, body(rng.next_u64(), len))
            }
            (35..=44, Some(n)) => {
                let size = m[&n].1.len() as u64;
                let to = if rng.below(2) == 0 {
                    rng.below(size + 1)
                } else {
                    size + rng.below(WINDOW)
                };
                Op::SetSize(n, to)
            }
            (45..=56, _) => {
                fresh += 1;
                Op::Create(format!("n{fresh:05}").into_bytes())
            }
            (57..=66, Some(n)) => Op::Unlink(n),
            (67..=74, Some(n)) => {
                let to = if rng.below(2) == 0 {
                    names[rng.below(names.len() as u64) as usize].clone()
                } else {
                    fresh += 1;
                    format!("r{fresh:05}").into_bytes()
                };
                Op::Rename(n, to)
            }
            (75..=82, Some(n)) => Op::SetMode(n, rng.below(0o10000) as u32),
            (83..=85, _) => Op::Scratch,
            (86..=97, Some(n)) if replace => {
                let len = match rng.below(4) {
                    0 => rng.below(2 * PAGE),
                    1 => rng.below(40 * PAGE),
                    _ => rng.below(24 * PAGE + 1),
                };
                Op::Replace(n, body(rng.next_u64(), len))
            }
            (_, Some(n)) => Op::Read(n),
            _ => continue,
        };
        let Some((kind, r)) = apply(&mut p, v, &mut m, &mut scratch, &op, t, &what) else {
            continue;
        };
        let count = tally.entry(kind).or_default();
        match r {
            Ok(()) => count[0] += 1,
            Err(Error::NoSpace) => count[1] += 1,
            Err(e) => panic!("{what}: {kind}: {e:?}"),
        }
        if retry && r == Err(Error::NoSpace) {
            commit(&mut p, &mut t);
            let again = apply(&mut p, v, &mut m, &mut scratch, &op, t, &what);
            let count = tally.entry(kind).or_default();
            match again.map(|a| a.1) {
                Some(Ok(())) => count[2] += 1,
                Some(Err(Error::NoSpace)) => count[3] += 1,
                other => panic!("{what}: {kind} again: {other:?}"),
            }
        }
        if i % 20 == 19 {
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
    let made = |kind: &str| tally.get(kind).map_or(0, |c| c[0]);
    let refused: u64 = tally.values().map(|c| c[1]).sum();
    assert!(made("unlink") > 0 && refused > 0, "{tally:?}");
    tally
}

#[test]
fn commit_never_runs_out() {
    let seed = env_u64("KURAFS_SEED", 1);
    churn(env_u64("KURAFS_ITERS", 2_000), seed, false, false);
}

#[test]
fn refused_calls_go_through_after_a_commit() {
    // kurafsd's rule (pool.rs "Space"): on NoSpace, commit and make the call once more. A call
    // refused for room that pending blocks hold makes that commit shorten the keep (R18), so
    // the retry finds them free. Seed 1: 207 of 216 retries go through (without R18: 163 of
    // 521); the rest are refused again for room the pool does not have.
    let tally = churn(2_000, 1, true, false);
    let refused: u64 = tally.values().map(|c| c[1]).sum();
    let again: u64 = tally.values().map(|c| c[2]).sum();
    assert!(refused > 100, "{tally:?}");
    assert!(
        again * 5 >= refused * 4,
        "{again} of {refused} retries: {tally:?}"
    );
}

#[test]
fn replacements_never_run_a_commit_out() {
    // The same with a file's contents replaced in one call of eight, on files of every shape the
    // other calls leave: replacements go through and are refused, before and after a commit.
    for retry in [false, true] {
        let tally = churn(env_u64("KURAFS_ITERS", 2_000), 1, retry, true);
        let replaced = tally["replace"];
        assert!(replaced[0] > 20 && replaced[1] > 20, "{tally:?}");
        assert!(!retry || replaced[2] > 0, "{tally:?}");
    }
}

#[test]
#[ignore = "5 seeds of 10 000 calls, without and with retries; run in release"]
fn commit_never_runs_out_long() {
    for seed in 2..7 {
        for replace in [false, true] {
            churn(10_000, seed, false, replace);
            churn(10_000, seed, true, replace);
        }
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
    // After a commit only the commit's own reserve is held, and the bitmap pages the next
    // commit rewrites (R32).
    let held = need(COMMIT_RESERVE + p.freed_pages(), 0);
    assert_eq!(reserved(&p), held);
    // A byte inside the BIG extent: its window is read and kept whole, BIG data blocks (and one
    // metadata block for every 15 pages, ceil(32 / 15) = 3).
    p.write(v, f, 5000, b"x", t).unwrap();
    let mut want = need(held.meta + RESERVE_PER_OP + 3, 32);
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
    assert_eq!(reserved(&p), need(COMMIT_RESERVE + p.freed_pages(), 0));
}

#[test]
fn dirty_pages_are_reserved_once() {
    // Every page a call makes dirty, and that stays dirty after it, has its data block reserved
    // by that call: a commit writes at most one block per dirty page, so a later call that
    // grows the file (past INLINE_MAX, over a BIG window kept dirty) needs none for it. Each
    // sequence gets its own commit, which must draw no more than was reserved (the helper).
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let mut m: BTreeMap<&str, (ObjId, Vec<u8>)> = BTreeMap::new();
    for (i, (name, len)) in [
        ("tiny", 100),
        ("big", WINDOW),
        ("big2", WINDOW),
        ("three", 3 * PAGE),
        ("two", 2 * WINDOW),
        ("empty", 0),
        ("fresh", 0),
    ]
    .into_iter()
    .enumerate()
    {
        let o = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, ROOT, t)
            .unwrap();
        let bytes = body(i as u64, len);
        p.write(v, o, 0, &bytes, t).unwrap();
        m.insert(name, (o, bytes));
    }
    commit(&mut p, &mut t);
    assert_eq!(shape(&mut p, v, m["big"].0), vec![(0, BIG)]);
    let data = |p: &Pool<SimDisk>| p.store.space().reserved().data;
    type Model<'a> = BTreeMap<&'a str, (ObjId, Vec<u8>)>;
    let set_size = |p: &mut Pool<SimDisk>, m: &mut Model, n, to, t| {
        let f = m.get_mut(n).unwrap();
        p.set_size(v, f.0, to, t).unwrap();
        f.1.resize(to as usize, 0);
    };
    let write = |p: &mut Pool<SimDisk>, m: &mut Model, n, off: u64, t| {
        let f = m.get_mut(n).unwrap();
        p.write(v, f.0, off, b"x", t).unwrap();
        f.1.resize(f.1.len().max(off as usize + 1), 0);
        f.1[off as usize] = b'x';
    };

    // An inline file cut to nothing: no data block (K7).
    set_size(&mut p, &mut m, "tiny", 0, t);
    assert_eq!(data(&p), 0);
    commit(&mut p, &mut t);
    // A BIG window cut to at most INLINE_MAX bytes keeps its 32 pages dirty: their blocks are
    // reserved by the cut, whatever comes after it (a grow, a write past INLINE_MAX).
    set_size(&mut p, &mut m, "big", 100, t);
    assert_eq!(data(&p), 32);
    set_size(&mut p, &mut m, "big", MIB, t);
    assert_eq!(data(&p), 32);
    commit(&mut p, &mut t);
    set_size(&mut p, &mut m, "big2", 100, t);
    write(&mut p, &mut m, "big2", 5000, t);
    // (Page 1 is one of the window's 32.)
    assert_eq!(data(&p), 32);
    commit(&mut p, &mut t);
    // An empty file written inline, then past INLINE_MAX: page 0 was reserved by the first.
    write(&mut p, &mut m, "empty", 50, t);
    assert_eq!(data(&p), 1);
    write(&mut p, &mut m, "empty", 5000, t);
    assert_eq!(data(&p), 2);
    commit(&mut p, &mut t);
    // Written, cut to 100 bytes (its pages past the end go), grown again.
    let f = m.get_mut("fresh").unwrap();
    f.1 = body(9, 3 * PAGE);
    p.write(v, f.0, 0, &f.1, t).unwrap();
    assert_eq!(data(&p), 3);
    set_size(&mut p, &mut m, "fresh", 100, t);
    set_size(&mut p, &mut m, "fresh", 10_000, t);
    assert_eq!(data(&p), 3);
    commit(&mut p, &mut t);
    // A 3-page file cut to 100 bytes: the page holding the end stays dirty, then grown.
    set_size(&mut p, &mut m, "three", 100, t);
    assert_eq!(data(&p), 1);
    write(&mut p, &mut m, "three", 5000, t);
    assert_eq!(data(&p), 2);
    commit(&mut p, &mut t);
    // A cut inside a BIG window past INLINE_MAX keeps that window, then grown.
    set_size(&mut p, &mut m, "two", WINDOW + 100, t);
    assert_eq!(data(&p), 32);
    set_size(&mut p, &mut m, "two", 3 * WINDOW, t);
    assert_eq!(data(&p), 32);
    commit(&mut p, &mut t);

    let mut p = checked_newest(p, "after the sequences");
    for (n, (o, want)) in &m {
        assert!(contents(&mut p, v, *o) == *want, "{n}");
    }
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
fn freeing_calls_reserve_bounded_range_work() {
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
    let mut want = need(COMMIT_RESERVE + p.freed_pages(), 0);
    assert_eq!(reserved(&p), want);
    // A split reserves the flat path budget and one bounded batch allowance.
    assert_eq!(extents(&mut p, v, a).len(), 248);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    want.meta += RESERVE_PER_OP + 1;
    assert_eq!(reserved(&p), want);
    // A cut on a window's edge lets go of the six windows past it (186 extents in one range).
    p.set_size(v, b, 2 * WINDOW, t).unwrap();
    want.meta += RESERVE_PER_OP + 1;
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
    want.meta += RESERVE_PER_OP + 1;
    assert_eq!(reserved(&p), want);
    // An unlink of a directory, a rename to a new name, a volume's removal: the flat amount.
    p.unlink(v, ROOT_OBJ, b"d", t).unwrap();
    p.rename(v, ROOT_OBJ, b"c", ROOT_OBJ, b"e", t).unwrap();
    p.remove_volume(other).unwrap();
    want.meta += 3 * RESERVE_PER_OP;
    assert_eq!(reserved(&p), want);
    commit(&mut p, &mut t);
    assert_eq!(p.history.records.ranges.len(), 4);
    assert_eq!(reserved(&p), need(COMMIT_RESERVE + p.freed_pages(), 0));
}

#[test]
fn a_replacement_reserves_all_its_pages() {
    let mut t = S;
    let (mut p, v) = pool_with_size(&mut t, 128 * MIB);
    let new = |p: &mut Pool<SimDisk>, name: &str, t| {
        p.create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, ROOT, t)
            .unwrap()
    };
    let empty = new(&mut p, "empty", t);
    let tiny = new(&mut p, "tiny", t);
    p.write(v, tiny, 0, &body(1, 100), t).unwrap();
    let scattered = |p: &mut Pool<SimDisk>, name: &str, extents: u64, t: &mut u64| {
        let o = new(p, name, *t);
        for i in 0..extents {
            p.write(v, o, i * WINDOW + PAGE, &body(i, PAGE), *t)
                .unwrap();
            if i % 64 == 63 {
                commit(p, t);
            }
        }
        commit(p, t);
        o
    };
    // The most extents let go of one by one, one more, and many leaves of them.
    let s32 = scattered(&mut p, "32", 32, &mut t);
    let s33 = scattered(&mut p, "33", 33, &mut t);
    let s900 = scattered(&mut p, "900", 900, &mut t);
    // 32 MiB in 256 BIG extents, and a file as long as one can be.
    let large = new(&mut p, "large", t);
    for i in 0..8 {
        p.write(v, large, i * 32 * WINDOW, &body(i, 32 * WINDOW), t)
            .unwrap();
        commit(&mut p, &mut t);
    }
    let longest = new(&mut p, "longest", t);
    for off in [0, MAX_FILE - PAGE] {
        p.write(v, longest, off, &body(3, PAGE), t).unwrap();
    }
    commit(&mut p, &mut t);

    let reserved = |p: &Pool<SimDisk>| p.store.space().reserved();
    let files = [
        (empty, 0),
        (tiny, 0),
        (s32, 32),
        (s33, 33),
        (s900, 900),
        (large, 256),
        (longest, 2),
    ];
    let mut want = BTreeMap::new();
    for (i, (o, extents)) in files.into_iter().enumerate() {
        assert_eq!(shape(&mut p, v, o).len(), extents);
        // 96 KiB: a data block and a fifteenth of a metadata block a page, whatever the old file
        // was, and one metadata block for the extents it lets go of (33 are counted at most, a
        // split range's others are later commits' work).
        let held = reserved(&p);
        let data = body(i as u64, 24 * PAGE);
        p.replace_contents(v, o, &data, t).unwrap();
        let gone = u64::from(extents > 0);
        assert_eq!(
            reserved(&p),
            need(held.meta + RESERVE_PER_OP + 2 + gone, held.data + 24),
            "{extents} extents"
        );
        want.insert(o, data);
    }
    // All in one commit, which draws no more than they reserved.
    commit(&mut p, &mut t);

    // Pages dirty already are counted again (their blocks stay reserved, unused), and short
    // contents count their one page, though it goes inline: a later write past INLINE_MAX finds
    // it dirty and reserves only its own.
    let held = reserved(&p);
    p.replace_contents(v, tiny, &body(7, 3 * PAGE), t).unwrap();
    p.replace_contents(v, tiny, &body(8, 10), t).unwrap();
    assert_eq!(reserved(&p).data, held.data + 4);
    commit(&mut p, &mut t);
    let held = reserved(&p);
    p.replace_contents(v, tiny, &body(8, 10), t).unwrap();
    assert_eq!(reserved(&p).data, held.data + 1);
    p.write(v, tiny, PAGE + 1, b"x", t).unwrap();
    assert_eq!(reserved(&p).data, held.data + 2);
    let mut long = body(8, 10);
    long.resize(BLOCK + 1, 0);
    long.push(b'x');
    want.insert(tiny, long);
    // Nothing needs no data block, only the metadata block for the 24 extents that go.
    let held = reserved(&p);
    p.replace_contents(v, empty, b"", t).unwrap();
    assert_eq!(
        reserved(&p),
        need(held.meta + RESERVE_PER_OP + 1, held.data)
    );
    want.insert(empty, Vec::new());
    commit(&mut p, &mut t);

    // The split ranges are let go of by later commits, none of which runs short.
    while p.has_background_work() {
        commit(&mut p, &mut t);
    }
    let mut p = checked_newest(p, "after the replacements");
    for (o, data) in &want {
        assert!(contents(&mut p, v, *o) == *data, "{o:?}");
    }
    clean(&mut p, "after the replacements");
}

#[test]
fn a_replacement_counts_the_extents_it_shares() {
    // Letting go of an extent a clone shares changes its count in the volume's tree too: a path
    // and a sibling per level for each. More than 32 leave as a range, and later commits, which
    // reserve for themselves, change the counts.
    let mut t = S;
    let (mut p, v) = pool_with_size(&mut t, 64 * MIB);
    for (extents, counted) in [(32, 32), (33, 0)] {
        let mut made = Vec::new();
        for shared in [false, true] {
            let name = format!("{extents}{shared}").into_bytes();
            let o = p
                .create(v, ROOT_OBJ, &name, ObjKind::File, ROOT, t)
                .unwrap();
            for e in 0..extents {
                p.write(v, o, 2 * e * PAGE, &body(e, PAGE), t).unwrap();
            }
            commit(&mut p, &mut t);
            if shared {
                let clone = format!("{extents}clone").into_bytes();
                p.clone_file(v, o, ROOT_OBJ, &clone, ROOT, t).unwrap();
            }
            made.push(o);
        }
        let height = u64::from(p.vol(v).unwrap().disk_root.unwrap().level) + 1;
        let mut meta = Vec::new();
        for o in made {
            let held = p.store.space().reserved().meta;
            p.replace_contents(v, o, &body(1, 24 * PAGE), t).unwrap();
            meta.push(p.store.space().reserved().meta - held);
        }
        assert_eq!(meta[1] - meta[0], 2 * height * counted, "{extents}");
        commit(&mut p, &mut t);
        while p.has_background_work() {
            commit(&mut p, &mut t);
        }
    }
    clean(&mut p, "shared extents");
}

#[test]
fn many_replacements_fit_one_commit() {
    // What a commit always holds for itself (`COMMIT_RESERVE`) could hide a call that reserves
    // too little; spread over 48 calls it cannot. Files of 40 small extents each, others between
    // them in the tree, all replaced before one commit: alone, with a snapshot that holds every
    // old block, and with every extent of a file of 32 shared with a clone.
    for (extents, saved, cloned) in [(40, false, false), (40, true, false), (32, true, true)] {
        let what = format!("{extents} extents, saved {saved}, cloned {cloned}");
        let mut t = S;
        let (mut p, v) = pool_with_size(&mut t, 256 * MIB);
        let mut files = Vec::new();
        for i in 0..48u64 {
            for kept in [false, true] {
                let name = format!("{i:03}{kept}").into_bytes();
                let o = p
                    .create(v, ROOT_OBJ, &name, ObjKind::File, ROOT, t)
                    .unwrap();
                for e in 0..extents {
                    p.write(v, o, 2 * e * PAGE, &body(i, PAGE), t).unwrap();
                }
                commit(&mut p, &mut t);
                files.push((o, kept));
            }
        }
        let old = contents(&mut p, v, files[0].0);
        if cloned {
            for (i, (o, _)) in files.iter().enumerate().filter(|(_, f)| !f.1) {
                let name = format!("clone{i}").into_bytes();
                p.clone_file(v, *o, ROOT_OBJ, &name, ROOT, t).unwrap();
            }
        }
        if saved {
            let request = SnapshotRequest {
                members: &[v],
                principal: 501,
                set: [4; 16],
                kind: SnapshotKind::Manual,
                utc_ns: Some(t),
                bucket: 0,
                label: b"",
            };
            p.create_snapshot_set(request, t, || Ok([6; 16])).unwrap();
        }
        for (o, kept) in &files {
            if !kept {
                p.replace_contents(v, *o, &body(9, 24 * PAGE), t).unwrap();
            }
        }
        commit(&mut p, &mut t);
        let mut rounds = 0;
        while p.has_background_work() {
            commit(&mut p, &mut t);
            rounds += 1;
            assert!(rounds < 2_000, "{what}: the ranges never go");
        }
        for (o, kept) in &files {
            if !kept {
                assert!(contents(&mut p, v, *o) == body(9, 24 * PAGE), "{what}");
            }
        }
        assert_eq!(contents(&mut p, v, files[1].0).len(), old.len(), "{what}");
        clean(&mut p, &what);
    }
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
    // A file of 100 bytes: its inline item, no data block.
    let tiny = p
        .create(v, ROOT_OBJ, b"tiny", ObjKind::File, ROOT, t)
        .unwrap();
    p.write(v, tiny, 0, &body(8, 100), t).unwrap();
    commit(&mut p, &mut t);
    assert!(extents(&mut p, v, tiny).is_empty());
    let mut held: Vec<BlockPtr> = Vec::new();
    for &o in &theirs {
        held.extend(extents(&mut p, other, o));
    }
    // Files of two BIG extents.
    let files = fill(&mut p, v, "f", 2 * WINDOW, 8, &mut t);
    fill(&mut p, v, "e", 0, 8, &mut t);
    let file = |i: usize| (files[i].0.clone(), files[i].1);

    // Normal calls are refused.
    let (n0, o0) = file(0);
    assert_eq!(
        p.rename(v, ROOT_OBJ, &n0, ROOT_OBJ, b"new", t),
        Err(Error::NoSpace)
    );
    assert_eq!(p.set_size(v, o0, 3 * WINDOW, t), Err(Error::NoSpace));

    // Freeing calls go through, all before one commit (whose keep a refused call may shorten,
    // R18), each on a pool that refuses a normal call: a cut to nothing, a cut on a window's
    // edge, a rename over a file, an inline file's cut to nothing, a volume's removal. (A cut
    // inside a BIG extent needs its window's data blocks: the limit in pool.rs "Space".)
    let full = |p: &mut Pool<SimDisk>| assert_eq!(p.set_mode(v, o0, 0o600, t), Err(Error::NoSpace));
    let (_, o1) = file(1);
    held.extend(extents(&mut p, v, o0));
    full(&mut p);
    p.set_size(v, o0, 0, t).unwrap();
    held.push(extents(&mut p, v, o1)[1]);
    full(&mut p);
    p.set_size(v, o1, WINDOW, t).unwrap();
    let (n2, _) = file(2);
    let (n3, o3) = file(3);
    held.extend(extents(&mut p, v, o3));
    full(&mut p);
    p.rename(v, ROOT_OBJ, &n2, ROOT_OBJ, &n3, t).unwrap();
    full(&mut p);
    p.set_size(v, tiny, 0, t).unwrap();
    full(&mut p);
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
    assert_eq!(contents(&mut p, v, tiny), Vec::<u8>::new());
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
    // Decision 3: a commit draws on the freeing reserve even below the margin.
    // Model pressure with pending extents. Bare allocations would leak blocks,
    // which revision 6 correctly refuses to reopen for writing.
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, t).unwrap();
    p.write(v, f, 0, &body(1, WINDOW), t).unwrap();
    commit(&mut p, &mut t);
    let a = p.store.space_mut();
    let mut held = Vec::new();
    while let Ok(addr) = a.alloc(ChunkKind::Data, 1, Purpose::Freeing) {
        held.push(addr);
    }
    while free_in(a, ChunkKind::System) > COMMIT_RESERVE + 2 {
        held.push(a.alloc(ChunkKind::System, 1, Purpose::Freeing).unwrap());
    }
    while a.chunks().count(ChunkKind::Meta) < 2 || free_in(a, ChunkKind::Meta) > 180 {
        held.push(a.alloc(ChunkKind::Meta, 1, Purpose::Freeing).unwrap());
    }
    // Treat the fixture blocks as pre-existing so retirement queues them
    // instead of immediately undoing the allocations.
    a.clear_log();
    let n = p.last_commit() + 1;
    for addr in held {
        p.retire(
            BlockPtr {
                addr,
                blocks: 1,
                ..BlockPtr::NULL
            },
            n,
            false,
        )
        .unwrap();
    }
    p.test_put(tkey(1), b"record").unwrap();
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

#[test]
fn refused_write_shortens_the_keep() {
    // R18. A full pool; a quarter of its files go (spread out, so no DATA chunk empties) and
    // their blocks come free. Then empty files, a commit each, while a probe write would still
    // fit: the metadata the commits replace waits for the keep, until the metadata room is gone.
    // The write is refused, with nothing changed, and raises the metadata pressure; the next
    // commit shortens the keep, so the pending metadata comes free; the same write then goes
    // through.
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    for (i, (n, _, _)) in files.iter().step_by(4).enumerate() {
        p.unlink(v, ROOT_OBJ, n, t).unwrap();
        if i % 4 == 3 {
            commit(&mut p, &mut t);
        }
    }
    commit(&mut p, &mut t);
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    let o = p
        .create(v, ROOT_OBJ, b"probe", ObjKind::File, ROOT, t)
        .unwrap();
    commit(&mut p, &mut t);
    let call = Need::call(3, 0);
    let room = |p: &Pool<SimDisk>| {
        let (room, margin) = p.store.space().room();
        let room = room.unwrap();
        (
            room.meta >= call.meta + margin + p.store.space().system_blocks().div_ceil(2),
            room.data >= call.data + margin + p.store.space().system_blocks(),
        )
    };
    let mut made = 0u64;
    while room(&p) == (true, true) {
        made += 1;
        assert!(made < 2_000, "the metadata room stays");
        let n = format!("e{made:05}").into_bytes();
        p.create(v, ROOT_OBJ, &n, ObjKind::File, ROOT, t).unwrap();
        let events = commit(&mut p, &mut t);
        assert!(!events.contains(&Event::KeepShortened { floor: 4 }));
    }
    assert_eq!(room(&p), (false, true), "after {made} files");
    // A transient refusal from dirty bitmap pages alone must not trigger R18.
    let (left, margin) = p.store.space().room();
    let left = left.unwrap();
    let fresh = left.meta + p.freed_pages();
    let floor = margin + p.store.space().system_blocks().div_ceil(2);
    // Size the actual probe to cross the fresh-commit limit, even if the
    // bitmap rewrites were the only reason three pages no longer fit.
    let pages = (3..=128)
        .find(|&n| fresh < Need::call(n, 0).meta + floor)
        .expect("sustained metadata pressure");
    assert!(left.data >= pages + margin + p.store.space().system_blocks());
    let data = body(9, pages * PAGE);
    let pending = p.store.space().pending_by_kind();
    assert!(pending.meta > 100, "{pending:?}");
    assert_eq!(p.store.space().pressure(), Kinds::default());

    let st = p.stat(v, o).unwrap();
    assert_eq!(p.write(v, o, 0, &data, t), Err(Error::NoSpace));
    assert_eq!(p.stat(v, o).unwrap(), st);
    assert!(contents(&mut p, v, o).is_empty());
    assert_eq!(
        p.store.space().pressure(),
        Kinds {
            meta: true,
            data: false
        }
    );
    let events = commit(&mut p, &mut t);
    assert!(
        events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    assert_eq!(p.kept_roots().len(), 4);
    assert!(p.store.space().pending_by_kind().meta < pending.meta / 2);
    assert_eq!(p.store.space().pressure(), Kinds::default());

    p.write(v, o, 0, &data, t).unwrap();
    // No pressure now: the next commit keeps what it keeps.
    let events = commit(&mut p, &mut t);
    assert!(!events.contains(&Event::KeepShortened { floor: 4 }));
    assert_eq!(p.kept_roots().len(), 5);
    let mut p = checked_newest(p, "after the write");
    assert!(contents(&mut p, v, o) == data);
}

#[test]
fn a_release_reserves_its_bitmap_writes() {
    // R32 (item 57). One-block files over at least four DATA chunks; every 16th is cut to
    // nothing in one commit (a cut reserves 37 metadata blocks: not all of them fit one commit),
    // and two more commits follow, so that a keep shortened under pressure then releases the cut
    // blocks with everything else pending. After the release the bitmap pages the next commit
    // rewrites are reserved, quietly, as `Freeing`: one per page of each chunk whose bitmap
    // changed since the last metadata phase (that phase's own blocks, and the release's).
    // Keep 30 ordinary chunk places for the same single-commit cut.
    let mut t = S;
    let extra = crate::format::emergency_blocks(256).unwrap() * PAGE;
    let (mut p, v) = pool_with_size(&mut t, POOL + extra);
    let cb = p.store.chunks().chunk_blocks();
    let per = pages(cb);
    let data_chunks = |p: &Pool<SimDisk>| p.store.chunks().count(ChunkKind::Data);
    let mut files = Vec::new();
    while data_chunks(&p) < 4 {
        for _ in 0..16 {
            let i = files.len() as u64;
            let name = format!("f{i:05}").into_bytes();
            let o = p
                .create(v, ROOT_OBJ, &name, ObjKind::File, ROOT, t)
                .unwrap();
            p.write(v, o, 0, &body(i, PAGE), t).unwrap();
            files.push(o);
        }
        commit(&mut p, &mut t);
    }
    let mut cut_chunks = BTreeSet::new();
    for &o in files.iter().step_by(16) {
        let e = extents(&mut p, v, o);
        assert_eq!(e.len(), 1, "a one-block file");
        cut_chunks.insert(e[0].addr / cb);
        p.set_size(v, o, 0, t).unwrap();
    }
    assert!(cut_chunks.len() >= 4, "{cut_chunks:?}");
    commit(&mut p, &mut t);
    commit(&mut p, &mut t);
    commit(&mut p, &mut t);
    let before: BTreeSet<u64> = p.store.space().changed().collect();
    let pending: Vec<(u64, u64)> = p.store.space().pending().keys().copied().collect();
    assert!(!pending.is_empty());

    p.press();
    let events = commit(&mut p, &mut t);
    assert!(
        events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    let still = p.store.space().pending();
    let freed: BTreeSet<u64> = pending
        .iter()
        .filter(|k| !still.contains_key(k))
        .map(|&(_, addr)| addr / cb)
        .collect();
    assert!(cut_chunks.is_subset(&freed), "{freed:?}");
    let changed: BTreeSet<u64> = before.union(&freed).copied().collect();
    assert_eq!(p.freed_pages(), per * changed.len() as u64, "{changed:?}");
    assert_eq!(
        p.store.space().reserved().meta,
        COMMIT_RESERVE + p.freed_pages()
    );
    clean(&mut p, "after the release");

    // The next commit writes those pages, and draws nothing it had not reserved (`commit`).
    p.test_put(tkey(1), b"the next commit").unwrap();
    commit(&mut p, &mut t);
    clean(&mut p, "after the next commit");
    let mut p = reopen(p);
    clean(&mut p, "reopened");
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

#[test]
fn releasable_agrees_with_release() {
    // The one predicate (item 87): `releasable` is true exactly when `release` succeeds on a
    // copy, and the chunk's kind is the asked one.
    let mut rng = Rng::new(7);
    let mut a = alloc_32();
    for _ in 0..4 {
        a.new_chunk(ChunkKind::Data).unwrap();
    }
    let top = 7 * 256;
    for _ in 0..2_000 {
        let kind = [ChunkKind::Meta, ChunkKind::Data][rng.below(2) as usize];
        match rng.below(3) {
            0 => {
                let _ = a.alloc(kind, 1 + rng.below(4) as u16, Purpose::Freeing);
            }
            1 => {
                let _ = a.release(rng.below(top), 1 + rng.below(4) as u16, 5);
            }
            _ => {
                let _ = a.free_now(rng.below(top), 1 + rng.below(4) as u16);
            }
        }
    }
    let (mut yes, mut no) = (0, 0);
    for _ in 0..10_000 {
        let addr = rng.below(top + 300);
        let blocks = 1 + rng.below(6) as u16;
        let ok = a.clone().release(addr, blocks, 9).is_ok();
        let found = a.release_kind(addr, blocks);
        assert_eq!(ok, found.is_some(), "{addr} {blocks}");
        for kind in [ChunkKind::System, ChunkKind::Meta, ChunkKind::Data] {
            assert_eq!(
                a.releasable(kind, addr, blocks),
                ok && found == Some(kind),
                "{kind:?} {addr} {blocks}"
            );
        }
        if ok {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 100 && no > 100, "{yes} {no}");
}

/// Writes `pages` pages to a new file `name` in chunks of at most 256 pages, committing after
/// each; a chunk refused for room commits and goes once more (pool.rs "Space").
fn write_pages(p: &mut Pool<SimDisk>, v: VolId, name: &[u8], pages: u64, t: &mut u64) -> ObjId {
    let o = p
        .create(v, ROOT_OBJ, name, ObjKind::File, ROOT, *t)
        .unwrap();
    let mut off = 0;
    while off < pages {
        let n = (pages - off).min(256);
        let data = body(off, n * PAGE);
        let r = match p.write(v, o, off * PAGE, &data, *t) {
            Err(Error::NoSpace) => {
                commit(p, t);
                p.write(v, o, off * PAGE, &data, *t)
            }
            r => r,
        };
        assert_eq!(r, Ok(data.len()), "at page {off} of {pages}");
        commit(p, t);
        off += n;
    }
    o
}

// Exact page counts hold under the stage 6 reservation rule (`STAGE6`) only.
#[cfg(feature = "stage6-fixtures")]
#[test]
fn room_is_what_normal_writes_can_take() {
    // alloc.rs "Room": the data room is exactly what file data can still take, and writing
    // takes it page for page.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    let r0 = p.room(v, 0).unwrap();
    assert!(r0.data > 1_000 && r0.meta > 0, "{r0:?}");
    // What the pool's own free count says is more: free metadata blocks count there.
    assert!(p.usage().free_blocks > r0.data, "{:?} {r0:?}", p.usage());
    write_pages(&mut p, v, b"a", 512, &mut t);
    let r1 = p.room(v, 0).unwrap();
    assert_eq!(r0.data - r1.data, 512, "{r0:?} {r1:?}");
    // The rest of the room fits, a page more does not.
    write_pages(&mut p, v, b"b", r1.data, &mut t);
    assert_eq!(p.room(v, 0).unwrap().data, 0);
    let o = p.create(v, ROOT_OBJ, b"c", ObjKind::File, ROOT, t).unwrap();
    commit(&mut p, &mut t);
    assert_eq!(p.write(v, o, 0, &body(1, PAGE), t), Err(Error::NoSpace));
    commit(&mut p, &mut t);
    assert_eq!(p.write(v, o, 0, &body(1, PAGE), t), Err(Error::NoSpace));
}

// Exact page counts hold under the stage 6 reservation rule (`STAGE6`) only.
#[cfg(feature = "stage6-fixtures")]
#[test]
fn room_counts_dirty_data_and_not_dirty_metadata() {
    // Pages written since the last commit hold their blocks; the calls' metadata reservations
    // come back at the commit, so they do not shrink the room.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    let r0 = p.room(v, 0).unwrap();
    let o = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, t).unwrap();
    p.write(v, o, 0, &body(1, 100 * PAGE), t).unwrap();
    let r1 = p.room(v, 0).unwrap();
    assert_eq!(r0.data - r1.data, 100, "{r0:?} {r1:?}");
    for i in 0..20 {
        let name = format!("d{i}");
        p.create(v, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, ROOT, t)
            .unwrap();
    }
    assert!(p.store.space().reserved().meta > 20 * RESERVE_PER_OP);
    assert_eq!(p.room(v, 0).unwrap(), r1);
}

// Exact page counts hold under the stage 6 reservation rule (`STAGE6`) only.
#[cfg(feature = "stage6-fixtures")]
#[test]
fn room_counts_what_a_shortened_keep_frees() {
    // Blocks released stay pending for 64 commits, and the pool's free count leaves them out;
    // on a pool that gives history for room (an export disk's) a refused call makes the next
    // commit shorten the keep (pool.rs "Pressure"), so the room counts them once they are
    // older than the newest four roots, and a write that needs them goes through on its retry.
    // (An ordinary pool is pressed by R18 alone, which does not always reach that room.)
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    p.give_history_for_room();
    let r0 = p.room(v, 0).unwrap();
    write_pages(&mut p, v, b"a", 2_048, &mut t);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    commit(&mut p, &mut t);
    let r1 = p.room(v, 0).unwrap();
    assert!(r1.data < r0.data - 1_024, "{r0:?} {r1:?}");
    for _ in 0..5 {
        let o = p.create(v, ROOT_OBJ, b"x", ObjKind::File, ROOT, t).unwrap();
        commit(&mut p, &mut t);
        p.unlink(v, ROOT_OBJ, b"x", t).unwrap();
        let _ = o;
        commit(&mut p, &mut t);
    }
    assert!(p.usage().pending_blocks >= 2_048, "{:?}", p.usage());
    let r2 = p.room(v, 0).unwrap();
    assert!(r2.data + 32 >= r0.data, "{r0:?} {r2:?}");
    write_pages(&mut p, v, b"b", r2.data, &mut t);
}

#[test]
fn room_keeps_the_metadata_asked_for() {
    // The data room is asked with `keep_meta` metadata blocks left: more kept, less data room,
    // and none once the metadata room cannot hold what is kept.
    let mut t = 1_000 * S;
    let (p, v) = pool(&mut t);
    let r0 = p.room(v, 0).unwrap();
    let some = p.room(v, r0.meta / 2).unwrap();
    assert!(some.data < r0.data, "{r0:?} {some:?}");
    assert_eq!(some.meta, r0.meta);
    assert_eq!(p.room(v, r0.meta + 1).unwrap().data, 0);
}

#[test]
fn room_is_exact_for_metadata_right_after_a_commit() {
    // Right after a commit the pool holds the bitmap pages the next commit rewrites (R32)
    // besides its reserve: the metadata room leaves them out, so a reservation of exactly the
    // room fits and one block more does not (asked with no floor: nothing pending counted).
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    write_pages(&mut p, v, b"a", 600, &mut t);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    commit(&mut p, &mut t);
    commit(&mut p, &mut t);
    assert!(
        p.store.space().reserved().meta > COMMIT_RESERVE,
        "no bitmap pages held"
    );
    let (m, _) = p.store.space().room_for(ChunkKind::Data, None, 0);
    let need = |meta| Need {
        meta,
        data: 0,
        dup: 0,
    };
    let space = p.store.space_mut();
    assert_eq!(
        space.reserve(need(m + 1), Purpose::Normal),
        Err(Error::NoSpace)
    );
    space.reserve(need(m), Purpose::Normal).unwrap();
}

#[test]
fn room_counts_emptied_chunks_for_every_kind() {
    // The kinds share the unplaced chunk places: a data chunk whose every block is pending comes
    // back as places once a shortened keep frees it, so the metadata room counts it too.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    let r0 = p.room(v, 0).unwrap();
    write_pages(&mut p, v, b"a", r0.data, &mut t);
    let full = p.room(v, 0).unwrap();
    assert!(full.meta < r0.meta, "{r0:?} {full:?}");
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    commit(&mut p, &mut t);
    for _ in 0..5 {
        p.create(v, ROOT_OBJ, b"x", ObjKind::File, ROOT, t).unwrap();
        commit(&mut p, &mut t);
        p.unlink(v, ROOT_OBJ, b"x", t).unwrap();
        commit(&mut p, &mut t);
    }
    let back = p.room(v, 0).unwrap();
    assert!(
        back.meta > full.meta + (r0.meta - full.meta) / 2,
        "{r0:?} {full:?} {back:?}"
    );
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn rewind_diagnosis_is_specific_to_one_refused_write() {
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    let files = fill(&mut p, v, "f", MIB, 8, &mut t);
    let (_, obj, data) = files.last().unwrap();
    assert!(data.is_empty());
    for (name, _, _) in files.iter().take(2) {
        p.unlink(v, ROOT_OBJ, name, t).unwrap();
    }
    let body = &files[0].2;
    let mut blocked = true;
    for age in 0..4 {
        commit(&mut p, &mut t);
        let before = (p.usage(), p.kept_roots(), p.store.disk().writes());
        assert_eq!(
            p.write_with_rewind_check(v, *obj, 0, body, t, Some(&mut blocked)),
            Err(Error::NoSpace)
        );
        // When the pre-unlink root belongs to the newest four, even
        // releasing all older roots would leave this write short.
        assert_eq!(blocked, age == 3, "age {age}");
        assert_eq!(before, (p.usage(), p.kept_roots(), p.store.disk().writes()));
        assert_eq!(p.store.space().pressure(), Kinds::default());
    }

    // A pin can hold the same releases. Withhold attribution, even if a
    // previous refusal earned it. A non-allocation error clears it too.
    let pin = p.pin_scrub().unwrap();
    assert_eq!(
        p.write_with_rewind_check(v, *obj, 0, body, t, Some(&mut blocked)),
        Err(Error::NoSpace)
    );
    assert!(!blocked);
    drop(pin);
    // The same history could never cover a request this large.
    blocked = true;
    assert_eq!(
        p.write_with_rewind_check(v, *obj, 0, &body.repeat(4), t, Some(&mut blocked)),
        Err(Error::NoSpace)
    );
    assert!(!blocked);
    blocked = true;
    assert_eq!(
        p.write_with_rewind_check(v, ROOT_OBJ, 0, body, t, Some(&mut blocked)),
        Err(Error::IsDir)
    );
    assert!(!blocked);

    // Other uncommitted calls can also hold reservations.
    p.set_mtime(v, *obj, t, t).unwrap();
    assert!(p.dirty());
    assert_eq!(
        p.write_with_rewind_check(v, *obj, 0, body, t, Some(&mut blocked)),
        Err(Error::NoSpace)
    );
    assert!(!blocked);
}

#[test]
fn only_a_pool_giving_history_for_room_shortens_its_keep_on_request() {
    // An ordinary pool (kurafsd's, every pool but an export disk's) keeps its history: a
    // request to shorten the keep does nothing, and every root stays kept. A pool that gives
    // history for room shortens the keep at the next commit, releasing what older roots hold.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    write_pages(&mut p, v, b"a", 64, &mut t);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    for _ in 0..8 {
        commit(&mut p, &mut t);
    }
    let pending = p.usage().pending_blocks;
    assert!(pending >= 64, "{:?}", p.usage());
    let kept = p.ring.kept().len();
    assert!(kept > 8, "{kept}");
    p.press_keep();
    let events = commit(&mut p, &mut t);
    assert!(
        !events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    assert_eq!(p.ring.kept().len(), kept + 1);
    assert!(p.usage().pending_blocks >= pending, "{:?}", p.usage());
    p.give_history_for_room();
    p.press_keep();
    let events = commit(&mut p, &mut t);
    assert!(
        events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    assert!(p.usage().pending_blocks < 64, "{:?}", p.usage());
}

#[test]
fn room_is_exact_for_metadata_right_after_open() {
    // An open settles what it holds as a commit does (the bitmap pages its release makes the
    // next commit rewrite, R32): the metadata room leaves them out from the start.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    write_pages(&mut p, v, b"a", 600, &mut t);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    let mut p = reopen(p);
    assert!(
        p.store.space().reserved().meta > COMMIT_RESERVE,
        "no bitmap pages held"
    );
    let (m, _) = p.store.space().room_for(ChunkKind::Data, None, 0);
    let need = |meta| Need {
        meta,
        data: 0,
        dup: 0,
    };
    let space = p.store.space_mut();
    assert_eq!(
        space.reserve(need(m + 1), Purpose::Normal),
        Err(Error::NoSpace)
    );
    space.reserve(need(m), Purpose::Normal).unwrap();
}

// Exact page counts hold under the stage 6 reservation rule (`STAGE6`) only.
#[cfg(feature = "stage6-fixtures")]
#[test]
fn room_leaves_out_what_the_newest_four_roots_hold() {
    // A shortened keep still keeps the four newest roots: blocks they released stay pending,
    // and the room counts them only once older roots hold them alone.
    let mut t = 1_000 * S;
    let (mut p, v) = pool(&mut t);
    for _ in 0..6 {
        commit(&mut p, &mut t);
    }
    write_pages(&mut p, v, b"a", 512, &mut t);
    let written = p.room(v, 0).unwrap();
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    for _ in 0..3 {
        commit(&mut p, &mut t);
        let r = p.room(v, 0).unwrap();
        assert!(r.data < written.data + 256, "{written:?} {r:?}");
    }
    for _ in 0..3 {
        commit(&mut p, &mut t);
    }
    let r = p.room(v, 0).unwrap();
    assert!(r.data >= written.data + 512 - 32, "{written:?} {r:?}");
}
