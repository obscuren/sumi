//! The copy-on-write B-tree (spec §5.2): the chunk tree, the pool tree and every volume's tree
//! are one of these.
//!
//! # Shape
//!
//! A tree is a root node: a leaf (level 0) of `(Key, value)` items, or an interior node (level
//! 1 to `MAX_HEIGHT - 1`) of `(Key, child)` entries whose children are all one level below it.
//! An empty tree is an empty leaf, never a null root.
//!
//! **Separator keys.** An interior entry's key is a *lower bound*: at or below every key under
//! its child, and above every key under the entries before it. The child for a key `k` is the
//! last entry whose key is `<= k` (the first entry when `k` is below them all), and a child's
//! own first key is never below its entry's key. Every change keeps this:
//! - a split gives the new right node's entry that node's first key;
//! - an insert below the first entry's key lowers that key to the new key, at every level it
//!   passes;
//! - a borrow between two siblings gives the right one's entry its new first key;
//! - a merge drops the right sibling's entry (the left one's key still bounds everything);
//! - a removal changes no key.
//!
//! **Fill.** A leaf splits when its 21-byte item heads and values no longer fit a block
//! (4 064 bytes after the header), at the cut that leaves the most bytes on its smaller side
//! (each side at least a quarter of a block). An interior node splits when a 36th entry arrives
//! (`INTERIOR_MAX` is 35): 18 and 18. When a change leaves a node other than the root under a
//! quarter full (by bytes for a leaf, `4 × bytes < 4 064`; by entries for an interior node,
//! `4 × entries < 35`), it merges with a neighbour if both fit one node, else borrows from it
//! until it is a quarter full. A root that is an interior node with one child is replaced by the
//! child. A tree of `MAX_HEIGHT` levels is never made: an insert into a tree whose root is a full
//! interior node at level `MAX_HEIGHT - 1` is `TooBig`.
//!
//! # Copy-on-write
//!
//! A node on disk is never changed. Its first change copies it, and every node above it, into
//! the cache's slab of dirty nodes, keeping its old pointer; a node made by a split is dirty from
//! the start and has none. [`Tree::write_dirty`] writes the dirty nodes bottom-up to new blocks
//! (SYSTEM chunks for the chunk tree, META for every other tree), each parent pointing at its
//! children's new pointers (their checksums, `birth = commit`), and hands back the old pointer of
//! every node replaced or dropped since the last round, each once. It never releases them: the
//! pool frees them once no kept root needs them.
//!
//! # Damage
//!
//! Before a pointer is followed: its kind must be `KIND_NODE`, its block count 1, and its level
//! its parent's minus one (a root's below `MAX_HEIGHT`). The block must then read (else the
//! store's error: `Checksum`, `Decode` or the disk's), start with the node magic (else `Decode`),
//! and carry the pointer's level and the tree's id in its header; the node must decode (else
//! `Decode`) and its keys lie at or above its entry's key and below the next entry's key. Every
//! other failure is `Damaged(Tree)` at the pointer's address. No descent goes deeper than the
//! checked levels allow.
//!
//! # Draining a frozen tree (Task 6)
//!
//! [`drain`] visits a tree nobody changes any more (a removed volume's) node by node, each
//! after every node below it, from a cursor key on, a few at a time: its caller releases what
//! it visits. The cursor means: every subtree whose keys end at or below it (an entry whose
//! next sibling's key, or its parent's end, is `<= cursor`) has been visited whole. A drain
//! stops only before a child, with the cursor at that child's entry key, only after it has
//! visited something (so the cursor only moves forward), and only when the child and every node
//! above it could still be visited within the budget, so a node is never left unvisited after
//! its last child. It also stops before a node that reads the disk's `Io` (a bad sector may
//! read later), whether it has visited anything or not: the cursor goes to that node's entry key
//! unless it is past it already, and stays as it was for the root. Its caller says when to give
//! up on such a node instead, which is then visited unread, as a damaged one is (A4). A resume
//! therefore reads only nodes not visited yet: the root, the path down to the cursor and what
//! comes after it. The budget counts weights: a node weighs 1 (its own
//! block), a leaf what its caller says (a volume's: 1 plus the blocks of the file data it holds,
//! Task 7), known before it is visited because a leaf is read before the check.
//!
//! # The clean cache
//!
//! Nodes read from disk, and nodes just written, are kept up to [`CLEAN_CACHE`], the least
//! recently used going first. An entry is filed under its block's address but served only to a
//! lookup with the very same pointer (checksum, birth, level) for the same tree, so a block that
//! is freed and written again is never served stale. A node leaves the cache when it is copied
//! into the slab. [`Tree::walk`] reads past the cache, from the disk.

mod range;
use crate::allocator::Purpose;
use crate::chunks::{ChunkKind, ChunkMap};
use crate::format::{
    BlockPtr, CHUNK_TREE, INTERIOR_MAX, ITEM_HEAD, KIND_NODE, Key, MAX_HEIGHT, NODE_HEADER,
    NODE_MAGIC, Node, VALUE_MAX,
};
use crate::store::Store;
use crate::{BLOCK, Damage, DamageKind, Disk, Error};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// The most clean nodes the cache keeps.
pub(crate) const CLEAN_CACHE: usize = 1024;

/// Room for a leaf's item heads and values.
const LEAF_ROOM: usize = BLOCK - NODE_HEADER;

/// Where a node is: on disk, or changed in memory (a slot of the cache's slab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeRef {
    Disk(BlockPtr),
    Dirty(usize),
}

/// A changed node's contents; an interior node's children may be dirty themselves.
#[derive(Debug, Clone)]
enum Body {
    Leaf(Vec<(Key, Vec<u8>)>),
    Interior {
        level: u8,
        items: Vec<(Key, NodeRef)>,
    },
}

/// A node of the slab.
#[derive(Debug, Clone)]
struct Dirty {
    body: Body,
    /// The clean node this is a copy of: released when this one is written or dropped.
    old: Option<BlockPtr>,
}

/// A node of the clean cache.
#[derive(Debug, Clone)]
struct Clean {
    ptr: BlockPtr,
    tree: u64,
    node: Node,
    stamp: u64,
}

/// The nodes of every tree of a pool: changed ones (the slab) and clean ones read from disk.
#[derive(Debug, Default, Clone)]
pub(crate) struct NodeCache {
    slab: Vec<Option<Dirty>>,
    vacant: Vec<usize>,
    /// By block address; see the module header for when an entry is served.
    clean: BTreeMap<u64, Clean>,
    /// Use stamp → address, oldest first.
    lru: BTreeMap<u64, u64>,
    clock: u64,
}

impl NodeCache {
    pub(crate) fn new() -> NodeCache {
        NodeCache::default()
    }

    /// Clean nodes held.
    #[cfg(test)]
    pub(crate) fn clean_len(&self) -> usize {
        self.clean.len()
    }

    /// Dirty nodes held, of every tree. Only take empties a slot, pushing
    /// its index once. Only add reuses it, popping that index first.
    pub(crate) fn dirty_len(&self) -> usize {
        self.slab.len() - self.vacant.len()
    }

    fn add(&mut self, dirty: Dirty) -> usize {
        if let Some(i) = self.vacant.pop()
            && let Some(slot) = self.slab.get_mut(i)
        {
            *slot = Some(dirty);
            return i;
        }
        self.slab.push(Some(dirty));
        self.slab.len() - 1
    }

    fn dirty(&self, i: usize) -> Result<&Dirty, Error> {
        self.slab
            .get(i)
            .and_then(Option::as_ref)
            .ok_or(Error::Invalid)
    }

    fn body_mut(&mut self, i: usize) -> Result<&mut Body, Error> {
        self.slab
            .get_mut(i)
            .and_then(Option::as_mut)
            .map(|d| &mut d.body)
            .ok_or(Error::Invalid)
    }

    /// Empties slot `i` and returns what it held.
    fn take(&mut self, i: usize) -> Result<Dirty, Error> {
        let dirty = self
            .slab
            .get_mut(i)
            .and_then(Option::take)
            .ok_or(Error::Invalid)?;
        self.vacant.push(i);
        Ok(dirty)
    }

    fn is_clean_hit(&self, ptr: &BlockPtr, tree: u64) -> bool {
        self.clean
            .get(&ptr.addr)
            .is_some_and(|e| e.ptr == *ptr && e.tree == tree)
    }

    fn touch(&mut self, addr: u64) {
        self.clock = self.clock.wrapping_add(1);
        if let Some(e) = self.clean.get_mut(&addr) {
            self.lru.remove(&e.stamp);
            e.stamp = self.clock;
            self.lru.insert(self.clock, addr);
        }
    }

    fn put_clean(&mut self, ptr: BlockPtr, tree: u64, node: Node) {
        self.drop_clean(ptr.addr);
        self.clock = self.clock.wrapping_add(1);
        self.lru.insert(self.clock, ptr.addr);
        self.clean.insert(
            ptr.addr,
            Clean {
                ptr,
                tree,
                node,
                stamp: self.clock,
            },
        );
        while self.clean.len() > CLEAN_CACHE {
            let Some((_, addr)) = self.lru.pop_first() else {
                break;
            };
            self.clean.remove(&addr);
        }
    }

    fn drop_clean(&mut self, addr: u64) -> Option<Clean> {
        let e = self.clean.remove(&addr)?;
        self.lru.remove(&e.stamp);
        Some(e)
    }
}

/// What a parent knows of a child before reading it: its level (`None` for a root) and the
/// bounds of its keys (`lo` inclusive, `hi` exclusive).
#[derive(Debug, Clone, Copy)]
struct Expect {
    level: Option<u8>,
    lo: Option<Key>,
    hi: Option<Key>,
}

impl Expect {
    const ROOT: Expect = Expect {
        level: None,
        lo: None,
        hi: None,
    };
}

/// A node to visit and what is expected of it.
#[derive(Debug, Clone, Copy)]
struct Child {
    at: NodeRef,
    expect: Expect,
}

/// A range query: `from` inclusive, `to` exclusive, at most `max` items.
struct Span {
    from: Key,
    to: Key,
    max: usize,
}

/// What [`Tree::walk`] calls for every pointer it reaches: the node, or `None` when it is
/// damaged.
pub(crate) type Visit<'a> = dyn FnMut(&BlockPtr, Option<&Node>) -> Result<(), Error> + 'a;

/// What an insert into a subtree gives back: the value it replaced, and the new right node (and
/// its key) if the subtree's top node split.
type Inserted = (Option<Vec<u8>>, Option<(Key, usize)>);

/// What [`join`] did to two siblings.
enum Join {
    /// The right one's items are all in the left one now.
    Merged,
    /// Items moved; the right one's first key is now this.
    Moved(Key),
}

fn damaged(ptr: &BlockPtr, what: DamageKind) -> Error {
    Error::Damaged(Damage {
        addr: ptr.addr,
        what,
        vol: None,
        obj: None,
    })
}

/// The pointer's own checks: a node of one block at the level its parent expects (a root's
/// below `MAX_HEIGHT`), else `Tree`. (Task 9's check makes them too.)
pub(crate) fn node_ptr_ok(ptr: &BlockPtr, level: Option<u8>) -> Result<(), DamageKind> {
    let level_ok = level.is_none_or(|l| ptr.level == l);
    if ptr.kind != KIND_NODE || ptr.blocks != 1 || !level_ok || usize::from(ptr.level) >= MAX_HEIGHT
    {
        return Err(DamageKind::Tree);
    }
    Ok(())
}

fn check_ptr(ptr: &BlockPtr, level: Option<u8>) -> Result<(), Error> {
    node_ptr_ok(ptr, level).map_err(|what| damaged(ptr, what))
}

/// Whether the node's keys lie within the bounds its parent gives it (they are ascending
/// already).
fn within(node: &Node, lo: Option<Key>, hi: Option<Key>) -> bool {
    let (first, last) = match node {
        Node::Leaf { items, .. } => (items.first().map(|e| e.0), items.last().map(|e| e.0)),
        Node::Interior { items, .. } => (items.first().map(|e| e.0), items.last().map(|e| e.0)),
    };
    let below = matches!((first, lo), (Some(f), Some(lo)) if f < lo);
    let above = matches!((last, hi), (Some(l), Some(hi)) if l >= hi);
    !below && !above
}

fn check_bounds(
    node: &Node,
    ptr: &BlockPtr,
    lo: Option<Key>,
    hi: Option<Key>,
) -> Result<(), Error> {
    if !within(node, lo, hi) {
        return Err(damaged(ptr, DamageKind::Tree));
    }
    Ok(())
}

/// The node in `bytes` (read from `ptr` and checked against its checksum) for tree `tree`, with
/// the module header's checks after the read: the node magic (else `Decode`), the pointer's
/// level, birth and the tree's id in its header (else `Tree`), the decode (else its damage), the keys
/// within `lo..hi` (else `Tree`). (Task 9's check makes them too.)
pub(crate) fn decode_node(
    bytes: &[u8],
    ptr: &BlockPtr,
    tree: u64,
    lo: Option<Key>,
    hi: Option<Key>,
) -> Result<Node, DamageKind> {
    let block: &[u8; BLOCK] = bytes.try_into().map_err(|_| DamageKind::Decode)?;
    if block[0..4] != NODE_MAGIC {
        return Err(DamageKind::Decode);
    }
    let mut owner = [0u8; 8];
    owner.copy_from_slice(&block[8..16]);
    if block[4] != ptr.level || u64::from_le_bytes(owner) != tree {
        return Err(DamageKind::Tree);
    }
    let node = Node::decode(block, tree)?;
    if node.birth() != ptr.birth || !within(&node, lo, hi) {
        return Err(DamageKind::Tree);
    }
    Ok(node)
}

/// Reads the node `ptr` names for tree `tree` from the disk, with every check of the module
/// header.
fn read_node<D: Disk>(
    store: &mut Store<D>,
    tree: u64,
    ptr: &BlockPtr,
    expect: Expect,
) -> Result<Node, Error> {
    check_ptr(ptr, expect.level)?;
    let bytes = store.read(ptr)?;
    decode_node(&bytes, ptr, tree, expect.lo, expect.hi).map_err(|what| damaged(ptr, what))
}

/// The node `ptr` names, read past the cache and checked against its pointer
/// and `tree` alone (no key bounds): the rewind preview's tree comparison
/// (pool/rewind.rs), which reads an older root's nodes through the newest
/// root's store and only counts what it reads.
pub(crate) fn read_checked<D: Disk>(
    store: &mut Store<D>,
    tree: u64,
    ptr: &BlockPtr,
) -> Result<Node, Error> {
    read_node(store, tree, ptr, Expect::ROOT)
}

/// The clean node `ptr` names: from the cache, or read, checked and cached.
fn load<'c, D: Disk>(
    cache: &'c mut NodeCache,
    store: &mut Store<D>,
    tree: u64,
    ptr: &BlockPtr,
    expect: Expect,
) -> Result<&'c Node, Error> {
    check_ptr(ptr, expect.level)?;
    if cache.is_clean_hit(ptr, tree) {
        cache.touch(ptr.addr);
    } else {
        let node = read_node(store, tree, ptr, expect)?;
        cache.put_clean(*ptr, tree, node);
    }
    let node = cache
        .clean
        .get(&ptr.addr)
        .map(|e| &e.node)
        .ok_or(Error::Invalid)?;
    check_bounds(node, ptr, expect.lo, expect.hi)?;
    Ok(node)
}

/// Like [`load`], but the node is taken out of the cache (it is about to be copied).
fn load_owned<D: Disk>(
    cache: &mut NodeCache,
    store: &mut Store<D>,
    tree: u64,
    ptr: &BlockPtr,
    expect: Expect,
) -> Result<Node, Error> {
    check_ptr(ptr, expect.level)?;
    if cache.is_clean_hit(ptr, tree)
        && let Some(e) = cache.drop_clean(ptr.addr)
    {
        check_bounds(&e.node, ptr, expect.lo, expect.hi)?;
        return Ok(e.node);
    }
    read_node(store, tree, ptr, expect)
}

/// A clean node's copy for the slab, remembering the pointer it replaces.
fn copy_of(node: Node, old: BlockPtr) -> Dirty {
    let body = match node {
        Node::Leaf { items, .. } => Body::Leaf(items),
        Node::Interior { level, items, .. } => Body::Interior {
            level,
            items: items
                .into_iter()
                .map(|(k, p)| (k, NodeRef::Disk(p)))
                .collect(),
        },
    };
    Dirty {
        body,
        old: Some(old),
    }
}

fn item_bytes(value: &[u8]) -> usize {
    ITEM_HEAD + value.len()
}

fn leaf_bytes(items: &[(Key, Vec<u8>)]) -> usize {
    items.iter().map(|(_, v)| item_bytes(v)).sum()
}

fn leaf_underfull(items: &[(Key, Vec<u8>)]) -> bool {
    leaf_bytes(items) * 4 < LEAF_ROOM
}

fn interior_underfull(entries: usize) -> bool {
    entries * 4 < INTERIOR_MAX
}

/// The position of the child that holds `key`: the last entry at or below it, else the first.
fn child_pos<T>(items: &[(Key, T)], key: &Key) -> usize {
    items.partition_point(|(k, _)| k <= key).saturating_sub(1)
}

/// Entry `pos` of an interior node at `level` whose own keys end below `hi`, as a child to
/// visit.
fn child_at<T>(
    items: &[(Key, T)],
    level: u8,
    hi: Option<Key>,
    pos: usize,
    to_ref: impl Fn(&T) -> NodeRef,
) -> Result<Child, Error> {
    let (lo, child) = items.get(pos).ok_or(Error::Invalid)?;
    Ok(Child {
        at: to_ref(child),
        expect: Expect {
            level: Some(level.checked_sub(1).ok_or(Error::Invalid)?),
            lo: Some(*lo),
            hi: items.get(pos + 1).map(|e| e.0).or(hi),
        },
    })
}

/// The children of an interior node whose key spans meet `span` (all of them without one).
fn children_in<T>(
    items: &[(Key, T)],
    level: u8,
    hi: Option<Key>,
    span: Option<&Span>,
    to_ref: impl Fn(&T) -> NodeRef,
) -> Result<Vec<Child>, Error> {
    let start = span.map_or(0, |s| child_pos(items, &s.from));
    let mut out = Vec::new();
    for (pos, (k, _)) in items.iter().enumerate().skip(start) {
        if pos > start && span.is_some_and(|s| *k >= s.to) {
            break;
        }
        out.push(child_at(items, level, hi, pos, &to_ref)?);
    }
    Ok(out)
}

fn find(items: &[(Key, Vec<u8>)], key: &Key) -> Option<Vec<u8>> {
    let i = items.binary_search_by(|(k, _)| k.cmp(key)).ok()?;
    items.get(i).map(|(_, v)| v.clone())
}

/// A leaf's items in `span`, appended to `out` up to its limit.
fn take_span(items: &[(Key, Vec<u8>)], span: &Span, out: &mut Vec<(Key, Vec<u8>)>) {
    let start = items.partition_point(|(k, _)| *k < span.from);
    for (k, v) in items.iter().skip(start) {
        if *k >= span.to || out.len() >= span.max {
            break;
        }
        out.push((*k, v.clone()));
    }
}

/// Splits a leaf that no longer fits at the cut leaving the most bytes on its smaller side, and
/// returns the right half. With items of at most `ITEM_HEAD + VALUE_MAX` bytes and less than a
/// block and an item in all, both halves fit and hold at least a quarter of a block.
fn split_leaf(items: &mut Vec<(Key, Vec<u8>)>) -> Result<Vec<(Key, Vec<u8>)>, Error> {
    let n = items.len();
    if n < 2 {
        return Err(Error::Invalid);
    }
    let total = leaf_bytes(items);
    let mut best = (0, 1);
    let mut left = 0;
    for (i, (_, v)) in items.iter().enumerate().take(n - 1) {
        left += item_bytes(v);
        let smaller = left.min(total - left);
        if smaller > best.0 {
            best = (smaller, i + 1);
        }
    }
    Ok(items.split_off(best.1))
}

/// Two neighbours, one of them under a quarter full: merges them when they fit one node, else
/// moves items from the fuller one until the other is a quarter full.
fn join(left: &mut Body, right: &mut Body) -> Result<Join, Error> {
    match (left, right) {
        (Body::Leaf(a), Body::Leaf(b)) => {
            if leaf_bytes(a) + leaf_bytes(b) <= LEAF_ROOM {
                a.append(b);
                return Ok(Join::Merged);
            }
            if leaf_underfull(a) {
                while leaf_underfull(a) && b.len() > 1 {
                    a.push(b.remove(0));
                }
            } else {
                while leaf_underfull(b) && a.len() > 1 {
                    let Some(item) = a.pop() else { break };
                    b.insert(0, item);
                }
            }
            b.first().map(|e| Join::Moved(e.0)).ok_or(Error::Invalid)
        }
        (
            Body::Interior {
                level: la,
                items: a,
            },
            Body::Interior {
                level: lb,
                items: b,
            },
        ) if la == lb => {
            if a.len() + b.len() <= INTERIOR_MAX {
                a.append(b);
                return Ok(Join::Merged);
            }
            if interior_underfull(a.len()) {
                while interior_underfull(a.len()) && b.len() > 1 {
                    a.push(b.remove(0));
                }
            } else {
                while interior_underfull(b.len()) && a.len() > 1 {
                    let Some(entry) = a.pop() else { break };
                    b.insert(0, entry);
                }
            }
            b.first().map(|e| Join::Moved(e.0)).ok_or(Error::Invalid)
        }
        _ => Err(Error::Invalid),
    }
}

fn is_underfull(cache: &NodeCache, i: usize) -> Result<bool, Error> {
    Ok(match &cache.dirty(i)?.body {
        Body::Leaf(items) => leaf_underfull(items),
        Body::Interior { items, .. } => interior_underfull(items.len()),
    })
}

/// The format's node for a dirty one whose children are all written.
fn to_node(body: &Body, tree: u64, birth: u64) -> Result<Node, Error> {
    Ok(match body {
        Body::Leaf(items) => Node::Leaf {
            tree,
            birth,
            items: items.clone(),
        },
        Body::Interior { level, items } => Node::Interior {
            tree,
            birth,
            level: *level,
            items: items
                .iter()
                .map(|(k, r)| match r {
                    NodeRef::Disk(p) => Ok((*k, *p)),
                    NodeRef::Dirty(_) => Err(Error::Invalid),
                })
                .collect::<Result<_, _>>()?,
        },
    })
}

fn range_in<D: Disk>(
    cache: &mut NodeCache,
    store: &mut Store<D>,
    tree: u64,
    at: Child,
    span: &Span,
    out: &mut Vec<(Key, Vec<u8>)>,
    depth: usize,
) -> Result<(), Error> {
    if depth > MAX_HEIGHT {
        return Err(Error::Invalid);
    }
    let next = match at.at {
        NodeRef::Dirty(i) => match &cache.dirty(i)?.body {
            Body::Leaf(items) => {
                take_span(items, span, out);
                return Ok(());
            }
            Body::Interior { level, items } => {
                children_in(items, *level, at.expect.hi, Some(span), |r| *r)?
            }
        },
        NodeRef::Disk(ptr) => match load(cache, store, tree, &ptr, at.expect)? {
            Node::Leaf { items, .. } => {
                take_span(items, span, out);
                return Ok(());
            }
            Node::Interior { level, items, .. } => {
                children_in(items, *level, at.expect.hi, Some(span), |p| {
                    NodeRef::Disk(*p)
                })?
            }
        },
    };
    for child in next {
        if out.len() >= span.max {
            break;
        }
        range_in(cache, store, tree, child, span, out, depth + 1)?;
    }
    Ok(())
}

/// Give the visitor this node's map without keeping a second index of
/// physical profiles while the walk has exclusive access to the store.
type MappedVisit<'a> = dyn FnMut(&BlockPtr, Option<&Node>, &ChunkMap) -> Result<(), Error> + 'a;

fn walk_node<D: Disk>(
    cache: &NodeCache,
    store: &mut Store<D>,
    tree: u64,
    at: Child,
    f: &mut MappedVisit<'_>,
) -> Result<Vec<Child>, Error> {
    match at.at {
        NodeRef::Dirty(i) => match &cache.dirty(i)?.body {
            Body::Leaf(_) => Ok(Vec::new()),
            Body::Interior { level, items } => {
                children_in(items, *level, at.expect.hi, None, |r| *r)
            }
        },
        NodeRef::Disk(ptr) => match read_node(store, tree, &ptr, at.expect) {
            Ok(node) => {
                f(&ptr, Some(&node), store.chunks())?;
                match &node {
                    Node::Leaf { .. } => Ok(Vec::new()),
                    Node::Interior { level, items, .. } => {
                        children_in(items, *level, at.expect.hi, None, |p| NodeRef::Disk(*p))
                    }
                }
            }
            Err(Error::Damaged(_)) => {
                f(&ptr, None, store.chunks())?;
                Ok(Vec::new())
            }
            Err(e) => Err(e),
        },
    }
}

/// What a [`drain`] does with a node that reads the disk's `Io`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OnIo<'a> {
    /// The drain stops before it ([`DrainEnd::Stalled`]), unless its address is one of these
    /// (nodes given up): those are visited unread, as a node that does not read is.
    Stall { give_up: &'a [u64] },
    /// Every such node is visited unread (the tests' listings of what a dead tree holds).
    #[cfg(test)]
    Skip,
}

impl OnIo<'_> {
    /// Whether the node at `addr`, reading `Io`, is visited unread.
    fn skips(self, addr: u64) -> bool {
        match self {
            OnIo::Stall { give_up } => give_up.contains(&addr),
            #[cfg(test)]
            OnIo::Skip => true,
        }
    }
}

/// Where a [`drain`] is: the tree, the cursor, what the visits so far weighed and the most they
/// may, what a node reading `Io` gets, and the node it stopped at.
struct DrainState<'w> {
    tree: u64,
    cursor: Key,
    used: u64,
    budget: u64,
    weigh: &'w Weigh<'w>,
    on_io: OnIo<'w>,
    stalled: Option<u64>,
}

impl DrainState<'_> {
    /// What visiting `node` costs (1 for a node that does not read).
    fn cost(&self, node: Option<&Node>) -> u64 {
        node.map_or(1, |n| (self.weigh)(n).max(1))
    }

    /// Stops the drain before the node at `ptr` (expected as `expect`), which read `Io`: the
    /// cursor goes to its entry key, never back. Returns `false` (not done).
    fn stall(&mut self, ptr: &BlockPtr, expect: Expect) -> bool {
        self.stalled = Some(ptr.addr);
        self.cursor = expect.lo.map_or(self.cursor, |lo| lo.max(self.cursor));
        false
    }
}

/// How a [`drain`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainEnd {
    /// The root was visited: the tree is done.
    Done,
    /// The budget ran out; the cursor says where to go on.
    More,
    /// The node at `addr` read the disk's `Io` and was not visited; the cursor is not past it.
    Stalled { addr: u64 },
}

/// A persisted removal can resume only at a child boundary left by
/// `drain_in`. Read just its ancestor path, never a released child.
pub(crate) fn validate_drain_cursor<D: Disk>(
    store: &mut Store<D>,
    tree: u64,
    mut ptr: BlockPtr,
    cursor: Key,
) -> Result<(), Error> {
    let mut expect = Expect::ROOT;
    for _ in 0..MAX_HEIGHT {
        let Node::Interior { items, level, .. } = read_node(store, tree, &ptr, expect)? else {
            return Err(damaged(&ptr, DamageKind::Tree));
        };
        let child = child_at(&items, level, expect.hi, child_pos(&items, &cursor), |p| {
            NodeRef::Disk(*p)
        })?;
        match child.expect.lo {
            Some(lo) if lo == cursor => return Ok(()),
            Some(lo) if lo < cursor && child.expect.level != Some(0) => {}
            _ => return Err(damaged(&ptr, DamageKind::Tree)),
        }
        let NodeRef::Disk(p) = child.at else {
            return Err(Error::Invalid);
        };
        ptr = p;
        expect = child.expect;
    }
    Err(damaged(&ptr, DamageKind::Tree))
}

/// What [`drain`] calls for every node it visits: its pointer, and the node (`None` when no copy
/// of it reads: it is visited, and nothing below it).
pub(crate) type Drained<'a> = dyn FnMut(&BlockPtr, Option<&Node>) -> Result<(), Error> + 'a;

/// What visiting a node costs a [`drain`]'s budget: at least 1 (its own block); a volume's leaf
/// also counts the file data it holds (data.rs).
pub(crate) type Weigh<'a> = dyn Fn(&Node) -> u64 + 'a;

/// Visits the nodes of the frozen tree `tree` (root `root`) that come at or after `cursor`,
/// each after every node below it (module header), while what they weigh (`weigh`, at least 1
/// a node; 1 for a node that does not read) stays within `budget`: a leaf is read before it is
/// visited, so its weight is known first. The first visit always goes ahead, with what it
/// completes above it (at most `MAX_HEIGHT` visits whatever the budget), unless a node reads
/// `Io`. Returns [`DrainEnd::Done`] once the root is visited; otherwise `cursor` says where to
/// go on. A node that does not read as `tree`'s (`Damaged`) is visited without its children,
/// and so is one that reads the disk's `Io` when `on_io` skips it ([`OnIo`]: a node given up,
/// or every one). Any other node reading `Io` is not visited: the drain stops before it,
/// [`DrainEnd::Stalled`], with `cursor` at its entry key (as it was, for the root, or when the
/// cursor is past that key already). Any other error is returned (`cursor` is then as it
/// was).
#[allow(clippy::too_many_arguments)]
pub(crate) fn drain<D: Disk>(
    store: &mut Store<D>,
    tree: u64,
    root: &BlockPtr,
    cursor: &mut Key,
    budget: u64,
    weigh: &Weigh<'_>,
    on_io: OnIo<'_>,
    f: &mut Drained<'_>,
) -> Result<DrainEnd, Error> {
    let mut st = DrainState {
        tree,
        cursor: *cursor,
        used: 0,
        budget,
        weigh,
        on_io,
        stalled: None,
    };
    let Reached::Visit(node) = read_drained(store, &st, root, Expect::ROOT)? else {
        return Ok(DrainEnd::Stalled { addr: root.addr });
    };
    let done = drain_in(store, root, Expect::ROOT, node, 0, &mut st, f)?;
    *cursor = st.cursor;
    Ok(match (done, st.stalled) {
        (true, _) => DrainEnd::Done,
        (false, Some(addr)) => DrainEnd::Stalled { addr },
        (false, None) => DrainEnd::More,
    })
}

/// A node as a drain reads it.
enum Reached {
    /// The node, or `None` when it does not read and is visited without its children.
    Visit(Option<Node>),
    /// It read the disk's `Io` and the drain does not skip it: the drain stops before it.
    Stall,
}

/// The node at `ptr` for a drain: `Visit(None)` when it does not read (`Damaged`, or the disk's
/// `Io` when the drain's [`OnIo`] skips it), `Stall` when it reads `Io` otherwise.
fn read_drained<D: Disk>(
    store: &mut Store<D>,
    st: &DrainState,
    ptr: &BlockPtr,
    expect: Expect,
) -> Result<Reached, Error> {
    match read_node(store, st.tree, ptr, expect) {
        Ok(node) => Ok(Reached::Visit(Some(node))),
        Err(Error::Damaged(_)) => Ok(Reached::Visit(None)),
        Err(Error::Disk(crate::DiskError::Io)) if st.on_io.skips(ptr.addr) => {
            Ok(Reached::Visit(None))
        }
        Err(Error::Disk(crate::DiskError::Io)) => Ok(Reached::Stall),
        Err(e) => Err(e),
    }
}

/// Drains the subtree of `node` (read from `ptr`).
fn drain_in<D: Disk>(
    store: &mut Store<D>,
    ptr: &BlockPtr,
    expect: Expect,
    node: Option<Node>,
    depth: usize,
    st: &mut DrainState,
    f: &mut Drained<'_>,
) -> Result<bool, Error> {
    if depth >= MAX_HEIGHT {
        return Err(Error::Invalid);
    }
    if let Some(Node::Interior { level, items, .. }) = &node {
        let kids = children_in(items, *level, expect.hi, None, |p| NodeRef::Disk(*p))?;
        for child in kids {
            if child.expect.hi.is_some_and(|h| h <= st.cursor) {
                continue;
            }
            let NodeRef::Disk(p) = child.at else {
                return Err(Error::Invalid);
            };
            // A leaf is read first and weighed; an interior child costs 1 when it completes
            // (its children are weighed as it reaches them).
            let (leaf, cost) = if child.expect.level == Some(0) {
                let Reached::Visit(leaf) = read_drained(store, st, &p, child.expect)? else {
                    return Ok(st.stall(&p, child.expect));
                };
                let cost = st.cost(leaf.as_ref());
                (Some(leaf), cost)
            } else {
                (None, 1)
            };
            // The child, and every node from it up to the root, may complete.
            let worst = st
                .used
                .saturating_add(cost)
                .saturating_add(depth as u64 + 1);
            if st.used > 0 && worst > st.budget {
                st.cursor = child.expect.lo.ok_or(Error::Invalid)?;
                return Ok(false);
            }
            let below = match leaf {
                Some(leaf) => leaf,
                None => match read_drained(store, st, &p, child.expect)? {
                    Reached::Visit(node) => node,
                    Reached::Stall => return Ok(st.stall(&p, child.expect)),
                },
            };
            if !drain_in(store, &p, child.expect, below, depth + 1, st, f)? {
                return Ok(false);
            }
        }
    }
    f(ptr, node.as_ref())?;
    st.used = st.used.saturating_add(st.cost(node.as_ref()));
    Ok(true)
}

/// One tree: its id, its root, and the old pointers of nodes replaced or dropped since the last
/// [`Tree::write_dirty`]. Its dirty nodes live in the [`NodeCache`] it changed them through, so
/// a tree is always used with the same cache; a tree dropped while dirty leaves its dirty nodes
/// in that cache's slab.
#[derive(Debug, Clone)]
pub(crate) struct Tree {
    pub(crate) id: u64,
    pub(crate) root: NodeRef,
    freed: Vec<BlockPtr>,
}

impl Tree {
    /// An empty tree: a dirty empty leaf.
    pub(crate) fn new_empty(id: u64, cache: &mut NodeCache) -> Tree {
        let root = cache.add(Dirty {
            body: Body::Leaf(Vec::new()),
            old: None,
        });
        Tree {
            id,
            root: NodeRef::Dirty(root),
            freed: Vec::new(),
        }
    }

    /// The tree whose root is on disk at `root`; nothing is read until it is used.
    pub(crate) fn open(id: u64, root: BlockPtr) -> Tree {
        Tree {
            id,
            root: NodeRef::Disk(root),
            freed: Vec::new(),
        }
    }

    /// Gives the tree up without writing it: its dirty nodes leave the cache's slab. The old
    /// pointers it holds are nodes of its last written root, which its owner frees from there.
    pub(crate) fn discard(self, cache: &mut NodeCache) {
        let mut todo = vec![self.root];
        while let Some(at) = todo.pop() {
            if let NodeRef::Dirty(i) = at
                && let Ok(d) = cache.take(i)
                && let Body::Interior { items, .. } = d.body
            {
                todo.extend(items.into_iter().map(|e| e.1));
            }
        }
    }

    /// Whether the next [`Tree::write_dirty`] has anything to write or release.
    pub(crate) fn is_dirty(&self) -> bool {
        matches!(self.root, NodeRef::Dirty(_)) || !self.freed.is_empty()
    }

    /// The value under `key`.
    pub(crate) fn get<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        key: &Key,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut at = Child {
            at: self.root,
            expect: Expect::ROOT,
        };
        // Each step goes one checked level down; a root is below MAX_HEIGHT.
        for _ in 0..=MAX_HEIGHT {
            at = match at.at {
                NodeRef::Dirty(i) => match &cache.dirty(i)?.body {
                    Body::Leaf(items) => return Ok(find(items, key)),
                    Body::Interior { level, items } => {
                        child_at(items, *level, at.expect.hi, child_pos(items, key), |r| *r)?
                    }
                },
                NodeRef::Disk(ptr) => match load(cache, store, self.id, &ptr, at.expect)? {
                    Node::Leaf { items, .. } => return Ok(find(items, key)),
                    Node::Interior { level, items, .. } => {
                        child_at(items, *level, at.expect.hi, child_pos(items, key), |p| {
                            NodeRef::Disk(*p)
                        })?
                    }
                },
            };
        }
        Err(Error::Invalid)
    }

    /// The greatest key in the tree: one descent along its right edge (`None` for an empty tree).
    pub(crate) fn last_key<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
    ) -> Result<Option<Key>, Error> {
        let end = Key {
            obj: u64::MAX,
            ty: u8::MAX,
            off: u64::MAX,
        };
        let mut at = Child {
            at: self.root,
            expect: Expect::ROOT,
        };
        for _ in 0..=MAX_HEIGHT {
            at = match at.at {
                NodeRef::Dirty(i) => match &cache.dirty(i)?.body {
                    Body::Leaf(items) => return Ok(items.last().map(|(k, _)| *k)),
                    Body::Interior { level, items } => {
                        child_at(items, *level, at.expect.hi, child_pos(items, &end), |r| *r)?
                    }
                },
                NodeRef::Disk(ptr) => match load(cache, store, self.id, &ptr, at.expect)? {
                    Node::Leaf { items, .. } => return Ok(items.last().map(|(k, _)| *k)),
                    Node::Interior { level, items, .. } => {
                        child_at(items, *level, at.expect.hi, child_pos(items, &end), |p| {
                            NodeRef::Disk(*p)
                        })?
                    }
                },
            };
        }
        Err(Error::Invalid)
    }

    /// Sets `key` to `value` and returns the value it replaces. `TooBig` for a value over
    /// `VALUE_MAX`, or when the tree would reach `MAX_HEIGHT` levels; nothing changes then.
    pub(crate) fn insert<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        key: Key,
        value: &[u8],
    ) -> Result<Option<Vec<u8>>, Error> {
        if value.len() > VALUE_MAX || self.root_is_full_at_the_top(cache, store)? {
            return Err(Error::TooBig);
        }
        let root = self.dirty_root(cache, store)?;
        let (old, split) = self.insert_in(cache, store, root, key, value, None, 0)?;
        if let Some((sep, right)) = split {
            let (level, first) = match &cache.dirty(root)?.body {
                Body::Leaf(items) => (0, items.first().map(|e| e.0)),
                Body::Interior { level, items } => (*level, items.first().map(|e| e.0)),
            };
            let level = level.checked_add(1).ok_or(Error::Invalid)?;
            let first = first.ok_or(Error::Invalid)?;
            let top = cache.add(Dirty {
                body: Body::Interior {
                    level,
                    items: vec![(first, NodeRef::Dirty(root)), (sep, NodeRef::Dirty(right))],
                },
                old: None,
            });
            self.root = NodeRef::Dirty(top);
        } else {
            // A replace that shrank a value may have merged the root's last two children.
            self.collapse(cache)?;
        }
        Ok(old)
    }

    /// Removes `key` and returns its value. A key that is not there changes nothing.
    pub(crate) fn remove<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        key: &Key,
    ) -> Result<Option<Vec<u8>>, Error> {
        if self.get(cache, store, key)?.is_none() {
            return Ok(None);
        }
        let root = self.dirty_root(cache, store)?;
        let old = self.remove_in(cache, store, root, key, None, 0)?;
        self.collapse(cache)?;
        Ok(old)
    }

    /// The items from `from` (inclusive) to `to` (exclusive), at most `max`, in key order.
    // For the tests, and Task 6's directory listings.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn range<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        from: &Key,
        to: &Key,
        max: usize,
    ) -> Result<Vec<(Key, Vec<u8>)>, Error> {
        let mut out = Vec::new();
        if max == 0 || from >= to {
            return Ok(out);
        }
        let span = Span {
            from: *from,
            to: *to,
            max,
        };
        let root = Child {
            at: self.root,
            expect: Expect::ROOT,
        };
        range_in(cache, store, self.id, root, &span, &mut out, 0)?;
        Ok(out)
    }

    /// Writes every dirty node bottom-up as commit `commit`, allocating with `purpose` (a
    /// commit's writes draw on what the calls reserved: `Freeing`), and returns the new root
    /// pointer; pushes onto `released` the old pointer of every node replaced or dropped since
    /// the last call, each once. With nothing dirty: the current root, nothing released. On an
    /// error the nodes written so far stay written (their parents point at them) and their old
    /// pointers wait for the next call.
    pub(crate) fn write_dirty<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        commit: u64,
        released: &mut Vec<BlockPtr>,
        purpose: Purpose,
    ) -> Result<BlockPtr, Error> {
        let root = match self.root {
            NodeRef::Disk(ptr) => ptr,
            NodeRef::Dirty(i) => {
                let ptr = self.write_node(cache, store, i, commit, 0, purpose)?;
                self.root = NodeRef::Disk(ptr);
                ptr
            }
        };
        released.append(&mut self.freed);
        Ok(root)
    }

    /// Calls `f` for every pointer the tree reaches, a node before its children, with the node
    /// read from disk (past the cache) and checked; `None` when it is damaged, whose children
    /// are then not visited. Dirty nodes have no pointer and are only passed through. A disk
    /// error, or an error from `f`, ends the walk.
    pub(crate) fn walk<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        f: &mut Visit<'_>,
    ) -> Result<(), Error> {
        crate::check::finish(self.walk_steps(cache, store, &mut |ptr, node, _| f(ptr, node)))
    }

    /// Same preorder as walk, yielding before each node. Keep only the
    /// unvisited siblings on the path from the root to the current node.
    pub(crate) async fn walk_steps<D: Disk>(
        &self,
        cache: &NodeCache,
        store: &mut Store<D>,
        f: &mut MappedVisit<'_>,
    ) -> Result<(), Error> {
        let root = Child {
            at: self.root,
            expect: Expect::ROOT,
        };
        let mut todo = vec![(root, 0)];
        while let Some((at, depth)) = todo.pop() {
            if depth > MAX_HEIGHT {
                return Err(Error::Invalid);
            }
            crate::check::checkpoint().await;
            let children = walk_node(cache, store, self.id, at, f)?;
            todo.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
        Ok(())
    }

    /// Whether the root is an interior node at the top level with no room for another entry.
    fn root_is_full_at_the_top<D: Disk>(
        &self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
    ) -> Result<bool, Error> {
        let top = MAX_HEIGHT - 1;
        Ok(match self.root {
            NodeRef::Dirty(i) => match &cache.dirty(i)?.body {
                Body::Interior { level, items } => {
                    usize::from(*level) >= top && items.len() >= INTERIOR_MAX
                }
                Body::Leaf(_) => false,
            },
            NodeRef::Disk(ptr) if usize::from(ptr.level) >= top => {
                match load(cache, store, self.id, &ptr, Expect::ROOT)? {
                    Node::Interior { items, .. } => items.len() >= INTERIOR_MAX,
                    Node::Leaf { .. } => false,
                }
            }
            NodeRef::Disk(_) => false,
        })
    }

    /// The root, copied into the slab if it is clean.
    fn dirty_root<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
    ) -> Result<usize, Error> {
        match self.root {
            NodeRef::Dirty(i) => Ok(i),
            NodeRef::Disk(ptr) => {
                let node = load_owned(cache, store, self.id, &ptr, Expect::ROOT)?;
                let i = cache.add(copy_of(node, ptr));
                self.root = NodeRef::Dirty(i);
                Ok(i)
            }
        }
    }

    /// Child `pos` of the dirty interior node `parent` (whose keys end below `hi`), copied into
    /// the slab if it is clean.
    fn dirty_child<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        parent: usize,
        pos: usize,
        hi: Option<Key>,
    ) -> Result<usize, Error> {
        let child = match &cache.dirty(parent)?.body {
            Body::Interior { level, items } => child_at(items, *level, hi, pos, |r| *r)?,
            Body::Leaf(_) => return Err(Error::Invalid),
        };
        let ptr = match child.at {
            NodeRef::Dirty(i) => return Ok(i),
            NodeRef::Disk(ptr) => ptr,
        };
        let node = load_owned(cache, store, self.id, &ptr, child.expect)?;
        let i = cache.add(copy_of(node, ptr));
        match cache.body_mut(parent)? {
            Body::Interior { items, .. } => {
                items.get_mut(pos).ok_or(Error::Invalid)?.1 = NodeRef::Dirty(i);
            }
            Body::Leaf(_) => return Err(Error::Invalid),
        }
        Ok(i)
    }

    /// Inserts into the subtree of dirty node `at` (whose keys end below `hi`); returns the old
    /// value and, if `at` split, the new right node and its key.
    #[allow(clippy::too_many_arguments)]
    fn insert_in<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        at: usize,
        key: Key,
        value: &[u8],
        hi: Option<Key>,
        depth: usize,
    ) -> Result<Inserted, Error> {
        if depth > MAX_HEIGHT {
            return Err(Error::Invalid);
        }
        let (pos, below) = match cache.body_mut(at)? {
            Body::Leaf(items) => {
                let old = match items.binary_search_by(|(k, _)| k.cmp(&key)) {
                    Ok(i) => {
                        let item = items.get_mut(i).ok_or(Error::Invalid)?;
                        Some(core::mem::replace(&mut item.1, value.to_vec()))
                    }
                    Err(i) => {
                        items.insert(i, (key, value.to_vec()));
                        None
                    }
                };
                if leaf_bytes(items) <= LEAF_ROOM {
                    return Ok((old, None));
                }
                let right = split_leaf(items)?;
                let sep = right.first().map(|e| e.0).ok_or(Error::Invalid)?;
                let right = cache.add(Dirty {
                    body: Body::Leaf(right),
                    old: None,
                });
                return Ok((old, Some((sep, right))));
            }
            Body::Interior { items, .. } => {
                let pos = child_pos(items, &key);
                // Below every key: the first entry's key comes down to it (module header).
                if let Some(first) = items.first_mut()
                    && key < first.0
                {
                    first.0 = key;
                }
                (pos, items.get(pos + 1).map(|e| e.0).or(hi))
            }
        };
        let child = self.dirty_child(cache, store, at, pos, hi)?;
        let (old, split) = self.insert_in(cache, store, child, key, value, below, depth + 1)?;
        let Some((sep, right)) = split else {
            if is_underfull(cache, child)? {
                self.rebalance(cache, store, at, pos, hi)?;
            }
            return Ok((old, None));
        };
        let Body::Interior { level, items } = cache.body_mut(at)? else {
            return Err(Error::Invalid);
        };
        let level = *level;
        if pos >= items.len() {
            return Err(Error::Invalid);
        }
        items.insert(pos + 1, (sep, NodeRef::Dirty(right)));
        if items.len() <= INTERIOR_MAX {
            return Ok((old, None));
        }
        let half = items.split_off(items.len() / 2);
        let sep = half.first().map(|e| e.0).ok_or(Error::Invalid)?;
        let right = cache.add(Dirty {
            body: Body::Interior { level, items: half },
            old: None,
        });
        Ok((old, Some((sep, right))))
    }

    /// Removes `key` from the subtree of dirty node `at` (whose keys end below `hi`).
    fn remove_in<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        at: usize,
        key: &Key,
        hi: Option<Key>,
        depth: usize,
    ) -> Result<Option<Vec<u8>>, Error> {
        if depth > MAX_HEIGHT {
            return Err(Error::Invalid);
        }
        let (pos, below) = match cache.body_mut(at)? {
            Body::Leaf(items) => {
                return Ok(match items.binary_search_by(|(k, _)| k.cmp(key)) {
                    Ok(i) => Some(items.remove(i).1),
                    Err(_) => None,
                });
            }
            Body::Interior { items, .. } => {
                let pos = child_pos(items, key);
                (pos, items.get(pos + 1).map(|e| e.0).or(hi))
            }
        };
        let child = self.dirty_child(cache, store, at, pos, hi)?;
        let old = self.remove_in(cache, store, child, key, below, depth + 1)?;
        if is_underfull(cache, child)? {
            self.rebalance(cache, store, at, pos, hi)?;
        }
        Ok(old)
    }

    /// Child `pos` of dirty interior node `parent` is under a quarter full: merges it with a
    /// neighbour (the one before it, else the one after) or borrows from it.
    fn rebalance<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        parent: usize,
        pos: usize,
        hi: Option<Key>,
    ) -> Result<(), Error> {
        let n = match &cache.dirty(parent)?.body {
            Body::Interior { items, .. } => items.len(),
            Body::Leaf(_) => return Err(Error::Invalid),
        };
        if n < 2 {
            // No neighbour: only a root has one child, and it is collapsed.
            return Ok(());
        }
        let l = pos.saturating_sub(1).min(n - 2);
        let r = l + 1;
        let li = self.dirty_child(cache, store, parent, l, hi)?;
        let ri = self.dirty_child(cache, store, parent, r, hi)?;
        let mut left = core::mem::replace(cache.body_mut(li)?, Body::Leaf(Vec::new()));
        let mut right = core::mem::replace(cache.body_mut(ri)?, Body::Leaf(Vec::new()));
        let joined = join(&mut left, &mut right);
        *cache.body_mut(li)? = left;
        *cache.body_mut(ri)? = right;
        let Body::Interior { items, .. } = cache.body_mut(parent)? else {
            return Err(Error::Invalid);
        };
        match joined? {
            Join::Merged => {
                if r < items.len() {
                    items.remove(r);
                }
                let gone = cache.take(ri)?;
                self.freed.extend(gone.old);
            }
            Join::Moved(first) => {
                items.get_mut(r).ok_or(Error::Invalid)?.0 = first;
            }
        }
        Ok(())
    }

    /// While the root is an interior node with one child, the child becomes the root.
    fn collapse(&mut self, cache: &mut NodeCache) -> Result<(), Error> {
        for _ in 0..MAX_HEIGHT {
            let NodeRef::Dirty(i) = self.root else {
                return Ok(());
            };
            let only = match &cache.dirty(i)?.body {
                Body::Interior { items, .. } if items.len() == 1 => {
                    items.first().map(|e| e.1).ok_or(Error::Invalid)?
                }
                _ => return Ok(()),
            };
            let gone = cache.take(i)?;
            self.freed.extend(gone.old);
            self.root = only;
        }
        Ok(())
    }

    /// Writes dirty node `at` after its dirty children and returns its new pointer.
    fn write_node<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        at: usize,
        commit: u64,
        depth: usize,
        purpose: Purpose,
    ) -> Result<BlockPtr, Error> {
        if depth > MAX_HEIGHT {
            return Err(Error::Invalid);
        }
        let n = match &cache.dirty(at)?.body {
            Body::Interior { items, .. } => items.len(),
            Body::Leaf(_) => 0,
        };
        for pos in 0..n {
            let child = match &cache.dirty(at)?.body {
                Body::Interior { items, .. } => items.get(pos).map(|e| e.1),
                Body::Leaf(_) => None,
            };
            let Some(NodeRef::Dirty(c)) = child else {
                continue;
            };
            let ptr = self.write_node(cache, store, c, commit, depth + 1, purpose)?;
            match cache.body_mut(at)? {
                Body::Interior { items, .. } => {
                    items.get_mut(pos).ok_or(Error::Invalid)?.1 = NodeRef::Disk(ptr);
                }
                Body::Leaf(_) => return Err(Error::Invalid),
            }
        }
        let node = to_node(&cache.dirty(at)?.body, self.id, commit)?;
        let bytes = node.encode()?;
        let kind = if self.id == CHUNK_TREE {
            ChunkKind::System
        } else {
            ChunkKind::Meta
        };
        let ptr = store.write_new(kind, &bytes, commit, node.level(), KIND_NODE, purpose)?;
        let done = cache.take(at)?;
        self.freed.extend(done.old);
        cache.put_clean(ptr, self.id, node);
        Ok(ptr)
    }
}

#[test]
fn dirty_count_tracks_discard_reuse_and_trial_isolation() {
    let mut cache = NodeCache::new();
    let first = Tree::new_empty(1, &mut cache);
    let second = Tree::new_empty(2, &mut cache);
    assert_eq!(cache.dirty_len(), 2);
    first.discard(&mut cache);
    assert!(matches!(cache.take(0), Err(Error::Invalid)));
    assert_eq!(cache.dirty_len(), 1);
    let mut trial = cache.clone();
    let third = Tree::new_empty(3, &mut trial);
    assert_eq!(trial.slab.len(), 2);
    assert_eq!(trial.dirty_len(), 2);
    third.discard(&mut trial);
    second.discard(&mut cache);
    assert_eq!(cache.dirty_len(), 0);
    assert_eq!(trial.dirty_len(), 1);
}
