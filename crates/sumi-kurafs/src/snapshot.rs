//! Atomic snapshot sets. This is the trusted single-writer engine. Callers
//! authenticate the principal and authorise every volume before entering it.
//! One pool-tree publication covers both the request record and all roots.
use crate::{
    DamageKind, Disk, Error, Pool, VolId, VolumeKind,
    allocator::{Need, Purpose},
    btree::Tree,
    format::BlockPtr,
    format::{Key, MAX_HEIGHT, TY_SNAPSHOT, history::*},
    volume::Catalogue,
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    vec::Vec,
};

mod clean;
pub(crate) mod spans;
pub use clean::{CleanEntry, CleanPlan};
mod drain;
mod journal;
pub(crate) mod timing;
#[cfg(test)]
pub(crate) use drain::MAX_STEP_META;
pub(crate) use drain::SHARED_STEP_META;
pub use drain::{Removal, Retention};
pub(crate) use journal::TY_RESULT;
pub use journal::{Edit, Outcome};
type Row = (u64, u64);
const MAX_HOLDS: usize = 4096;

/// The caller supplies a fresh random set ID and retains it across retries.
/// Members are canonicalised by volume ID. The same label applies to all.
#[derive(Clone, Copy, Debug)]
pub struct SnapshotRequest<'a> {
    pub principal: u64,
    pub set: Guid,
    pub members: &'a [VolId],
    pub kind: Kind,
    pub label: &'a [u8],
    pub utc_ns: Option<u64>,
    pub bucket: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotId {
    pub volume: VolId,
    pub number: u64,
    pub guid: Guid,
}
impl SnapshotId {
    fn row(self) -> Row {
        (self.volume.0, self.number)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub removing: bool,
    pub id: SnapshotId,
    pub set: Guid,
    pub cut: u64,
    pub kind: Kind,
    pub label: Vec<u8>,
    pub utc_ns: Option<u64>,
    pub bucket: u64,
    pub holds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSet {
    pub cut: u64,
    /// The actual durable slot of this call. A replay makes no publication.
    pub publication: Option<u64>,
    pub members: Vec<SnapshotId>,
}

/// Pinned to the mount and snapshot identity. No mutation method accepts it.
/// Independent handles share a pin until the last reader drops it.
#[derive(Clone, Debug)]
pub struct SnapshotReader {
    id: SnapshotId,
    pin: Arc<()>,
}
impl SnapshotReader {
    pub fn id(&self) -> SnapshotId {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldToken {
    pub principal: u64,
    pub token: Guid,
}

#[derive(Default, Clone)]
pub(crate) struct History {
    pub(crate) restoring: bool,
    pending: Option<timing::Pending>,
    submitting: Option<(Guid, journal::Receipt)>,
    pub(crate) lease: alloc::sync::Weak<()>,
    pub(crate) catalogue: Catalogue,
    pub(crate) records: Records,
    writing: BTreeMap<Row, (drain::RangeWork, Tree)>,
    #[cfg(test)]
    pub(crate) batch: Option<usize>,
    pins: BTreeMap<Row, Arc<()>>,
    lists: BTreeMap<Row, Tree>,
    creating: Vec<(Row, Snapshot)>,
}

impl History {
    /// A maintenance reader owns no application snapshot handles.
    /// Its own cut pin or revalidation protects it across yields.
    pub(crate) fn discard_reader_pins(&mut self) {
        self.pins.clear();
    }
    pub(crate) fn pinned(&self) -> bool {
        self.pins.values().any(|v| Arc::strong_count(v) > 1)
    }
}

#[derive(Default, Clone)]
pub(crate) struct Records {
    pub(crate) integrity: BTreeMap<(u64, u64), crate::integrity::IntegrityRecord>,
    pub(crate) integrity_loss: Option<crate::integrity::Loss>,
    pub(crate) integrity_unsaved: Option<crate::integrity::Unsaved>,
    /// The commit of the known-fault mark at (0, 38, 2), if any.
    pub(crate) integrity_fault: Option<u64>,
    pub(crate) scrub: Option<crate::scrub::ScrubRecord>,
    pub(crate) conversions: BTreeMap<u64, crate::protection::Conversion>,
    pub(crate) recoveries: BTreeMap<Guid, crate::recovery::ResultRow>,
    ledger: timing::Ledger,
    results: BTreeMap<Guid, journal::Receipt>,
    pub(crate) stage: Option<crate::clone::Stage>,
    sets: BTreeMap<Guid, (u64, [u8; 32])>,
    removals: BTreeMap<Guid, drain::Receipt>,
    pub(crate) ranges: BTreeMap<Row, drain::RangeWork>,
    holds: BTreeMap<Guid, Hold>,
}

#[derive(Clone, Copy)]
struct Hold {
    principal: u64,
    snapshot: Guid,
    active: bool,
}

fn id((v, n): Row, s: &Snapshot) -> SnapshotId {
    SnapshotId {
        volume: VolId(v),
        number: n,
        guid: s.guid,
    }
}
fn key((obj, off): Row) -> Key {
    Key {
        obj,
        ty: TY_SNAPSHOT,
        off,
    }
}

pub(crate) fn binding_key(ty: u8, guid: Guid) -> Key {
    let (a, b) = guid.split_at(8);
    Key {
        ty,
        obj: crate::format::rd64(a, 0),
        off: crate::format::rd64(b, 0),
    }
}
pub(crate) fn binding_id(k: Key) -> Guid {
    let mut result = [0; 16];
    result[..8].copy_from_slice(&k.obj.to_le_bytes());
    result[8..].copy_from_slice(&k.off.to_le_bytes());
    result
}
fn digest(req: &SnapshotRequest<'_>, ids: impl Iterator<Item = u64>) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"Kura set v1");
    h.update(&req.set);
    h.update(&req.principal.to_le_bytes());
    h.update(&[
        req.kind as u8,
        u8::from(req.utc_ns.is_some()),
        req.label.len() as u8,
    ]);
    h.update(&req.utc_ns.unwrap_or_default().to_le_bytes());
    h.update(&req.bucket.to_le_bytes());
    h.update(req.label);
    for id in ids {
        h.update(&id.to_le_bytes());
    }
    *h.finalize().as_bytes()
}

impl Records {
    pub(crate) fn add(&mut self, k: Key, bytes: &[u8]) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        let token = binding_id(k);
        if token == [0; 16] {
            return Err(bad);
        }
        match k.ty {
            TY_SET if self.sets.len() < MAX_SNAPSHOTS => {
                let v: &[u8; 40] = bytes.try_into().map_err(|_| bad)?;
                let row = (
                    crate::format::rd64(v, 0),
                    v[8..].try_into().map_err(|_| bad)?,
                );
                if self.sets.insert(token, row).is_some() {
                    return Err(bad);
                }
            }
            TY_HOLD if self.holds.len() < MAX_HOLDS => {
                let v: &[u8; 25] = bytes.try_into().map_err(|_| bad)?;
                if v[24] > 1 {
                    return Err(bad);
                }
                let hold = Hold {
                    principal: crate::format::rd64(v, 0),
                    snapshot: v[8..24].try_into().map_err(|_| bad)?,
                    active: v[24] == 1,
                };
                if self.holds.insert(token, hold).is_some() {
                    return Err(bad);
                }
            }
            _ => return Err(bad),
        }
        Ok(())
    }

    /// Set evidence is independent of the catalogue's per-volume numbering.
    pub(crate) fn validate(
        &self,
        c: &Catalogue,
        vs: &crate::volume::Volumes,
    ) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        let volumes: BTreeSet<_> = vs.live.values().map(|v| v.uuid).collect();
        if volumes.len() != vs.live.len() {
            return Err(bad);
        }
        let mut counts = BTreeMap::new();
        let mut labels = BTreeSet::new();
        let mut groups: BTreeMap<Guid, Vec<(u64, &Snapshot)>> = BTreeMap::new();
        for (&(v, _), s) in &c.rows {
            if volumes.contains(&s.set)
                || volumes.contains(&s.guid)
                || self.sets.contains_key(&s.guid)
                || (!s.label.is_empty() && !labels.insert((v, s.label.as_slice())))
            {
                return Err(bad);
            }
            groups.entry(s.set).or_default().push((v, s));
            counts.insert(s.guid, 0u32);
        }
        let gone: BTreeSet<_> = self.removals.values().map(|t| t.point.guid).collect();
        let mut removed: BTreeMap<Guid, BTreeSet<u64>> = BTreeMap::new();
        for (op, t) in &self.removals {
            if volumes.contains(&t.point.guid) || volumes.contains(op) || volumes.contains(&t.set) {
                return Err(bad);
            }
            if !c.rows.contains_key(&t.point.row())
                && !removed.entry(t.set).or_default().insert(t.point.volume.0)
            {
                return Err(bad);
            }
        }
        if groups.len() + removed.keys().filter(|s| !groups.contains_key(*s)).count()
            != self.sets.len()
        {
            return Err(bad);
        }
        for (set, rows) in groups {
            let &(principal, want) = self.sets.get(&set).ok_or(bad)?;
            let s = rows.first().ok_or(bad)?.1;
            if rows.iter().any(|(_, r)| {
                r.kind != s.kind
                    || r.label != s.label
                    || r.utc_ns != s.utc_ns
                    || r.bucket != s.bucket
            }) {
                return Err(bad);
            }
            let req = SnapshotRequest {
                principal,
                set,
                members: &[],
                kind: s.kind,
                label: &s.label,
                utc_ns: s.utc_ns,
                bucket: s.bucket,
            };
            let mut ids = removed.remove(&set).unwrap_or_default();
            if rows.iter().any(|(v, _)| !ids.insert(*v)) || digest(&req, ids.into_iter()) != want {
                return Err(bad);
            }
        }
        for hold in self.holds.values() {
            if !hold.active && gone.contains(&hold.snapshot) {
                continue;
            }
            let count = counts.get_mut(&hold.snapshot).ok_or(bad)?;
            if hold.active {
                *count = count.checked_add(1).ok_or(bad)?;
            }
        }
        if c.rows
            .values()
            .any(|s| counts.get(&s.guid) != Some(&s.holds))
        {
            return Err(bad);
        }
        Ok(())
    }
}

impl<D: Disk> Pool<D> {
    fn saved(&self, point: SnapshotId) -> Result<&Snapshot, Error> {
        self.usable()?;
        self.history
            .catalogue
            .rows
            .get(&point.row())
            .filter(|s| s.guid == point.guid && s.drain.is_none())
            .ok_or(Error::NotFound)
    }

    pub fn snapshots(&self, vol: VolId) -> Result<Vec<SnapshotInfo>, Error> {
        self.catalogue(vol, false)
    }
    pub fn catalogue(
        &self,
        vol: VolId,
        include_removing: bool,
    ) -> Result<Vec<SnapshotInfo>, Error> {
        self.usable()?;
        self.vol(vol)?;
        Ok(self
            .history
            .catalogue
            .rows
            .range((vol.0, 0)..=(vol.0, u64::MAX))
            .filter(|(_, s)| include_removing || s.drain.is_none())
            .map(|(&row, s)| SnapshotInfo {
                removing: s.drain.is_some(),
                id: id(row, s),
                set: s.set,
                cut: s.cut,
                kind: s.kind,
                label: s.label.clone(),
                utc_ns: s.utc_ns,
                bucket: s.bucket,
                holds: s.holds,
            })
            .collect())
    }

    pub fn open_snapshot(&mut self, point: SnapshotId) -> Result<SnapshotReader, Error> {
        self.saved(point)?;
        let pin = self.history.pins.entry(point.row()).or_default().clone();
        Ok(SnapshotReader { id: point, pin })
    }

    pub(crate) fn saved_view(&self, reader: &SnapshotReader) -> Result<View, Error> {
        let s = self.saved(reader.id)?;
        if !self
            .history
            .pins
            .get(&reader.id.row())
            .is_some_and(|pin| Arc::ptr_eq(pin, &reader.pin))
        {
            return Err(Error::NotFound);
        }
        Ok(View {
            vol: reader.id.volume,
            root: Some(s.root),
        })
    }

    /// Authorised engine operation. The entropy callback must use fresh OS
    /// randomness and fail on error. No live state changes during admission.
    pub fn create_snapshot_set(
        &mut self,
        req: SnapshotRequest<'_>,
        now_ns: u64,
        mut random: impl FnMut() -> Result<Guid, Error>,
    ) -> Result<SavedSet, Error> {
        self.writable()?;
        if req.set == [0; 16]
            || req.members.is_empty()
            || req.members.len() > MAX_SNAPSHOTS
            || req.label.len() > MAX_LABEL
        {
            return Err(Error::Invalid);
        }
        let volumes: BTreeSet<_> = req.members.iter().map(|v| v.0).collect();
        if volumes.len() != req.members.len() {
            return Err(Error::Invalid);
        }
        let hash = digest(&req, volumes.iter().copied());
        let cat = &self.history.catalogue;
        if let Some(binding) = self.history.records.sets.get(&req.set) {
            if *binding != (req.principal, hash) {
                return Err(Error::Exists);
            }
            // A retry reports the original set, even if a member is now
            // gone. The returned identities grant no read access.
            let active = cat
                .rows
                .iter()
                .filter(|(_, s)| s.set == req.set && s.drain.is_none())
                .map(|(&r, s)| (id(r, s), s.cut));
            let erased = self
                .history
                .records
                .removals
                .values()
                .filter(|r| r.set == req.set)
                .map(|r| (r.point, r.cut));
            let mut rows: Vec<_> = active.chain(erased).collect();
            rows.sort_unstable_by_key(|r| r.0.volume.0);
            let cut = rows.first().ok_or(Error::Invalid)?.1;
            if rows
                .iter()
                .map(|r| r.0.volume.0)
                .ne(volumes.iter().copied())
                || rows.iter().any(|r| r.1 != cut)
            {
                return Err(Error::Invalid);
            }
            return Ok(SavedSet {
                cut,
                publication: None,
                members: rows.into_iter().map(|r| r.0).collect(),
            });
        }
        if self.ring.blind() || !self.store.space().held().is_empty() {
            return Err(Error::Disk(crate::DiskError::Io));
        }
        if volumes.iter().any(|&v| self.changing_membership(VolId(v))) {
            return Err(Error::Busy);
        }
        if cat.rows.len() + volumes.len() > MAX_SNAPSHOTS
            || self.history.records.sets.len() >= MAX_SNAPSHOTS
        {
            return Err(Error::NoSpace);
        }
        let cut = self.next_commit()?;
        cut.checked_add(1).ok_or(Error::NoSpace)?;
        let mut used: BTreeSet<Guid> = self.vols.live.values().map(|v| v.uuid).collect();
        if used.len() != self.vols.live.len() {
            return Err(Error::Invalid);
        }
        used.insert([0; 16]);
        used.extend(self.history.records.sets.keys().copied());
        for (&op, t) in &self.history.records.removals {
            used.extend([op, t.point.guid]);
        }
        for s in cat.rows.values() {
            used.extend([s.guid, s.set]);
        }
        if !used.insert(req.set) {
            return Err(Error::Exists);
        }
        let mut plan = Vec::new();
        let mut members = Vec::new();
        for v in volumes {
            let vol = self.vol(VolId(v))?;
            if vol.room.flags != 0 {
                return Err(Error::Busy);
            }
            if vol.kind == VolumeKind::Service || vol.uuid == [0; 16] {
                return Err(Error::Invalid);
            }
            let n = vol.snapshot_number()?;
            if !req.label.is_empty()
                && cat
                    .rows
                    .range((v, 0)..=(v, u64::MAX))
                    .any(|(_, s)| s.label == req.label)
            {
                return Err(Error::Exists);
            }
            let guid = random()?;
            if !used.insert(guid) {
                return Err(Error::Exists);
            }
            let s = Snapshot {
                guid,
                volume: vol.uuid,
                set: req.set,
                cut,
                utc_ns: req.utc_ns,
                kind: req.kind,
                bucket: req.bucket,
                holds: 0,
                root: BlockPtr::NULL,
                list: BlockPtr::NULL,
                drain: None,
                label: req.label.to_vec(),
            };
            s.validate_attributes().map_err(|_| Error::InvalidName)?;
            members.push(id((v, n), &s));
            plan.push(((v, n), s));
        }
        if req.kind != Kind::Automatic {
            for ((vol, _), _) in &plan {
                self.admit_point(VolId(*vol))?;
            }
        }
        // Each member updates its volume header and inserts a catalogue
        // value. Allow a full split path for each plus the binding record.
        let need = Need {
            meta: (plan.len() as u64 * 2 + 1) * (2 * MAX_HEIGHT as u64 + 1),
            data: 0,
            dup: 0,
        };
        // Failed admission must not request a shorter keep.
        self.store
            .space_mut()
            .reserve_quiet(need, Purpose::Normal)?;
        let mut bytes = [0; 40];
        bytes[..8].copy_from_slice(&req.principal.to_le_bytes());
        bytes[8..].copy_from_slice(&hash);
        let change = (|| {
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                binding_key(TY_SET, req.set),
                &bytes,
            )?;
            for &((v, n), _) in &plan {
                self.vol_mut(VolId(v))?.advance_snapshot(n)?;
            }
            self.history.creating = plan;
            self.history
                .records
                .sets
                .insert(req.set, (req.principal, hash));
            self.ro_compat |= SNAPSHOT_RO;
            Ok(())
        })();
        self.settled(change)?;
        let publication = Some(self.commit(now_ns)?);
        Ok(SavedSet {
            cut,
            publication,
            members,
        })
    }

    /// Acquire or release one durable owner token. A consumed token can
    /// acknowledge another release but can never acquire a second hold.
    pub fn set_snapshot_hold(
        &mut self,
        point: SnapshotId,
        token: HoldToken,
        active: bool,
        now_ns: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        if !active
            && self
                .history
                .records
                .holds
                .get(&token.token)
                .is_some_and(|h| {
                    !h.active && h.principal == token.principal && h.snapshot == point.guid
                })
            && self
                .history
                .records
                .removals
                .values()
                .any(|t| t.point == point)
        {
            return Ok(());
        }
        let mut row = self.saved(point)?.clone();
        if token.token == [0; 16] {
            return Err(Error::Invalid);
        }
        let records = &self.history.records;
        match records.holds.get(&token.token) {
            Some(h) if h.principal != token.principal || h.snapshot != point.guid => {
                return Err(Error::Exists);
            }
            Some(h) if h.active == active => return Ok(()),
            Some(_) if active => return Err(Error::Exists),
            None if !active => return Err(Error::NotFound),
            None if records.holds.len() >= MAX_HOLDS => return Err(Error::NoSpace),
            _ => {}
        }
        row.holds = if active {
            row.holds.checked_add(1)
        } else {
            row.holds.checked_sub(1)
        }
        .ok_or(Error::Invalid)?;
        let mut bytes = [0; 25];
        bytes[..8].copy_from_slice(&token.principal.to_le_bytes());
        bytes[8..24].copy_from_slice(&point.guid);
        bytes[24] = u8::from(active);
        self.reserve(
            Need::call(0, 0),
            if active {
                Purpose::Normal
            } else {
                Purpose::Freeing
            },
        )?;
        let result = (|| {
            self.pool_tree.insert(
                &mut self.cache,
                &mut self.store,
                binding_key(TY_HOLD, token.token),
                &bytes,
            )?;
            self.history.records.holds.insert(
                token.token,
                Hold {
                    principal: token.principal,
                    snapshot: point.guid,
                    active,
                },
            );
            self.put_snapshot(point.row(), row)
        })();
        self.settled(result)?;
        self.commit(now_ns).map(|_| ())
    }

    pub(crate) fn put_snapshot(&mut self, r: Row, s: Snapshot) -> Result<(), Error> {
        let k = key(r);
        let bytes = s.encode(k).map_err(|_| Error::Invalid)?;
        self.pool_tree
            .insert(&mut self.cache, &mut self.store, k, &bytes)?;
        self.history.catalogue.rows.insert(r, s);
        Ok(())
    }

    /// During foreground writes, lists only grow. Existing keys may be scattered across
    /// leaves, so reserve for distinct old paths as well as growth. A
    /// 141-byte record splits a full leaf into halves of at least 14.
    /// The allocator charges both physical stripes for each metadata block.
    pub(crate) fn reserve_volume(
        &mut self,
        vol: VolId,
        need: Need,
        releases: crate::data::Releases,
        purpose: Purpose,
    ) -> Result<(), Error> {
        if self.history.restoring && self.store.space().batching() {
            // The one-shot metadata ceiling is already reserved. Continue
            // charging new data pages and account for guarantees normally.
            return self.reserve_for(
                vol,
                Need {
                    meta: 0,
                    data: need.data,
                    dup: need.dup,
                },
                Purpose::Normal,
            );
        }
        let need = self.volume_asks(vol, need, releases)?;
        self.reserve_for(vol, need, purpose)
    }

    /// What [`Pool::reserve_volume`] sets aside for a call that needs `need` and lets go of
    /// `releases`.
    pub(crate) fn volume_asks(
        &self,
        vol: VolId,
        mut need: Need,
        releases: crate::data::Releases,
    ) -> Result<Need, Error> {
        if releases.shared > 0 {
            // Each decrement can dirty a path and one sibling per level.
            let height = self
                .vol(vol)?
                .disk_root
                .map_or(1, |r| u64::from(r.level) + 1);
            let extra = (2 * height)
                .checked_mul(releases.shared)
                .ok_or(Error::NoSpace)?;
            need.meta = need.meta.checked_add(extra).ok_or(Error::NoSpace)?;
        }
        self.volume_need(vol, need, releases.total)
    }

    pub(crate) fn volume_need(
        &self,
        vol: VolId,
        mut need: Need,
        extents: u64,
    ) -> Result<Need, Error> {
        // Up to four paths (two directory keys and two inodes), both
        // halves of each split and a root. Include one level of growth
        // above the sealed root. Further splits in the group are paid
        // for by the calls that grew it.
        let levels = self
            .vol(vol)?
            .disk_root
            .map_or(1, |r| u64::from(r.level) + 2)
            .min(MAX_HEIGHT as u64);
        need.meta = need
            .meta
            .checked_add((4 * (2 * levels + 1)).saturating_sub(crate::allocator::RESERVE_PER_OP))
            .ok_or(Error::NoSpace)?;
        if let Some((_, s)) = self
            .history
            .catalogue
            .rows
            .range((vol.0, 0)..=(vol.0, u64::MAX))
            .rfind(|(_, s)| s.drain.is_none())
        {
            // Include dropped volume leaves on truncate/unlink. A short
            // list cannot require more paths than its current fan-out.
            let entries = need
                .meta
                .checked_add(extents.checked_mul(2).ok_or(Error::NoSpace)?)
                .ok_or(Error::NoSpace)?;
            let mut width = 1u64;
            let mut touched = 0u64;
            if !s.list.is_null() {
                for _ in 0..=s.list.level {
                    touched = touched
                        .checked_add(width.min(entries))
                        .ok_or(Error::NoSpace)?;
                    width = width.saturating_mul(crate::format::INTERIOR_MAX as u64);
                }
            }
            // Each touched node may split. Further growth is bounded by
            // half-full leaves and interiors, with room for a new root
            // and the path updating the snapshot descriptor.
            let extra = touched
                .checked_mul(2)
                .and_then(|n| n.checked_add(entries.div_ceil(10)))
                .and_then(|n| n.checked_add(2 * MAX_HEIGHT as u64 + 1))
                .ok_or(Error::NoSpace)?;
            need.meta = need.meta.checked_add(extra).ok_or(Error::NoSpace)?;
        }
        Ok(need)
    }

    /// A saved root still protects this volume, including any draining tombstone.
    pub fn has_history(&self, vol: VolId) -> bool {
        self.history
            .catalogue
            .rows
            .range((vol.0, 0)..=(vol.0, u64::MAX))
            .next()
            .is_some()
    }

    /// The catalogue still contains only earlier cuts here. Even when the
    /// current transaction creates a set, its new rows go in after this pass.
    pub(crate) fn retire_volume(
        &mut self,
        vol: VolId,
        p: BlockPtr,
        n: u64,
        wipe: bool,
    ) -> Result<(), Error> {
        self.retire_at(vol, p, n, wipe, n)
    }

    fn retire_at(
        &mut self,
        vol: VolId,
        p: BlockPtr,
        n: u64,
        wipe: bool,
        retired: u64,
    ) -> Result<(), Error> {
        let Some((&row, s)) = self
            .history
            .catalogue
            .rows
            .range((vol.0, 0)..=(vol.0, u64::MAX))
            .rfind(|(_, s)| s.drain.is_none())
        else {
            return self.retire(p, n, wipe);
        };
        if wipe
            || s.cut >= retired
            || retired > n
            || p.birth == 0
            || p.birth >= n
            || self.store.space().is_logged(p.addr, p.blocks)
        {
            return Err(Error::Invalid);
        }
        let kind = if p.kind == crate::format::KIND_DATA {
            crate::chunks::ChunkKind::Data
        } else {
            crate::chunks::ChunkKind::Meta
        };
        if !self.store.space().releasable(kind, p.addr, p.blocks) {
            return Err(crate::pool::damaged(p.addr, DamageKind::Tree));
        }
        let (row, s) = if self.history.catalogue.spans.contains_key(&p.addr) {
            let Some((&r, cut)) =
                self.history
                    .catalogue
                    .rows
                    .range((vol.0, 0)..=row)
                    .rfind(|(_, x)| {
                        x.drain.is_none() && self.history.catalogue.holds(vol.0, p, x.cut, retired)
                    })
            else {
                return self.retire(p, n, false);
            };
            (r, cut.clone())
        } else {
            if p.birth > s.cut {
                return self.retire(p, n, false);
            }
            (row, s.clone())
        };
        self.retain_on(row, &s, p, retired)
    }

    pub(crate) fn retain_on(
        &mut self,
        row: Row,
        s: &Snapshot,
        p: BlockPtr,
        retired: u64,
    ) -> Result<(), Error> {
        let k = Key {
            obj: p.birth,
            ty: crate::format::TY_RETAINED,
            off: p.addr,
        };
        let bytes = Retained {
            owner: s.guid,
            retired,
            ptr: p,
        }
        .for_list(k)
        .map_err(|_| Error::Invalid)?;
        let list = self.history.lists.entry(row).or_insert_with(|| {
            if s.list.is_null() {
                Tree::new_empty(DEAD_TREE, &mut self.cache)
            } else {
                Tree::open(DEAD_TREE, s.list)
            }
        });
        if list
            .insert(&mut self.cache, &mut self.store, k, &bytes)?
            .is_some()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// Runs with metadata logging off. Thus the bitmaps cover all list
    /// nodes. Replaced list pages belong to the ring only, never to the
    /// captured volume. Keep partially written trees intact for NoSpace retry.
    pub(crate) fn finish_history(&mut self, n: u64) -> Result<(), Error> {
        while let Some((&r, tree)) = self.history.lists.iter_mut().next() {
            let mut freed = Vec::new();
            let root = tree.write_dirty(
                &mut self.cache,
                &mut self.store,
                n,
                &mut freed,
                Purpose::Freeing,
            )?;
            let mut s = self
                .history
                .catalogue
                .rows
                .get(&r)
                .ok_or(Error::Invalid)?
                .clone();
            s.list = root;
            self.put_snapshot(r, s)?;
            for ptr in freed {
                self.retire(ptr, n, false)?;
            }
            self.history.lists.remove(&r);
        }
        for (r, mut s) in core::mem::take(&mut self.history.creating) {
            s.root = self.vol(VolId(r.0))?.disk_root.ok_or(Error::Invalid)?;
            self.put_snapshot(r, s)?;
        }
        Ok(())
    }
}

/// Internal selector shared by live and immutable read paths. A saved
/// tree bypasses all dirty data in the live volume's page cache.
#[derive(Clone, Copy)]
pub(crate) struct View {
    pub(crate) vol: VolId,
    pub(crate) root: Option<BlockPtr>,
}
impl From<VolId> for View {
    fn from(vol: VolId) -> Self {
        Self { vol, root: None }
    }
}
impl<D: Disk> Pool<D> {
    pub(crate) fn view_get(&mut self, view: View, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        match view.root {
            None => self.vget(view.vol, key),
            Some(root) => Tree::open(crate::volume::tree_id(view.vol.0)?, root).get(
                &mut self.cache,
                &mut self.store,
                key,
            ),
        }
    }
    pub(crate) fn view_range(
        &mut self,
        view: View,
        from: &Key,
        to: &Key,
        max: usize,
    ) -> Result<Vec<(Key, Vec<u8>)>, Error> {
        match view.root {
            None => self.vrange(view.vol, from, to, max),
            Some(root) => Tree::open(crate::volume::tree_id(view.vol.0)?, root).range(
                &mut self.cache,
                &mut self.store,
                from,
                to,
                max,
            ),
        }
    }
}
