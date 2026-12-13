//! The copy-on-write B-tree: against a model, what copy-on-write writes and releases, the
//! damage it refuses to follow, the clean cache, and the height of a big tree.
//!
//! A test that frees what a round released (`free_released`) plays the pool's part (Task 5):
//! once no kept root needs them, a round's released blocks become free. `release` refuses an
//! extent that is not allocated or already pending, so a pointer released twice, or one that was
//! never written, fails there.

use crate::allocator::Purpose;
use crate::btree::{CLEAN_CACHE, NodeCache, Tree};
use crate::chunks::{ChunkKind, ChunkMap};
use crate::format::{
    BlockPtr, CHUNK_TREE, INTERIOR_MAX, ITEM_HEAD, KIND_DATA, KIND_NODE, Key, MAX_HEIGHT,
    NODE_HEADER, Node, POOL_TREE, VALUE_MAX, VOLUME_TREE_BASE,
};
use crate::sim::{Rng, SimDisk};
use crate::store::Store;
use crate::{BLOCK, Damage, DamageKind, Disk, DiskError, Error};
use std::collections::{BTreeMap, BTreeSet};
use std::vec;
use std::vec::Vec;

/// Volume 1's tree.
const VOL: u64 = VOLUME_TREE_BASE + 1;
/// Below every key the tests use, and above every one.
const LOWEST: Key = Key {
    obj: 0,
    ty: 0,
    off: 0,
};
const ABOVE_ALL: Key = Key {
    obj: u64::MAX,
    ty: u8::MAX,
    off: u64::MAX,
};

fn store(bytes: u64, chunk_blocks: u64) -> Store<SimDisk> {
    Store::new(
        SimDisk::new(bytes),
        ChunkMap::new(bytes / BLOCK as u64, chunk_blocks).unwrap(),
    )
    .unwrap()
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn key(obj: u64, off: u64) -> Key {
    Key { obj, ty: 4, off }
}

fn value(rng: &mut Rng, len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    rng.fill(&mut v);
    v
}

fn damaged(addr: u64, what: DamageKind) -> Error {
    Error::Damaged(Damage {
        addr,
        what,
        vol: None,
        obj: None,
    })
}

/// The pool's part: the blocks a round released become free (no kept root needs them here).
fn free_released<D: Disk>(s: &mut Store<D>, released: &[BlockPtr], commit: u64) {
    for p in released {
        s.release(p.addr, p.blocks, commit).unwrap();
        s.make_free(p.addr, p.blocks).unwrap();
    }
}

/// Every pointer the tree reaches and the node behind it, in walk order (root first). Every node
/// must read.
fn nodes<D: Disk>(t: &mut Tree, c: &mut NodeCache, s: &mut Store<D>) -> Vec<(BlockPtr, Node)> {
    let mut out = Vec::new();
    t.walk(c, s, &mut |p: &BlockPtr, n: Option<&Node>| {
        let n = n.unwrap_or_else(|| panic!("the node at {} did not read", p.addr));
        out.push((*p, n.clone()));
        Ok(())
    })
    .unwrap();
    out
}

/// The reachable pointers by address (each address once).
fn pointers<D: Disk>(t: &mut Tree, c: &mut NodeCache, s: &mut Store<D>) -> BTreeMap<u64, BlockPtr> {
    let all = nodes(t, c, s);
    let by: BTreeMap<u64, BlockPtr> = all.iter().map(|(p, _)| (p.addr, *p)).collect();
    assert_eq!(by.len(), all.len(), "a block is reached twice");
    by
}

/// Checks a written tree's shape from `root` and returns its height: every node of `tree` at its
/// pointer's level, each level one below its parent's; each interior entry's key at or below
/// every key under it and above every key under the entries before it; keys ascending; every
/// node but the root at least a quarter full (by bytes for a leaf, by entries for an interior);
/// an interior root with two entries or more.
fn check_shape(tree: u64, root: &BlockPtr, nodes: &[(BlockPtr, Node)]) -> usize {
    let by: BTreeMap<u64, &Node> = nodes.iter().map(|(p, n)| (p.addr, n)).collect();
    assert_eq!(by.len(), nodes.len(), "a block is reached twice");
    fn visit(
        by: &BTreeMap<u64, &Node>,
        tree: u64,
        p: &BlockPtr,
        lo: Option<Key>,
        hi: Option<Key>,
        root: bool,
    ) {
        let n = by[&p.addr];
        assert_eq!((n.tree(), n.level()), (tree, p.level), "node at {}", p.addr);
        assert_eq!(p.kind, KIND_NODE);
        let inside = |k: &Key| lo.is_none_or(|lo| *k >= lo) && hi.is_none_or(|hi| *k < hi);
        match n {
            Node::Leaf { items, .. } => {
                let bytes: usize = items.iter().map(|(_, v)| ITEM_HEAD + v.len()).sum();
                assert!(
                    root || bytes * 4 >= BLOCK - NODE_HEADER,
                    "leaf {} holds {bytes} bytes",
                    p.addr
                );
                assert!(items.windows(2).all(|w| w[0].0 < w[1].0));
                assert!(items.iter().all(|(k, _)| inside(k)), "leaf {}", p.addr);
            }
            Node::Interior { items, level, .. } => {
                if root {
                    assert!(items.len() >= 2, "an interior root with one child");
                } else {
                    assert!(
                        items.len() * 4 >= INTERIOR_MAX,
                        "interior {} has {} entries",
                        p.addr,
                        items.len()
                    );
                }
                assert!(items.len() <= INTERIOR_MAX);
                for (i, (k, child)) in items.iter().enumerate() {
                    assert!(inside(k), "interior {} entry {i}", p.addr);
                    assert_eq!(child.level + 1, *level);
                    let next = items.get(i + 1).map(|e| e.0).or(hi);
                    visit(by, tree, child, Some(*k), next, false);
                }
            }
        }
    }
    visit(&by, tree, root, None, None, true);
    usize::from(root.level) + 1
}

#[test]
fn matches_a_model() {
    let mut s = store(128 << 20, 512);
    let mut c = NodeCache::new();
    let mut t = Tree::new_empty(VOL, &mut c);
    let mut model: BTreeMap<Key, Vec<u8>> = BTreeMap::new();
    let mut rng = Rng::new(0xb7ee);
    let mut commit = 0;
    let mut heights = BTreeSet::new();
    for op in 1..=20_000u32 {
        // 2 048 keys, so replaces and removes hit. The tree grows, then shrinks to a few leaves:
        // inserts are 75 % of the ops at first, half in the middle, 3 % at the end.
        let k = key(rng.below(4), rng.below(512));
        let insert_pct = if op <= 8_000 {
            75
        } else if op <= 14_000 {
            50
        } else {
            3
        };
        if rng.below(100) < insert_pct {
            let len = rng.below(VALUE_MAX as u64 + 1) as usize;
            let v = value(&mut rng, len);
            let old = t.insert(&mut c, &mut s, k, &v).unwrap();
            assert_eq!(old, model.insert(k, v), "insert {k:?} at op {op}");
        } else {
            let old = t.remove(&mut c, &mut s, &k).unwrap();
            assert_eq!(old, model.remove(&k), "remove {k:?} at op {op}");
        }
        if op % 500 == 0 {
            commit += 1;
            let mut released = Vec::new();
            let root = t
                .write_dirty(&mut c, &mut s, commit, &mut released, Purpose::Normal)
                .unwrap();
            free_released(&mut s, &released, commit);
            s.flush().unwrap();
            assert!(!t.is_dirty());
            assert_eq!(c.dirty_len(), 0, "every dirty node was written");
            let all = t.range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, usize::MAX);
            let want: Vec<(Key, Vec<u8>)> = model.iter().map(|(k, v)| (*k, v.clone())).collect();
            assert_eq!(
                all.unwrap(),
                want,
                "range over everything after commit {commit}"
            );
            // A window: `from` inclusive, `to` exclusive, at most `max` items.
            for _ in 0..20 {
                let a = key(rng.below(5), rng.below(520));
                let b = key(rng.below(5), rng.below(520));
                let max = rng.below(300) as usize;
                let got = t.range(&mut c, &mut s, &a, &b, max).unwrap();
                let want: Vec<(Key, Vec<u8>)> = if a < b {
                    model
                        .range(a..b)
                        .take(max)
                        .map(|(k, v)| (*k, v.clone()))
                        .collect()
                } else {
                    Vec::new()
                };
                assert_eq!(got, want, "range {a:?}..{b:?} max {max}");
            }
            for _ in 0..50 {
                let k = key(rng.below(4), rng.below(512));
                assert_eq!(t.get(&mut c, &mut s, &k).unwrap(), model.get(&k).cloned());
            }
            // Every node decodes and the tree keeps its shape.
            let ns = nodes(&mut t, &mut c, &mut s);
            heights.insert(check_shape(VOL, &root, &ns));
            assert!(c.clean_len() <= CLEAN_CACHE);
        }
    }
    // Shrunk to nothing, the root is a leaf again.
    let keys: Vec<Key> = model.keys().copied().collect();
    for k in keys {
        assert_eq!(t.remove(&mut c, &mut s, &k).unwrap(), model.remove(&k));
    }
    let mut released = Vec::new();
    let root = t
        .write_dirty(&mut c, &mut s, commit + 1, &mut released, Purpose::Normal)
        .unwrap();
    free_released(&mut s, &released, commit + 1);
    assert_eq!(root.level, 0, "the root collapsed to a leaf");
    let ns = nodes(&mut t, &mut c, &mut s);
    assert_eq!(ns.len(), 1);
    assert!(matches!(&ns[0].1, Node::Leaf { items, .. } if items.is_empty()));
    assert_eq!(
        t.range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, 10),
        Ok(Vec::new())
    );
    // The run grew to three levels.
    assert!(heights.contains(&3), "{heights:?}");
}

/// A disk that logs every write: (byte offset, length).
struct Logged {
    disk: SimDisk,
    writes: Vec<(u64, usize)>,
}

impl Disk for Logged {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.writes.push((off, buf.len()));
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}

/// The physical blocks holding `p`'s copies.
fn physical<D: Disk>(s: &Store<D>, p: &BlockPtr) -> Vec<u64> {
    let copies = s.chunks().locate(p.addr, p.blocks).unwrap();
    copies
        .into_iter()
        .flatten()
        .flat_map(|phys| phys..phys + u64::from(p.blocks))
        .collect()
}

#[test]
fn cow_never_overwrites_written_nodes() {
    let bytes = 128u64 << 20;
    let disk = Logged {
        disk: SimDisk::new(bytes),
        writes: Vec::new(),
    };
    let mut s = Store::new(disk, ChunkMap::new(bytes / BLOCK as u64, 256).unwrap()).unwrap();
    let mut c = NodeCache::new();
    let mut t = Tree::new_empty(VOL, &mut c);
    let mut rng = Rng::new(0xc0de);
    let mut model: BTreeMap<Key, Vec<u8>> = BTreeMap::new();
    // physical block -> the round that wrote it
    let mut written: BTreeMap<u64, u64> = BTreeMap::new();
    let mut released_blocks: BTreeSet<u64> = BTreeSet::new();
    let mut logged = 0;
    let mut total_released = 0;
    for round in 1..=50u64 {
        for _ in 0..100 {
            let k = key(rng.below(2), rng.below(512));
            if rng.below(3) < 2 {
                let len = rng.below(600) as usize;
                let v = value(&mut rng, len);
                t.insert(&mut c, &mut s, k, &v).unwrap();
                model.insert(k, v);
            } else {
                t.remove(&mut c, &mut s, &k).unwrap();
                model.remove(&k);
            }
        }
        let mut released = Vec::new();
        let root = t
            .write_dirty(&mut c, &mut s, round, &mut released, Purpose::Normal)
            .unwrap();
        s.flush().unwrap();
        // Each write of the round went to blocks no earlier write touched.
        for &(off, len) in &s.disk().writes[logged..] {
            let first = off / BLOCK as u64;
            for b in first..first + (len / BLOCK) as u64 {
                assert!(
                    written.insert(b, round).is_none(),
                    "round {round} wrote block {b} again"
                );
            }
        }
        logged = s.disk().writes.len();
        // What was released was written by an earlier round, and stays pending: never made
        // free here, so nothing may write it again.
        for p in &released {
            for b in physical(&s, p) {
                assert!(
                    written.get(&b).is_some_and(|&r| r < round),
                    "released block {b} was not written before round {round}"
                );
                released_blocks.insert(b);
            }
            s.release(p.addr, p.blocks, round).unwrap();
        }
        total_released += released.len();
        // The new tree reaches only blocks written so far and never a released one.
        let ptrs = pointers(&mut t, &mut c, &mut s);
        assert_eq!(ptrs.get(&root.addr), Some(&root));
        for p in ptrs.values() {
            for b in physical(&s, p) {
                assert!(
                    written.contains_key(&b),
                    "block {b} reached but never written"
                );
                assert!(
                    !released_blocks.contains(&b),
                    "round {round}: block {b} is released but still reached"
                );
            }
        }
        let all = t.range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, usize::MAX);
        let want: Vec<(Key, Vec<u8>)> = model.iter().map(|(k, v)| (*k, v.clone())).collect();
        assert_eq!(all.unwrap(), want);
    }
    assert!(total_released > 200, "only {total_released} released");
}

/// Writes the tree as commit `commit` and checks that `released` is exactly the nodes reached
/// `before` and no longer reached: each once, none made this round.
fn round_releases_the_replaced<D: Disk>(
    t: &mut Tree,
    c: &mut NodeCache,
    s: &mut Store<D>,
    commit: u64,
    before: &BTreeMap<u64, BlockPtr>,
) -> (BlockPtr, usize) {
    let mut released = Vec::new();
    let root = t
        .write_dirty(c, s, commit, &mut released, Purpose::Normal)
        .unwrap();
    s.flush().unwrap();
    let after = pointers(t, c, s);
    let gone: BTreeMap<u64, BlockPtr> = before
        .iter()
        .filter(|(a, p)| after.get(a) != Some(p))
        .map(|(a, p)| (*a, *p))
        .collect();
    let got: BTreeMap<u64, BlockPtr> = released.iter().map(|p| (p.addr, *p)).collect();
    assert_eq!(
        got.len(),
        released.len(),
        "commit {commit}: a pointer released twice"
    );
    assert_eq!(got, gone, "commit {commit}");
    free_released(s, &released, commit);
    (root, released.len())
}

#[test]
fn released_is_exactly_the_replaced() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let mut rng = Rng::new(0x5e1);
    let none = BTreeMap::new();

    // A new tree is an empty leaf; writing it releases nothing.
    let mut t = Tree::new_empty(VOL, &mut c);
    assert!(t.is_dirty());
    let (root, n) = round_releases_the_replaced(&mut t, &mut c, &mut s, 1, &none);
    assert_eq!((root.level, n), (0, 0));

    // 2 000 items of 100 bytes: about 60 leaves, three levels. Nodes made this round,
    // including the empty leaf the round started from, are not released.
    let before = pointers(&mut t, &mut c, &mut s);
    for i in 0..2_000u64 {
        let v = value(&mut rng, 100);
        t.insert(&mut c, &mut s, key(i % 7, i), &v).unwrap();
    }
    let (root, n) = round_releases_the_replaced(&mut t, &mut c, &mut s, 2, &before);
    assert_eq!((root.level, n), (2, 1), "only the first empty leaf goes");

    // Nothing changed: the same root, nothing released. A missing key's removal and a refused
    // insert change nothing either.
    let before = pointers(&mut t, &mut c, &mut s);
    assert_eq!(t.remove(&mut c, &mut s, &key(99, 0)), Ok(None));
    assert_eq!(
        t.insert(&mut c, &mut s, key(1, 1), &vec![0; VALUE_MAX + 1]),
        Err(Error::TooBig)
    );
    assert!(!t.is_dirty());
    let (same, n) = round_releases_the_replaced(&mut t, &mut c, &mut s, 3, &before);
    assert_eq!((same, n), (root, 0));

    // One replace: its leaf and the nodes above it, once each, though the leaf changes 30
    // times.
    let before = pointers(&mut t, &mut c, &mut s);
    for _ in 0..30 {
        t.insert(&mut c, &mut s, key(3, 3), b"again").unwrap();
    }
    let (_, n) = round_releases_the_replaced(&mut t, &mut c, &mut s, 4, &before);
    assert_eq!(n, 3, "a path of three nodes");

    // Splits, merges, borrowing, and the root collapsing, a round at a time.
    let mut commit = 4;
    for round in 0..13 {
        let before = pointers(&mut t, &mut c, &mut s);
        match round {
            // grow: new keys between the old ones
            0..=3 => {
                for _ in 0..400 {
                    let k = key(rng.below(7), rng.below(4_000));
                    let len = rng.below(300) as usize;
                    t.insert(&mut c, &mut s, k, &value(&mut rng, len)).unwrap();
                }
            }
            // shrink a quarter of what is left each round
            4..=11 => {
                let keys: Vec<Key> = t
                    .range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, usize::MAX)
                    .unwrap()
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect();
                for k in keys.iter().filter(|_| rng.below(4) == 0) {
                    t.remove(&mut c, &mut s, k).unwrap();
                }
            }
            // remove everything: back to one leaf
            _ => {
                let keys: Vec<Key> = t
                    .range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, usize::MAX)
                    .unwrap()
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect();
                for k in &keys {
                    t.remove(&mut c, &mut s, k).unwrap();
                }
            }
        }
        commit += 1;
        let (root, n) = round_releases_the_replaced(&mut t, &mut c, &mut s, commit, &before);
        assert!(n > 0, "round {round} released nothing");
        if round == 12 {
            assert_eq!(root.level, 0);
        }
    }
    assert_eq!(c.dirty_len(), 0);
}

#[test]
fn a_shrinking_replace_rebalances() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let mut t = Tree::new_empty(VOL, &mut c);
    // Four 1 KiB values: three fit a leaf, the fourth splits it into two leaves of two.
    for i in 1..=4 {
        t.insert(&mut c, &mut s, key(i, 0), &[i as u8; VALUE_MAX])
            .unwrap();
    }
    let mut released = Vec::new();
    let root = t
        .write_dirty(&mut c, &mut s, 1, &mut released, Purpose::Normal)
        .unwrap();
    assert_eq!(root.level, 1);
    // Both values of the left leaf shrink to nothing: it is under a quarter full, merges with
    // its neighbour, and the root, left with one child, gives way to it.
    t.insert(&mut c, &mut s, key(1, 0), b"").unwrap();
    t.insert(&mut c, &mut s, key(2, 0), b"").unwrap();
    let root = t
        .write_dirty(&mut c, &mut s, 2, &mut released, Purpose::Normal)
        .unwrap();
    let ns = nodes(&mut t, &mut c, &mut s);
    check_shape(VOL, &root, &ns);
    assert_eq!((root.level, ns.len()), (0, 1));
    let all = t.range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, 10).unwrap();
    let keys: Vec<Key> = all.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, vec![key(1, 0), key(2, 0), key(3, 0), key(4, 0)]);
}

/// Writes `n` as a node block of the store (META, its own level in the pointer).
fn put_node(s: &mut Store<SimDisk>, n: &Node) -> BlockPtr {
    s.write_new(
        ChunkKind::Meta,
        &n.encode().unwrap(),
        1,
        n.level(),
        KIND_NODE,
        Purpose::Normal,
    )
    .unwrap()
}

fn leaf(tree: u64, items: &[(Key, &[u8])]) -> Node {
    Node::Leaf {
        tree,
        birth: 1,
        items: items.iter().map(|(k, v)| (*k, v.to_vec())).collect(),
    }
}

fn interior(tree: u64, level: u8, items: &[(Key, BlockPtr)]) -> Node {
    Node::Interior {
        tree,
        birth: 1,
        level,
        items: items.to_vec(),
    }
}

#[test]
fn wrong_level_or_tree_is_damage() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let k = key(5, 5);
    let tree_damage = |p: &BlockPtr| damaged(p.addr, DamageKind::Tree);

    // A healthy pair reads.
    let good_leaf = put_node(&mut s, &leaf(VOL, &[(k, b"v")]));
    let good = put_node(&mut s, &interior(VOL, 1, &[(k, good_leaf)]));
    assert_eq!(
        Tree::open(VOL, good).get(&mut c, &mut s, &k),
        Ok(Some(b"v".to_vec()))
    );

    // A child of another tree, and a root of another tree.
    let foreign = put_node(&mut s, &leaf(VOL + 1, &[(k, b"v")]));
    let root = put_node(&mut s, &interior(VOL, 1, &[(k, foreign)]));
    assert_eq!(
        Tree::open(VOL, root).get(&mut c, &mut s, &k),
        Err(tree_damage(&foreign))
    );
    assert_eq!(
        Tree::open(VOL, foreign).get(&mut c, &mut s, &k),
        Err(tree_damage(&foreign))
    );
    // Every way in sees it, not only `get`.
    let mut t = Tree::open(VOL, root);
    assert_eq!(
        t.insert(&mut c, &mut s, k, b"w"),
        Err(tree_damage(&foreign))
    );
    assert_eq!(t.remove(&mut c, &mut s, &k), Err(tree_damage(&foreign)));
    assert_eq!(
        t.range(&mut c, &mut s, &LOWEST, &ABOVE_ALL, 10),
        Err(tree_damage(&foreign))
    );

    // A child pointer whose level is not its parent's minus one.
    let mut high = good_leaf;
    high.level = 1;
    let root = put_node(&mut s, &interior(VOL, 1, &[(k, high)]));
    assert_eq!(
        Tree::open(VOL, root).get(&mut c, &mut s, &k),
        Err(tree_damage(&high))
    );
    // A pointer whose level is right for the node it points to but not for its parent.
    let skip = put_node(&mut s, &interior(VOL, 2, &[(k, good_leaf)]));
    assert_eq!(
        Tree::open(VOL, skip).get(&mut c, &mut s, &k),
        Err(tree_damage(&good_leaf))
    );
    // A pointer whose level is right for its parent but not for the node it points to.
    let lying = put_node(&mut s, &interior(VOL, 2, &[(k, high)]));
    assert_eq!(
        Tree::open(VOL, lying).get(&mut c, &mut s, &k),
        Err(tree_damage(&high))
    );
    // A root pointer that says leaf for an interior node.
    let mut flat = good;
    flat.level = 0;
    assert_eq!(
        Tree::open(VOL, flat).get(&mut c, &mut s, &k),
        Err(tree_damage(&flat))
    );
    // A pointer to a node that says it is data.
    let mut data = good_leaf;
    data.kind = KIND_DATA;
    let root = put_node(&mut s, &interior(VOL, 1, &[(k, data)]));
    assert_eq!(
        Tree::open(VOL, root).get(&mut c, &mut s, &k),
        Err(tree_damage(&data))
    );
    // A root deeper than MAX_HEIGHT allows.
    let mut deep = good;
    deep.level = MAX_HEIGHT as u8;
    assert_eq!(
        Tree::open(VOL, deep).get(&mut c, &mut s, &k),
        Err(tree_damage(&deep))
    );
    // ... and a node at that level, its header agreeing with its pointer (no encoder makes one).
    let mut bytes = interior(VOL, MAX_HEIGHT as u8 - 1, &[(k, good)])
        .encode()
        .unwrap();
    bytes[4] = MAX_HEIGHT as u8;
    let mut too_deep = s
        .write_new(ChunkKind::Meta, &bytes, 1, 0, KIND_NODE, Purpose::Normal)
        .unwrap();
    too_deep.level = MAX_HEIGHT as u8;
    assert_eq!(
        Tree::open(VOL, too_deep).get(&mut c, &mut s, &k),
        Err(tree_damage(&too_deep))
    );
    // A child holding keys below its entry's key: out of order across levels.
    let low = put_node(&mut s, &leaf(VOL, &[(key(1, 1), b"v")]));
    let root = put_node(&mut s, &interior(VOL, 1, &[(k, low)]));
    assert_eq!(
        Tree::open(VOL, root).get(&mut c, &mut s, &k),
        Err(tree_damage(&low))
    );
    // ... and one holding keys at or past the next entry's key.
    let next = key(9, 0);
    let wide = put_node(&mut s, &leaf(VOL, &[(k, b"v"), (next, b"w")]));
    let other = put_node(&mut s, &leaf(VOL, &[(next, b"x")]));
    let root = put_node(&mut s, &interior(VOL, 1, &[(k, wide), (next, other)]));
    assert_eq!(
        Tree::open(VOL, root).get(&mut c, &mut s, &k),
        Err(tree_damage(&wide))
    );
}

#[test]
fn a_tree_never_reaches_max_height() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let top = MAX_HEIGHT as u8 - 1;
    // A root at the top level with every entry taken (its children are never reached).
    let leaf_ptr = put_node(&mut s, &leaf(VOL, &[(key(0, 0), b"v")]));
    let mut child = leaf_ptr;
    child.level = top - 1;
    let entries: Vec<(Key, BlockPtr)> = (0..INTERIOR_MAX as u64)
        .map(|i| (key(i, 0), child))
        .collect();
    let full = put_node(&mut s, &interior(VOL, top, &entries));
    let mut t = Tree::open(VOL, full);
    assert_eq!(
        t.insert(&mut c, &mut s, key(3, 1), b"x"),
        Err(Error::TooBig)
    );
    assert!(!t.is_dirty(), "a refused insert changes nothing");
    // With one entry free the insert goes down (and meets the bad child).
    let room = put_node(&mut s, &interior(VOL, top, &entries[1..]));
    assert_eq!(
        Tree::open(VOL, room).insert(&mut c, &mut s, key(3, 1), b"x"),
        Err(damaged(child.addr, DamageKind::Tree))
    );
}

#[test]
fn garbage_and_bad_sums_keep_their_kind() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let k = key(5, 5);
    // A block that is not a node at all, with a good checksum: Decode.
    let mut noise = vec![0u8; BLOCK];
    Rng::new(3).fill(&mut noise);
    let junk = s
        .write_new(ChunkKind::Meta, &noise, 1, 0, KIND_NODE, Purpose::Normal)
        .unwrap();
    assert_eq!(
        Tree::open(VOL, junk).get(&mut c, &mut s, &k),
        Err(damaged(junk.addr, DamageKind::Decode))
    );
    // A node of this tree and level whose item count runs past the block: Decode.
    let mut bytes = leaf(VOL, &[(k, b"v")]).encode().unwrap();
    bytes[6..8].copy_from_slice(&u16::MAX.to_le_bytes());
    let broken = s
        .write_new(ChunkKind::Meta, &bytes, 1, 0, KIND_NODE, Purpose::Normal)
        .unwrap();
    assert_eq!(
        Tree::open(VOL, broken).get(&mut c, &mut s, &k),
        Err(damaged(broken.addr, DamageKind::Decode))
    );
    // A pointer whose checksum does not match: what the store says, Checksum.
    let good = put_node(&mut s, &leaf(VOL, &[(k, b"v")]));
    let mut wrong = put_node(&mut s, &leaf(VOL, &[(key(1, 0), b"u")]));
    wrong.checksum[0] ^= 1;
    assert_eq!(
        Tree::open(VOL, wrong).get(&mut c, &mut s, &k),
        Err(damaged(wrong.addr, DamageKind::Checksum))
    );
    // The walk reports a node that does not read and goes on with the next one.
    let root = put_node(&mut s, &interior(VOL, 1, &[(key(1, 0), wrong), (k, good)]));
    let mut seen = Vec::new();
    Tree::open(VOL, root)
        .walk(&mut c, &mut s, &mut |p: &BlockPtr, n: Option<&Node>| {
            seen.push((p.addr, n.is_some()));
            Ok(())
        })
        .unwrap();
    assert_eq!(
        seen,
        vec![(root.addr, true), (wrong.addr, false), (good.addr, true)]
    );
}

#[test]
fn the_clean_cache_never_serves_another_pointer() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let k = key(5, 5);
    let first = put_node(&mut s, &leaf(VOL, &[(k, b"first")]));
    assert_eq!(
        Tree::open(VOL, first).get(&mut c, &mut s, &k),
        Ok(Some(b"first".to_vec()))
    );
    assert_eq!(c.clean_len(), 1);
    // The same address with another checksum is read again, not served from the cache.
    let mut other = first;
    other.checksum[0] ^= 1;
    assert_eq!(
        Tree::open(VOL, other).get(&mut c, &mut s, &k),
        Err(damaged(first.addr, DamageKind::Checksum))
    );
    // The same pointer asked for by another tree is not this tree's node.
    assert_eq!(
        Tree::open(VOL + 1, first).get(&mut c, &mut s, &k),
        Err(damaged(first.addr, DamageKind::Tree))
    );
    // The block is freed and its address reused for another node: the new one is read. (The
    // chunk's other 255 blocks are taken first, so the allocator comes back to this one.)
    for _ in 0..7 {
        s.alloc(ChunkKind::Meta, 32, Purpose::Normal).unwrap();
    }
    s.alloc(ChunkKind::Meta, 31, Purpose::Normal).unwrap();
    s.release(first.addr, first.blocks, 2).unwrap();
    s.make_free(first.addr, first.blocks).unwrap();
    let second = put_node(&mut s, &leaf(VOL, &[(k, b"second")]));
    assert_eq!(second.addr, first.addr, "the address is reused");
    assert_eq!(
        Tree::open(VOL, second).get(&mut c, &mut s, &k),
        Ok(Some(b"second".to_vec()))
    );
}

#[test]
fn trees_write_to_their_chunk_kind() {
    let mut s = store(64 << 20, 256);
    let mut c = NodeCache::new();
    let cb = s.chunks().chunk_blocks();
    for (id, kind) in [
        (CHUNK_TREE, ChunkKind::System),
        (POOL_TREE, ChunkKind::Meta),
        (VOL, ChunkKind::Meta),
    ] {
        let mut t = Tree::new_empty(id, &mut c);
        for i in 0..300 {
            t.insert(&mut c, &mut s, key(1, i), &[7; 200]).unwrap();
        }
        let mut released = Vec::new();
        t.write_dirty(&mut c, &mut s, 1, &mut released, Purpose::Normal)
            .unwrap();
        let ptrs = pointers(&mut t, &mut c, &mut s);
        assert!(ptrs.len() > 3);
        for p in ptrs.values() {
            let chunk = s.chunks().get(p.addr / cb).unwrap();
            assert_eq!(chunk.kind, kind, "tree {id}");
            assert_eq!(p.birth, 1);
        }
    }
}

/// A 1 KiB value made from its key, so a big tree needs no model in memory.
fn value_of(k: &Key) -> Vec<u8> {
    let mut v = vec![0u8; VALUE_MAX];
    Rng::new(k.obj ^ k.off.rotate_left(32)).fill(&mut v);
    v
}

/// `count` keys in random order with 1 KiB values (three to a leaf), written every 2 000
/// inserts: the tree stays within MAX_HEIGHT and reads back in order. Returns the height.
fn deep_tree(count: u64, seed: u64) -> usize {
    // A leaf holds two or three such items: about 2.5 keys a block, written twice (META is
    // DUP), and a round's new copies before the old ones are freed.
    let bytes = (count * 6_000).next_multiple_of(1 << 20).max(64 << 20);
    let mut s = store(bytes, 1024);
    let mut c = NodeCache::new();
    let mut t = Tree::new_empty(VOL, &mut c);
    let mut rng = Rng::new(seed);
    let mut keys = Vec::with_capacity(count as usize);
    let mut commit = 0;
    for i in 0..count {
        let k = Key {
            obj: rng.next_u64(),
            ty: 1,
            off: i,
        };
        assert_eq!(t.insert(&mut c, &mut s, k, &value_of(&k)), Ok(None));
        keys.push(k);
        if (i + 1) % 2_000 == 0 || i + 1 == count {
            commit += 1;
            let mut released = Vec::new();
            t.write_dirty(&mut c, &mut s, commit, &mut released, Purpose::Normal)
                .unwrap();
            free_released(&mut s, &released, commit);
            s.flush().unwrap();
        }
    }
    let mut released = Vec::new();
    let root = t
        .write_dirty(&mut c, &mut s, commit + 1, &mut released, Purpose::Normal)
        .unwrap();
    assert!(released.is_empty());
    let height = usize::from(root.level) + 1;
    assert!(height <= MAX_HEIGHT, "height {height}");
    // Page through everything in order.
    keys.sort_unstable();
    let mut from = LOWEST;
    let mut at = 0;
    loop {
        let page = t.range(&mut c, &mut s, &from, &ABOVE_ALL, 997).unwrap();
        let Some(last) = page.last() else { break };
        for (k, v) in &page {
            assert_eq!(*k, keys[at], "item {at}");
            assert!(*v == value_of(k), "value of item {at}");
            at += 1;
        }
        from = Key {
            off: last.0.off + 1,
            ..last.0
        };
    }
    assert_eq!(at, keys.len());
    for k in keys.iter().step_by(97) {
        assert_eq!(t.get(&mut c, &mut s, k), Ok(Some(value_of(k))));
    }
    assert!(c.clean_len() <= CLEAN_CACHE);
    height
}

#[test]
fn deep_tree_stays_under_max_height() {
    let height = deep_tree(20_000, 0xdee9);
    assert!(height >= 3, "height {height}");
}

#[test]
#[ignore = "200 000 keys, a 1.2 GB image: 4 s in release, 22 s in debug"]
fn deep_tree_stays_under_max_height_long() {
    let count = env_u64("KURAFS_ITERS", 200_000);
    let height = deep_tree(count, env_u64("KURAFS_SEED", 0xdee9));
    std::println!("{count} keys: height {height}");
    assert!(height >= 4, "height {height}");
}
