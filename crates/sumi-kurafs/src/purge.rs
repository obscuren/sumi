//! Offline and exclusive-writer purge planning. A Review is never an
//! authority to write. A read-only adapter protects the original pool
//! throughout inspection. Publication has its own recovery protocol.
use crate::{
    BLOCK, Disk, DiskError, Error, Guid, MIN_POOL_BYTES, Mode, ObjKind, Pool, ROOT_OBJ, VolId,
    VolumeKind,
    btree::Tree,
    data::decode_extent,
    dir::{check_name, decode_entry},
    format::{
        BlockPtr, DeviceEntry, FORMAT_VERSION, Key, Label, Node, STAGE6, Slot, TY_CLONE,
        TY_DIR_ENTRY, TY_EXTENT, TY_INLINE, TY_INODE,
        history::{Kind, Shared, clear_fence, fence_blocks},
        ledger::{Device, Ledger},
    },
    integrity::TY_INTEGRITY,
    object::Inode,
    pool::{KNOWN_RO_COMPAT, supports_incompat},
    ring::{RECENT_SLOTS, RING_SLOTS, recent_pos, slot_block},
    volume::tree_id,
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

mod barrier;
mod rebuild;
pub use barrier::{Authorized, resume};
pub fn binding(request: &[u8]) -> [u8; 32] {
    *blake3::hash(request).as_bytes()
}
const MAX_KEYS: usize = 32768;
const MAX_BYTES: usize = 16 << 20;
const MAX_BLOCKS: usize = 65536;
const MAX_VIEWS: usize = 4096;
const MAX_INSPECT: u64 = 512 << 20;
type Items = BTreeMap<Key, Vec<u8>>;
type Blocks = BTreeSet<u64>;

/// A mounted purge review reads the pair repeatedly, including through
/// old-root opens. Remember any loss of the original evidence even if an
/// intermediate layer translates the error or a later retry succeeds.
struct Source<'a, D> {
    disk: &'a mut D,
    expected: Option<[(u64, blake3::Hash); 2]>,
    lost: bool,
}
impl<'a, D> Source<'a, D> {
    fn new(disk: &'a mut D) -> Self {
        Self {
            disk,
            expected: None,
            lost: false,
        }
    }
    fn watch(&mut self, device: Device, ledger: &Ledger) -> Result<(), Error> {
        let [first, last] = device.pages().map_err(|_| Error::Invalid)?;
        let evidence = |at| {
            let bytes = ledger.encode(device, at).map_err(|_| Error::Invalid)?;
            Ok::<_, Error>((at * BLOCK as u64, blake3::hash(&bytes)))
        };
        self.expected = Some([evidence(first)?, evidence(last)?]);
        Ok(())
    }
}
impl<D: Disk> Disk for Source<'_, D> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let result = self.disk.read(off, buf);
        if let Some(pair) = &self.expected
            && let Some((_, expected)) = pair.iter().find(|(at, _)| *at == off)
            && (result.is_err() || blake3::hash(buf) != *expected)
        {
            self.lost = true;
            return result.and(Err(DiskError::Io));
        }
        result
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
}

fn read(d: &mut impl Disk, at: u64) -> Result<[u8; BLOCK], Error> {
    let mut b = [0; BLOCK];
    d.read(at.checked_mul(BLOCK as u64).ok_or(Error::Invalid)?, &mut b)
        .map_err(Error::Disk)?;
    Ok(b)
}

/// Bind the whole matching pair via its canonical first page. The
/// generation alone cannot distinguish two different sets of holds.
fn ledger_digest(label: &Label, entry: &DeviceEntry, ledger: &Ledger) -> Result<[u8; 32], Error> {
    let device = Device {
        pool: label.pool_uuid,
        device: entry.uuid,
        blocks: entry.blocks,
    };
    let [first, _] = device.pages().map_err(|_| Error::Invalid)?;
    let bytes = ledger.encode(device, first).map_err(|_| Error::Invalid)?;
    Ok(*blake3::hash(&bytes).as_bytes())
}

#[derive(Eq, PartialEq)]
struct Census {
    ledger: [u8; 32],
    pool: Guid,
    roots: BTreeSet<u64>,
    digest: [u8; 32],
}
fn census(d: &mut impl Disk) -> Result<Census, Error> {
    let size = d.size();
    if !(MIN_POOL_BYTES..=MAX_INSPECT).contains(&size) || !size.is_multiple_of(BLOCK as u64) {
        return Err(Error::TooBig);
    }
    let n = size / BLOCK as u64;
    let a = read(d, 0)?;
    let label = Label::decode(&a).map_err(|_| Error::Invalid)?;
    if label.version != FORMAT_VERSION
        || label.pool_blocks != n
        || label.encode() != a
        || read(d, n - 1)? != a
    {
        return Err(Error::Invalid);
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&a);
    for block in fence_blocks(n) {
        if read(d, block)? != clear_fence(label.pool_uuid, block) {
            return Err(Error::Busy);
        }
    }
    let mut commits = BTreeMap::new();
    let mut common_device = None;
    for pos in 0..RING_SLOTS {
        let a = read(d, slot_block(n, 0, pos))?;
        if read(d, slot_block(n, 1, pos))? != a {
            return Err(Error::Invalid);
        }
        hash.update(&a);
        if a == [0; BLOCK] {
            continue;
        }
        let slot = Slot::decode(&a).map_err(|_| Error::Invalid)?;
        if STAGE6 {
            let [device] = slot.devices.as_slice() else {
                return Err(Error::Invalid);
            };
            if common_device
                .replace(*device)
                .is_some_and(|prior| prior != *device)
            {
                return Err(Error::Invalid);
            }
        }
        let digest = blake3::hash(&a);
        if slot.encode()? != a
            || slot.ro_compat & !KNOWN_RO_COMPAT != 0
            || !supports_incompat(slot.incompat, slot.incompat)
            || slot.compat != 0
            || (pos < RECENT_SLOTS && recent_pos(slot.commit) != pos)
            || commits
                .insert(slot.commit, digest)
                .is_some_and(|prev| prev != digest)
        {
            return Err(Error::Invalid);
        }
    }
    if commits.is_empty() {
        return Err(Error::Invalid);
    }
    let ledger = if STAGE6 {
        let device = common_device.ok_or(Error::Invalid)?;
        let ledger = crate::pool::read_ledger(d, &label, device, Mode::ReadWrite)?;
        let digest = ledger_digest(&label, &device, &ledger)?;
        hash.update(&digest);
        digest
    } else {
        [0; 32]
    };
    Ok(Census {
        ledger,
        pool: label.pool_uuid,
        roots: commits.into_keys().collect(),
        digest: *hash.finalize().as_bytes(),
    })
}

/// Exact saved cuts after removing a selection. Cut numbers can skip
/// commits. Coalesce only adjacent integers, never span an unobserved cut.
fn membership(cuts: BTreeSet<u64>) -> Result<crate::quota::Membership, Error> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for cut in cuts {
        match ranges.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(cut) => *last = cut,
            _ => ranges.push((cut, cut)),
        }
    }
    crate::quota::Membership::new(&ranges)
}

/// Read-only result for the trusted offline verifier. No names or file
/// bytes are exported. There is deliberately no wipe method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub pool: Guid,
    pub volume: Guid,
    pub newest: u64,
    pub oldest: u64,
    pub commits: usize,
    pub live: bool,
    pub owners: BTreeSet<u32>,
    pub points: BTreeMap<Guid, Guid>,
    pub shared_blocks: usize,
    /// Logical extent starts, separately for saved cuts and the live view.
    pub saved_data: BTreeMap<u64, crate::quota::Membership>,
    pub live_data: Blocks,
    pub selection: [u8; 32],
    ledger: [u8; 32],
    data: Blocks,
    metadata: Blocks,
    selected: BTreeSet<u64>,
    retained: Blocks,
    unchanged: Blocks,
    views: usize,
    keys: usize,
    bytes: usize,
}
impl Review {
    /// Upper bound only. Requires reconciliation with pending work,
    /// the published allocation maps and an independent physical walk.
    pub fn candidate_blocks(&self) -> usize {
        self.data.len() + self.metadata.len()
    }
}

fn addresses<D: Disk>(p: &Pool<D>, ptr: BlockPtr, set: &mut Blocks) -> Result<(), Error> {
    for at in p
        .store
        .chunks()
        .locate(ptr.addr, ptr.blocks)
        .map_err(|_| Error::Invalid)?
        .into_iter()
        .flatten()
    {
        set.extend(
            at..at
                .checked_add(u64::from(ptr.blocks))
                .ok_or(Error::Invalid)?,
        );
        if set.len() > MAX_BLOCKS {
            return Err(Error::TooBig);
        }
    }
    Ok(())
}

#[derive(Default)]
struct View {
    items: Items,
    // Preserve the leaf containing each item, even a directory entry
    // whose key belongs to a surviving parent.
    leaves: BTreeMap<Key, BlockPtr>,
    nodes: Vec<BlockPtr>,
}
impl View {
    fn load<D: Disk>(
        pool: &mut Pool<D>,
        id: VolId,
        root: BlockPtr,
        review: &mut Review,
    ) -> Result<Self, Error> {
        review.views += 1;
        if review.views > MAX_VIEWS {
            return Err(Error::TooBig);
        }
        let mut v = View::default();
        Tree::open(tree_id(id.0)?, root).walk(
            &mut pool.cache,
            &mut pool.store,
            &mut |ptr, node| {
                v.nodes.push(*ptr);
                if v.nodes.len() > MAX_KEYS {
                    return Err(Error::TooBig);
                }
                if let Node::Leaf { items, .. } = node.ok_or(Error::Invalid)? {
                    for (key, value) in items {
                        review.keys += 1;
                        review.bytes += value.len();
                        if review.keys > MAX_KEYS || review.bytes > MAX_BYTES {
                            return Err(Error::TooBig);
                        }
                        if v.items.insert(*key, value.clone()).is_some() {
                            return Err(Error::Invalid);
                        }
                        v.leaves.insert(*key, *ptr);
                    }
                }
                Ok(())
            },
        )?;
        Ok(v)
    }
    fn inode(&self, id: u64) -> Result<Inode, Error> {
        let raw = self
            .items
            .get(&Key {
                obj: id,
                ty: TY_INODE,
                off: 0,
            })
            .ok_or(Error::Invalid)?;
        Inode::decode(raw).map_err(|_| Error::Invalid)
    }
    fn entries(&self, parent: u64) -> impl Iterator<Item = (&Key, &Vec<u8>)> {
        self.items.range(
            Key {
                obj: parent,
                ty: TY_DIR_ENTRY,
                off: 0,
            }..=Key {
                obj: parent,
                ty: TY_DIR_ENTRY,
                off: u64::MAX,
            },
        )
    }
    fn select(&self, parts: &[&str]) -> Result<Option<(Key, BTreeSet<u64>)>, Error> {
        let mut obj = ROOT_OBJ.0;
        let mut entry = None;
        for part in parts {
            if self.inode(obj)?.kind != ObjKind::Dir {
                return Ok(None);
            }
            let mut found = None;
            for (key, val) in self.entries(obj) {
                let (child, _, name) = decode_entry(val).ok_or(Error::Invalid)?;
                if name == part.as_bytes() && found.replace((*key, child.0)).is_some() {
                    return Err(Error::Invalid);
                }
            }
            let Some((key, child)) = found else {
                return Ok(None);
            };
            entry = Some(key);
            obj = child;
        }
        let mut todo = alloc::vec![obj];
        let mut ids = BTreeSet::new();
        while let Some(id) = todo.pop() {
            if id == ROOT_OBJ.0 || !ids.insert(id) {
                return Err(Error::Invalid);
            }
            if self.inode(id)?.kind == ObjKind::Dir {
                for (_, v) in self.entries(id) {
                    todo.push(decode_entry(v).ok_or(Error::Invalid)?.0.0);
                }
            }
        }
        Ok(Some((entry.ok_or(Error::Invalid)?, ids)))
    }

    // Build the logical replacement in private memory. A fresh encoder
    // must use exactly these rows, never copy the old leaf or its slack.
    fn rewrite(&mut self, entry: Key, ids: &BTreeSet<u64>) -> Result<(), Error> {
        let target = decode_entry(self.items.get(&entry).ok_or(Error::Invalid)?)
            .ok_or(Error::Invalid)?
            .0;
        if self.inode(target.0)?.kind == ObjKind::Dir {
            let mut parent = self.inode(entry.obj)?;
            parent.nlink = parent.nlink.checked_sub(1).ok_or(Error::Invalid)?;
            self.items.insert(
                Key {
                    obj: entry.obj,
                    ty: TY_INODE,
                    off: 0,
                },
                parent.encode().to_vec(),
            );
        }
        self.items
            .retain(|k, _| *k != entry && !ids.contains(&k.obj) && k.ty != TY_CLONE);
        let mut refs = BTreeMap::new();
        for (k, v) in &self.items {
            if k.ty == TY_EXTENT {
                let ptr = decode_extent(k.off, v).map_err(|_| Error::Invalid)?;
                let row = refs.entry(ptr.addr).or_insert(Shared { ptr, count: 0 });
                if row.ptr != ptr {
                    return Err(Error::Invalid);
                }
                row.count += 1;
            }
        }
        for row in refs.into_values().filter(|r| r.count > 1) {
            let key = crate::clone::key(row.ptr.addr);
            self.items
                .insert(key, row.encode(key).map_err(|_| Error::Invalid)?.to_vec());
        }
        Ok(())
    }
    fn digest(&self, h: &mut blake3::Hasher) {
        h.update(&(self.items.len() as u64).to_le_bytes());
        for (k, v) in &self.items {
            let mut bytes = [0; 17];
            k.encode(&mut bytes);
            h.update(&bytes);
            h.update(&(v.len() as u64).to_le_bytes());
            h.update(v);
        }
    }
}

impl Review {
    fn visit<D: Disk>(
        &mut self,
        p: &mut Pool<D>,
        id: VolId,
        parts: &[&str],
        h: &mut blake3::Hasher,
    ) -> Result<(), Error> {
        let vol = p.vol(id)?;
        if vol.uuid != self.volume || vol.kind != VolumeKind::File || vol.room.flags != 0 {
            return Err(Error::Invalid);
        }
        let live = vol.disk_root.ok_or(Error::Invalid)?;
        let mut roots = alloc::vec![(live, None)];
        for (&(v, _), point) in &p.history.catalogue.rows {
            if v != id.0 {
                continue;
            }
            if point.drain.is_some() {
                return Err(Error::Busy);
            }
            roots.push((
                point.root,
                Some((
                    point.guid,
                    point.cut,
                    point.holds > 0 || point.kind == Kind::Protected,
                )),
            ));
        }
        let current = p.last == self.newest;
        let mut cuts: BTreeMap<u64, Blocks> = BTreeMap::new();
        for (root, point) in roots {
            let mut view = View::load(p, id, root, self)?;
            let selection = view.select(parts)?;
            if let Some((entry, ids)) = &selection {
                if current && point.is_some_and(|(_, _, protected)| protected) {
                    return Err(Error::Busy);
                }
                for obj in ids {
                    self.owners.insert(view.inode(*obj)?.uid);
                    self.selected.insert(*obj);
                }
                for (key, value) in &view.items {
                    if !ids.contains(&key.obj) && entry != key {
                        continue;
                    }
                    addresses(
                        p,
                        *view.leaves.get(key).ok_or(Error::Invalid)?,
                        &mut self.metadata,
                    )?;
                    match key.ty {
                        TY_EXTENT => addresses(
                            p,
                            decode_extent(key.off, value).map_err(|_| Error::Invalid)?,
                            &mut self.data,
                        )?,
                        TY_INLINE | TY_INODE | TY_DIR_ENTRY => (),
                        _ => return Err(Error::Invalid),
                    }
                }
                if current {
                    view.rewrite(*entry, ids)?;
                    if let Some((old, _, _)) = point {
                        // Derive a stable proposed replacement identity. The
                        // publication layer must reserve it before use.
                        let mut identity = h.clone();
                        identity.update(&old);
                        view.digest(&mut identity);
                        let mut new = [0; 16];
                        new.copy_from_slice(&identity.finalize().as_bytes()[..16]);
                        if new == [0; 16]
                            || new == old
                            || self.points.values().any(|g| *g == new)
                            || self.points.insert(old, new).is_some()
                        {
                            return Err(Error::Invalid);
                        }
                    } else {
                        self.live = true
                    }
                }
            } else if current {
                for ptr in &view.nodes {
                    addresses(p, *ptr, &mut self.unchanged)?
                }
            }
            if current {
                for (key, value) in &view.items {
                    if key.ty == TY_EXTENT {
                        let ptr = decode_extent(key.off, value).map_err(|_| Error::Invalid)?;
                        addresses(p, ptr, &mut self.retained)?;
                        if let Some((_, cut, _)) = point {
                            cuts.entry(ptr.addr).or_default().insert(cut);
                        } else {
                            self.live_data.insert(ptr.addr);
                        }
                    }
                }
                view.digest(h);
            }
        }
        for (addr, set) in cuts {
            self.saved_data.insert(addr, membership(set)?);
        }
        Ok(())
    }
}

/// Only leaves contain the auxiliary values. Each admitted pool root
/// contributes at most 256 records, each with at most two physical copies.
fn integrity_leaves<D: Disk>(
    p: &mut Pool<D>,
    id: VolId,
    leaves: &mut BTreeMap<u64, Blocks>,
) -> Result<(), Error> {
    let rows = &p.history.records.integrity;
    let count = rows.range((id.0, 0)..=(id.0, u64::MAX)).count();
    if count == 0 {
        return Ok(());
    }
    let mut found = BTreeMap::new();
    p.pool_tree
        .walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
            if let Node::Leaf { items, .. } = node.ok_or(Error::Invalid)? {
                for (key, value) in items {
                    if key.obj == id.0 && key.ty == TY_INTEGRITY {
                        let row = rows.get(&(id.0, key.off)).ok_or(Error::Invalid)?;
                        if row.encode()? != *value || found.insert(key.off, *ptr).is_some() {
                            return Err(Error::Invalid);
                        }
                    }
                }
            }
            Ok(())
        })?;
    if found.len() != count {
        return Err(Error::Invalid);
    }
    for (obj, ptr) in found {
        addresses(p, ptr, leaves.entry(obj).or_default())?;
    }
    Ok(())
}

/// Inspect one volume-relative path on a stopped partition. Kept roots
/// are examined even when the name has already disappeared. No data
/// returned by this function is sufficient to issue a disk write.
pub fn inspect(disk: &mut impl Disk, volume: &str, path: &str) -> Result<Review, Error> {
    inspect_source(&mut Source::new(disk), volume, path)
}

fn inspect_source(
    mut disk: &mut Source<'_, impl Disk>,
    volume: &str,
    path: &str,
) -> Result<Review, Error> {
    if path.is_empty() || path.len() > 160 || path.chars().any(char::is_control) {
        return Err(Error::InvalidName);
    }
    let parts: Vec<_> = path.split('/').collect();
    for part in &parts {
        check_name(part.as_bytes())?;
    }
    let initial = census(&mut disk)?;
    let mut p = Pool::open(&mut disk, Mode::ReadOnly).map_err(|_| Error::Invalid)?;
    let report = p.check()?;
    if !report.is_clean() || !report.repaired.is_empty() {
        return Err(Error::Invalid);
    }
    let newest = p.last;
    let kept: BTreeSet<_> = p.kept_roots().into_iter().map(|r| r.commit).collect();
    if kept != initial.roots || newest == u64::MAX {
        return Err(Error::Invalid);
    }
    let id = p.volume(volume)?.ok_or(Error::NotFound)?;
    let uuid = p.vol(id)?.uuid;
    let created = p.vol(id)?.created;
    let oldest = *kept.first().ok_or(Error::Invalid)?;
    drop(p);
    let mut out = Review {
        pool: initial.pool,
        volume: uuid,
        newest,
        oldest,
        commits: kept.len(),
        live: false,
        owners: BTreeSet::new(),
        points: BTreeMap::new(),
        selection: [0; 32],
        ledger: initial.ledger,
        shared_blocks: 0,
        saved_data: BTreeMap::new(),
        live_data: Blocks::new(),
        data: Blocks::new(),
        metadata: Blocks::new(),
        selected: BTreeSet::new(),
        retained: Blocks::new(),
        unchanged: Blocks::new(),
        views: 0,
        keys: 0,
        bytes: 0,
    };
    let mut h = blake3::Hasher::new_derive_key("Kura v1 purge selection");
    h.update(&initial.digest);
    h.update(&uuid);
    h.update(&(path.len() as u64).to_le_bytes());
    h.update(path.as_bytes());
    // A name can refer to an object for just one cut. Gather evidence
    // independently so that earlier and later checksum copies are covered.
    let mut leaves = BTreeMap::new();
    for c in kept {
        // The global census and integrity walk still cover the whole ring.
        // Clone work in system seed roots before this volume incarnation
        // existed cannot reference it (sharing never crosses volumes).
        if c < created {
            continue;
        }
        let mut p = Pool::open_at(&mut disk, c, Mode::ReadOnly).map_err(|_| Error::Invalid)?;
        if p.history
            .records
            .stage
            .as_ref()
            .is_some_and(|s| s.vol == id)
            || p.history.records.ranges.keys().any(|row| row.0 == id.0)
        {
            return Err(Error::Busy);
        }
        if let Some(v) = p.volume(volume)? {
            if v != id {
                return Err(Error::Invalid);
            }
            out.visit(&mut p, v, &parts, &mut h)?;
            integrity_leaves(&mut p, v, &mut leaves)?;
        } else if p.vols.live.values().any(|v| v.uuid == uuid)
            || p.history.records.integrity.keys().any(|row| row.0 == id.0)
        {
            return Err(Error::Invalid);
        }
    }
    if census(&mut disk)? != initial {
        return Err(Error::Busy);
    }
    if out.owners.is_empty() {
        return Err(Error::NotFound);
    }
    for (obj, copies) in leaves {
        if out.selected.contains(&obj) {
            h.update(&[TY_INTEGRITY]);
            h.update(&obj.to_le_bytes());
            h.update(&(copies.len() as u64).to_le_bytes());
            for at in copies {
                // A pool leaf cannot also be an untouched volume node.
                if out.unchanged.contains(&at) {
                    return Err(Error::Invalid);
                }
                h.update(&at.to_le_bytes());
                out.metadata.insert(at);
            }
            if out.metadata.len() > MAX_BLOCKS {
                return Err(Error::TooBig);
            }
        }
    }
    if !out.metadata.is_disjoint(&out.data)
        || !out.metadata.is_disjoint(&out.retained)
        || !out.data.is_disjoint(&out.unchanged)
    {
        return Err(Error::Invalid);
    }
    out.shared_blocks = out.data.intersection(&out.retained).count();
    out.data.retain(|b| !out.retained.contains(b));
    out.metadata.retain(|b| !out.unchanged.contains(b));
    out.selection = *h.finalize().as_bytes();
    Ok(out)
}
