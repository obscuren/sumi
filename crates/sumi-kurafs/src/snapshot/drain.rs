//! A tombstone is a transfer of ownership, never permission to free.
//! The pool tree, both lists, allocation bits and pending queue share a slot.
use super::*;
use crate::{
    format::{TY_EXTENT, rd64},
    pool::damaged,
};

/// Maximum number of transfers touching a dead list or a clone count.
const BATCH: usize = 8;
/// A private range needs no secondary tree edits. Bound both the
/// number of left spines read and the number of extents retired.
const PRIVATE_LEAVES: usize = 8;
const PRIVATE_ENTRIES: usize = 192;
const MAX_RANGES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removal {
    /// Tree generation of the durable tombstone, including for an empty list.
    pub started: u64,
    /// Tree generation of the final transfer, absent while work remains.
    pub finished: Option<u64>,
}

#[derive(Clone, Copy)]
pub(super) struct Receipt {
    pub(super) point: SnapshotId,
    pub(super) set: Guid,
    principal: u64,
    pub(super) cut: u64,
    pub(super) state: Removal,
}
impl Receipt {
    fn encode(self) -> [u8; 80] {
        let mut b = [0; 80];
        b[..8].copy_from_slice(&self.principal.to_le_bytes());
        b[8..16].copy_from_slice(&self.point.volume.0.to_le_bytes());
        b[16..24].copy_from_slice(&self.point.number.to_le_bytes());
        b[24..40].copy_from_slice(&self.point.guid);
        b[40..56].copy_from_slice(&self.set);
        b[56..64].copy_from_slice(&self.cut.to_le_bytes());
        b[64..72].copy_from_slice(&self.state.started.to_le_bytes());
        b[72..].copy_from_slice(&self.state.finished.unwrap_or_default().to_le_bytes());
        b
    }
    fn decode(bytes: &[u8]) -> Result<Self, DamageKind> {
        let bad = DamageKind::Decode;
        let b: &[u8; 80] = bytes.try_into().map_err(|_| bad)?;
        let finished = rd64(b, 72);
        Ok(Self {
            principal: rd64(b, 0),
            point: SnapshotId {
                volume: VolId(rd64(b, 8)),
                number: rd64(b, 16),
                guid: b[24..40].try_into().map_err(|_| bad)?,
            },
            set: b[40..56].try_into().map_err(|_| bad)?,
            cut: rd64(b, 56),
            state: Removal {
                started: rd64(b, 64),
                finished: (finished != 0).then_some(finished),
            },
        })
    }
}

/// A disjoint range tree keeps the original volume tree ID. Its remaining
/// keys are the only evidence used after the namespace change.
#[derive(Clone, Copy)]
pub(crate) struct RangeWork {
    pub(crate) obj: u64,
    pub(crate) from: u64,
    pub(crate) retired: u64,
    pub(crate) root: BlockPtr,
}
impl RangeWork {
    fn encode(self) -> [u8; 120] {
        let mut b = [0; 120];
        b[..8].copy_from_slice(&self.obj.to_le_bytes());
        b[8..16].copy_from_slice(&self.from.to_le_bytes());
        b[16..24].copy_from_slice(&self.retired.to_le_bytes());
        let mut ptr = [0; 96];
        self.root.encode(&mut ptr);
        b[24..].copy_from_slice(&ptr);
        b
    }
    fn decode(bytes: &[u8]) -> Result<Self, DamageKind> {
        let bad = DamageKind::Decode;
        let b: &[u8; 120] = bytes.try_into().map_err(|_| bad)?;
        let root = crate::space::decode_ptr(&b[24..])?;
        crate::btree::node_ptr_ok(&root, None)?;
        Ok(Self {
            obj: rd64(b, 0),
            from: rd64(b, 8),
            retired: rd64(b, 16),
            root,
        })
    }
    pub(crate) fn accepts(self, k: Key) -> bool {
        k.obj == self.obj && k.ty == TY_EXTENT && k.off >= self.from
    }
}
fn range_key((obj, off): Row) -> Key {
    Key {
        obj,
        ty: TY_RANGE,
        off,
    }
}

impl Records {
    pub(crate) fn add_work(&mut self, k: Key, b: &[u8]) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        match k.ty {
            TY_REMOVAL if self.removals.len() < MAX_SNAPSHOTS && binding_id(k) != [0; 16] => {
                if self
                    .removals
                    .insert(binding_id(k), Receipt::decode(b)?)
                    .is_some()
                {
                    return Err(bad);
                }
            }
            TY_RANGE
                if self.ranges.len() < MAX_RANGES
                    && k.obj != 0
                    && k.off != 0
                    && k.off <= MAX_RANGES as u64 =>
            {
                if self
                    .ranges
                    .insert((k.obj, k.off), RangeWork::decode(b)?)
                    .is_some()
                {
                    return Err(bad);
                }
            }
            _ => return Err(bad),
        }
        Ok(())
    }

    pub(crate) fn validate_work(
        &self,
        c: &Catalogue,
        vs: &crate::volume::Volumes,
        commit: u64,
    ) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        if let Some(s) = self.stage {
            let v = vs.live.get(&s.vol.0).ok_or(bad)?;
            if v.kind == VolumeKind::Service || s.obj.0 >= v.next_obj {
                return Err(bad);
            }
        }
        for (&(v, _), r) in &self.ranges {
            if vs.range_kind(v, r.retired).is_none()
                || r.obj == 0
                || r.retired == 0
                || r.retired > commit
                || r.root.birth > commit
                || c.rows.range((v, 0)..=(v, u64::MAX)).any(|(_, s)| {
                    s.cut >= r.retired
                        || s.drain.is_some_and(|d| {
                            self.removals
                                .get(&d.operation)
                                .is_none_or(|x| x.state.started >= r.retired)
                        })
                })
            {
                return Err(bad);
            }
        }
        // A multi-cut clean can only publish a group of automatic
        // tombstones from one principal in one generation. Drain in
        // ascending local order before permitting any younger transfer.
        let mut jobs = BTreeMap::new();
        for (&(vol, _), s) in &c.rows {
            if let Some(d) = s.drain {
                let t = self.removals.get(&d.operation).ok_or(bad)?;
                let key = (t.state.started, t.principal, s.kind);
                if let Some(prior) = jobs.insert(vol, key)
                    && (prior != key
                        || s.kind != Kind::Automatic
                        || t.principal >> 32 != 2
                        || d.cursor.is_some())
                {
                    return Err(bad);
                }
            }
        }
        let mut gone = BTreeSet::new();
        let mut rows = BTreeSet::new();
        let mut cuts = BTreeMap::new();
        for (&op, t) in &self.removals {
            let p = t.point;
            if p.volume.0 == 0
                || p.number == 0
                || p.guid == [0; 16]
                || t.cut == 0
                || t.cut >= t.state.started
                || t.state.started > commit
                || !self.sets.contains_key(&t.set)
                || self.sets.contains_key(&p.guid)
                || self.sets.contains_key(&op)
                || self.removals.contains_key(&p.guid)
                || !gone.insert(p.guid)
                || !rows.insert(p.row())
                || cuts.insert(t.set, t.cut).is_some_and(|cut| cut != t.cut)
            {
                return Err(bad);
            }
            match (t.state.finished, c.rows.get(&p.row())) {
                (Some(n), None) if (t.state.started..=commit).contains(&n) => {}
                (None, Some(s))
                    if s.guid == p.guid
                        && s.set == t.set
                        && s.cut == t.cut
                        && s.kind != Kind::Protected
                        && s.drain.is_some_and(|d| {
                            d.operation == op && d.reserved_blocks == WORK_BLOCKS
                        }) => {}
                _ => return Err(bad),
            }
        }
        for (&row, s) in &c.rows {
            if s.drain.is_some() != rows.contains(&row)
                || s.drain.is_none() && gone.contains(&s.guid)
                || self.removals.contains_key(&s.guid)
                || cuts.get(&s.set).is_some_and(|&cut| s.cut != cut)
            {
                return Err(bad);
            }
        }
        Ok(())
    }

    pub(crate) fn reserved_id(&self, id: Guid) -> bool {
        self.sets.contains_key(&id)
            || self.removals.contains_key(&id)
            || self.removals.values().any(|r| r.point.guid == id)
    }
}
// A transaction advances at most one queue. The reserve is shared between
// queues. The descriptor records the minimum one-entry transfer allowance.
const H: u64 = MAX_HEIGHT as u64;
const POOL_PATHS: u64 = 3 * (2 * H + 1);
const WORK_BLOCKS: u64 = 2 * (H + POOL_PATHS + 2 * H + 2);
/// Maximum one-entry request, including an old range spine.
pub(crate) const MAX_STEP_META: u64 = H + POOL_PATHS + 2 * H * (H + 1) + 2;
/// In addition to the range path, a shared reference can dirty a
/// decrement path and one sibling per level. Each replaced block can
/// itself need insertion in the newest saved view's list.
pub(crate) const SHARED_STEP_META: u64 = MAX_STEP_META + 2 * H * (1 + 2 * H);
/// Per-entry accounting for the trusted engine at a committed generation.
/// A manual cut still being removed reserves its share until settlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    pub bytes: u64,
    pub charged: u64,
    pub reserved: u64,
    pub unique_to: Option<SnapshotId>,
    pub retired: u64,
}

impl<D: Disk> Pool<D> {
    /// Resolve a list entry by full pointer. Its physical owner may be a
    /// tombstone until the transfer commits. Membership and uniqueness use
    /// the current active cuts, even for an entry in a younger list.
    pub fn retention(&mut self, point: SnapshotId, ptr: BlockPtr) -> Result<Retention, Error> {
        self.usable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        let s = self
            .history
            .catalogue
            .rows
            .get(&point.row())
            .filter(|s| s.guid == point.guid && !s.list.is_null())
            .ok_or(Error::NotFound)?;
        let key = Key {
            obj: ptr.birth,
            ty: crate::format::TY_RETAINED,
            off: ptr.addr,
        };
        let raw = Tree::open(DEAD_TREE, s.list)
            .get(&mut self.cache, &mut self.store, &key)?
            .ok_or(Error::NotFound)?;
        let entry = Retained::decode(key, &raw).map_err(|why| damaged(s.list.addr, why))?;
        if entry.ptr != ptr {
            return Err(Error::NotFound);
        }
        if entry.owner != s.guid {
            return Err(damaged(s.list.addr, DamageKind::Tree));
        }
        let copies = self
            .store
            .chunks()
            .locate(ptr.addr, ptr.blocks)
            .map_err(|why| damaged(ptr.addr, why))?
            .into_iter()
            .flatten()
            .count() as u64;
        let bytes = copies * u64::from(ptr.blocks) * crate::BLOCK as u64;
        let mut charged = 0;
        let mut reserved = 0;
        let mut holders = 0;
        let mut unique_to = None;
        let v = point.volume.0;
        for (&row, s) in self.history.catalogue.rows.range((v, 0)..=(v, u64::MAX)) {
            if !self.history.catalogue.holds(v, ptr, s.cut, entry.retired) {
                continue;
            }
            if s.drain.is_none() {
                holders += 1;
                unique_to = Some(id(row, s));
                if s.kind != Kind::Automatic {
                    charged = bytes;
                }
            } else if s.kind != Kind::Automatic {
                reserved = bytes;
            }
        }
        if holders != 1 {
            unique_to = None;
        }
        Ok(Retention {
            bytes,
            charged,
            reserved: reserved.saturating_sub(charged),
            unique_to,
            retired: entry.retired,
        })
    }
}

impl<D: Disk> Pool<D> {
    pub(crate) fn changing_membership(&self, v: VolId) -> bool {
        let keys = (v.0, 0)..=(v.0, u64::MAX);
        self.history
            .catalogue
            .rows
            .range(keys.clone())
            .any(|(_, s)| s.drain.is_some())
            || self
                .history
                .records
                .ranges
                .range(keys.clone())
                .next()
                .is_some()
            || self.stage_on(v)
            || self.history.writing.range(keys).next().is_some()
    }

    /// True even on a freshly recovered mount with no foreground changes.
    pub fn has_background_work(&self) -> bool {
        self.abandoned()
            || !self.history.records.ranges.is_empty()
            || self
                .history
                .catalogue
                .rows
                .values()
                .any(|s| s.drain.is_some())
            || self.vols.has_dead()
    }

    /// Begin removal or query a previous submission with identical authority.
    /// No client may substitute a local number for the original GUID.
    pub fn remove_snapshot(
        &mut self,
        point: SnapshotId,
        principal: u64,
        operation: Guid,
        now_ns: u64,
    ) -> Result<Removal, Error> {
        self.start_removal(point, principal, operation, now_ns, false)
    }
    pub(super) fn start_removal(
        &mut self,
        point: SnapshotId,
        principal: u64,
        operation: Guid,
        now_ns: u64,
        batch: bool,
    ) -> Result<Removal, Error> {
        self.writable()?;
        if let Some(t) = self.history.records.removals.get(&operation) {
            if batch {
                return Err(Error::Exists);
            }
            if (t.principal, t.point) != (principal, point) {
                return Err(Error::Exists);
            }
            return Ok(t.state);
        }
        let s = self.saved(point)?;
        if s.kind == Kind::Protected {
            return Err(Error::ReadOnly);
        }
        if (!batch && self.changing_membership(point.volume))
            || s.holds > 0
            || self
                .history
                .pins
                .get(&point.row())
                .is_some_and(|p| Arc::strong_count(p) > 1)
        {
            return Err(Error::Busy);
        }
        if operation == [0; 16] {
            return Err(Error::Invalid);
        }
        if self.history.records.reserved_id(operation)
            || self
                .history
                .catalogue
                .rows
                .values()
                .any(|s| s.guid == operation)
            || self.vols.live.values().any(|v| v.uuid == operation)
        {
            return Err(Error::Exists);
        }
        if self.history.records.removals.len() >= MAX_SNAPSHOTS {
            return Err(Error::NoSpace);
        }
        // A dirty live tree might still retire into this list. Close that
        // generation first and reload the descriptor, including its new root.
        if !batch && self.uncommitted() {
            self.commit(now_ns)?;
        }
        let mut s = self.saved(point)?.clone();
        if !s.list.is_null() {
            let held = self
                .history
                .catalogue
                .rows
                .values()
                .filter_map(|s| s.drain)
                .map(|d| d.reserved_blocks)
                .sum::<u64>();
            if held.saturating_add(WORK_BLOCKS) > self.store.chunks().pool_blocks() {
                return Err(Error::NoSpace);
            }
        }
        let started = self.next_commit()?;
        let state = Removal {
            started,
            finished: s.list.is_null().then_some(started),
        };
        let t = Receipt {
            point,
            principal,
            cut: s.cut,
            set: s.set,
            state,
        };
        self.reserve(
            Need {
                meta: POOL_PATHS,
                data: 0,
                dup: 0,
            },
            Purpose::Freeing,
        )?;
        let change = (|| {
            self.put_receipt(operation, t)?;
            self.history.pins.remove(&point.row());
            if state.finished.is_some() {
                self.drop_snapshot(point.row())?;
            } else {
                s.root = BlockPtr::NULL;
                s.drain = Some(Drain {
                    operation,
                    cursor: None,
                    reserved_blocks: WORK_BLOCKS,
                });
                self.put_snapshot(point.row(), s)?;
            }
            let newest = self
                .history
                .catalogue
                .rows
                .range((point.volume.0, 0)..=(point.volume.0, u64::MAX))
                .rev()
                .find(|(_, s)| s.drain.is_none())
                .map_or(0, |(&(.., n), _)| n);
            self.vol_mut(point.volume)?.set_newest(newest);
            self.ro_compat |= WORK_RO;
            Ok(())
        })();
        self.settled(change)?;
        if !batch {
            self.commit(now_ns)?;
        }
        Ok(state)
    }
    fn put_receipt(&mut self, op: Guid, t: Receipt) -> Result<(), Error> {
        self.pool_tree.insert(
            &mut self.cache,
            &mut self.store,
            binding_key(TY_REMOVAL, op),
            &t.encode(),
        )?;
        self.history.records.removals.insert(op, t);
        Ok(())
    }
    fn drop_snapshot(&mut self, row: Row) -> Result<(), Error> {
        self.remove_trace(row)?;
        self.pool_tree
            .remove(&mut self.cache, &mut self.store, &key(row))?
            .ok_or(Error::Invalid)?;
        self.history
            .catalogue
            .rows
            .remove(&row)
            .ok_or(Error::Invalid)?;
        Ok(())
    }

    // Runs once per transaction, before write_trees can retry. A snapshot
    // drain always precedes a later range detached on the same volume.
    pub(crate) fn step_work(&mut self, n: u64) -> Result<(), Error> {
        if self.reap_stage()? {
            return Ok(());
        }
        let removals = self.history.catalogue.rows.iter().filter_map(|(&row, s)| {
            let d = s.drain?;
            let start = self
                .history
                .records
                .removals
                .get(&d.operation)?
                .state
                .started;
            (start < n).then_some((start, row, Some(d)))
        });
        let ranges = self
            .history
            .records
            .ranges
            .iter()
            .map(|(&row, r)| (r.retired, row, None));
        let Some((_, row, drain)) = removals.chain(ranges).min_by_key(|&(at, row, _)| (at, row))
        else {
            return Ok(());
        };
        let source = match drain {
            Some(_) => {
                self.history
                    .catalogue
                    .rows
                    .get(&row)
                    .ok_or(Error::Invalid)?
                    .list
            }
            None => {
                self.history
                    .records
                    .ranges
                    .get(&row)
                    .ok_or(Error::Invalid)?
                    .root
            }
        };
        let Some(limit) = self.reserve_transfer(row, drain.is_none(), source)? else {
            return Ok(());
        };
        match drain {
            Some(d) => self.step_list(n, row, source, d, limit),
            None => self.step_range(n, row, source, limit),
        }
    }

    /// Probe smaller batches quietly before raising pressure. A deferred
    /// job keeps its existing roots and leaves foreground changes intact.
    fn reserve_transfer(
        &mut self,
        row: Row,
        range: bool,
        source: BlockPtr,
    ) -> Result<Option<usize>, Error> {
        let height = u64::from(source.level) + 1;
        let dest = self
            .history
            .catalogue
            .rows
            .range((row.0, 0)..=(row.0, u64::MAX))
            .rev()
            .find(|(k, s)| s.drain.is_none() && (range || **k < row))
            .map(|(_, s)| u64::from(s.list.level) + 1);
        let mut limit = BATCH;
        #[cfg(test)]
        if let Some(test_limit) = self.history.batch {
            limit = test_limit.clamp(1, BATCH);
        }
        loop {
            // One left spine, up to three pool paths, plus a split
            // path per incoming key (also old range metadata).
            let inserts = limit as u64 + if range { height } else { 0 };
            let meta = height + POOL_PATHS + dest.map_or(0, |h| 2 * h * inserts + 2);
            if limit == 1 && meta > MAX_STEP_META {
                return Err(Error::Invalid);
            }
            let extra = if range && self.ro_compat & CLONE_RO != 0 {
                let depth = self
                    .vols
                    .live
                    .get(&row.0)
                    .and_then(|v| v.disk_root)
                    .map_or(H, |p| u64::from(p.level) + 1);
                let paths = 2 * depth * limit as u64;
                paths + dest.map_or(0, |h| 2 * h * paths)
            } else {
                0
            };
            let meta = meta + extra;
            if limit == 1 && meta > SHARED_STEP_META {
                return Err(Error::Invalid);
            }
            let need = Need {
                meta,
                data: 0,
                dup: 0,
            };
            if limit == 1 {
                match self.reserve(need, Purpose::Freeing) {
                    Ok(()) => break,
                    Err(Error::NoSpace) => {
                        self.events.push(crate::Event::WorkDeferred {
                            volume: VolId(row.0),
                            metadata: meta,
                        });
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                }
            }
            if self
                .store
                .space_mut()
                .reserve_quiet(need, Purpose::Freeing)
                .is_ok()
            {
                break;
            }
            limit /= 2;
        }
        Ok(Some(limit))
    }

    fn step_list(
        &mut self,
        n: u64,
        row: Row,
        source: BlockPtr,
        mut d: Drain,
        limit: usize,
    ) -> Result<(), Error> {
        let mut tree = Tree::open(DEAD_TREE, source);
        let batch = tree.pop_first(&mut self.cache, &mut self.store, limit)?;
        let bad = damaged(source.addr, DamageKind::Tree);
        let last = batch.items.last().ok_or(bad)?.0;
        let mut s = self.history.catalogue.rows.get(&row).ok_or(bad)?.clone();

        for (k, v) in batch.items {
            let e = Retained::decode(k, &v).map_err(|_| bad)?;
            if d.cursor.is_some_and(|cursor| k <= cursor)
                || e.owner != s.guid
                || !self.history.catalogue.holds(row.0, e.ptr, s.cut, e.retired)
                || e.retired <= s.cut
                || e.retired >= n
            {
                return Err(bad);
            }
            let older = self
                .history
                .catalogue
                .rows
                .range((row.0, 0)..row)
                .rfind(|(_, x)| {
                    x.drain.is_none()
                        && self.history.catalogue.holds(row.0, e.ptr, x.cut, e.retired)
                })
                .map(|(&r, x)| (r, x.clone()));
            match &older {
                Some((r, prior)) => self.retain_on(*r, prior, e.ptr, e.retired)?,
                _ => self.retire(e.ptr, n, false)?,
            }
        }
        if batch.done {
            for p in tree.finish_empty(&mut self.cache)? {
                self.retire(p, n, false)?;
            }
            self.drop_snapshot(row)?;
            let mut t = *self.history.records.removals.get(&d.operation).ok_or(bad)?;
            t.state.finished = Some(n);
            self.put_receipt(d.operation, t)?;
        } else {
            d.cursor = Some(last);
            s.drain = Some(d);
            self.history.catalogue.rows.insert(row, s);
            self.history.lists.insert(row, tree);
        }
        Ok(())
    }

    fn step_range(
        &mut self,
        n: u64,
        row: Row,
        source: BlockPtr,
        limit: usize,
    ) -> Result<(), Error> {
        let vol = VolId(row.0);
        let mut tree = Tree::open(crate::volume::tree_id(row.0)?, source);
        let bad = damaged(source.addr, DamageKind::Tree);
        let mut work = *self.history.records.ranges.get(&row).ok_or(bad)?;
        let wipe = self
            .vols
            .range_kind(vol.0, work.retired)
            .ok_or(Error::Invalid)?
            == VolumeKind::Service;
        // A complete leaf is pruned with its empty ancestors. Only the
        // final left path can require new nodes, within reserve_transfer's
        // original height allowance. Never multiply inserts into history
        // or edits of clone counts. Keep dead-volume ordering unchanged.
        let private = limit == BATCH
            && self.vols.live.contains_key(&row.0)
            && (wipe || self.ro_compat & CLONE_RO == 0)
            && !self.has_history(vol);
        let mut left = if private { PRIVATE_ENTRIES } else { limit };
        let mut paths = if private { PRIVATE_LEAVES } else { 1 };
        loop {
            let batch = tree.pop_first(&mut self.cache, &mut self.store, left)?;
            let last = batch.items.last().ok_or(bad)?.0;
            left -= batch.items.len();
            paths -= 1;
            for (k, v) in batch.items {
                let p = crate::data::decode_extent(k.off, &v).map_err(|_| bad)?;
                if !work.accepts(k) || p.birth >= work.retired {
                    return Err(bad);
                }
                if wipe || !self.drop_reference(vol, p)? {
                    self.retire_at(vol, p, n, wipe, work.retired)?;
                }
            }
            if batch.done {
                for p in tree.finish_empty(&mut self.cache)? {
                    self.retire_at(vol, p, n, wipe, work.retired)?;
                }
                self.history.records.ranges.remove(&row);
                self.pool_tree
                    .remove(&mut self.cache, &mut self.store, &range_key(row))?
                    .ok_or(bad)?;
                return Ok(());
            }
            work.from = last.off.checked_add(1).ok_or(bad)?;
            if left == 0 || paths == 0 {
                self.history.writing.insert(row, (work, tree));
                return Ok(());
            }
        }
    }

    pub(crate) fn admit_range(&self) -> Result<(), Error> {
        if self.history.records.ranges.len() + self.history.writing.len() >= MAX_RANGES {
            return Err(Error::NoSpace);
        }
        Ok(())
    }

    pub(crate) fn detach_range(&mut self, vol: VolId, from: Key, to: Key) -> Result<(), Error> {
        // Private slots only identify work in this version of the pool.
        let row = (1..=MAX_RANGES as u64)
            .map(|id| (vol.0, id))
            .find(|r| {
                !self.history.records.ranges.contains_key(r)
                    && !self.history.writing.contains_key(r)
            })
            .ok_or(Error::Invalid)?;
        let v = self.vols.live.get_mut(&vol.0).ok_or(Error::Invalid)?;
        let tree = v.tree.extract(&mut self.cache, &mut self.store, from, to)?;
        let work = RangeWork {
            obj: from.obj,
            from: from.off,
            retired: self.next_commit()?,
            root: BlockPtr::NULL,
        };
        self.history.writing.insert(row, (work, tree));
        self.ro_compat |= WORK_RO;
        Ok(())
    }

    pub(crate) fn discard_splits(&mut self, id: u64) {
        let rows: Vec<_> = self
            .history
            .writing
            .range((id, 0)..=(id, u64::MAX))
            .map(|(&row, _)| row)
            .collect();
        for row in rows {
            if let Some((_, tree)) = self.history.writing.remove(&row) {
                tree.discard(&mut self.cache);
            }
        }
    }
    pub(crate) fn write_ranges(&mut self, n: u64) -> Result<(), Error> {
        while let Some((&row, (work, tree))) = self.history.writing.iter_mut().next() {
            let mut freed = Vec::new();
            work.root = tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut freed,
                Purpose::Freeing,
            )?;
            let work = *work;
            let vol = VolId(row.0);
            let wipe = self
                .vols
                .range_kind(vol.0, work.retired)
                .ok_or(Error::Invalid)?
                == VolumeKind::Service;
            for p in freed {
                self.retire_at(vol, p, n, wipe, work.retired)?;
            }
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                range_key(row),
                &work.encode(),
            )?;
            self.history.records.ranges.insert(row, work);
            self.history.writing.remove(&row);
        }
        Ok(())
    }
}
