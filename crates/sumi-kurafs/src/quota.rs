//! Quota is physical allocation, not the sum of file lengths. Sharing
//! is local to a volume view. Retired bytes are summed by birth interval.
use crate::{
    BLOCK, DamageKind, Disk, DiskError, Error, ObjKind, Pool, SnapshotKind, VolId, VolumeKind,
    allocator::{Need, Purpose},
    btree::Tree,
    check::{checkpoint, finish},
    chunks::{ChunkKind, ChunkMap},
    format::{
        BlockPtr, KIND_DATA, Node, TY_CLONE, TY_EXTENT, TY_INODE,
        history::{DEAD_TREE, POLICY_RO, Retained, Shared},
    },
    object::Inode,
    pool::damaged,
    volume::tree_id,
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

const PAGE: u64 = BLOCK as u64;
const BATCH: usize = 32;

/// The pointer's own chunk decides its charge even after a policy change.
pub(crate) fn bytes(map: &ChunkMap, p: BlockPtr) -> u64 {
    let single = p.kind == KIND_DATA
        && !(crate::format::STAGE6
            && map
                .get(p.addr / map.chunk_blocks())
                .is_some_and(|c| c.kind == ChunkKind::DataDup));
    u64::from(p.blocks) * PAGE * if single { 1 } else { 2 }
}

/// Two copies at half fill of a 405-byte point and a 61-byte binding,
/// rounded up to the next half block.
pub const POINT_BYTES: u64 = 2048;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Physical bytes, zero means unlimited.
    pub limit: u64,
    pub warning: u64,
    pub reserve: u64,
}
impl Limits {
    pub(crate) fn valid(self) -> bool {
        self.limit == 0 || (self.reserve <= self.limit && self.warning <= self.limit)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeUsage {
    pub revision: u64,
    pub logical: u64,
    pub live: u64,
    pub history: u64,
    pub automatic: u64,
    pub catalogue: u64,
    /// Manual charges frozen until a removal finishes.
    pub settling: u64,
    /// Allocations held by a tombstone without an active holder.
    pub draining: u64,
    pub jobs: usize,
    /// Local snapshot number to unique bytes.
    pub unique: BTreeMap<u64, u64>,
    pub limits: Limits,
}
impl VolumeUsage {
    pub fn charged(&self) -> u64 {
        self.live + self.history + self.catalogue + self.settling
    }
    pub fn over_limit(&self) -> bool {
        self.limits.limit != 0 && self.charged() > self.limits.limit
    }
    pub fn warning(&self) -> bool {
        self.limits.warning != 0 && self.charged() >= self.limits.warning
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capacity {
    pub revision: u64,
    pub total: u64,
    pub live: u64,
    pub history: u64,
    pub automatic: u64,
    pub draining: u64,
    pub pending: u64,
    pub overhead: u64,
    /// Usable space after applying device exclusions.
    pub available: u64,
    /// Available bytes before quarantine, including free positions inside affected chunks.
    pub raw_available: u64,
    /// Bytes named by the device ledger. May overlap live allocations or the emergency reserve.
    pub quarantined: u64,
    pub system_reserve: u64,
    /// Physical budget withheld from ordinary allocations. This includes
    /// claimed stripes, whose live and pending charges are reported normally.
    pub emergency_reserve: u64,
    /// Full physical stripes committed to recovery mappings, including
    /// any unused positions. A subset of emergency_reserve.
    pub emergency_claimed: u64,
    pub guarantees: u64,
    pub freeing_meta: u64,
}

/// Purge can leave gaps in the saved membership of a pointer. Ranges
/// are inclusive cut numbers, canonical and disjoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership(pub(crate) Vec<(u64, u64)>);
impl Membership {
    pub fn new(ranges: &[(u64, u64)]) -> Result<Self, Error> {
        if ranges.is_empty()
            || ranges.len() > crate::format::history::MAX_SNAPSHOTS
            || ranges
                .iter()
                .any(|&(first, last)| first == 0 || first > last)
            || ranges
                .windows(2)
                .any(|w| matches!(w,[(_,a),(b,_)] if a.saturating_add(1)>=*b))
        {
            return Err(Error::Invalid);
        }
        Ok(Self(ranges.to_vec()))
    }
    pub fn contains(&self, cut: u64) -> bool {
        let i = self.0.partition_point(|&(_, last)| last < cut);
        self.0.get(i).is_some_and(|&(first, _)| first <= cut)
    }
}

#[derive(Default)]
struct Cuts {
    active: BTreeMap<u64, u64>,
    charged: BTreeSet<u64>,
    settling: BTreeSet<u64>,
}
impl Cuts {
    fn account(&self, intervals: &[(u64, u64)], bytes: u64, out: &mut VolumeUsage) {
        let mut last = None;
        let mut multiple = false;
        let mut charged = false;
        let mut held = false;
        for &(lo, hi) in intervals {
            if let Some((&cut, &number)) = self.active.range(lo..=hi).next_back() {
                multiple |= last.is_some() || self.active.range(lo..cut).next().is_some();
                last = Some(number);
            }
            charged |= self.charged.range(lo..=hi).next().is_some();
            held |= self.settling.range(lo..=hi).next().is_some();
        }
        if let Some(number) = last {
            if !multiple {
                *out.unique.entry(number).or_default() += bytes;
            }
            if charged {
                out.history += bytes;
            } else {
                out.automatic += bytes;
            }
        } else {
            out.draining += bytes;
        }
        if held && !charged {
            out.settling += bytes;
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct State {
    pub(crate) preview: bool,
    /// Only during a one-extent conversion trial. Starts with the data
    /// delta applied, then write_volumes accounts for the changed paths.
    pub(crate) conversion_charge: Option<(VolId, u64)>,
    pub(crate) delegated: Option<VolId>,
    pub(crate) denied: bool,
    // These indexes are derived from checked, committed roots. No
    // unverified counter can become allocation authority on restart.
    usage: BTreeMap<VolId, VolumeUsage>,
    pub(crate) owners: super::owners::Index,
    guarantees: BTreeMap<VolId, u64>,
}
impl State {
    pub(crate) fn changed(&mut self) {
        self.usage.clear();
        self.denied = false;
    }
    pub(crate) fn for_trial(&self) -> Self {
        Self {
            preview: true,
            delegated: self.delegated,
            guarantees: self.guarantees.clone(),
            ..Self::default()
        }
    }
}

/// A private write overlay. Reads can see prior trial writes, and even
/// opportunistic repairs stay in the overlay. Never forward a flush.
pub(crate) struct Trial<'a> {
    disk: &'a mut dyn Disk,
    writes: BTreeMap<u64, Vec<u8>>,
}
impl<'a> Trial<'a> {
    pub(crate) fn take_writes(&mut self) -> BTreeMap<u64, Vec<u8>> {
        core::mem::take(&mut self.writes)
    }

    pub(crate) fn into_writes(self) -> BTreeMap<u64, Vec<u8>> {
        self.writes
    }
    pub(crate) fn new(disk: &'a mut dyn Disk) -> Self {
        Self {
            disk,
            writes: BTreeMap::new(),
        }
    }
}
impl Disk for Trial<'_> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if let Some(v) = self.writes.get(&off) {
            if buf.len() != v.len() {
                return Err(DiskError::OutOfRange);
            }
            buf.copy_from_slice(v);
            Ok(())
        } else {
            self.disk.read(off, buf)
        }
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.writes.insert(off, buf.to_vec());
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}

impl<D: Disk> Pool<D> {
    /// Credit the last live reference only if no charged snapshot keeps
    /// it. Called before retirement, while any purge spans still exist.
    /// The trial rejects drains, detached roots and staging up front.
    pub(crate) fn conversion_credit(&self, v: VolId, p: BlockPtr, n: u64) -> u64 {
        let catalogue = &self.history.catalogue;
        if catalogue
            .rows
            .range((v.0, 0)..=(v.0, u64::MAX))
            .any(|(_, s)| s.kind != SnapshotKind::Automatic && catalogue.holds(v.0, p, s.cut, n))
        {
            return 0;
        }
        bytes(self.store.chunks(), p)
    }

    /// A successful tree write consumes exactly one dirty node per
    /// newly allocated DUP metadata page. Splits, merges and discarded
    /// roots need not release the same number of old pages.
    pub(crate) fn conversion_metadata(
        &mut self,
        v: VolId,
        before: usize,
        released: &[BlockPtr],
        n: u64,
    ) -> Result<(), Error> {
        let (expected, mut charge) = self.policy.conversion_charge.ok_or(Error::Invalid)?;
        if expected != v || !self.policy.preview {
            return Err(Error::Invalid);
        }
        let added = before
            .checked_sub(self.cache.dirty_len())
            .ok_or(Error::Invalid)?;
        for &p in released {
            charge = charge
                .checked_sub(self.conversion_credit(v, p, n))
                .ok_or(Error::Invalid)?;
        }
        let added = (added as u64).checked_mul(2 * PAGE).ok_or(Error::TooBig)?;
        self.policy.conversion_charge = Some((v, charge.checked_add(added).ok_or(Error::TooBig)?));
        Ok(())
    }

    pub fn limits(&self, v: VolId) -> Result<Limits, Error> {
        let r = &self.vol(v)?.room;
        Ok(Limits {
            limit: r.limit,
            warning: r.warning,
            reserve: r.reserve,
        })
    }

    /// The caller can pin a multi-volume query to one committed revision.
    pub fn volume_usage(&mut self, v: VolId, revision: u64) -> Result<VolumeUsage, Error> {
        self.usable()?;
        if self.last != revision || self.uncommitted() {
            return Err(Error::Busy);
        }
        if let Some(u) = self.policy.usage.get(&v) {
            return Ok(u.clone());
        }
        let u = self.measure(v)?;
        self.policy.usage.insert(v, u.clone());
        Ok(u)
    }
    pub fn capacity(&mut self, revision: u64) -> Result<Capacity, Error> {
        if revision != self.last || self.uncommitted() {
            return Err(Error::Busy);
        }
        let mut out = Capacity {
            revision,
            total: self.label.pool_blocks * PAGE,
            available: if crate::format::STAGE6 {
                self.store.space().physical_free()
            } else {
                self.store.free_blocks()
            } * PAGE,
            raw_available: if crate::format::STAGE6 {
                self.store.space().raw_physical_free()
            } else {
                self.store.free_blocks()
            } * PAGE,
            quarantined: self
                .store
                .chunks()
                .ledger()
                .exclusions
                .iter()
                .map(|e| e.blocks)
                .sum::<u64>()
                * PAGE,
            pending: self.store.space().pending_physical() * PAGE,
            system_reserve: self.store.space().system_blocks() * PAGE,
            emergency_reserve: crate::format::emergency_blocks(self.label.chunk_blocks)? * PAGE,
            emergency_claimed: self
                .store
                .chunks()
                .iter()
                .filter(|c| self.store.chunks().is_claim(c))
                .map(|c| c.used_stripes().len() as u64 * self.label.chunk_blocks * PAGE)
                .sum(),
            guarantees: self.policy.guarantees.values().sum::<u64>() * PAGE,
            freeing_meta: self.store.space().meta_margin() * 2 * PAGE,
            ..Default::default()
        };
        for id in self.vols.live.keys().copied().collect::<Vec<_>>() {
            let u = self.volume_usage(VolId(id), revision)?;
            out.live += u.live;
            out.history += u.history;
            out.automatic += u.automatic;
            out.draining += u.draining;
        }
        out.overhead = out
            .total
            .checked_sub(
                out.live + out.history + out.automatic + out.draining + out.pending + out.available,
            )
            .ok_or(Error::Invalid)?;
        Ok(out)
    }

    pub(crate) fn measure(&mut self, v: VolId) -> Result<VolumeUsage, Error> {
        finish(self.measure_steps(v))
    }

    /// Count one tree node at a time. Only the completed result may be
    /// installed in the usage cache or used for quota admission.
    pub(crate) async fn measure_steps(&mut self, v: VolId) -> Result<VolumeUsage, Error> {
        let mut u = VolumeUsage {
            revision: self.last,
            limits: self.limits(v)?,
            ..Default::default()
        };
        let mut roots = Vec::new();
        if let Some(root) = self.vol(v)?.disk_root {
            roots.push(root);
        }
        for (_, w) in self
            .history
            .records
            .ranges
            .range((v.0, 0)..=(v.0, u64::MAX))
        {
            if u.jobs.is_multiple_of(BATCH) {
                checkpoint().await;
            }
            roots.push(w.root);
            u.jobs += 1;
        }
        u.jobs += usize::from(self.stage_on(v));
        let mut duplicates = 0u64;
        for root in roots {
            Tree::open(tree_id(v.0)?, root)
                .walk_steps(&self.cache, &mut self.store, &mut |ptr, node, map| {
                    let bad = damaged(ptr.addr, DamageKind::Decode);
                    u.live += bytes(map, *ptr);
                    if let Node::Leaf { items, .. } = node.ok_or(bad)? {
                        for (k, b) in items {
                            match k.ty {
                                TY_INODE => {
                                    let i = Inode::decode(b).map_err(|_| bad)?;
                                    if i.kind == ObjKind::File {
                                        u.logical =
                                            u.logical.checked_add(i.size).ok_or(Error::TooBig)?;
                                    }
                                }
                                TY_EXTENT => {
                                    u.live = u
                                        .live
                                        .checked_add(bytes(
                                            map,
                                            crate::data::decode_extent(k.off, b)
                                                .map_err(|_| bad)?,
                                        ))
                                        .ok_or(bad)?
                                }
                                TY_CLONE => {
                                    let s = Shared::decode(*k, b).map_err(|_| bad)?;
                                    duplicates = duplicates
                                        .checked_add(bytes(map, s.ptr) * u64::from(s.count - 1))
                                        .ok_or(bad)?;
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(())
                })
                .await?;
        }
        u.live = u.live.checked_sub(duplicates).ok_or(Error::Invalid)?;
        let mut cuts = Cuts::default();
        let mut sums = BTreeMap::<(u64, u64), u64>::new();
        let mut exceptional = Vec::new();
        let catalogue = &self.history.catalogue;
        for (i, (&(_, number), s)) in self
            .history
            .catalogue
            .rows
            .range((v.0, 0)..=(v.0, u64::MAX))
            .enumerate()
        {
            if i.is_multiple_of(BATCH) {
                checkpoint().await;
            }
            if s.drain.is_none() {
                cuts.active.insert(s.cut, number);
                u.unique.insert(number, 0);
                if s.kind != SnapshotKind::Automatic {
                    cuts.charged.insert(s.cut);
                    u.catalogue += POINT_BYTES;
                }
            } else {
                u.jobs += 1;
                if s.kind != SnapshotKind::Automatic {
                    cuts.settling.insert(s.cut);
                    u.settling += POINT_BYTES;
                }
            }
            if s.list.is_null() {
                continue;
            }
            Tree::open(DEAD_TREE, s.list)
                .walk_steps(&self.cache, &mut self.store, &mut |p, node, map| {
                    let bad = damaged(p.addr, DamageKind::Decode);
                    if let Node::Leaf { items, .. } = node.ok_or(bad)? {
                        for (k, b) in items {
                            let e = Retained::decode(*k, b).map_err(|_| bad)?;
                            if e.owner != s.guid || !catalogue.holds(v.0, e.ptr, s.cut, e.retired) {
                                return Err(bad);
                            }
                            if let Some(span) = catalogue.spans.get(&e.ptr.addr) {
                                exceptional.push((&span.cuts, e.retired, bytes(map, e.ptr)));
                                continue;
                            }
                            let sum = sums.entry((e.ptr.birth, e.retired - 1)).or_default();
                            *sum = sum.checked_add(bytes(map, e.ptr)).ok_or(bad)?;
                        }
                    }
                    Ok(())
                })
                .await?;
        }
        for (span, retired, n) in exceptional {
            checkpoint().await;
            let intervals: Vec<_> = span
                .0
                .iter()
                .filter(|(lo, _)| *lo < retired)
                .map(|&(lo, hi)| (lo, hi.min(retired - 1)))
                .collect();
            cuts.account(&intervals, n, &mut u);
        }
        for (i, (interval, n)) in sums.into_iter().enumerate() {
            if i.is_multiple_of(BATCH) {
                checkpoint().await;
            }
            cuts.account(&[interval], n, &mut u);
        }
        Ok(u)
    }

    /// Explicit delegation exists only for writes reached through the
    /// supervisor's authenticated storage node. File ownership grants none.
    pub fn storage_scope(&mut self, vol: Option<VolId>) -> Result<(), Error> {
        self.policy.delegated = None;
        if let Some(v) = vol {
            let target = self.vol(v)?;
            if target.kind != VolumeKind::Service || target.name != "service/accountd" {
                return Err(Error::Invalid);
            }
            self.policy.delegated = Some(v);
        }
        Ok(())
    }

    pub fn take_allocation_refusal(&mut self) -> bool {
        self.store.space_mut().take_refusal()
    }
    pub fn take_quota_refusal(&mut self) -> bool {
        core::mem::take(&mut self.policy.denied)
    }

    pub(crate) fn install_policy(&mut self) -> Result<(), Error> {
        self.install_policy_with(|pool, v, reserve| {
            Ok(reserve
                .saturating_sub(pool.measure(v)?.charged())
                .div_ceil(PAGE))
        })
    }

    /// Maintenance starts at a clean cut, advances no background work
    /// and changes ownership in at most one volume. Keep the checked
    /// outstanding guarantees of every other volume exactly as installed.
    pub(crate) fn install_maintenance_policy(
        &mut self,
        changed: Option<(VolId, u64)>,
    ) -> Result<(), Error> {
        self.install_policy_with(|pool, v, reserve| {
            if let Some((id, charged)) = changed
                && id == v
            {
                return Ok(reserve.saturating_sub(charged).div_ceil(PAGE));
            }
            pool.policy
                .guarantees
                .get(&v)
                .copied()
                .ok_or(Error::Invalid)
        })
    }

    fn install_policy_with(
        &mut self,
        mut unspent: impl FnMut(&mut Self, VolId, u64) -> Result<u64, Error>,
    ) -> Result<(), Error> {
        let mut protected = BTreeMap::new();
        let mut pending = false;
        let mut total = 0u64;
        for (&id, vol) in &self.vols.live {
            if vol.room.flags != 0 {
                if pending || self.has_history(VolId(id)) || self.changing_membership(VolId(id)) {
                    return Err(damaged(0, DamageKind::Decode));
                }
                let bad = damaged(0, DamageKind::Decode);
                let mut tree = Tree::open(tree_id(id)?, vol.disk_root.ok_or(bad)?);
                let raw = tree
                    .get(
                        &mut self.cache,
                        &mut self.store,
                        &crate::object::inode_key(crate::ROOT_OBJ),
                    )?
                    .ok_or(bad)?;
                let inode = Inode::decode(&raw).map_err(|_| bad)?;
                if inode.kind != ObjKind::Dir || u64::from(inode.uid) != vol.room.flags >> 1 {
                    return Err(bad);
                }
                pending = true;
            }
            let limits = self.limits(VolId(id))?;
            if !limits.valid()
                || (limits != Limits::default() || vol.room.flags != 0)
                    && self.ro_compat & POLICY_RO == 0
            {
                return Err(damaged(0, DamageKind::Decode));
            }
            if limits.reserve != 0 {
                total = total
                    .checked_add(limits.reserve.div_ceil(PAGE))
                    .ok_or(Error::Invalid)?;
                protected.insert(VolId(id), limits.reserve);
            }
        }
        if total > self.store.chunks().data_region_blocks() {
            return Err(Error::NoSpace);
        }
        for (&v, n) in &mut protected {
            *n = unspent(self, v, *n)?;
        }
        self.store.space_mut().protect(protected.values().sum());
        self.policy.guarantees = protected;
        Ok(())
    }

    pub(crate) fn reserve_for(
        &mut self,
        v: VolId,
        need: Need,
        purpose: Purpose,
    ) -> Result<(), Error> {
        let own = self.policy.guarantees.get(&v).copied().unwrap_or(0);
        let service = self.policy.delegated == Some(v);
        self.store
            .space_mut()
            .reserve_for(need, purpose, own, service)
    }

    /// Setting a lower cap never discards data. The returned report
    /// explicitly shows over-limit state. Guarantees are admitted only
    /// against a clean generation with room for both placements.
    pub fn set_limits(&mut self, v: VolId, limits: Limits, now: u64) -> Result<VolumeUsage, Error> {
        self.writable()?;
        self.check_attached(v)?;
        if !limits.valid() {
            return Err(Error::Invalid);
        }
        let prior = self.limits(v)?;
        if self.uncommitted() {
            self.commit(now)?;
        }
        if prior != limits {
            let needed = Need::call(0, 0);
            let mut promises = 0u64;
            for (&id, vol) in &self.vols.live {
                let b = if id == v.0 {
                    limits.reserve
                } else {
                    vol.room.reserve
                };
                promises = promises
                    .checked_add(b.div_ceil(PAGE))
                    .ok_or(Error::NoSpace)?;
            }
            if limits.reserve > prior.reserve {
                let used = self.volume_usage(v, self.last)?.charged();
                let others = self
                    .policy
                    .guarantees
                    .iter()
                    .filter(|(k, _)| **k != v)
                    .map(|(_, n)| *n)
                    .sum::<u64>();
                let held = others
                    .checked_add(limits.reserve.saturating_sub(used).div_ceil(PAGE))
                    .ok_or(Error::NoSpace)?;
                if !self.store.space().can_protect(promises, held, needed) {
                    return Err(Error::NoSpace);
                }
            }
            self.reserve_for(
                v,
                needed,
                if limits.reserve > prior.reserve {
                    Purpose::Normal
                } else {
                    Purpose::Freeing
                },
            )?;
            let vol = self.vol_mut(v)?;
            vol.room.limit = limits.limit;
            vol.room.warning = limits.warning;
            vol.room.reserve = limits.reserve;
            vol.dirty = true;
            self.ro_compat |= POLICY_RO;
            self.commit(now)?;
        }
        self.volume_usage(v, self.last)
    }

    fn projected(&mut self, v: VolId) -> Result<u64, Error> {
        if self.uncommitted() {
            let mut p = self.trial();
            p.materialise()?;
            Ok(p.measure(v)?.charged())
        } else {
            Ok(self.volume_usage(v, self.last)?.charged())
        }
    }

    pub(crate) fn admit_point(&mut self, v: VolId) -> Result<(), Error> {
        let cap = self.limits(v)?.limit;
        if cap != 0 && self.projected(v)?.saturating_add(POINT_BYTES) > cap {
            self.policy.denied = true;
            return Err(Error::NoSpace);
        }
        Ok(())
    }

    /// Project the actual CoW tree including all accepted dirty writes.
    /// No slot, repair, pressure or declined allocation escapes the trial.
    pub(crate) fn admit<T>(
        &mut self,
        v: VolId,
        change: impl FnOnce(&mut Pool<Trial<'_>>) -> Result<T, Error>,
    ) -> Result<(), Error> {
        if self.policy.preview {
            return Ok(());
        }
        self.policy.denied = false;
        let cap = self.limits(v)?.limit;
        if cap == 0 {
            return Ok(());
        }
        let after = {
            let mut p = self.trial();
            change(&mut p)?;
            p.materialise()?;
            p.measure(v)?.charged()
        };
        if after > cap && after > self.projected(v)? {
            self.policy.denied = true;
            return Err(Error::NoSpace);
        }
        Ok(())
    }
}
