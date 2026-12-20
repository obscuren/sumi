//! The pool (Task 5): format, open, commit, the ring of kept roots, release, rewind and
//! allocation pressure. Pools of 64 MiB (16 384 blocks, chunk_blocks 256) unless a test says
//! otherwise. The tests' items live in the pool tree under the test-only type `TY_TEST`.

use super::check::clean;
use crate::chunks::ChunkKind;
use crate::format::{BlockPtr, Key, Slot};
use crate::pool::{FormatOptions, Pool, RootInfo, TY_TEST};
use crate::ring::{COPIES, Held, RECENT_SLOTS, RING_SLOTS, Ring, recent_pos, slot_block};
use crate::sim::SimDisk;
use crate::space::pending_key;
use crate::{BLOCK, Disk, DiskError, Error, Event, Mode, OpenError};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::ops::Range;
use std::vec;
use std::vec::Vec;

pub(super) const S: u64 = 1_000_000_000;
pub(super) const MIB: u64 = 1 << 20;
const POOL: u64 = 64 * MIB;
const POOL_BLOCKS: u64 = POOL / BLOCK as u64;

/// The test items a commit holds.
pub(super) type Model = BTreeMap<Key, Vec<u8>>;

pub(super) fn opts(now_ns: u64) -> FormatOptions {
    FormatOptions {
        pool_uuid: [0x11; 16],
        device_uuid: [0x22; 16],
        install_uuid: [0x49; 16],
        now_ns,
    }
}

pub(super) fn tkey(i: u64) -> Key {
    Key {
        obj: i,
        ty: TY_TEST,
        off: 0,
    }
}

pub(super) fn commits<D: Disk>(p: &Pool<D>) -> Vec<u64> {
    p.kept_roots().iter().map(|r| r.commit).collect()
}

pub(super) fn items<D: Disk>(p: &mut Pool<D>) -> Model {
    p.test_items().unwrap().into_iter().collect()
}

/// The pool block where each copy of `ptr`'s extent starts.
pub(super) fn copies<D: Disk>(p: &Pool<D>, ptr: &BlockPtr) -> Vec<u64> {
    p.store
        .chunks()
        .locate(ptr.addr, ptr.blocks)
        .unwrap()
        .into_iter()
        .flatten()
        .collect()
}

/// Opens every kept root of the pool on `disk` read-only and reads every block it reaches, both
/// copies, against the checksum in its parent (Task 9's check takes this over). Returns the pool
/// blocks the kept roots reach.
pub(super) fn verify_kept_roots<D: Disk>(disk: &mut D) -> BTreeSet<u64> {
    verify_roots(disk, false)
}

/// Include roots owned only by history. Stage B fixtures intentionally
/// use the ordinary walk above and add their known allocations by hand.
pub(super) fn verify_with_history<D: Disk>(disk: &mut D) -> BTreeSet<u64> {
    verify_roots(disk, true)
}

fn history_blocks<D: Disk>(p: &mut Pool<D>, out: &mut Vec<BlockPtr>) {
    use crate::{
        btree::Tree,
        data::leaf_extents,
        format::{
            Node,
            history::{DEAD_TREE, Retained},
        },
        volume::tree_id,
    };
    for (&(id, _), point) in &p.history.catalogue.rows {
        if point.drain.is_none() {
            Tree::open(tree_id(id).unwrap(), point.root)
                .walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
                    out.push(*ptr);
                    out.extend(leaf_extents(node.ok_or(Error::Invalid)?));
                    Ok(())
                })
                .unwrap();
        }
        if !point.list.is_null() {
            Tree::open(DEAD_TREE, point.list)
                .walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
                    out.push(*ptr);
                    // Active data must be reached through the actual saved tree.
                    // A tombstone keeps the remaining entries, never their children.
                    if let Node::Leaf { items, .. } = node.ok_or(Error::Invalid)?
                        && point.drain.is_some()
                    {
                        for (k, v) in items {
                            out.push(Retained::decode(*k, v).unwrap().ptr);
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }
    }
}

fn verify_roots<D: Disk>(disk: &mut D, history: bool) -> BTreeSet<u64> {
    let kept =
        commits(&Pool::open(&mut *disk, Mode::ReadOnly).unwrap_or_else(|e| panic!("open: {e:?}")));
    let mut reached = BTreeSet::new();
    for c in kept {
        let mut p = Pool::open_at(&mut *disk, c, Mode::ReadOnly)
            .unwrap_or_else(|e| panic!("root {c}: {e:?}"));
        let mut ptrs = p.reachable().unwrap_or_else(|e| panic!("root {c}: {e:?}"));
        if history {
            history_blocks(&mut p, &mut ptrs);
        }
        for ptr in ptrs {
            for at in copies(&p, &ptr) {
                let mut buf = vec![0u8; usize::from(ptr.blocks) * BLOCK];
                p.store
                    .disk_mut()
                    .read(at * BLOCK as u64, &mut buf)
                    .unwrap();
                assert_eq!(
                    blake3::hash(&buf).as_bytes(),
                    &ptr.checksum,
                    "root {c}: block {} (pool block {at})",
                    ptr.addr
                );
                reached.extend(at..at + u64::from(ptr.blocks));
            }
        }
    }
    reached
}

/// The pool blocks the allocator holds: allocated (pending included), and pending.
pub(super) fn allocated<D: Disk>(p: &Pool<D>) -> (BTreeSet<u64>, BTreeSet<u64>) {
    let map = p.store.chunks();
    let cb = map.chunk_blocks();
    let mut used = BTreeSet::new();
    for c in map.iter() {
        let bits = p.store.space().bitmap(c.index).unwrap();
        for b in 0..cb {
            if bits[(b / 8) as usize] & (1 << (b % 8)) != 0 {
                for &s in c.used_stripes() {
                    used.insert(s + b);
                }
            }
        }
    }
    let mut pending = BTreeSet::new();
    for (&(_, addr), &blocks) in p.store.space().pending() {
        for at in map.locate(addr, blocks).unwrap().into_iter().flatten() {
            pending.extend(at..at + u64::from(blocks));
        }
    }
    (used, pending)
}

/// The allocator holds exactly what the kept roots need: every block a kept root reaches is
/// allocated (what K1 stands on), and every allocated block is reached or pending (no leak).
pub(super) fn allocation_matches<D: Disk>(p: &Pool<D>, reached: &BTreeSet<u64>, what: &str) {
    let (used, pending) = allocated(p);
    let free: Vec<_> = reached.difference(&used).take(8).collect();
    assert!(free.is_empty(), "{what}: reached but free: {free:?}");
    let leaked: Vec<_> = used
        .iter()
        .filter(|b| !reached.contains(b) && !pending.contains(b))
        .take(8)
        .collect();
    assert!(
        leaked.is_empty(),
        "{what}: allocated, reached by no kept root, not pending: {leaked:?}"
    );
}

/// `image` with the pool blocks of each range zeroed.
fn zeroed(image: &[u8], ranges: &[Range<u64>]) -> SimDisk {
    let mut image = image.to_vec();
    for r in ranges {
        let (a, b) = (r.start as usize * BLOCK, r.end as usize * BLOCK);
        image[a..b].fill(0);
    }
    SimDisk::from_image(image)
}

fn ring_range(copy: usize) -> Range<u64> {
    slot_block(POOL_BLOCKS, copy, 0)..slot_block(POOL_BLOCKS, copy, RING_SLOTS - 1) + 1
}

fn read_slot<D: Disk>(disk: &mut D, pool_blocks: u64, copy: usize, pos: usize) -> Option<Slot> {
    let mut buf = [0u8; BLOCK];
    disk.read(slot_block(pool_blocks, copy, pos) * BLOCK as u64, &mut buf)
        .unwrap();
    Slot::decode(&buf).ok()
}

#[test]
fn format_open_commit_reopen() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(1_000)).unwrap();
    assert_eq!(p.last_commit(), 0);
    let first = RootInfo {
        commit: 0,
        time_ns: 1_000,
    };
    assert_eq!(p.kept_roots(), vec![first]);
    assert_eq!(p.usage().pool_blocks, POOL_BLOCKS);
    p.test_put(tkey(1), b"one").unwrap();
    assert_eq!(p.commit(2_000).unwrap(), 1);
    assert_eq!(p.last_commit(), 1);
    let roots = vec![
        first,
        RootInfo {
            commit: 1,
            time_ns: 2_000,
        },
    ];
    assert_eq!(p.kept_roots(), roots);
    let image = p.into_disk().image().to_vec();

    let label_a = 0..1;
    let label_b = POOL_BLOCKS - 1..POOL_BLOCKS;
    let cases: [(&str, Vec<Range<u64>>); 6] = [
        ("whole", vec![]),
        ("label B zeroed", vec![label_b.clone()]),
        ("ring B zeroed", vec![ring_range(1)]),
        ("label A zeroed", vec![label_a.clone()]),
        ("ring A zeroed", vec![ring_range(0)]),
        (
            "label A and ring B zeroed",
            vec![label_a.clone(), ring_range(1)],
        ),
    ];
    for (what, gone) in cases {
        let mut disk = zeroed(&image, &gone);
        let mut q =
            Pool::open(&mut disk, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(q.last_commit(), 1, "{what}");
        assert_eq!(q.kept_roots(), roots, "{what}");
        assert_eq!(q.usage().pool_blocks, POOL_BLOCKS, "{what}");
        assert_eq!(
            q.test_get(&tkey(1)).unwrap().as_deref(),
            Some(&b"one"[..]),
            "{what}"
        );
        q.test_put(tkey(2), b"two").unwrap();
        assert_eq!(q.commit(3_000).unwrap(), 2, "{what}");
        drop(q);

        let mut r = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        assert_eq!(r.last_commit(), 2, "{what}");
        let want: Model = [(tkey(1), b"one".to_vec()), (tkey(2), b"two".to_vec())].into();
        assert_eq!(items(&mut r), want, "{what}");
        assert_eq!(r.commit(4_000), Err(Error::ReadOnly), "{what}");
        assert_eq!(r.test_put(tkey(3), b"x"), Err(Error::ReadOnly), "{what}");
        drop(r);
        let reached = verify_kept_roots(&mut disk);
        let q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
        allocation_matches(&q, &reached, what);
    }

    let mut no_labels = zeroed(&image, &[label_a, label_b]);
    let mut no_rings = zeroed(&image, &[ring_range(0), ring_range(1)]);
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut no_labels, mode).err(),
            Some(OpenError::NotKura)
        );
        assert_eq!(
            Pool::open(&mut no_rings, mode).err(),
            Some(OpenError::NoSuchRoot)
        );
    }
}

/// The pool's UUID (its label's) is the one it was formatted with, also after a reopen
/// (`kurafsd`'s stat ids are made from it).
#[test]
fn the_uuid_is_the_labels() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(1_000)).unwrap();
    assert_eq!(p.uuid(), [0x11; 16]);
    p.commit(2_000).unwrap();
    let p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(p.uuid(), [0x11; 16]);
}

#[test]
fn clock_going_back_keeps_order() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    for (i, t) in [100u64, 50, 200].into_iter().enumerate() {
        p.test_put(tkey(i as u64), b"x").unwrap();
        assert_eq!(p.commit(t * S).unwrap(), i as u64 + 1);
    }
    let mut disk = p.into_disk();
    let root = |commit, s| RootInfo {
        commit,
        time_ns: s * S,
    };
    let q = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    assert_eq!(
        q.kept_roots(),
        vec![root(0, 0), root(1, 100), root(2, 100), root(3, 200)]
    );
    drop(q);
    // The timed slots go by the recorded time: 0 at 64; 1 (100 s, 30 s past 0 s) at 65; 2 is
    // only 0 s past 1; 3 (200 s) at 66.
    for copy in 0..COPIES {
        let timed: Vec<Option<(u64, u64)>> = (RECENT_SLOTS..RING_SLOTS)
            .map(|pos| read_slot(&mut disk, POOL_BLOCKS, copy, pos).map(|s| (s.commit, s.time_ns)))
            .collect();
        assert_eq!(
            timed[..4],
            [Some((0, 0)), Some((1, 100 * S)), Some((3, 200 * S)), None],
            "copy {copy}"
        );
    }
    // After a reopen, a clock still behind records the newest time again (it has no earlier
    // reading to measure a step from).
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.commit(150 * S).unwrap(), 4);
    assert_eq!(q.kept_roots().last(), Some(&root(4, 200)));
}

#[test]
fn a_forward_clock_jump_does_not_stall_release() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut model = Model::new();
    let mut commit = |p: &mut Pool<SimDisk>, c: u64, at: u64| {
        rewrite_all(p, &mut model, c, 4);
        assert_eq!(p.commit(at * S).unwrap(), c);
    };
    for c in 1..=100 {
        commit(&mut p, c, c);
    }
    commit(&mut p, 101, 1_000_000);
    for c in 102..=600 {
        commit(&mut p, c, c - 1);
    }
    let roots = p.kept_roots();
    let late: Vec<_> = roots.iter().filter(|r| r.commit >= 102).collect();
    assert!(late.len() >= 64, "{}", late.len());
    for r in late {
        assert_eq!(r.time_ns, (1_000_000 + r.commit - 102) * S, "{r:?}");
    }
    assert!(!p.take_events().contains(&Event::KeepShortened { floor: 4 }));
    assert!(
        pending_lists(&p).iter().all(|&f| f > 200),
        "{:?}",
        pending_lists(&p)
    );
}

#[test]
fn a_backward_clock_jump_keeps_timed_writes() {
    let b = 100_000u64;
    let mut p = Pool::format(SimDisk::new(POOL), &opts(b * S)).unwrap();
    for c in 1..=20u64 {
        let at = if c <= 12 {
            b + 40 * c
        } else {
            b - 86_400 + 40 * c
        };
        p.test_put(tkey(c), b"x").unwrap();
        assert_eq!(p.commit(at * S).unwrap(), c);
    }
    let roots = p.kept_roots();
    let time = |c: u64| roots.iter().find(|r| r.commit == c).unwrap().time_ns;
    assert_eq!(time(13), (b + 480) * S);
    for c in 14..=20 {
        assert_eq!(time(c), (b + 480 + 40 * (c - 13)) * S, "commit {c}");
    }
    let mut disk = p.into_disk();
    for c in 14..=20u64 {
        for copy in 0..COPIES {
            let pos = RECENT_SLOTS + ((c - 1) % 10) as usize;
            let slot = read_slot(&mut disk, POOL_BLOCKS, copy, pos).unwrap();
            assert_eq!(slot.commit, c, "commit {c} copy {copy}");
        }
    }
}

#[test]
fn truncated_and_grown_disks() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    p.test_put(tkey(1), b"kept").unwrap();
    assert_eq!(p.commit(S).unwrap(), 1);
    let image = p.into_disk().image().to_vec();
    let block = BLOCK as u64;
    for len in [
        POOL / 2,
        POOL - block,
        POOL - 75 * block,
        80 * block,
        block,
        512,
        0,
    ] {
        for mode in [Mode::ReadOnly, Mode::ReadWrite] {
            match Pool::open(SimDisk::from_image(image[..len as usize].to_vec()), mode) {
                Ok(_) => panic!("a {len}-byte image opened"),
                Err(e) => assert!(
                    matches!(e, OpenError::Damaged(_) | OpenError::NotKura),
                    "{len} bytes: {e:?}"
                ),
            }
        }
    }

    let mut grown = image.clone();
    grown.resize((POOL + 16 * MIB) as usize, 0);
    let mut disk = SimDisk::from_image(grown);
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.usage().pool_blocks, POOL_BLOCKS);
    assert_eq!(q.test_get(&tkey(1)).unwrap().as_deref(), Some(&b"kept"[..]));
    q.test_put(tkey(2), b"more").unwrap();
    assert_eq!(q.commit(2 * S).unwrap(), 2);
    drop(q);
    let mut r = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    assert_eq!(r.last_commit(), 2);
    assert_eq!(r.usage().pool_blocks, POOL_BLOCKS);
    assert_eq!(items(&mut r).len(), 2);
    drop(r);
    assert!(
        disk.image()[POOL as usize..].iter().all(|&b| b == 0),
        "nothing is written past the recorded pool"
    );
}

/// `image` with every valid slot of commit `commit` (both copies, every position) changed by `f`.
fn with_slot(image: &[u8], commit: u64, f: &dyn Fn(&mut Slot)) -> SimDisk {
    let mut disk = SimDisk::from_image(image.to_vec());
    let mut changed = 0;
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            if let Some(mut slot) = read_slot(&mut disk, POOL_BLOCKS, copy, pos)
                && slot.commit == commit
            {
                f(&mut slot);
                let at = slot_block(POOL_BLOCKS, copy, pos) * BLOCK as u64;
                disk.write(at, &slot.encode().unwrap()).unwrap();
                changed += 1;
            }
        }
    }
    assert!(changed >= 2, "commit {commit} is in both rings");
    disk.flush().unwrap();
    disk
}

#[test]
fn unknown_features() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    p.test_put(tkey(1), b"x").unwrap();
    assert_eq!(p.commit(S).unwrap(), 1);
    let image = p.into_disk().image().to_vec();
    let unknown = 1u64 << 40;

    let mut d = with_slot(&image, 1, &|s| s.incompat |= unknown);
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut d, mode).err(),
            Some(OpenError::Unsupported),
            "incompat, {mode:?}"
        );
    }

    let mut d = with_slot(&image, 1, &|s| s.ro_compat |= unknown);
    let mut q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), 1);
    assert_eq!(items(&mut q).len(), 1);
    drop(q);
    assert_eq!(
        Pool::open(&mut d, Mode::ReadWrite).err(),
        Some(OpenError::Unsupported)
    );

    // An unknown compat bit is ignored, and kept by the next commit.
    let mut d = with_slot(&image, 1, &|s| s.compat |= unknown);
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(q.commit(2 * S).unwrap(), 2);
    drop(q);
    let slot = read_slot(&mut d, POOL_BLOCKS, 1, 2).unwrap();
    assert_eq!((slot.commit, slot.compat), (2, unknown));
}

/// A disk that logs the pool blocks each write covers.
struct LogDisk {
    inner: SimDisk,
    writes: Vec<Range<u64>>,
}

impl Disk for LogDisk {
    fn size(&self) -> u64 {
        self.inner.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.inner.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let b = BLOCK as u64;
        self.writes
            .push(off / b..(off + buf.len() as u64).div_ceil(b));
        self.inner.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.inner.flush()
    }
}

/// The commits that have pending lists.
fn pending_lists<D: Disk>(p: &Pool<D>) -> BTreeSet<u64> {
    p.store.space().pending().keys().map(|&(f, _)| f).collect()
}

/// `count` commits `gap` seconds apart (commit c at c × gap s), each changing one item, on a
/// disk that logs its writes: no commit writes over a pending block or one the newest root
/// reaches. Returns, per commit with a pending list, the commit after which the list was free;
/// every kept root and the allocation are checked at the end.
fn release_times(count: u64, gap: u64) -> BTreeMap<u64, u64> {
    let disk = LogDisk {
        inner: SimDisk::new(POOL),
        writes: Vec::new(),
    };
    let mut p = Pool::format(disk, &opts(0)).unwrap();
    let mut released_at: BTreeMap<u64, u64> = BTreeMap::new();
    for c in 1..=count {
        let mut protected = allocated(&p).1;
        for ptr in p.reachable().unwrap() {
            for at in copies(&p, &ptr) {
                protected.extend(at..at + u64::from(ptr.blocks));
            }
        }
        let before = pending_lists(&p);
        p.disk_mut().writes.clear();
        p.test_put(tkey(c % 7), &c.to_le_bytes()).unwrap();
        assert_eq!(p.commit(c * gap * S).unwrap(), c);
        for range in p.disk_mut().writes.drain(..) {
            let hit: Vec<u64> = range.filter(|b| protected.contains(b)).collect();
            assert!(hit.is_empty(), "commit {c} wrote over pool blocks {hit:?}");
        }
        for f in before.difference(&pending_lists(&p)) {
            released_at.insert(*f, c);
        }
    }
    let reached = verify_kept_roots(p.disk_mut());
    allocation_matches(
        &p,
        &reached,
        &format!("after {count} commits {gap} s apart"),
    );
    released_at
}

#[test]
fn freed_blocks_wait_for_the_kept_roots() {
    // Commits 1 s apart: the timed roots govern (R11). A list of commit N goes at a commit at
    // least 300 s after N, and at most two timed gaps later than that.
    let released_at = release_times(500, 1);
    // Commit 0 is the oldest timed root until 330 s, when the second oldest (30 s) is five
    // minutes back.
    assert_eq!(released_at.get(&1), Some(&330));
    for (&n, &r) in &released_at {
        assert!(r >= n + 300, "the list of {n} went at {r} s");
        assert!(r <= n + 300 + 2 * 30, "the list of {n} went at {r} s");
    }
    for n in 1..=140 {
        assert!(released_at.contains_key(&n), "the list of {n} is pending");
    }
}

#[test]
fn freed_blocks_wait_for_64_commits() {
    // Commits 10 s apart: the 64 recent roots govern. The last root that has the blocks a commit
    // N freed, N - 1, stays kept for 64 commits: its recent position is taken by N + 63, after
    // which the list goes, never sooner (and 630 s after N).
    let released_at = release_times(200, 10);
    for (&n, &r) in &released_at {
        assert_eq!(r, (n - 1) + 64, "the list of {n}");
    }
    for n in 1..=137 {
        assert!(released_at.contains_key(&n), "the list of {n} is pending");
    }
}

#[test]
fn an_idle_commit_writes_only_its_slot() {
    // R32. 30 items committed at 1 s, then 400 commits 1 s apart with no call between. Each
    // writes only its slot: both copies of its recent position, and both of a timed one when one
    // is due. Commit 1's list comes free at 330 s (freed_blocks_wait_for_the_kept_roots); its
    // deletion and the bitmaps that release changes wait for the next commit that writes a tree,
    // and nothing new goes pending meanwhile. The check stays clean throughout.
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut model = Model::new();
    rewrite_all(&mut p, &mut model, 1, 30);
    assert_eq!(p.commit(S).unwrap(), 1);
    let mut pending = p.usage().pending_blocks;
    assert!(pending > 0, "commit 1 replaced commit 0's blocks");
    for c in 2..=401u64 {
        let w0 = p.disk_mut().writes();
        assert_eq!(p.commit(c * S).unwrap(), c);
        let timed = (RECENT_SLOTS..RING_SLOTS).any(|pos| {
            (0..COPIES).any(|copy| p.ring.get(copy, pos).is_some_and(|h| h.commit == c))
        });
        let want = if timed { 4 } else { 2 };
        assert_eq!(
            p.disk_mut().writes() - w0,
            want,
            "commit {c} (timed: {timed})"
        );
        let now = p.usage().pending_blocks;
        assert!(now <= pending, "commit {c}: pending {pending} -> {now}");
        pending = now;
        if (c - 1) % 100 == 0 {
            clean(&mut p, &format!("commit {c}"));
        }
    }
    assert_eq!(pending, 0, "commit 1's list never came free");
    let list = |p: &mut Pool<SimDisk>| {
        p.pool_tree
            .get(&mut p.cache, &mut p.store, &pending_key(1, 0))
            .unwrap()
            .is_some()
    };
    assert!(
        list(&mut p),
        "the list's deletion waits for a commit that writes a tree"
    );

    // The disk holds commit 401, naming commit 1's trees: they read whole, and the open's own
    // release lets go of commit 1's list again.
    let mut q = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 401);
    assert_eq!(items(&mut q), model);
    assert_eq!(q.usage().pending_blocks, 0);
    clean(&mut q, "reopened at 401");
    // The next commit that writes a tree takes the release's work with it: the list goes, and
    // the bitmaps a reopen reads hold the blocks it let go of free (else they would leak).
    q.test_put(tkey(1000), b"one more").unwrap();
    model.insert(tkey(1000), b"one more".to_vec());
    assert_eq!(q.commit(402 * S).unwrap(), 402);
    assert!(!list(&mut q));
    clean(&mut q, "one more commit");
    assert_eq!(items(&mut q), model);
    let reached = verify_kept_roots(q.disk_mut());
    allocation_matches(&q, &reached, "one more commit");
    let mut q = Pool::open(q.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(items(&mut q), model);
    clean(&mut q, "one more commit, reopened");
}

#[test]
fn an_idle_slot_names_the_chunk_trees_system_chunks() {
    // R32. An idle commit's slot names the trees of the last commit that wrote one, so its
    // SYSTEM chunks must be the ones that chunk tree names, not the chunk map's: a release may
    // have given a SYSTEM chunk back since. A second SYSTEM chunk, made by hand, is named by
    // commit 1's chunk tree and given back, empty, once nothing pending holds it; the idle
    // commit after that must still open.
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut model = Model::new();
    rewrite_all(&mut p, &mut model, 1, 30);
    p.store.space_mut().new_chunk(ChunkKind::System).unwrap();
    assert_eq!(p.commit(S).unwrap(), 1);
    let named = |p: &Pool<SimDisk>| {
        p.named_chunks()
            .filter(|c| c.kind == ChunkKind::System)
            .count()
    };
    assert_eq!(named(&p), 2);
    let mut c = 1u64;
    while p.store.chunks().count(ChunkKind::System) == 2 {
        c += 1;
        assert!(c < 400, "neither SYSTEM chunk was given back");
        assert_eq!(p.commit(c * S).unwrap(), c);
    }
    assert_eq!(named(&p), 2, "no commit wrote the chunk tree since");
    c += 1;
    assert_eq!(p.commit(c * S).unwrap(), c);
    let mut q = Pool::open(p.into_disk(), Mode::ReadWrite)
        .unwrap_or_else(|e| panic!("the idle commit {c}: {e:?}"));
    assert_eq!(q.last_commit(), c);
    assert_eq!(items(&mut q), model);
    clean(&mut q, "reopened at the idle commit");
    // The next commit that writes a tree drops the chunk's item.
    q.test_put(tkey(1000), b"one more").unwrap();
    model.insert(tkey(1000), b"one more".to_vec());
    assert_eq!(q.commit((c + 1) * S).unwrap(), c + 1);
    assert_eq!(named(&q), 1);
    let mut q = Pool::open(q.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(items(&mut q), model);
    clean(&mut q, "one more commit, reopened");
}

/// A disk whose reads of some pool blocks fail with `Io`; its writes to them too if `deaf`.
struct BlindDisk {
    inner: SimDisk,
    blocks: Vec<u64>,
    deaf: bool,
}

impl BlindDisk {
    fn assert_refused(mut self, older: u64) {
        self.inner.start_attempts();
        assert_eq!(
            Pool::open(&mut self, Mode::ReadWrite).err(),
            Some(OpenError::Disk(DiskError::Io)),
        );
        assert_eq!(
            Pool::open_at(&mut self, older, Mode::ReadWrite).err(),
            Some(OpenError::Disk(DiskError::Io)),
        );
        Pool::open_at(&mut self, older, Mode::ReadOnly).unwrap();
        assert_only_reads(&mut self.inner);
    }

    fn hits(&self, off: u64, len: usize) -> bool {
        let b = BLOCK as u64;
        let span = off / b..(off + len as u64).div_ceil(b);
        self.blocks.iter().any(|x| span.contains(x))
    }
}

impl Disk for BlindDisk {
    fn size(&self) -> u64 {
        self.inner.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if self.hits(off, buf.len()) {
            return Err(DiskError::Io);
        }
        self.inner.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        if self.deaf && self.hits(off, buf.len()) {
            return Err(DiskError::Io);
        }
        self.inner.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.inner.flush()
    }
}

#[test]
fn an_unreadable_slot_holds_every_release() {
    // 100 commits 10 s apart: from then on, each commit c frees the list of c - 63 (see
    // freed_blocks_wait_for_the_kept_roots).
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    for c in 1..=100u64 {
        p.test_put(tkey(c % 7), &c.to_le_bytes()).unwrap();
        assert_eq!(p.commit(c * 10 * S).unwrap(), c);
    }
    let image = p.into_disk().image().to_vec();
    // Recent position 46 holds commit 46; 110 is the next commit to write it.
    let pos = recent_pos(110);
    let n = POOL / BLOCK as u64;
    // Opens with that position unreadable in `copies`, then commits `first..=last`: the lists
    // each commit freed.
    let blind = |copies: &[usize], deaf: bool| BlindDisk {
        inner: SimDisk::from_image(image.clone()),
        blocks: copies.iter().map(|&c| slot_block(n, c, pos)).collect(),
        deaf,
    };
    let commits = |q: &mut Pool<BlindDisk>, first: u64, last: u64| -> Vec<usize> {
        (first..=last)
            .map(|c| {
                let before = pending_lists(q);
                q.test_put(tkey(c % 7), &c.to_le_bytes()).unwrap();
                assert_eq!(q.commit(c * 10 * S).unwrap(), c);
                before.difference(&pending_lists(q)).count()
            })
            .collect()
    };
    // Whether both copies of the position hold zeros on the disk.
    let zeroed = |q: &Pool<BlindDisk>| {
        (0..COPIES).all(|c| {
            let at = slot_block(n, c, pos) as usize * BLOCK;
            q.store.disk().inner.image()[at..at + BLOCK]
                .iter()
                .all(|&b| b == 0)
        })
    };
    let run = |copies: &[usize]| -> Vec<usize> {
        let mut q = Pool::open(blind(copies, false), Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), 100);
        commits(&mut q, 101, 115)
    };
    // Unreadable in one copy: judged by the other (it holds 46). One list a commit, as ever.
    assert_eq!(run(&[0]), vec![1; 15], "ring A unreadable");
    assert_eq!(run(&[1]), vec![1; 15], "ring B unreadable");
    if crate::format::STAGE6 {
        blind(&[0, 1], false).assert_refused(99);
        blind(&[0, 1], true).assert_refused(99);
        return;
    }
    // Unreadable in both: it may hold any root, so nothing goes until commit 110 has written it
    // in both copies (R12). Then the lists of 37..=47 go at once (37's went after commit 100,
    // but its items go in the next commit, so the open finds it pending again, and the open's
    // own release is held too), and one a commit after that.
    let mut want = vec![0; 9];
    want.push(11);
    want.extend([1; 5]);
    assert_eq!(run(&[0, 1]), want, "both copies unreadable");

    // A rewind in ReadWrite zeroes the position in both copies (R14): it is no longer blind,
    // and release goes on at once. The next commit is 100, on the position the rewind zeroed
    // (it held the dropped 100), so no root leaves; then one list a commit (46 went with the
    // zeroes, so 47's list goes a commit early, with 46's).
    let mut q = Pool::open_at(blind(&[0, 1], false), 99, Mode::ReadWrite).unwrap();
    assert!(zeroed(&q), "rewind");
    assert_eq!(
        commits(&mut q, 100, 115),
        [0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 0, 1, 1, 1, 1, 1],
        "rewind"
    );
    // If the position will not take the zeroes either, it stays blind and keeps holding.
    let mut q = Pool::open_at(blind(&[0, 1], true), 99, Mode::ReadWrite).unwrap();
    assert!(!zeroed(&q), "rewind, deaf");
    assert_eq!(commits(&mut q, 100, 109), [0; 10], "rewind, deaf");
    // Until a commit whose number falls on it is durable: 110 is refused there in both copies
    // and lands as 111, and whatever the position hides is then more than 64 commits old
    // (R12). The lists of 36..=48 go at once (48 is the oldest kept root).
    let before = pending_lists(&q);
    q.test_put(tkey(110 % 7), &110u64.to_le_bytes()).unwrap();
    assert_eq!(q.commit(1100 * S), Ok(111), "rewind, deaf");
    let gone: BTreeSet<u64> = before.difference(&pending_lists(&q)).copied().collect();
    assert_eq!(gone, (36..=48).collect(), "rewind, deaf");
}

#[test]
fn a_shortened_keep_zeroes_an_unreadable_slot() {
    // pressure_shortens_the_keep's pool: 32 MiB, rounds of 900 items 1 s apart. The image and the
    // model before the round that runs short, and that round's number.
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let mut model = Model::new();
    let mut image = p.disk_mut().image().to_vec();
    let mut short = None;
    for c in 1..=40u64 {
        let before = model.clone();
        rewrite_all(&mut p, &mut model, c, 900);
        assert_eq!(p.commit(c * S).unwrap(), c);
        if p.take_events().contains(&Event::KeepShortened { floor: 4 }) {
            short = Some((before, c));
            break;
        }
        image = p.disk_mut().image().to_vec();
    }
    let (before, n) = short.expect("the pool never ran short");
    assert!(n > 4 + 2, "commit {n}");
    // Recent position 2 holds commit 2, older than the four roots the keep is shortened to.
    let blocks = 32 * MIB / BLOCK as u64;
    let at: Vec<usize> = (0..COPIES)
        .map(|c| slot_block(blocks, c, 2) as usize * BLOCK)
        .collect();
    let slot2 = image[at[0]..at[0] + BLOCK].to_vec();
    assert_eq!(
        Slot::decode(&slot2.clone().try_into().unwrap())
            .unwrap()
            .commit,
        2
    );
    // The round that runs short, with position 2 unreadable in both copies (writes to it failing
    // too if `deaf`).
    let blind = |deaf| BlindDisk {
        inner: SimDisk::from_image(image.clone()),
        blocks: at.iter().map(|&a| (a / BLOCK) as u64).collect(),
        deaf,
    };
    if crate::format::STAGE6 {
        blind(false).assert_refused(n - 2);
        blind(true).assert_refused(n - 2);
        return;
    }
    let round = |deaf: bool| {
        let mut q = Pool::open(blind(deaf), Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), n - 1);
        let held = pending_lists(&q);
        let mut model = before.clone();
        rewrite_all(&mut q, &mut model, n, 900);
        let r = q.commit(n * S);
        assert!(q.take_events().contains(&Event::KeepShortened { floor: 4 }));
        (q, r, held, model)
    };

    // The shortened keep zeroes position 2 too (R14), so the release it needs goes through.
    let (q, r, _, model) = round(false);
    assert_eq!(r, Ok(n));
    let mut disk = q.into_disk().inner;
    for &a in &at {
        assert!(disk.image()[a..a + BLOCK].iter().all(|&b| b == 0));
    }
    let reached = verify_kept_roots(&mut disk);
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), n);
    assert_eq!(items(&mut q), model);
    allocation_matches(&q, &reached, "after the shortened commit");

    // If position 2 will not take the zeroes, it stays blind and holds every release: the
    // commit still runs out of space, and nothing that was pending went.
    let (q, r, held, _) = round(true);
    assert_eq!(r, Err(Error::NoSpace));
    assert!(held.is_subset(&pending_lists(&q)));
    for &a in &at {
        assert_eq!(q.store.disk().inner.image()[a..a + BLOCK], slot2[..]);
    }
}

#[test]
fn rewind_to_a_kept_root() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut models: Vec<Model> = vec![Model::new()];
    for c in 1..=70u64 {
        let v = format!("item {c}").into_bytes();
        p.test_put(tkey(c), &v).unwrap();
        assert_eq!(p.commit(5 * c * S).unwrap(), c);
        let mut m = models[c as usize - 1].clone();
        m.insert(tkey(c), v);
        models.push(m);
    }
    let mut disk = p.into_disk();
    // Recent roots 7..=70. Timed ones: 0, 6, 12, ..., 54 (every 30 s) fill the ten positions at
    // 270 s; 66 (330 s) is the first with the second oldest (6, 30 s) five minutes back, and
    // takes 0's position (R11). 6 is kept as a timed root.
    let kept = commits(&Pool::open(&mut disk, Mode::ReadOnly).unwrap());
    assert_eq!(kept, (6..=70).collect::<Vec<_>>());
    for &c in &kept {
        let mut q = Pool::open_at(&mut disk, c, Mode::ReadOnly)
            .unwrap_or_else(|e| panic!("root {c}: {e:?}"));
        assert_eq!(q.last_commit(), c);
        assert_eq!(items(&mut q), models[c as usize], "root {c}");
    }
    for c in [0, 3, 5, 71, 500] {
        assert_eq!(
            Pool::open_at(&mut disk, c, Mode::ReadOnly).err(),
            Some(OpenError::NoSuchRoot),
            "root {c}"
        );
    }

    // A rewind in ReadWrite drops the newer roots; the next commit is 41, a number a dropped
    // root had.
    let mut q = Pool::open_at(&mut disk, 40, Mode::ReadWrite).unwrap();
    assert_eq!(commits(&q), (6..=40).collect::<Vec<_>>());
    assert_eq!(items(&mut q), models[40]);
    q.test_put(tkey(1000), b"after").unwrap();
    assert_eq!(q.commit(1000 * S).unwrap(), 41);
    drop(q);
    let mut r = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(r.last_commit(), 41);
    let mut want = models[40].clone();
    want.insert(tkey(1000), b"after".to_vec());
    assert_eq!(items(&mut r), want);
    // 41 took its zeroed recent position (and a timed position: fewer than ten timed roots
    // were left, 6 to 36).
    assert_eq!(commits(&r), (6..=41).collect::<Vec<_>>());
    drop(r);
    assert_eq!(
        Pool::open_at(&mut disk, 42, Mode::ReadOnly).err(),
        Some(OpenError::NoSuchRoot)
    );
    let mut old = Pool::open_at(&mut disk, 40, Mode::ReadOnly).unwrap();
    assert_eq!(items(&mut old), models[40]);
    drop(old);
    let reached = verify_kept_roots(&mut disk);
    let q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    allocation_matches(&q, &reached, "after the rewind");
}

/// One round of the pressure tests: every one of `count` items gets a new 1 000-byte value.
pub(super) fn rewrite_all<D: Disk>(p: &mut Pool<D>, model: &mut Model, round: u64, count: u64) {
    for i in 0..count {
        let v = vec![(round * 31 + i) as u8; 1000];
        p.test_put(tkey(i), &v).unwrap();
        model.insert(tkey(i), v);
    }
}

#[test]
fn pressure_shortens_the_keep() {
    // A 32 MiB pool: 30 chunk places of 256 blocks, a margin of 230 blocks. 900 items of 1 000
    // bytes take about 300 leaves; rewriting all of them leaves about 300 blocks pending per
    // commit, which the 64 newest roots would keep: the pool runs short within a few commits.
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let mut model = Model::new();
    let mut shortened = None;
    for c in 1..=40u64 {
        rewrite_all(&mut p, &mut model, c, 900);
        assert_eq!(p.commit(c * S).unwrap(), c);
        let events = p.take_events();
        if events.contains(&Event::KeepShortened { floor: 4 }) {
            shortened = Some(c);
            break;
        }
        assert!(events.is_empty(), "commit {c}: {events:?}");
    }
    let n = shortened.expect("the pool never ran short");
    assert!(n < 64, "commit {n}: no root was old enough to go by itself");
    // The keep went down to the 4 newest roots (n - 4 ..= n - 1), then n was added.
    assert_eq!(commits(&p), (n - 4..=n).collect::<Vec<_>>());
    assert_eq!(items(&mut p), model);
    // Reopened at n, the allocation is what the kept roots need: what the first attempt wrote
    // and the second replaced is free on the disk too.
    let reached = verify_kept_roots(p.disk_mut());
    let q = Pool::open(p.disk_mut(), Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), n);
    allocation_matches(&q, &reached, "after the shortened commit");
    drop(q);

    // It goes on: another round commits (shortening again if it must).
    rewrite_all(&mut p, &mut model, n + 1, 900);
    assert_eq!(p.commit((n + 1) * S).unwrap(), n + 1);
    let mut disk = p.into_disk();
    let reached = verify_kept_roots(&mut disk);
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), n + 1);
    assert_eq!(items(&mut q), model);
    allocation_matches(&q, &reached, "after the shortened commits");
    assert!(commits(&q).iter().all(|&c| c >= n - 4));
}

#[test]
fn unreadable_slots_alone_shorten_the_keep() {
    // A young 32 MiB pool: two rounds of 2 500 items (the second leaves the first's blocks
    // pending under commit 2), then three small commits.
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let mut model = Model::new();
    for c in 1..=2u64 {
        rewrite_all(&mut p, &mut model, c, 2500);
        assert_eq!(p.commit(c * S).unwrap(), c);
    }
    for c in 3..=5u64 {
        p.test_put(tkey(100_000 + c), b"small").unwrap();
        model.insert(tkey(100_000 + c), b"small".to_vec());
        assert_eq!(p.commit(c * S).unwrap(), c);
    }
    assert!(p.take_events().is_empty());
    let image = p.into_disk().image().to_vec();
    // Opened with the slots of commits 0 (recent and timed) and 1 unreadable in both copies, the
    // pool sees four roots, 2..=5: none older than the four a shortened keep holds. Round 6
    // needs commit 2's list, which only the blind positions hold; the shortened keep zeroes them
    // (R14) and the round commits.
    let n = 32 * MIB / BLOCK as u64;
    let blocks: Vec<u64> = [0, 1, RECENT_SLOTS]
        .into_iter()
        .flat_map(|pos| (0..COPIES).map(move |c| slot_block(n, c, pos)))
        .collect();
    let disk = BlindDisk {
        inner: SimDisk::from_image(image),
        blocks,
        deaf: false,
    };
    if crate::format::STAGE6 {
        disk.assert_refused(4);
        return;
    }
    let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(commits(&q), vec![2, 3, 4, 5]);
    rewrite_all(&mut q, &mut model, 6, 2500);
    assert_eq!(q.commit(6 * S), Ok(6));
    assert!(q.take_events().contains(&Event::KeepShortened { floor: 4 }));
    let mut disk = q.into_disk().inner;
    // Positions 0 and 1 hold zeros; 64 holds commit 6, its timed slot (no timed root was left).
    for c in 0..COPIES {
        for pos in [0, 1] {
            let at = slot_block(n, c, pos) as usize * BLOCK;
            assert!(
                disk.image()[at..at + BLOCK].iter().all(|&x| x == 0),
                "{c} {pos}"
            );
        }
        let timed = read_slot(&mut disk, n, c, RECENT_SLOTS).map(|s| s.commit);
        assert_eq!(timed, Some(6));
    }
    let reached = verify_kept_roots(&mut disk);
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 6);
    assert_eq!(items(&mut q), model);
    allocation_matches(&q, &reached, "after round 6");
}

/// R26 (I-3): a keep shortening whose slot zeroing does not reach the disk releases nothing
/// (the old slots still on disk would point at reused blocks: a K1 break for a later
/// `open_at`), does not fail the commit, and the next commit tries again.
#[test]
fn a_shortening_that_does_not_reach_the_disk_releases_nothing() {
    // 20 commits 1 s apart, each rewriting the same items: every commit from 1 on leaves a
    // pending list, none released yet (no root has left the ring).
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut model = Model::new();
    for c in 1..=20u64 {
        rewrite_all(&mut p, &mut model, c, 30);
        assert_eq!(p.commit(c * S).unwrap(), c);
    }
    assert_eq!(commits(&p), (0..=20).collect::<Vec<_>>());
    let held = pending_lists(&p);
    assert_eq!(held, (1..=20).collect::<BTreeSet<_>>());
    // Under pressure (R18) commit 21 shortens the keep to its four newest roots, 18..=21: the
    // slots of 0..=17 are zeroed in both rings, but ring A's position of commit 5 refuses.
    p.press();
    let at = slot_block(POOL_BLOCKS, 0, recent_pos(5));
    p.disk_mut().fail_writes(at * BLOCK as u64, BLOCK as u64);
    rewrite_all(&mut p, &mut model, 21, 30);
    assert_eq!(p.commit(21 * S), Ok(21));
    assert!(!p.is_failed());
    let events = p.take_events();
    assert!(events.contains(&Event::ShortenFailed), "{events:?}");
    assert!(
        !events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    // Commit 5 is still kept (ring A holds it); the roots whose slots took the zeros in both
    // rings are gone. Nothing was released, and every kept root still reads whole.
    assert_eq!(commits(&p), vec![5, 18, 19, 20, 21]);
    assert!(held.is_subset(&pending_lists(&p)));
    clean(&mut p, "the shortening failed");
    let reached = verify_kept_roots(p.disk_mut());
    allocation_matches(&p, &reached, "the shortening failed");

    // Writes work again: the next commit shortens the keep (tried again) and releases.
    p.disk_mut().heal_writes();
    rewrite_all(&mut p, &mut model, 22, 30);
    assert_eq!(p.commit(22 * S), Ok(22));
    let events = p.take_events();
    assert!(
        events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    assert_eq!(commits(&p), vec![19, 20, 21, 22]);
    assert!(pending_lists(&p).iter().all(|&f| f > 19));
    clean(&mut p, "shortened at last");
    let mut disk = p.into_disk();
    let reached = verify_kept_roots(&mut disk);
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(items(&mut q), model);
    allocation_matches(&q, &reached, "shortened at last, reopened");
}

/// R26 (I-3): a failed pool says so. A call refused before it changed anything (`Invalid`)
/// leaves the pool as it was; a commit that stopped part way fails it, and from then on every
/// call answers `Failed` (not `Invalid`, a bad argument) and `is_failed` tells; the calls that
/// cannot fail still answer.
#[test]
fn a_failed_pool_answers_failed() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    p.test_put(tkey(1), b"one").unwrap();
    assert_eq!(p.commit(S), Ok(1));
    let not_a_test_item = Key {
        obj: 1,
        ty: 0,
        off: 0,
    };
    assert_eq!(p.test_put(not_a_test_item, b"x"), Err(Error::Invalid));
    assert!(!p.is_failed());
    p.test_put(tkey(2), b"two").unwrap();
    // The disk is gone after one more write: the commit stops in its tree writes.
    p.disk_mut().arm_cut_after(1);
    assert_eq!(p.commit(2 * S), Err(Error::Disk(DiskError::Gone)));
    assert!(p.is_failed());
    assert_eq!(p.commit(3 * S), Err(Error::Failed));
    assert_eq!(p.test_get(&tkey(1)), Err(Error::Failed));
    assert_eq!(p.test_put(tkey(3), b"x"), Err(Error::Failed));
    assert_eq!(p.check(), Err(Error::Failed));
    assert!(matches!(p.check_steps(), Err(Error::Failed)));
    assert_eq!(p.volumes(), Err(Error::Failed));
    assert_eq!(p.last_commit(), 1);
    assert_eq!(commits(&p), vec![0, 1]);
    let _ = (p.usage(), p.take_events());
}

// A ring sector that refuses writes (R29, R30). Unless a test says otherwise: commits 1..=70 at
// c s, commit c rewriting `tkey(c % 8)`, on a pool `p` and a twin `q` that makes the same calls
// and meets no refusal.

/// The value call `c` of the refusal tests writes.
fn call_value(c: u64) -> Vec<u8> {
    format!("call {c}").into_bytes()
}

/// Call `c` of the refusal tests: `tkey(c % 8)` rewritten.
fn rewrite_one<D: Disk>(p: &mut Pool<D>, c: u64) {
    p.test_put(tkey(c % 8), &call_value(c)).unwrap();
}

/// The items after calls `1..=c`.
fn model_after(c: u64) -> Model {
    (1..=c).map(|i| (tkey(i % 8), call_value(i))).collect()
}

/// Two pools after calls `1..=count`, call c committed at `c × gap` s.
fn twins(count: u64, gap: u64) -> (Pool<SimDisk>, Pool<SimDisk>) {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut q = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    for c in 1..=count {
        for x in [&mut p, &mut q] {
            rewrite_one(x, c);
            assert_eq!(x.commit(c * gap * S), Ok(c));
        }
    }
    (p, q)
}

/// Makes the disk refuse every write to copy `copy` of ring position `pos`.
fn refuse(p: &mut Pool<SimDisk>, copy: usize, pos: usize) -> u64 {
    let block = slot_block(POOL_BLOCKS, copy, pos);
    p.disk_mut().fail_writes(block * BLOCK as u64, BLOCK as u64);
    block
}

/// The commit a ring copy holds on the disk.
fn slot_commit<D: Disk>(disk: &mut D, copy: usize, pos: usize) -> Option<u64> {
    read_slot(disk, POOL_BLOCKS, copy, pos).map(|s| s.commit)
}

/// The commits whose timed slots count (R29, rule X).
fn timed_roots<D: Disk>(p: &Pool<D>) -> BTreeSet<u64> {
    (0..COPIES)
        .flat_map(|copy| (RECENT_SLOTS..RING_SLOTS).map(move |pos| (copy, pos)))
        .filter_map(|(copy, pos)| p.ring.counted(copy, pos))
        .map(|h| h.commit)
        .collect()
}

#[test]
fn the_counting_rules() {
    let held = |commit| Some(Held { commit, time_ns: 0 });
    let counted = |r: &Ring, copy, pos| r.counted(copy, pos).map(|h| h.commit);
    // Rule K: a recent slot counts while its commit is within 64 of the newest valid slot's.
    let mut r = Ring::new();
    r.put(0, 7, held(7));
    r.put(1, 7, held(71));
    assert_eq!((counted(&r, 0, 7), counted(&r, 1, 7)), (None, Some(71)));
    let mut r = Ring::new();
    r.put(0, 7, held(7));
    r.put(1, 7, held(7));
    r.put(0, 8, held(72));
    assert_eq!((counted(&r, 0, 7), counted(&r, 1, 7)), (None, None));
    let mut r = Ring::new();
    r.put(0, 7, held(7));
    r.put(1, 7, held(7));
    r.put(0, recent_pos(70), held(70));
    assert_eq!((counted(&r, 0, 7), counted(&r, 1, 7)), (Some(7), Some(7)));
    // Rule X: a timed slot counts unless the other copy holds a newer one at its position.
    let t = RECENT_SLOTS + 1;
    let mut r = Ring::new();
    r.put(0, t, held(11));
    r.put(1, t, held(21));
    assert_eq!((counted(&r, 0, t), counted(&r, 1, t)), (None, Some(21)));
    r.put(1, t, None);
    assert_eq!((counted(&r, 0, t), counted(&r, 1, t)), (Some(11), None));
    r.put(1, t, held(11));
    assert_eq!((counted(&r, 0, t), counted(&r, 1, t)), (Some(11), Some(11)));
}

/// One copy of position 7 refuses: commit 71 lands in the other and nothing is skipped; the
/// stale copy (commit 7) stops counting at once.
fn one_copy_refusing(copy: usize) {
    let (mut p, mut q) = twins(70, 1);
    let at = refuse(&mut p, copy, 7);
    rewrite_one(&mut p, 71);
    rewrite_one(&mut q, 71);
    assert_eq!(p.commit(71 * S), Ok(71));
    assert_eq!(q.commit(71 * S), Ok(71));
    assert_eq!(p.take_events(), vec![Event::SlotRefused { block: at }]);
    assert!(!p.is_failed());
    assert_eq!(slot_commit(p.disk_mut(), copy, 7), Some(7));
    assert_eq!(commits(&p), commits(&q));
    assert_eq!(
        Pool::open_at(p.disk_mut(), 7, Mode::ReadOnly).err(),
        Some(OpenError::NoSuchRoot)
    );
    clean(&mut p, "commit 71 refused in one copy");
    let fresh = commits(&Pool::open(p.disk_mut(), Mode::ReadOnly).unwrap());
    assert_eq!(fresh, commits(&p));
    verify_kept_roots(p.disk_mut());
    // 135 falls on position 7 again and is refused again.
    for c in 72..=135 {
        rewrite_one(&mut p, c);
        rewrite_one(&mut q, c);
        assert_eq!(p.commit(c * S), Ok(c));
        assert_eq!(q.commit(c * S), Ok(c));
        let want = if c == 135 {
            vec![Event::SlotRefused { block: at }]
        } else {
            vec![]
        };
        assert_eq!(p.take_events(), want, "commit {c}");
    }
    assert_eq!(commits(&p), commits(&q));
    assert_eq!(pending_lists(&p), pending_lists(&q));
    let mut r = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(r.last_commit(), 135);
    assert_eq!(commits(&r), commits(&q));
    assert_eq!(items(&mut r), items(&mut q));
}

#[test]
fn a_refusing_ring_a_sector_skips_nothing() {
    one_copy_refusing(0);
}

#[test]
fn a_refusing_ring_b_sector_skips_nothing() {
    one_copy_refusing(1);
}

#[test]
fn both_copies_refusing_skip_a_number() {
    let (mut p, mut q) = twins(70, 1);
    let at: Vec<u64> = (0..COPIES).map(|copy| refuse(&mut p, copy, 7)).collect();
    rewrite_one(&mut p, 71);
    rewrite_one(&mut q, 71);
    // No copy of 71 lands (no timed slot is due at 71 s): the same trees go again as 72.
    assert_eq!(p.commit(71 * S), Ok(72));
    assert_eq!(q.commit(71 * S), Ok(71));
    let refused: Vec<Event> = at
        .iter()
        .map(|&block| Event::SlotRefused { block })
        .collect();
    assert_eq!(p.take_events(), refused);
    // 72 took position 8, so 8 left the ring with 71.
    let mut want = commits(&q);
    want.retain(|&c| c != 8 && c != 71);
    want.push(72);
    assert_eq!(commits(&p), want);
    // The blocks the trees replaced stay pending under the trees' number.
    assert!(pending_lists(&p).contains(&71));
    assert_eq!(
        Pool::open_at(p.disk_mut(), 71, Mode::ReadOnly).err(),
        Some(OpenError::NoSuchRoot)
    );
    let mut r = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(r.last_commit(), 72);
    assert_eq!(items(&mut r), model_after(71));
    // The disk still refuses position 7: 135 is skipped too.
    for (c, n) in (72..).zip((73..=150).filter(|n| n % 64 != 7)) {
        rewrite_one(&mut r, c);
        assert_eq!(r.commit(c * S), Ok(n), "call {c}");
    }
    clean(&mut r, "after the skipped numbers");
}

#[test]
fn three_refusing_positions_skip_three_numbers() {
    let (mut p, _) = twins(70, 1);
    let mut refused = Vec::new();
    for pos in 7..=9 {
        for copy in 0..COPIES {
            refused.push(Event::SlotRefused {
                block: refuse(&mut p, copy, pos),
            });
        }
    }
    rewrite_one(&mut p, 71);
    assert_eq!(p.commit(71 * S), Ok(74));
    assert_eq!(p.take_events(), refused);
    assert!(!p.is_failed());
}

#[test]
fn four_refusing_positions_fail_the_pool() {
    let (mut p, _) = twins(70, 1);
    let mut refused = Vec::new();
    for pos in 7..=10 {
        for copy in 0..COPIES {
            refused.push(Event::SlotRefused {
                block: refuse(&mut p, copy, pos),
            });
        }
    }
    rewrite_one(&mut p, 71);
    assert_eq!(p.commit(71 * S), Err(Error::Disk(DiskError::Io)));
    assert_eq!(p.take_events(), refused);
    assert!(p.is_failed());
    assert_eq!(p.commit(72 * S), Err(Error::Failed));
    let mut r = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(r.last_commit(), 70);
    assert_eq!(items(&mut r), model_after(70));
}

#[test]
fn a_timed_slot_refused_in_one_copy_drops_the_stale_one() {
    // Commits 40 s apart: each writes a timed slot, commit c at 64 + c % 10.
    let (mut p, mut q) = twins(20, 40);
    let t = RECENT_SLOTS + 1;
    let at = refuse(&mut p, 0, t);
    rewrite_one(&mut p, 21);
    rewrite_one(&mut q, 21);
    assert_eq!(p.commit(21 * 40 * S), Ok(21));
    assert_eq!(q.commit(21 * 40 * S), Ok(21));
    assert_eq!(p.take_events(), vec![Event::SlotRefused { block: at }]);
    assert_eq!(slot_commit(p.disk_mut(), 0, t), Some(11));
    assert_eq!(slot_commit(p.disk_mut(), 1, t), Some(21));
    // Ring A's 11 no longer counts as a timed root (11 is still kept by its recent slot).
    assert!(!timed_roots(&p).contains(&11));
    assert_eq!(timed_roots(&p), timed_roots(&q));
    assert_eq!(commits(&p), commits(&q));
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(!timed_roots(&p).contains(&11));
    assert_eq!(timed_roots(&p), timed_roots(&q));
    assert_eq!(commits(&p), commits(&q));
    // The next timed position is the one after 21's.
    rewrite_one(&mut p, 22);
    assert_eq!(p.commit(22 * 40 * S), Ok(22));
    for copy in 0..COPIES {
        assert_eq!(
            slot_commit(p.disk_mut(), copy, t + 1),
            Some(22),
            "copy {copy}"
        );
    }
}

#[test]
fn a_timed_position_refusing_in_both_copies_is_skipped() {
    let (mut p, _) = twins(20, 40);
    let t = RECENT_SLOTS + 1;
    let refused: Vec<Event> = (0..COPIES)
        .map(|copy| Event::SlotRefused {
            block: refuse(&mut p, copy, t),
        })
        .collect();
    rewrite_one(&mut p, 21);
    assert_eq!(p.commit(21 * 40 * S), Ok(21));
    assert_eq!(p.take_events(), refused);
    // Its old root still counts (R30).
    assert!(timed_roots(&p).contains(&11));
    // 65 is skipped for the rest of the session.
    let mut want: Vec<usize> = (66..=73).collect();
    want.extend([64, 66, 67, 68]);
    for (c, pos) in (22..=33).zip(want) {
        rewrite_one(&mut p, c);
        assert_eq!(p.commit(c * 40 * S), Ok(c));
        assert!(p.take_events().is_empty(), "commit {c}");
        for copy in 0..COPIES {
            assert_eq!(slot_commit(p.disk_mut(), copy, pos), Some(c), "commit {c}");
        }
    }
    for copy in 0..COPIES {
        assert_eq!(slot_commit(p.disk_mut(), copy, t), Some(11));
    }
    // A reopen tries 65 again (commit 40's timed slot): refused again, and still Ok.
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    for c in 34..=40 {
        rewrite_one(&mut p, c);
        assert_eq!(p.commit(c * 40 * S), Ok(c));
        let want = if c == 40 { refused.clone() } else { vec![] };
        assert_eq!(p.take_events(), want, "commit {c}");
    }
    assert!(timed_roots(&p).contains(&11));
}

#[test]
fn a_rewind_zeroes_the_stale_copies_first() {
    let (mut p, _) = twins(70, 1);
    refuse(&mut p, 0, 7);
    rewrite_one(&mut p, 71);
    assert_eq!(p.commit(71 * S), Ok(71));
    let before = commits(&p);
    let mut disk = p.into_disk();
    // Ring A's 7 does not count, but would after a rewind to 40: it goes first, and it refuses.
    assert_eq!(
        Pool::open_at(&mut disk, 40, Mode::ReadWrite).err(),
        Some(OpenError::Disk(DiskError::Io))
    );
    let q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 71);
    assert_eq!(commits(&q), before);
    drop(q);
    disk.heal_writes();
    let mut q = Pool::open_at(&mut disk, 40, Mode::ReadWrite).unwrap();
    assert_eq!(slot_commit(q.disk_mut(), 0, 7), None);
    // The timed roots at or below 40: 0 and 30.
    let mut want = vec![0];
    want.extend(8..=40);
    assert_eq!(commits(&q), want);
    rewrite_one(&mut q, 72);
    assert_eq!(q.commit(72 * S), Ok(41));
}

#[test]
fn a_stale_copy_does_not_stop_a_shortening() {
    // Ring A's position 7 refuses from commit 71 on, so its 7 is stale. A shortened keep picks
    // only the copies that count: it goes through without it.
    let (mut p, _) = twins(70, 1);
    refuse(&mut p, 0, 7);
    rewrite_one(&mut p, 71);
    assert_eq!(p.commit(71 * S), Ok(71));
    p.take_events();
    p.press();
    rewrite_one(&mut p, 72);
    assert_eq!(p.commit(72 * S), Ok(72));
    assert_eq!(p.take_events(), vec![Event::KeepShortened { floor: 4 }]);
    assert_eq!(commits(&p), (69..=72).collect::<Vec<_>>());
    assert_eq!(slot_commit(p.disk_mut(), 0, 7), Some(7));
    clean(&mut p, "shortened past a stale copy");
}

// A stale timed copy and the shortening (R37, R38): commits 40 s apart, one ring's position 65
// refusing from commit 21 on. Every tenth commit's timed slot lands in the other ring only, so
// the refusing one keeps 11, which stops counting at once; by commit 79, 11 has left the recent
// ring too and the blocks only it reached have been reused.

/// The pool after commits 1..=79, copy `stale` of position 65 refusing from commit 21 on: it
/// holds the stale 11, the other copy holds 71.
fn stale_timed_copy(stale: usize) -> Pool<SimDisk> {
    let (mut p, _) = twins(20, 40);
    let t = RECENT_SLOTS + 1;
    refuse(&mut p, stale, t);
    for c in 21..=79 {
        rewrite_one(&mut p, c);
        assert_eq!(p.commit(c * 40 * S), Ok(c));
    }
    assert_eq!(slot_commit(p.disk_mut(), stale, t), Some(11));
    assert_eq!(slot_commit(p.disk_mut(), 1 - stale, t), Some(71));
    assert!(!commits(&p).contains(&11));
    p.take_events();
    p
}

#[test]
fn a_shortening_supersedes_a_stale_timed_copy() {
    let t = RECENT_SLOTS + 1;
    for stale in 0..COPIES {
        let what = |s: &str| format!("stale copy {stale}: {s}");
        let twin = 1 - stale;
        let mut p = stale_timed_copy(stale);
        // The shortening picks the twin (71, below the floor 77): it writes the newest root's
        // slot there instead of zeros, so the stale 11 stays out.
        p.press();
        rewrite_one(&mut p, 80);
        assert_eq!(p.commit(80 * 40 * S), Ok(80));
        let events = p.take_events();
        assert_eq!(
            events,
            vec![Event::KeepShortened { floor: 4 }],
            "{}",
            what("")
        );
        assert_eq!(commits(&p), (77..=80).collect::<Vec<_>>(), "{}", what(""));
        assert_eq!(
            slot_commit(p.disk_mut(), stale, t),
            Some(11),
            "{}",
            what("")
        );
        assert_eq!(slot_commit(p.disk_mut(), twin, t), Some(80), "{}", what(""));
        let r = clean(&mut p, &what("after the shortening"));
        assert_eq!(r.doubly_used, 0);
        // The rotation goes on after 65 (80 also holds 64, its own timed slot).
        rewrite_one(&mut p, 81);
        assert_eq!(p.commit(81 * 40 * S), Ok(81));
        p.take_events();
        for copy in 0..COPIES {
            let at = slot_commit(p.disk_mut(), copy, t + 1);
            assert_eq!(at, Some(81), "{}", what(&format!("copy {copy}")));
        }
        let mut q = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert!(!commits(&q).contains(&11), "{}", what("reopened"));
        assert_eq!(
            Pool::open_at(q.disk_mut(), 11, Mode::ReadOnly).err(),
            Some(OpenError::NoSuchRoot)
        );
        clean(&mut q, &what("reopened"));
    }
}

#[test]
fn a_refused_supersede_keeps_the_stale_copy_out() {
    let mut p = stale_timed_copy(0);
    let t = RECENT_SLOTS + 1;
    // B-65 refuses too: the shortening cannot write over it, so 71 stays and the shortening
    // fails; ring A's 11 stays out.
    refuse(&mut p, 1, t);
    p.press();
    rewrite_one(&mut p, 80);
    assert_eq!(p.commit(80 * 40 * S), Ok(80));
    assert_eq!(p.take_events(), vec![Event::ShortenFailed]);
    assert_eq!(commits(&p), vec![71, 77, 78, 79, 80]);
    assert_eq!(slot_commit(p.disk_mut(), 0, t), Some(11));
    assert_eq!(slot_commit(p.disk_mut(), 1, t), Some(71));
    clean(&mut p, "the supersede refused");
    // Ring B takes writes again: the next commit (10 s on, no timed slot due) shortens again
    // and supersedes 71.
    p.disk_mut().heal_writes();
    refuse(&mut p, 0, t);
    rewrite_one(&mut p, 81);
    assert_eq!(p.commit(80 * 40 * S + 10 * S), Ok(81));
    assert_eq!(p.take_events(), vec![Event::KeepShortened { floor: 4 }]);
    assert_eq!(commits(&p), (78..=81).collect::<Vec<_>>());
    assert_eq!(slot_commit(p.disk_mut(), 1, t), Some(81));
    clean(&mut p, "superseded at last");
}

#[test]
fn a_lost_twin_brings_a_stale_copy_back_for_a_while() {
    // R38: B-65 is torn (here: corrupted) after 11 went stale. At the next open ring A's 11
    // counts again, though blocks only it reached were reused.
    let mut p = stale_timed_copy(0);
    let t = RECENT_SLOTS + 1;
    let disk = p.disk_mut();
    disk.corrupt(slot_block(POOL_BLOCKS, 1, t) * BLOCK as u64 + 100, &[0xFF]);
    let writes = disk.writes();
    let mut reader = Pool::open(&mut *disk, Mode::ReadOnly).unwrap();
    assert!(commits(&reader).contains(&11));
    let r = reader.check().unwrap();
    assert!(r.doubly_used > 0, "{r:?}");
    drop(reader);
    assert!(matches!(
        Pool::open(&mut *disk, Mode::ReadWrite),
        Err(OpenError::Damaged(_))
    ));
    assert_eq!(disk.writes(), writes);

    // Keep testing R38 supersession in the simulator. Model the ring
    // observed above in the already-open session, without a new writer.
    p.ring = crate::ring::read_ring(disk, POOL_BLOCKS).unwrap().ring;
    // A shortening cannot drop it while ring A refuses (B-65 holds no slot to write over, R37
    // does not apply): it fails.
    p.press();
    rewrite_one(&mut p, 80);
    assert_eq!(p.commit(80 * 40 * S), Ok(80));
    assert_eq!(p.take_events(), vec![Event::ShortenFailed]);
    assert!(commits(&p).contains(&11));
    // The next timed write at 65 (commit 81) lands in ring B and supersedes it.
    rewrite_one(&mut p, 81);
    assert_eq!(p.commit(81 * 40 * S), Ok(81));
    assert_eq!(slot_commit(p.disk_mut(), 1, t), Some(81));
    assert!(!commits(&p).contains(&11));
    clean(&mut p, "superseded by the timed write");
    // A later shortening that picks B-65 writes the newest root over it: 11 never comes back.
    for c in 82..=85 {
        rewrite_one(&mut p, c);
        assert_eq!(p.commit(c * 40 * S), Ok(c));
    }
    p.take_events();
    p.press();
    rewrite_one(&mut p, 86);
    assert_eq!(p.commit(86 * 40 * S), Ok(86));
    assert_eq!(p.take_events(), vec![Event::KeepShortened { floor: 4 }]);
    assert_eq!(commits(&p), (83..=86).collect::<Vec<_>>());
    assert_eq!(slot_commit(p.disk_mut(), 1, t), Some(86));
    clean(&mut p, "shortened past the stale copy");
}

#[test]
fn a_rewind_supersedes_a_stale_timed_copys_twin() {
    // R40: ring A's 65 refuses and keeps the stale 11, ring B's holds 71. A rewind to any root
    // in 16..71 would let 11 count again once 71 is gone, and A-65 cannot take zeros: the
    // rewind writes its own root's slot over B-65 instead, and rule X keeps 11 out.
    let t = RECENT_SLOTS + 1;
    for r in [16, 40, 70] {
        let mut disk = stale_timed_copy(0).into_disk();
        let opened = Pool::open_at(&mut disk, r, Mode::ReadWrite);
        assert!(opened.is_ok(), "rewind to {r}: {:?}", opened.as_ref().err());
        let Ok(mut q) = opened else { return };
        assert_eq!(slot_commit(q.disk_mut(), 0, t), Some(11), "r {r}");
        assert_eq!(slot_commit(q.disk_mut(), 1, t), Some(r), "r {r}");
        // The recent roots at or below r (16 on); the timed ones (70..=79) are above it, but
        // for 70 itself.
        assert_eq!(commits(&q), (16..=r).collect::<Vec<_>>(), "r {r}");
        assert!(!timed_roots(&q).contains(&11), "r {r}");
        clean(&mut q, &format!("rewound to {r}"));
        // Numbered r + 1, and the timed rotation goes on after 65 (it holds r, the root the
        // commit stands on).
        rewrite_one(&mut q, 80);
        assert_eq!(q.commit(80 * 40 * S), Ok(r + 1), "r {r}");
        for copy in 0..COPIES {
            assert_eq!(
                slot_commit(q.disk_mut(), copy, t + 1),
                Some(r + 1),
                "r {r} copy {copy}"
            );
        }
        drop(q);
        let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), r + 1);
        assert_eq!(
            commits(&q),
            (16..=r + 1).collect::<Vec<_>>(),
            "r {r} reopened"
        );
        assert!(!timed_roots(&q).contains(&11), "r {r} reopened");
        clean(&mut q, &format!("rewound to {r}, reopened"));
    }
}

#[test]
fn a_rewind_whose_supersede_is_refused_changes_nothing() {
    // Both copies of 65 refuse: the rewind cannot keep 11 out, so it fails, and the pool still
    // stands where it stood.
    let t = RECENT_SLOTS + 1;
    let mut p = stale_timed_copy(0);
    refuse(&mut p, 1, t);
    let before = commits(&p);
    let mut disk = p.into_disk();
    assert_eq!(
        Pool::open_at(&mut disk, 40, Mode::ReadWrite).err(),
        Some(OpenError::Disk(DiskError::Io))
    );
    let mut q = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 79);
    assert_eq!(commits(&q), before);
    assert_eq!(slot_commit(q.disk_mut(), 0, t), Some(11));
    assert_eq!(slot_commit(q.disk_mut(), 1, t), Some(71));
    clean(&mut q, "the rewind refused");
}

/// One valid but conflicting copy cannot be discarded just because the other
/// was read first. A disk that grew still has its second label at the old end.
#[test]
fn conflicting_labels_stop_open_before_writing() {
    use crate::format::Label;
    let p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut image = p.into_disk().image().to_vec();
    let first = Label::decode(image[..BLOCK].try_into().unwrap()).unwrap();
    image.resize(image.len() + BLOCK, 0);
    for block in [0, POOL_BLOCKS - 1] {
        for revision in [false, true] {
            let mut label = first;
            if revision {
                label.version += 1;
            } else {
                label.pool_uuid[0] ^= 1;
            }
            let mut disk = SimDisk::from_image(image.clone());
            disk.write(block * BLOCK as u64, &label.encode()).unwrap();
            disk.flush().unwrap();
            let writes = disk.writes();
            for mode in [Mode::ReadOnly, Mode::ReadWrite] {
                let err = Pool::open(&mut disk, mode).err();
                if revision {
                    assert_eq!(err, Some(OpenError::Unsupported));
                } else {
                    assert!(matches!(err, Some(OpenError::Damaged(_))), "{err:?}");
                }
                assert_eq!(disk.writes(), writes);
            }
        }
    }
}

#[test]
fn opening_or_rewinding_checks_all_counting_slot_copies() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    p.test_put(tkey(1), b"keep").unwrap();
    assert_eq!(p.commit(S), Ok(1));
    let image = p.into_disk().image().to_vec();
    // Only the second copy of one root carries the unknown requirement.
    // In particular a rewind to 0 must not erase a newer unsupported 1.
    for commit in [0, 1] {
        for incompatible in [false, true] {
            let mut disk = SimDisk::from_image(image.clone());
            let pos = recent_pos(commit);
            let mut slot = read_slot(&mut disk, POOL_BLOCKS, 1, pos).unwrap();
            if incompatible {
                slot.incompat |= 1 << 40;
            } else {
                slot.ro_compat |= 1 << 40;
            }
            disk.write(
                slot_block(POOL_BLOCKS, 1, pos) * BLOCK as u64,
                &slot.encode().unwrap(),
            )
            .unwrap();
            disk.flush().unwrap();
            disk.start_attempts();
            assert_eq!(
                Pool::open_at(&mut disk, 0, Mode::ReadWrite).err(),
                Some(OpenError::Unsupported)
            );
            assert_eq!(
                Pool::open(&mut disk, Mode::ReadWrite).err(),
                Some(OpenError::Unsupported)
            );
            assert_eq!(
                Pool::open(&mut disk, Mode::ReadOnly).err(),
                incompatible.then_some(OpenError::Unsupported)
            );
            assert_only_reads(&mut disk);
        }
    }
}

pub(super) fn assert_ownership_refused(disk: &mut SimDisk) {
    disk.start_attempts();
    assert!(matches!(
        Pool::open(&mut *disk, Mode::ReadWrite),
        Err(OpenError::Damaged(_) | OpenError::Disk(DiskError::Io))
    ));
    Pool::open(&mut *disk, Mode::ReadOnly).unwrap();
    assert_only_reads(disk);
}

fn assert_only_reads(disk: &mut SimDisk) {
    let attempts = disk.take_attempts();
    assert!(!attempts.is_empty());
    assert!(
        attempts
            .iter()
            .all(|op| matches!(op, crate::sim::Attempt::Read(..)))
    );
}

#[test]
fn previous_revision_labels_prevent_open_and_rewind() {
    use crate::format::Label;
    let mut pool = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    pool.commit(S).unwrap();
    let mut disk = pool.into_disk();
    let mut label = Label::decode(disk.image()[..BLOCK].try_into().unwrap()).unwrap();
    let current = label.encode();
    label.version -= 1;
    let previous = label.encode();
    for (primary, twin) in [
        (&current, &previous),
        (&previous, &current),
        (&previous, &previous),
    ] {
        disk.write(0, primary).unwrap();
        disk.write(POOL - BLOCK as u64, twin).unwrap();
        disk.flush().unwrap();
        disk.start_attempts();
        for mode in [Mode::ReadOnly, Mode::ReadWrite] {
            assert_eq!(
                Pool::open(&mut disk, mode).err(),
                Some(OpenError::Unsupported)
            );
            assert_eq!(
                Pool::open_at(&mut disk, 0, mode).err(),
                Some(OpenError::Unsupported)
            );
        }
        assert_only_reads(&mut disk);
    }
}

#[test]
fn required_feature_must_appear_in_every_counting_copy() {
    // Simulate the Stage 6 mandatory bit even before the writer starts emitting it.
    const REQUIRED: u64 = 1;
    let pool = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let mut disk = with_slot(pool.into_disk().image(), 0, &|slot| {
        slot.incompat |= REQUIRED
    });
    let all = crate::ring::read_ring(&mut disk, POOL_BLOCKS).unwrap();
    let supported = |r: &crate::ring::Found| {
        let known = crate::pool::REQUIRED_INCOMPAT | REQUIRED;
        crate::pool::features_match(r.incompat, r.common_incompat, known, REQUIRED)
    };
    assert!(supported(&all));

    // Remove the declaration only from the second copy. Deduplicating by
    // commit before taking the intersection would hide this mismatch.
    let mut slot = read_slot(&mut disk, POOL_BLOCKS, 1, 0).unwrap();
    slot.incompat &= !REQUIRED;
    disk.write(
        slot_block(POOL_BLOCKS, 1, 0) * BLOCK as u64,
        &slot.encode().unwrap(),
    )
    .unwrap();
    disk.flush().unwrap();
    disk.start_attempts();
    let mixed = crate::ring::read_ring(&mut disk, POOL_BLOCKS).unwrap();
    assert_eq!(mixed.incompat & REQUIRED, REQUIRED);
    assert!(!supported(&mixed));
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut disk, mode).err(),
            Some(OpenError::Unsupported)
        );
    }
    assert_only_reads(&mut disk);
}

#[test]
fn format_revision_and_required_slot_bytes() {
    // Pin the bytes independently of the reader and of the format constants.
    let experimental = cfg!(feature = "stage6-fixtures");
    let version = if experimental {
        0x0001_0006u32
    } else {
        0x0001_0005u32
    };
    let mut pool = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    pool.test_put(tkey(1), b"x").unwrap();
    pool.commit(S).unwrap();
    let mut disk = pool.into_disk();
    for at in [0, POOL_BLOCKS - 1] {
        let start = at as usize * BLOCK;
        let label = &disk.image()[start..start + BLOCK];
        assert_eq!(&label[..8], b"KURAFS\0L");
        assert_eq!(&label[8..12], &version.to_le_bytes());
        assert_eq!(&label[12..28], &[0x11; 16]);
        assert_eq!(&label[28..36], &POOL_BLOCKS.to_le_bytes());
        let reserve = if experimental { 1024u64 } else { 0 };
        assert_eq!(&label[52..60], &reserve.to_le_bytes());
        assert!(label[60..4064].iter().all(|&b| b == 0));
        assert_eq!(&label[4064..], blake3::hash(&label[..4064]).as_bytes());
    }
    for copy in 0..COPIES {
        for pos in 0..=1 {
            let start = slot_block(POOL_BLOCKS, copy, pos) as usize * BLOCK;
            let slot = &disk.image()[start..start + BLOCK];
            assert_eq!(&slot[..8], b"KURAFS\0S");
            // Revision 6 bit 0 and the installation record's bit 1 (6L-1).
            let incompat = if experimental { 3u64 } else { 0 };
            assert_eq!(&slot[40..48], &incompat.to_le_bytes());
        }
    }
    disk.start_attempts();
    let mut reopened = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    assert_eq!(items(&mut reopened).get(&tkey(1)).unwrap(), b"x");
    drop(reopened);
    assert_only_reads(&mut disk);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn emergency_capacity_survives_reopen_and_malformed_budgets_stop_writes() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let before = p.capacity(0).unwrap();
    assert_eq!(before.emergency_reserve, 1024 * BLOCK as u64);
    assert_eq!(
        before.system_reserve,
        (POOL_BLOCKS - 512).div_ceil(50) * BLOCK as u64
    );
    assert_eq!(before.available + before.overhead, before.total);
    assert!(before.overhead >= before.emergency_reserve);
    let mut disk = p.into_disk();
    let mut reopened = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    assert_eq!(reopened.capacity(0).unwrap(), before);
    drop(reopened);
    let mut good = [0; BLOCK];
    disk.read(0, &mut good).unwrap();
    for at in [0, (POOL_BLOCKS - 1) * BLOCK as u64] {
        for blocks in [0u64, 1023, 1025, u64::MAX] {
            let mut label = good;
            label[52..60].copy_from_slice(&blocks.to_le_bytes());
            let seal = blake3::hash(&label[..4064]);
            label[4064..].copy_from_slice(seal.as_bytes());
            disk.write(at, &label).unwrap();
            disk.flush().unwrap();
            disk.start_attempts();
            assert!(matches!(
                Pool::open(&mut disk, Mode::ReadWrite),
                Err(OpenError::Damaged(_))
            ));
            assert_only_reads(&mut disk);
        }
        disk.write(at, &good).unwrap();
        disk.flush().unwrap();
    }
}

/// KuraFS 6M-3a: a legacy unit-fixture pool has no installation record, so nothing can carry
/// the fresh flag, and `format_fresh_install` refuses before formatting; a fresh pool
/// with no record would read as "no record means first boot".
#[cfg(not(feature = "stage6-fixtures"))]
#[test]
fn a_fresh_install_needs_the_installation_record() {
    assert!(matches!(
        Pool::format_fresh_install(SimDisk::new(POOL), &opts(1_000)),
        Err(Error::Invalid)
    ));
}
