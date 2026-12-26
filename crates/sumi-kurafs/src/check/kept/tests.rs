use super::{ENTRY, Kept, LIMIT, strip};
use crate::allocator::Purpose;
use crate::check::history::Holders;
use crate::check::{Walk, finish};
use crate::chunks::{ChunkKind, ChunkMap};
use crate::format::{
    BlockPtr, ITEM_HEAD, KIND_DATA, KIND_NODE, Key, NODE_HEADER, Node, TY_CLONE, TY_EXTENT,
    TY_INLINE, TY_INODE, history::Shared,
};
use crate::object::Inode;
use crate::sim::SimDisk;
use crate::store::Store;
use crate::volume::{Named, tree_id};
use crate::{
    BLOCK, DamageKind, Disk, DiskError, FormatOptions, INLINE_MAX, MIN_POOL_BYTES, Mode, ObjKind,
    Owner, Pool, ROOT_OBJ, VolumeKind,
};
use alloc::{collections::BTreeSet, format, rc::Rc, string::String, vec, vec::Vec};
use core::cell::RefCell;

const S: u64 = 1_000_000_000;
const OWNER: Owner = Owner {
    uid: 501,
    gid: 501,
    mode: 0o700,
};

/// Counts the blocks read, and which.
struct Counted {
    disk: SimDisk,
    reads: Rc<RefCell<(usize, BTreeSet<u64>)>>,
}

impl Disk for Counted {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let mut reads = self.reads.borrow_mut();
        for i in 0..(buf.len() / BLOCK) as u64 {
            reads.0 += 1;
            reads.1.insert(off / BLOCK as u64 + i);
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

/// A pool of `files` small files and 70 commits that change one of them.
fn many_roots(files: u64) -> SimDisk {
    let options = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: 1,
    };
    let mut p = Pool::format(SimDisk::new(128 << 20), &options).unwrap();
    let v = p
        .create_volume("home/a", [4; 16], VolumeKind::File, OWNER, S)
        .unwrap();
    let mut t = S;
    let mut last = ROOT_OBJ;
    for i in 0..files {
        let name = format!("file {i}");
        last = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, t)
            .unwrap();
        p.write(v, last, 0, &[3; 1024], t).unwrap();
        if i % 40 == 39 {
            t += S;
            p.commit(t).unwrap();
        }
    }
    for i in 0..70u64 {
        t += 5 * S;
        p.write(v, last, 0, &i.to_le_bytes(), t).unwrap();
        p.commit(t).unwrap();
    }
    p.into_disk()
}

#[test]
fn a_writable_open_reads_each_block_a_few_times_whatever_the_number_of_roots() {
    let reads = Rc::new(RefCell::new((0, BTreeSet::new())));
    let disk = Counted {
        disk: many_roots(1_500),
        reads: reads.clone(),
    };
    let p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(p.kept_roots().len() >= 60, "{:?}", p.kept_roots().len());
    let (all, different) = {
        let r = reads.borrow();
        (r.0, r.1.len())
    };
    assert!(different > 2_000, "{different} different blocks");
    assert!(all <= 3 * different, "{all} reads of {different} blocks");
}

type Items = Vec<(Key, Vec<u8>)>;

fn key(obj: u64, ty: u8, off: u64) -> Key {
    Key { obj, ty, off }
}

/// A file of one block.
fn file(obj: u64, data: &BlockPtr) -> Items {
    let mut value = [0; 96];
    data.encode(&mut value);
    let mut items = empty(obj);
    items.push((key(obj, TY_EXTENT, 0), value.to_vec()));
    items
}

fn empty(obj: u64) -> Items {
    let inode = Inode::new(ObjKind::File, OWNER, 1, S);
    vec![(key(obj, TY_INODE, 0), inode.encode().to_vec())]
}

/// Trees written by hand, so that they can be wrong with every checksum right.
struct Trees {
    store: Store<Counted>,
    reads: Rc<RefCell<(usize, BTreeSet<u64>)>>,
    id: u64,
}

/// What the two roots of a test share: a node over the leaves `a` and `b`, with a file 2 in `a`
/// and files 10 and 12 in `b`.
struct Common {
    x: BlockPtr,
    a: BlockPtr,
    b: BlockPtr,
    over: BlockPtr,
}

/// The commits of the two roots, newest first, and of what they share.
const NEW: u64 = 9;
const OLD: u64 = 7;
const BOTH: u64 = 5;

impl Trees {
    fn new() -> Self {
        let reads = Rc::new(RefCell::new((0, BTreeSet::new())));
        let disk = Counted {
            disk: SimDisk::new(MIN_POOL_BYTES),
            reads: reads.clone(),
        };
        let map = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, 256).unwrap();
        let store = Store::new(disk, map).unwrap();
        Self {
            store,
            reads,
            id: 7,
        }
    }

    fn data(&mut self, birth: u64) -> BlockPtr {
        self.store
            .write_new(
                ChunkKind::Data,
                &[7; BLOCK],
                birth,
                0,
                KIND_DATA,
                Purpose::Normal,
            )
            .unwrap()
    }

    fn block(&mut self, birth: u64, level: u8, block: &[u8; BLOCK]) -> BlockPtr {
        self.store
            .write_new(
                ChunkKind::Meta,
                block,
                birth,
                level,
                KIND_NODE,
                Purpose::Normal,
            )
            .unwrap()
    }

    fn leaf(&mut self, birth: u64, items: Items) -> BlockPtr {
        let tree = tree_id(self.id).unwrap();
        let block = Node::Leaf { tree, birth, items }.encode().unwrap();
        self.block(birth, 0, &block)
    }

    /// A node over `children`, each with the object its keys start at.
    fn over(&mut self, birth: u64, level: u8, children: &[(u64, BlockPtr)]) -> BlockPtr {
        let tree = tree_id(self.id).unwrap();
        let items = children
            .iter()
            .map(|(obj, p)| (key(*obj, 0, 0), *p))
            .collect();
        let block = Node::Interior {
            tree,
            birth,
            level,
            items,
        }
        .encode()
        .unwrap();
        self.block(birth, level, &block)
    }

    fn common(&mut self) -> Common {
        let x = self.data(BOTH);
        let a = self.leaf(BOTH, file(2, &x));
        self.common_with(x, a)
    }

    fn common_with(&mut self, x: BlockPtr, a: BlockPtr) -> Common {
        let (y, z) = (self.data(BOTH), self.data(BOTH));
        let b = self.leaf(BOTH, [file(10, &y), file(12, &z)].concat());
        let over = self.over(BOTH, 1, &[(0, a), (10, b)]);
        Common { x, a, b, over }
    }

    /// A root over the common node and a leaf of its own, which starts at object 50.
    fn root(&mut self, birth: u64, c: &Common, own: Items) -> BlockPtr {
        let own = self.leaf(birth, own);
        let own = self.over(birth, 1, &[(50, own)]);
        self.over(birth, 2, &[(0, c.over), (50, own)])
    }

    /// One root of volume `id`, with the map `layout`.
    fn visit(&mut self, w: &mut Walk, i: usize, id: u64, root: BlockPtr, layout: &ChunkMap) {
        w.root = i;
        w.commit = [NEW, OLD][i];
        w.latest = w.commit;
        w.allow_clones = true;
        w.layout = Some(layout.clone());
        let named = Named::Live {
            id,
            uuid: [7; 16],
            name: String::from("v"),
            root,
        };
        let mut holders = Holders::default();
        finish(w.volume(&mut self.store, &named, i == 0, Some(&mut holders), None)).unwrap();
    }

    /// Walks both roots, keeping at most `limit` bytes of nodes. Returns the walk and the
    /// blocks read for each root.
    fn walk(&mut self, limit: usize, new: BlockPtr, old: BlockPtr) -> (Walk, [usize; 2]) {
        let mut w = Walk::new(256, false);
        w.kept.limit = limit;
        let map = self.store.chunks().clone();
        let mut reads = [0; 2];
        for (i, root) in [new, old].into_iter().enumerate() {
            let before = self.reads.borrow().0;
            self.visit(&mut w, i, 7, root, &map);
            reads[i] = self.reads.borrow().0 - before;
            w.forget_unreached();
        }
        (w, reads)
    }
}

/// Room for every node, for the newer root and the common node, and for none.
const LIMITS: [usize; 3] = [LIMIT, 2 * ENTRY + 400, 0];

#[test]
fn a_shared_node_is_read_once_and_visited_by_every_root() {
    for (limit, again) in LIMITS.into_iter().zip([0, 2, 3]) {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let (w, reads) = t.walk(limit, new, old);
        assert!(w.proven(), "limit {limit}");
        // Both copies of three common nodes and of three of the root's own.
        assert_eq!(reads, [12, 6 + 2 * again], "limit {limit}");
        // What only the newer root reached is no longer kept.
        if limit == LIMIT {
            assert_eq!(w.kept.nodes.len(), 6);
            assert!(w.kept.get(&old).is_some() && w.kept.get(&new).is_none());
        }
        let (leaked, doubly, _, _) = finish(w.compare(&t.store, &BTreeSet::new()));
        assert_eq!((leaked, doubly), (0, 0));
    }
}

#[test]
fn a_block_in_use_below_a_shared_node_but_marked_free_is_found() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        for addr in [c.x.addr, c.a.addr] {
            t.store.space_mut().flip(addr).unwrap();
        }
        let (w, _) = t.walk(limit, new, old);
        let (_, doubly, _, _) = finish(w.compare(&t.store, &BTreeSet::new()));
        assert_eq!(doubly, 2);
    }
}

#[test]
fn a_bad_copy_below_a_shared_node_is_found() {
    for limit in LIMITS {
        for copies in [vec![0], vec![1], vec![0, 1]] {
            let mut t = Trees::new();
            let c = t.common();
            let new = t.root(NEW, &c, empty(50));
            let old = t.root(OLD, &c, empty(50));
            let at = t.store.chunks().locate(c.b.addr, 1).unwrap();
            for copy in &copies {
                let off = at[*copy].unwrap() * BLOCK as u64;
                t.store.disk_mut().disk.corrupt(off + 40, &[1]);
            }
            let (w, _) = t.walk(limit, new, old);
            // A writable open goes on with the good copy, and the diagnosis names the bad one.
            assert_eq!(w.proven(), copies.len() == 1, "{copies:?}");
            // Revision 5 writes the bad copy again and does not keep such a node.
            let keeps = limit == LIMIT && w.proven() && crate::format::STAGE6;
            assert_eq!(w.kept.get(&c.b).is_some(), keeps);
            if !crate::format::STAGE6 {
                continue;
            }
            let map = t.store.chunks().clone();
            let mut w = Walk::new(256, true);
            t.visit(&mut w, 0, 7, new, &map);
            t.visit(&mut w, 1, 7, old, &map);
            let found: Vec<_> = w.faults.keys().copied().collect();
            let bad: Vec<_> = copies.iter().map(|i| (c.b.addr, *i as u8)).collect();
            assert_eq!(found, bad);
            assert!(w.kept.nodes.is_empty());
        }
    }
}

#[test]
fn a_block_named_twice_by_the_second_root_is_found() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        // Only this root names the shared file's block again.
        let old = t.root(OLD, &c, file(50, &c.x));
        let (w, _) = t.walk(limit, new, old);
        assert_eq!(w.doubly, 1);
        // The same for a shared leaf.
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let old = t.over(OLD, 2, &[(0, c.over), (50, c.over)]);
        let (w, _) = t.walk(limit, new, old);
        assert_eq!(w.doubly, 1);
    }
}

#[test]
fn a_shared_block_with_another_owner_in_the_second_root_is_found() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let (mut w, _) = t.walk(limit, new, old);
        assert!(w.proven());
        t.id = 8;
        let other = t.leaf(OLD, file(2, &c.x));
        let map = t.store.chunks().clone();
        t.visit(&mut w, 1, 8, other, &map);
        assert_eq!(w.doubly, 1);
    }
}

#[test]
fn what_a_shared_leaf_names_must_be_as_old_as_each_root() {
    for limit in LIMITS {
        let mut t = Trees::new();
        // Between the two roots: possible for the newer one only.
        let x = t.data(OLD + 1);
        let a = t.leaf(BOTH, file(2, &x));
        let c = t.common_with(x, a);
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let map = t.store.chunks().clone();
        let mut w = Walk::new(256, false);
        w.kept.limit = limit;
        t.visit(&mut w, 0, 7, new, &map);
        assert!(w.proven());
        t.visit(&mut w, 1, 7, old, &map);
        assert!(w.uncertain && !w.proven());
    }
}

#[test]
fn a_shared_node_must_be_as_old_as_each_root() {
    for limit in LIMITS {
        // The common node, then a leaf below it.
        for below in [false, true] {
            let mut t = Trees::new();
            let mut c = t.common();
            let young = if below {
                c.a = t.leaf(OLD + 1, file(2, &c.x));
                c.over = t.over(BOTH, 1, &[(0, c.a), (10, c.b)]);
                c.a
            } else {
                c.over = t.over(OLD + 1, 1, &[(0, c.a), (10, c.b)]);
                c.over
            };
            let new = t.root(NEW, &c, empty(50));
            let old = t.root(OLD, &c, empty(50));
            let map = t.store.chunks().clone();
            let mut w = Walk::new(256, false);
            w.kept.limit = limit;
            t.visit(&mut w, 0, 7, new, &map);
            assert!(w.proven());
            assert!(limit != LIMIT || w.kept.get(&young).is_some());
            t.visit(&mut w, 1, 7, old, &map);
            assert!(w.uncertain, "limit {limit}, below {below}");
        }
    }
}

#[test]
fn the_moved_chunk_of_a_shared_node_is_found() {
    for limit in LIMITS {
        // The common node, then a leaf below it.
        for below in [false, true] {
            let mut t = Trees::new();
            let mut c = t.common();
            let node = if below { c.a } else { c.over };
            // The roots are in a chunk that stays. So are the other common nodes if the leaf moves;
            // if the node above moves, its two leaves move with it.
            while t.leaf(BOTH, empty(1)).addr / 256 == node.addr / 256 {}
            if below {
                c.b = t.leaf(BOTH, empty(10));
                c.over = t.over(BOTH, 1, &[(0, c.a), (10, c.b)]);
            }
            let new = t.root(NEW, &c, empty(50));
            let old = t.root(OLD, &c, empty(50));
            let map = t.store.chunks().clone();
            let moved = moved(&map, node.addr / 256);
            let mut w = Walk::new(256, false);
            w.kept.limit = limit;
            t.visit(&mut w, 0, 7, new, &map);
            assert!(w.proven());
            assert!(limit != LIMIT || w.kept.get(&node).is_some());
            t.visit(&mut w, 1, 7, old, &moved);
            assert!(w.uncertain, "limit {limit}, below {below}");
        }
    }
}

#[test]
fn a_shared_node_must_fit_its_place_in_each_root() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        // A leaf two levels below its parent.
        let old = t.over(OLD, 2, &[(2, c.a)]);
        let (w, _) = t.walk(limit, new, old);
        assert_eq!(w.damaged.len(), 1);
        assert_eq!(w.damaged[0].what, DamageKind::Tree);

        // The next node starts at object 11, inside the last leaf below the shared node.
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let own = t.leaf(OLD, empty(50));
        let own = t.over(OLD, 1, &[(50, own)]);
        let old = t.over(OLD, 2, &[(0, c.over), (11, own)]);
        let (w, _) = t.walk(limit, new, old);
        assert!(w.seen[&c.b.addr].bad && !w.seen[&c.over.addr].bad);
        assert_eq!(w.damaged[0].what, DamageKind::Tree);
    }
}

#[test]
fn a_leaf_out_of_order_below_a_shared_node_is_never_kept() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let mut block = Node::Leaf {
            tree: tree_id(7).unwrap(),
            birth: BOTH,
            items: [empty(2), empty(3)].concat(),
        }
        .encode()
        .unwrap();
        // The object numbers of its two keys.
        block.swap(32, 32 + 21);
        let a = t.block(BOTH, 0, &block);
        let c = t.common_with(c.x, a);
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let (w, _) = t.walk(limit, new, old);
        assert_eq!(w.damaged[0].what, DamageKind::Decode);
        assert!(w.kept.get(&a).is_none());
    }
}

/// `map` with the first copy of chunk `index` in another place.
fn moved(map: &ChunkMap, index: u64) -> ChunkMap {
    let mut moved = ChunkMap::for_pool(MIN_POOL_BYTES / BLOCK as u64, 256).unwrap();
    for chunk in map.iter() {
        let mut chunk = *chunk;
        if chunk.index == index {
            let last = map.iter().flat_map(|c| c.stripes).max().unwrap();
            chunk.stripes[0] = last + 256;
        }
        moved.insert(chunk).unwrap();
    }
    moved
}

#[test]
fn a_moved_chunk_below_a_shared_node_is_found() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let map = t.store.chunks().clone();
        // The older root puts the chunk of the files, and no other, in another place.
        let moved = moved(&map, c.x.addr / 256);
        let mut w = Walk::new(256, false);
        w.kept.limit = limit;
        t.visit(&mut w, 0, 7, new, &map);
        assert!(w.proven());
        t.visit(&mut w, 1, 7, old, &moved);
        assert!(w.uncertain && w.damaged.is_empty());
    }
}

#[test]
fn the_sharers_of_a_block_are_counted_in_each_root() {
    for limit in LIMITS {
        let mut t = Trees::new();
        let x = t.data(BOTH);
        let at = key(0, TY_CLONE, x.addr);
        let shared = Shared { count: 2, ptr: x }.encode(at).unwrap();
        let a = [vec![(at, shared.to_vec())], file(2, &x)].concat();
        let a = t.leaf(BOTH, a);
        let c = t.common_with(x, a);
        let new = t.root(NEW, &c, file(50, &x));
        // Its second sharer is not in the older root.
        let old = t.root(OLD, &c, empty(50));
        let map = t.store.chunks().clone();
        let mut w = Walk::new(256, false);
        w.kept.limit = limit;
        t.visit(&mut w, 0, 7, new, &map);
        assert!(w.proven());
        t.visit(&mut w, 1, 7, old, &map);
        assert!(!w.proven());
    }
}

#[test]
fn a_small_file_that_holds_too_much_is_found() {
    // Its length is what the walk would refuse it for.
    let long = vec![9; INLINE_MAX + 1];
    let mut node = Node::Leaf {
        tree: 9,
        birth: 5,
        items: vec![(key(2, TY_INLINE, 0), long)],
    };
    let was = node.clone();
    strip(&mut node);
    assert_eq!(node, was);

    // On a disk the decoder refuses it first.
    for limit in LIMITS {
        let mut t = Trees::new();
        let c = t.common();
        let mut block = Node::Leaf {
            tree: tree_id(7).unwrap(),
            birth: BOTH,
            items: [empty(2), vec![(key(2, TY_INLINE, 0), vec![9; INLINE_MAX])]].concat(),
        }
        .encode()
        .unwrap();
        // The second value starts one byte earlier and is one byte longer.
        let at = NODE_HEADER + ITEM_HEAD + 17;
        let start = u16::from_le_bytes([block[at], block[at + 1]]) - 1;
        block[at..at + 2].copy_from_slice(&start.to_le_bytes());
        block[at + 2..at + 4].copy_from_slice(&(INLINE_MAX as u16 + 1).to_le_bytes());
        let a = t.block(BOTH, 0, &block);
        let c = t.common_with(c.x, a);
        let new = t.root(NEW, &c, empty(50));
        let old = t.root(OLD, &c, empty(50));
        let (w, _) = t.walk(limit, new, old);
        assert_eq!(w.damaged[0].what, DamageKind::Decode);
        assert!(w.kept.get(&a).is_none());
    }
}

#[test]
fn a_kept_node_is_the_node_but_for_what_small_files_hold() {
    let small = |obj, len| (key(obj, TY_INLINE, 0), vec![9; len]);
    let long: Vec<u8> = (0..700u32).map(|i| 1 + (i % 250) as u8).collect();
    for items in [
        vec![],
        vec![small(2, INLINE_MAX), small(3, 0)],
        [
            empty(2),
            vec![
                small(2, 300),
                // Runs of 255 and 256 bytes, zeros at both ends, and one alone.
                (key(3, 200, 0), [vec![0; 255], vec![1; 255]].concat()),
                (key(4, 200, 0), [vec![1; 256], vec![0; 256]].concat()),
                (key(5, 200, 0), [vec![0], vec![1, 0, 1, 0, 0, 1]].concat()),
                (key(6, 200, 0), long),
            ],
        ]
        .concat(),
    ] {
        let mut node = Node::Leaf {
            tree: 9,
            birth: 5,
            items: items.clone(),
        };
        strip(&mut node);
        let Node::Leaf { items: left, .. } = &node else {
            unreachable!()
        };
        for ((k, v), (was, full)) in left.iter().zip(&items) {
            assert_eq!(k, was);
            assert_eq!(v, if k.ty == TY_INLINE { &[][..] } else { full });
        }
        let ptr = BlockPtr {
            addr: 300,
            blocks: 1,
            ..BlockPtr::NULL
        };
        let mut kept = Kept::default();
        kept.put(&ptr, &node);
        let block = kept.get(&ptr).unwrap();
        assert_eq!(Node::decode(&block, 9).unwrap(), node);
        // The same place with other bytes is another node.
        let other = BlockPtr {
            checksum: [1; 32],
            ..ptr
        };
        assert!(kept.get(&other).is_none());
    }
}

#[test]
fn the_room_is_bounded_and_given_back() {
    let node = |obj| Node::Leaf {
        tree: 9,
        birth: 5,
        items: empty(obj),
    };
    let at = |addr| BlockPtr {
        addr,
        ..BlockPtr::NULL
    };
    let mut kept = Kept::default();
    kept.put(&at(1), &node(1));
    let one = kept.size;
    kept.limit = 3 * one;
    for i in 1..=9 {
        kept.put(&at(i), &node(i));
        assert!(kept.size <= kept.limit);
    }
    assert_eq!(kept.nodes.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
    kept.retain(|addr| addr != 2);
    assert_eq!(kept.size, 2 * one);
    kept.put(&at(9), &node(9));
    assert_eq!(kept.nodes.keys().copied().collect::<Vec<_>>(), [1, 3, 9]);
    kept.retain(|_| false);
    assert_eq!(kept.size, 0);
}
