//! Same-volume file copies. Only metadata moves. Private extent items have
//! a reserved object number but neither an inode nor a directory entry.
//! An interrupted copy has no live lease and is reaped as a detached range.
use crate::{
    DamageKind, Disk, Error, ObjId, ObjKind, Owner, Pool, Stat, VolId, VolumeKind,
    allocator::{Need, Purpose},
    btree::{NodeCache, Tree},
    data::{decode_extent, extent_key, extents_end, inline_key},
    format::{
        BlockPtr, Key, MAX_HEIGHT, TY_CLONE,
        history::{CLONE_RO, Shared, TY_STAGE},
        rd64,
    },
    pool::damaged,
    store::Store,
};
use alloc::{sync::Arc, vec::Vec};

const BATCH: usize = 16;
const H: u64 = MAX_HEIGHT as u64;

/// Admission hook for the accounting layer. Already-shared data needs
/// no new data blocks. Reserve metadata and both copies of each stripe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloneBudget {
    pub volume: VolId,
    pub owner: Owner,
    pub logical_bytes: u64,
    pub metadata_blocks: u64,
    pub extents: usize,
    pub publishing: bool,
}

/// Authority for one in-progress copy. Dropping this token cancels the
/// copy. Each step checks the source revision and the volume's original
/// copy policy before using its next page of pointers. A token never
/// survives a remount. A prefix found on restart goes to cleanup.
pub struct CloneSession {
    pin: Arc<()>,
    revision: Stat,
    policy_generation: u64,
    copies: u8,
    source: ObjId,
    vol: VolId,
    dir: ObjId,
    name: Vec<u8>,
    owner: Owner,
    done: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Stage {
    pub(crate) vol: VolId,
    pub(crate) obj: ObjId,
    pub(crate) source: ObjId,
    pub(crate) revision: u64,
    pub(crate) size: u64,
    pub(crate) last: u64,
    pub(crate) count: u64,
}
impl Stage {
    fn key(&self) -> Key {
        Key {
            obj: self.vol.0,
            ty: TY_STAGE,
            off: self.obj.0,
        }
    }
    fn encode(self) -> [u8; 40] {
        let mut b = [0; 40];
        for (dst, x) in b.as_chunks_mut::<8>().0.iter_mut().zip([
            self.source.0,
            self.revision,
            self.size,
            self.last,
            self.count,
        ]) {
            dst.copy_from_slice(&x.to_le_bytes());
        }
        b
    }
    pub(crate) fn decode(k: Key, b: &[u8]) -> Result<Self, DamageKind> {
        let bad = DamageKind::Decode;
        let b: &[u8; 40] = b.try_into().map_err(|_| bad)?;
        let s = Self {
            vol: VolId(k.obj),
            obj: ObjId(k.off),
            source: ObjId(rd64(b, 0)),
            revision: rd64(b, 8),
            size: rd64(b, 16),
            last: rd64(b, 24),
            count: rd64(b, 32),
        };
        if k.ty != TY_STAGE
            || k.obj == 0
            || s.source.0 <= crate::ROOT_OBJ.0
            || s.source.0 >= k.off
            || s.last >= s.size
            || s.size > crate::MAX_FILE
            || s.count == 0
            || s.count > s.size.div_ceil(crate::BLOCK as u64)
        {
            return Err(bad);
        }
        Ok(s)
    }
}
pub(crate) fn key(addr: u64) -> Key {
    Key {
        obj: 0,
        ty: TY_CLONE,
        off: addr,
    }
}
fn count(raw: Option<Vec<u8>>, ptr: BlockPtr) -> Result<u32, Error> {
    let Some(raw) = raw else { return Ok(1) };
    let row = Shared::decode(key(ptr.addr), &raw).map_err(|e| damaged(ptr.addr, e))?;
    if row.ptr != ptr {
        return Err(damaged(ptr.addr, DamageKind::Tree));
    }
    Ok(row.count)
}

/// True if another live or private reference still owns the data.
pub(crate) fn decrement<D: Disk>(
    tree: &mut Tree,
    cache: &mut NodeCache,
    store: &mut Store<D>,
    ptr: BlockPtr,
) -> Result<bool, Error> {
    let k = key(ptr.addr);
    match count(tree.get(cache, store, &k)?, ptr)? {
        1 => return Ok(false),
        2 => {
            tree.remove(cache, store, &k)?.ok_or(Error::Invalid)?;
        }
        n => {
            let value = Shared { ptr, count: n - 1 }
                .encode(k)
                .map_err(|_| Error::Invalid)?;
            tree.insert(cache, store, k, &value)?;
        }
    }
    Ok(true)
}

impl<D: Disk> Pool<D> {
    /// Diagnostic for a committed file. Returns the complete extent pointer
    /// and reference count at an exact extent start. Holes have no pointer.
    pub fn file_reference(
        &mut self,
        vol: VolId,
        file: ObjId,
        offset: u64,
    ) -> Result<Option<(BlockPtr, u32)>, Error> {
        self.usable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        if self.stat(vol, file)?.kind != ObjKind::File {
            return Err(Error::IsDir);
        }
        let Some(raw) = self.vget(vol, &extent_key(file, offset))? else {
            return Ok(None);
        };
        let p = decode_extent(offset, &raw).map_err(|e| damaged(0, e))?;
        Ok(Some((p, count(self.vget(vol, &key(p.addr))?, p)?)))
    }

    pub(crate) fn stage_on(&self, v: VolId) -> bool {
        self.history.records.stage.is_some_and(|s| s.vol == v)
    }
    pub(crate) fn abandoned(&self) -> bool {
        self.history.records.stage.is_some() && self.history.lease.upgrade().is_none()
    }
    fn clear_stage(&mut self) -> Result<(), Error> {
        if let Some(s) = self.history.records.stage.take() {
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &s.key())?
                .ok_or(Error::Invalid)?;
        }
        Ok(())
    }

    pub(crate) fn reap_stage(&mut self) -> Result<bool, Error> {
        if !self.abandoned() || self.admit_range().is_err() {
            return Ok(false);
        }
        let s = self.history.records.stage.ok_or(Error::Invalid)?;
        // Split two paths plus the pool row edits. Orphan cleanup has
        // priority unless the range queue itself must first make room.
        let need = Need {
            meta: 8 * H + 4,
            data: 0,
            dup: 0,
        };
        if let Err(e) = self.reserve_volume(s.vol, need, Default::default(), Purpose::Freeing) {
            if e != Error::NoSpace {
                return Err(e);
            }
            self.events.push(crate::Event::WorkDeferred {
                volume: s.vol,
                metadata: need.meta,
            });
            return Ok(false);
        }
        self.detach_range(s.vol, extent_key(s.obj, 0), extents_end(s.obj))?;
        self.clear_stage()?;
        Ok(true)
    }

    /// The caller checks authority on both ends. Sealed volumes may be
    /// populated by the offline image writer. Services are always excluded.
    pub fn begin_clone(
        &mut self,
        vol: VolId,
        source: ObjId,
        dir: ObjId,
        name: &[u8],
        owner: Owner,
        now: u64,
    ) -> Result<CloneSession, Error> {
        self.writable()?;
        if self.vol(vol)?.kind == VolumeKind::Service {
            return Err(Error::Invalid);
        }
        let revision = self.stat(vol, source)?;
        if revision.kind != ObjKind::File {
            return Err(Error::IsDir);
        }
        self.clone_destination(vol, dir, name)?;
        if self.history.lease.upgrade().is_some() {
            return Err(Error::Busy);
        }
        if self.uncommitted() || self.abandoned() {
            self.commit(now)?;
        }
        if self.history.records.stage.is_some() {
            return Err(Error::Busy);
        }
        let room = &self.vol(vol)?.room;
        let (policy_generation, copies) = (room.policy_generation, room.copies);
        let pin = Arc::new(());
        self.history.lease = Arc::downgrade(&pin);
        Ok(CloneSession {
            pin,
            revision,
            policy_generation,
            copies,
            vol,
            source,
            dir,
            name: name.to_vec(),
            owner,
            done: false,
        })
    }

    /// One metadata batch and one durable publication. A successful final
    /// step returns the new ID. A failure invalidates the session and leaves
    /// any durable prefix owned until the next cleanup transaction.
    pub fn advance_clone(
        &mut self,
        session: &mut CloneSession,
        now: u64,
        admit: impl FnOnce(CloneBudget) -> Result<(), Error>,
    ) -> Result<Option<ObjId>, Error> {
        self.writable()?;
        if session.done || !self.history.lease.ptr_eq(&Arc::downgrade(&session.pin)) {
            return Err(Error::Invalid);
        }
        let result = self
            .admit(session.vol, |p| p.clone_batch(session, now, |_| Ok(())))
            .and_then(|_| self.clone_batch(session, now, admit));
        if !matches!(result, Ok(None)) {
            self.history.lease = Default::default();
            session.done = true;
        }
        result
    }

    /// Synchronous convenience for trusted offline callers.
    pub fn clone_file(
        &mut self,
        vol: VolId,
        source: ObjId,
        dir: ObjId,
        name: &[u8],
        owner: Owner,
        now: u64,
    ) -> Result<ObjId, Error> {
        let mut session = self.begin_clone(vol, source, dir, name, owner, now)?;
        loop {
            if let Some(id) = self.advance_clone(&mut session, now, |_| Ok(()))? {
                return Ok(id);
            }
        }
    }

    fn clone_batch(
        &mut self,
        c: &CloneSession,
        now: u64,
        admit: impl FnOnce(CloneBudget) -> Result<(), Error>,
    ) -> Result<Option<ObjId>, Error> {
        let v = c.vol;
        // A private prefix may contain weaker extents than this batch.
        // A policy reversal also invalidates the original admission.
        let room = &self.vol(v)?.room;
        if room.policy_generation != c.policy_generation
            || room.copies != c.copies
            || self.stat(v, c.source)? != c.revision
        {
            return Err(Error::Busy);
        }
        let cookie = self.clone_destination(v, c.dir, &c.name)?;
        let prior = self.history.records.stage;
        let mut s = if let Some(s) = prior {
            s
        } else {
            let obj = ObjId(self.vol(v)?.next_obj);
            if obj.0 == u64::MAX {
                return Err(Error::NoSpace);
            }
            if self.object_has_items(v, obj.0)? {
                return Err(crate::object::bad_obj(v, obj));
            }
            Stage {
                vol: v,
                obj,
                source: c.source,
                revision: c.revision.data_gen,
                size: c.revision.size,
                last: 0,
                count: 0,
            }
        };
        let start = if s.count == 0 {
            0
        } else {
            s.last.checked_add(1).ok_or(Error::Invalid)?
        };
        let mut items = self.vrange(
            v,
            &extent_key(c.source, start),
            &extents_end(c.source),
            BATCH + 1,
        )?;
        let inline = if prior.is_none() {
            self.vget(v, &inline_key(c.source))?
        } else {
            None
        };
        if let Some(bytes) = &inline
            && (!items.is_empty()
                || bytes.len() as u64 != s.size
                || bytes.len() > crate::INLINE_MAX)
        {
            return Err(crate::object::bad_obj(v, c.source));
        }
        let mut limit = items.len().min(BATCH);
        let height = self.vol(v)?.disk_root.map_or(1, |p| u64::from(p.level) + 1);
        // Allow one split path for each count and file key, plus the
        // directory, inode and pool paths. Admission precedes mutation.
        let (need, reservation) = loop {
            let need = self.volume_need(
                v,
                Need {
                    meta: 4 * (2 * H + 1) + 4 * height * limit as u64 + 2,
                    data: 0,
                    dup: 0,
                },
                0,
            )?;
            // The first shared extent also has to leave enough room for
            // a one-entry transfer after a restart on a full pool.
            let mut reservation = need;
            if limit > 0 && self.ro_compat & CLONE_RO == 0 {
                reservation.meta +=
                    crate::snapshot::SHARED_STEP_META.saturating_sub(self.store.space().margin());
            }
            if limit <= 1 || self.store.space().fits_normal(reservation) {
                break (need, reservation);
            }
            limit /= 2;
        };
        let publishing = items.len() <= limit;
        items.truncate(limit);
        let mut increments = Vec::new();
        for (k, bytes) in &items {
            let p = decode_extent(k.off, bytes).map_err(|why| damaged(0, why))?;
            if k.off >= s.size
                || p.birth == 0
                || p.birth > self.last_commit()
                || !self
                    .store
                    .space()
                    .releasable(crate::chunks::ChunkKind::Data, p.addr, p.blocks)
                || self.store.space().is_logged(p.addr, p.blocks)
            {
                return Err(damaged(p.addr, DamageKind::Tree));
            }
            // Older source extents may predate a stricter policy. A
            // reference-only clone cannot supply a missing second copy.
            if c.copies == 2
                && self
                    .store
                    .chunks()
                    .locate(p.addr, p.blocks)
                    .map_err(|why| damaged(p.addr, why))?[1]
                    .is_none()
            {
                return Err(Error::Invalid);
            }
            let n = count(self.vget(v, &key(p.addr))?, p)?
                .checked_add(1)
                .ok_or(Error::TooBig)?;
            increments.push((
                key(p.addr),
                Shared { ptr: p, count: n }
                    .encode(key(p.addr))
                    .map_err(|_| Error::Invalid)?,
            ));
            s.last = k.off;
            s.count = s.count.checked_add(1).ok_or(Error::TooBig)?;
        }
        admit(CloneBudget {
            volume: v,
            owner: c.owner,
            logical_bytes: s.size,
            metadata_blocks: 2 * need.meta,
            extents: limit,
            publishing,
        })?;
        self.reserve_for(v, reservation, Purpose::Normal)?;
        let result = (|| {
            if prior.is_none() {
                let vol = self.vol_mut(v)?;
                vol.next_obj = s.obj.0 + 1;
                vol.dirty = true;
            }
            for ((k, value), (claim, row)) in items.into_iter().zip(increments) {
                self.vput(v, claim, &row)?;
                self.vput(v, extent_key(s.obj, k.off), &value)?;
            }
            if s.count > 0 {
                self.ro_compat |= CLONE_RO;
                self.store.space_mut().shared_floor();
            }
            if publishing {
                if let Some(raw) = inline {
                    self.vput(v, inline_key(s.obj), &raw)?;
                }
                self.publish_clone(v, c.dir, s.obj, cookie, &c.name, c.owner, s.size, now)?;
                self.clear_stage()?;
            } else {
                self.pool_tree
                    .insert(&mut self.cache, &mut self.store, s.key(), &s.encode())?;
                self.history.records.stage = Some(s);
            }
            Ok(())
        })();
        self.settled(result)?;
        self.commit(now)?;
        Ok(publishing.then_some(s.obj))
    }
}
