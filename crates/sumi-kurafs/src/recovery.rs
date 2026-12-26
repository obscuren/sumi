//! A restore is a checked, single-writer operation. The service builds
//! the ordered actions from two authenticated directory connections.
//! Prepare and completion are ordinary CoW generations. Restart never
//! interprets a prepared receipt as authority to continue a write.
//!
//! # Room
//!
//! A job is many calls in one commit. Each call reserves its own worst case, as if no other
//! call dirtied the same nodes, so a file written in 128 pieces reserved some 8 000 metadata
//! blocks and used 30: a restore was refused for room that it did not need. So the job sets one
//! ceiling before its first change ([`Pool::reserve_job`]), the calls after it reserve only
//! their file data, and the allocator refuses to draw past it. The review runs the whole job on
//! a private copy of the pool's state, so a refusal always comes before the first write.
use crate::{
    allocator::{Need, PAGES_PER_META, Purpose},
    chunks::ChunkKind,
    format::{Key, MAX_HEIGHT, rd64},
    snapshot::{Records, binding_id, binding_key},
    *,
};
use alloc::{format, vec, vec::Vec};
pub(crate) const TY_RECOVERY: u8 = 35;
pub(crate) const RECOVERY_RO: u64 = 128;
pub const PREPARED: u8 = 1;
pub const COPY: u8 = 2;
pub const REPLACE: u8 = 3;
pub const MERGE: u8 = 4;
pub const MAX_ACTIONS: usize = 4096;
pub const MAX_DATA: u64 = 8 << 20;
const KEEP: usize = 512;
/// The metadata a receipt reserves for itself: a path of the pool tree, split, with a new root.
const RECEIPT_META: u64 = 2 * (2 * MAX_HEIGHT as u64 + 1);
/// A job of more actions may run under an estimate ([`Pool::reserve_job`]).
const FEW: usize = 16;
pub type Id = [u8; 16];
pub type Digest = [u8; 32];
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResultRow {
    pub op: Id,
    pub uid: u32,
    pub scope: Digest,
    pub intent: Digest,
    pub phase: u8,
    pub commit: u64,
    pub undo: Id,
    pub number: u64,
    pub utc: u64,
    pub name: Vec<u8>,
}
fn valid_location(name: &[u8]) -> bool {
    core::str::from_utf8(name).is_ok()
        && name.len() <= crate::format::VALUE_MAX - 110
        && name
            .split(|&b| b == b'/')
            .all(|c| crate::dir::check_name(c).is_ok() && c != b".versions")
}
impl ResultRow {
    fn bytes(&self) -> Vec<u8> {
        let mut b = vec![1, self.phase];
        b.extend(self.uid.to_le_bytes());
        b.extend(self.scope);
        b.extend(self.intent);
        b.extend(self.commit.to_le_bytes());
        b.extend(self.undo);
        b.extend(self.number.to_le_bytes());
        b.extend(self.utc.to_le_bytes());
        b.extend(&self.name);
        b
    }
    fn parse(k: Key, b: &[u8], latest: u64) -> Result<Self, DamageKind> {
        let err = DamageKind::Decode;
        let (h, name) = b.split_first_chunk::<110>().ok_or(err)?;
        let r = Self {
            op: binding_id(k),
            phase: h[1],
            uid: u32::from_le_bytes(h[2..6].try_into().map_err(|_| err)?),
            scope: h[6..38].try_into().map_err(|_| err)?,
            intent: h[38..70].try_into().map_err(|_| err)?,
            commit: rd64(h, 70),
            undo: h[78..94].try_into().map_err(|_| err)?,
            number: rd64(h, 94),
            utc: rd64(h, 102),
            name: name.to_vec(),
        };
        if h[0] != 1
            || !(PREPARED..=MERGE).contains(&r.phase)
            || k.obj == 0
            || k.off == 0
            || r.commit <= k.obj
            || r.commit > latest
            || r.scope == [0; 32]
            || r.intent == [0; 32]
            || (r.number == 0) != (r.undo == [0; 16])
            || matches!(r.phase, PREPARED | MERGE) && r.number == 0
            || r.phase == COPY && r.number != 0
            || !valid_location(name)
        {
            return Err(err);
        }
        Ok(r)
    }
}
impl Records {
    pub(crate) fn add_recovery(&mut self, k: Key, b: &[u8], latest: u64) -> Result<(), DamageKind> {
        let row = ResultRow::parse(k, b, latest)?;
        if self.recoveries.len() >= KEEP || self.recoveries.insert(row.op, row).is_some() {
            return Err(DamageKind::Decode);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Parent {
    Live(ObjId),
    Created(usize),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Remove {
        parent: ObjId,
        name: Vec<u8>,
        expected: ObjId,
    },
    Make {
        parent: Parent,
        name: Vec<u8>,
        source: Option<ObjId>,
        kind: ObjKind,
        mode: u32,
        mtime: u64,
    },
}
#[derive(Clone, Debug)]
pub struct Job {
    pub source: SnapshotReader,
    pub dest: VolId,
    pub uid: u32,
    pub gid: u32,
    pub scope: Digest,
    pub intent: Digest,
    pub op: Id,
    pub mode: u8,
    pub now: u64,
    pub name: Vec<u8>,
    pub actions: Vec<Action>,
}
impl Job {
    fn derive(&self, which: u8) -> Id {
        let mut h = blake3::Hasher::new_derive_key("Kura recovery identity v1");
        h.update(&self.op);
        h.update(&self.scope);
        h.update(&[which]);
        let mut id = [0; 16];
        id.copy_from_slice(&h.finalize().as_bytes()[..16]);
        id
    }
    pub fn destructive(&self) -> bool {
        (self.mode == MERGE && !self.actions.is_empty())
            || self
                .actions
                .iter()
                .any(|a| matches!(a, Action::Remove { .. }))
    }
}
impl<D: Disk> Pool<D> {
    /// Number to bind to the proposed manual undo point.
    pub fn recovery_number(&self, v: VolId) -> Result<u64, Error> {
        self.vol(v)?.snapshot_number()
    }
    pub fn recovery_result(
        &self,
        op: Id,
        uid: u32,
        scope: Digest,
    ) -> Result<Option<ResultRow>, Error> {
        self.usable()?;
        Ok(self
            .history
            .records
            .recoveries
            .get(&op)
            .filter(|r| r.uid == uid && r.scope == scope)
            .cloned())
    }
    fn record_recovery(&mut self, r: &ResultRow) -> Result<(), Error> {
        let key = binding_key(TY_RECOVERY, r.op);
        let bytes = r.bytes();
        let decoded =
            ResultRow::parse(key, &bytes, self.next_commit()?).map_err(|_| Error::Invalid)?;
        self.store.space_mut().reserve_quiet(
            Need {
                meta: RECEIPT_META,
                data: 0,
                dup: 0,
            },
            Purpose::Normal,
        )?;
        let map = &mut self.history.records.recoveries;
        if let Some(old) = map.get(&r.op) {
            if old.phase != PREPARED
                || r.phase == PREPARED
                || old.intent != r.intent
                || old.undo != r.undo
            {
                return Err(Error::Exists);
            }
        } else if map.len() == KEEP {
            let (&old, _) = map
                .iter()
                .min_by_key(|(_, r)| r.commit)
                .ok_or(Error::Invalid)?;
            self.pool_tree
                .remove(
                    &mut self.cache,
                    &mut self.store,
                    &binding_key(TY_RECOVERY, old),
                )?
                .ok_or(Error::Invalid)?;
            map.remove(&old);
        }
        self.pool_tree
            .insert(&mut self.cache, &mut self.store, key, &bytes)?;
        map.insert(r.op, decoded);
        self.ro_compat |= RECOVERY_RO;
        Ok(())
    }
    fn valid_job(&self, q: &Job) -> Result<(), Error> {
        self.writable()?;
        self.saved_view(&q.source)?;
        let k = binding_key(TY_RECOVERY, q.op);
        // A harmless group sync can happen during confirmation. Permit
        // a bounded gap, always followed by the full fresh projection. An
        // evicted operation necessarily predates at least KEEP publications.
        if k.obj == 0
            || k.obj > self.last
            || self.last - k.obj >= KEEP as u64
            || k.off == 0
            || self.history.records.recoveries.contains_key(&q.op)
            || self.ring.blind()
            || !self.store.space().held().is_empty()
            || self.has_background_work()
        {
            return Err(Error::Busy);
        }
        let vol = self.vol(q.dest)?;
        if vol.kind != VolumeKind::File
            || vol.room.flags != 0
            || !(COPY..=MERGE).contains(&q.mode)
            || q.actions.len() > MAX_ACTIONS
            || q.actions.is_empty()
            || q.mode == COPY && q.destructive()
        {
            return Err(Error::Invalid);
        }
        if !valid_location(&q.name) {
            return Err(Error::InvalidName);
        }
        Ok(())
    }
    /// Side-effect free capacity and quota check, including the dirty prefix.
    pub fn preview_recovery(&mut self, q: &Job) -> Result<ResultRow, Error> {
        self.valid_job(q)?;
        let mut p = self.trial();
        let result = p.run_job(q)?;
        let u = p.volume_usage(q.dest, p.last)?;
        if u.limits.limit != 0 && u.charged() > u.limits.limit {
            return Err(Error::NoSpace);
        }
        Ok(result)
    }
    pub fn restore(&mut self, q: &Job) -> Result<ResultRow, Error> {
        if let Some(row) = self.recovery_result(q.op, q.uid, q.scope)? {
            return if row.intent == q.intent {
                Ok(row)
            } else {
                Err(Error::Exists)
            };
        }
        self.preview_recovery(q)?;
        // No other caller runs between projection and publication. A real disk
        // failure here invalidates this writer. Reopen resolves the receipt.
        let prior = self.policy.preview;
        self.policy.preview = true;
        let result = self.run_job(q);
        self.policy.preview = prior;
        self.settled(result)
    }
    fn run_job(&mut self, q: &Job) -> Result<ResultRow, Error> {
        self.history.restoring = true;
        let mut row = ResultRow {
            op: q.op,
            uid: q.uid,
            scope: q.scope,
            intent: q.intent,
            phase: PREPARED,
            commit: self.next_commit()?,
            undo: [0; 16],
            number: 0,
            utc: q.now,
            name: q.name.clone(),
        };
        if q.destructive() {
            let before = self.preimage(q, None)?;
            row.undo = q.derive(1);
            row.number = self.vol(q.dest)?.snapshot_number()?;
            let set = q.derive(2);
            let label = format!("before-restore-{:032x}", u128::from_be_bytes(q.op));
            self.record_recovery(&row)?;
            let saved = self.create_snapshot_set(
                SnapshotRequest {
                    principal: u64::from(q.uid),
                    set,
                    members: &[q.dest],
                    kind: SnapshotKind::Manual,
                    label: label.as_bytes(),
                    utc_ns: Some(q.now),
                    bucket: 0,
                },
                q.now,
                || Ok(row.undo),
            )?;
            if saved.publication.is_none()
                || saved
                    .members
                    .first()
                    .is_none_or(|id| id.number != row.number || id.guid != row.undo)
            {
                return Err(Error::Invalid);
            }
            // The writer's node cache can still contain the original dirty
            // leaf, including all bytes of an inline file. Require that a
            // fresh reader can find the receipt and undo without that cache.
            let commit = self.last_commit();
            let disk: &mut dyn Disk = self.store.disk_mut();
            let mut cold = Pool::open(disk, Mode::ReadOnly).map_err(|why| match why {
                OpenError::Disk(e) => Error::Disk(e),
                OpenError::Damaged(d) => Error::Damaged(d),
                _ => Error::Invalid,
            })?;
            if cold.last_commit() != commit
                || cold.recovery_result(q.op, q.uid, q.scope)?.as_ref() != Some(&row)
            {
                return Err(Error::Invalid);
            }
            let rd = cold.open_snapshot(*saved.members.first().ok_or(Error::Invalid)?)?;
            if cold.preimage(q, Some(&rd))? != before {
                return Err(Error::Invalid);
            }
        }
        self.reserve_job(q)?;
        let mut made = Vec::new();
        let mut times = Vec::new();
        let mut total = 0;
        for action in &q.actions {
            match action {
                Action::Remove {
                    parent,
                    name,
                    expected,
                } => {
                    if self.lookup(q.dest, *parent, name)? != Some(*expected) {
                        return Err(Error::Busy);
                    }
                    self.unlink(q.dest, *parent, name, q.now)?;
                }
                Action::Make {
                    parent,
                    name,
                    source,
                    kind,
                    mode,
                    mtime,
                } => {
                    let parent = match *parent {
                        Parent::Live(v) => v,
                        Parent::Created(i) => *made.get(i).ok_or(Error::Invalid)?,
                    };
                    let allowed = if *kind == ObjKind::Dir { 0o700 } else { 0o600 };
                    if mode & !allowed != 0 {
                        return Err(Error::Invalid);
                    }
                    let id = self.create(
                        q.dest,
                        parent,
                        name,
                        *kind,
                        Owner {
                            uid: q.uid,
                            gid: q.gid,
                            mode: *mode,
                        },
                        q.now,
                    )?;
                    if let Some(src) = source {
                        let st = self.snapshot_stat(&q.source, *src)?;
                        if st.kind != *kind {
                            return Err(Error::Invalid);
                        }
                        if *kind == ObjKind::File {
                            self.restore_bytes(q, *src, id, st.size, &mut total)?;
                        }
                    } else if *kind != ObjKind::Dir {
                        return Err(Error::Invalid);
                    }
                    times.push((id, *mtime));
                    made.push(id);
                }
            }
        }
        for (id, mtime) in times.into_iter().rev() {
            self.set_mtime(q.dest, id, mtime, q.now)?;
        }
        row.phase = q.mode;
        row.commit = self.next_commit()?;
        self.record_recovery(&row)?;
        self.commit(q.now)?;
        self.history.restoring = false;
        Ok(row)
    }

    /// Reserves the metadata of a whole job (module header "Room"). Nothing is changed yet.
    ///
    /// **The bound.** What the job's commit can draw, term by term:
    ///
    /// 1. *Every action, the worst case of one call* (`reserve_volume`). That is four paths of
    ///    the volume's tree with both halves of every split and a new root, the list of what the
    ///    newest snapshot keeps of the nodes and extents replaced, and the pending list. A
    ///    `Make` is several calls, but all on the same paths: the entry in its folder, the
    ///    folder's inode, and the new object, whose items all lie side by side. A `Remove` is
    ///    one call, with the extents that it lets go of at once.
    /// 2. *The file data's extents.* At most one item for each page, 15 to a half-full leaf,
    ///    and the interior nodes over those leaves, 17 or more to a node.
    /// 3. *The bitmaps*, the one cost that grows with how scattered the free room is
    ///    ([`Pool::bitmaps`]): the bitmap of every chunk that the blocks of 1 and 2 and the
    ///    file data can fall in, and the nodes of the pool tree that point at them.
    /// 4. *What the commit writes for itself*: the pool, chunk and pending trees. It is
    ///    reserved at all times (`COMMIT_RESERVE`), as is the receipt with `record_recovery`,
    ///    and neither is part of this ceiling.
    ///
    /// **When the bound does not fit.** It counts every action as if it shared no node with
    /// another, so for a folder of a thousand files it is far above what they use.
    ///
    /// - A job of more than [`FEW`] actions then takes an *estimate*: 128 blocks and 3 for each
    ///   action, with terms 2 and 3, or without them if even that is too much. New files of
    ///   one folder stay well below it. A merge into many large folders can need more. The
    ///   allocator then refuses the block past the ceiling, the review ends in `NoSpace`, and
    ///   nothing was written. Such a job goes through once there is room for the bound.
    /// - A smaller job goes on as any other calls do: each reserves for itself.
    ///
    /// So no job is refused that fitted before the bound was here.
    ///
    /// Every number comes from the job or from memory: actions and bytes are limited, tree
    /// heights and lists are checked when they are read, chunks are those of the map.
    fn reserve_job(&mut self, q: &Job) -> Result<(), Error> {
        let few = q.actions.len() <= FEW;
        let estimate = 128 + 3 * q.actions.len() as u64;
        #[cfg(test)]
        if self.store.space().restore.old_rule {
            self.store.space_mut().restore.bound = false;
            return if few {
                Ok(())
            } else {
                self.start_job(q, estimate)
            };
        }
        let kind = self.data_kind(q.dest)?;
        let (pages, files) = self.job_pages(q)?;
        let leaves = pages.div_ceil(PAGES_PER_META);
        let extents = leaves + leaves.div_ceil(17);
        let calls = self.job_calls(q)?;
        let trees = calls.saturating_add(extents);
        let bound = trees.saturating_add(self.bitmaps(kind, pages, trees));
        // The file data must fit beside the ceiling. A file's first page can be reserved once
        // more, by the call that gives the file its size.
        let blocks = pages.saturating_add(files);
        let fits = |p: &Self, meta: u64| {
            p.store.space().fits_normal(Need {
                meta: meta.saturating_add(RECEIPT_META),
                data: if kind == ChunkKind::Data { blocks } else { 0 },
                dup: if kind == ChunkKind::Data { 0 } else { blocks },
            })
        };
        let trees = estimate + extents;
        let wide = trees.saturating_add(self.bitmaps(kind, pages, trees));
        let ceiling = if fits(self, bound) {
            Some(bound)
        } else if few {
            None
        } else if fits(self, wide) {
            Some(wide)
        } else {
            Some(estimate)
        };
        #[cfg(test)]
        let ceiling = {
            let probe = &mut self.store.space_mut().restore;
            probe.bound = ceiling == Some(bound);
            probe.ceiling.or(ceiling)
        };
        match ceiling {
            Some(meta) => self.start_job(q, meta),
            None => Ok(()),
        }
    }

    fn start_job(&mut self, q: &Job, meta: u64) -> Result<(), Error> {
        let need = Need {
            meta,
            data: 0,
            dup: 0,
        };
        self.reserve_for(q.dest, need, Purpose::Normal)?;
        self.store.space_mut().start_batch();
        Ok(())
    }

    /// The pages of file data that the job writes, and its files with data.
    fn job_pages(&mut self, q: &Job) -> Result<(u64, u64), Error> {
        let view = self.saved_view(&q.source)?;
        let (mut pages, mut files, mut total) = (0u64, 0, 0u64);
        for action in &q.actions {
            let Action::Make {
                source: Some(src),
                kind: ObjKind::File,
                ..
            } = action
            else {
                continue;
            };
            let size = self.snapshot_stat(&q.source, *src)?.size;
            for (from, to) in self.restore_ranges(view, *src, size)? {
                total = total
                    .checked_add(to - from)
                    .filter(|n| *n <= MAX_DATA)
                    .ok_or(Error::TooBig)?;
                pages += (to - from).div_ceil(BLOCK as u64);
            }
            files += 1;
        }
        Ok((pages, files))
    }

    /// The sum of one call's worst case for every action (term 1).
    fn job_calls(&mut self, q: &Job) -> Result<u64, Error> {
        let one = self
            .volume_asks(q.dest, Need::call(0, 0), Default::default())?
            .meta;
        let mut sum = 0u64;
        for action in &q.actions {
            let meta = match action {
                Action::Make { .. } => one,
                Action::Remove { expected, .. } => {
                    let gone = self.retirement_need(q.dest, *expected, 0)?;
                    self.volume_asks(q.dest, Need::call(0, gone.total), gone)?
                        .meta
                }
            };
            sum = sum.checked_add(meta).ok_or(Error::NoSpace)?;
        }
        Ok(sum)
    }

    /// The most metadata that the bitmaps cost a commit writing `pages` blocks of file data of
    /// `kind` and `nodes` blocks of metadata (term 3).
    ///
    /// Single blocks go to the first chunk with room, so they fill one chunk after the other:
    /// they touch the chunks, in order, whose free blocks hold them all, and new ones for the
    /// rest. A window written as one extent can pass over chunks without a long enough run,
    /// which is one more chunk for each window. File data that waits already goes first.
    pub(crate) fn bitmaps(&self, kind: ChunkKind, pages: u64, nodes: u64) -> u64 {
        let space = self.store.space();
        let map = self.store.chunks();
        let cb = map.chunk_blocks();
        let touched = |kind: ChunkKind, blocks: u64| {
            let mut left = blocks;
            let mut chunks = 0u64;
            for c in map.iter().filter(|c| c.kind == kind) {
                if left == 0 {
                    break;
                }
                if map.retired(c.index) || map.is_claim(c) {
                    continue;
                }
                let used = space.bitmap(c.index).map_or(0, |bits| {
                    bits.iter().map(|b| u64::from(b.count_ones())).sum()
                });
                let free = cb.saturating_sub(used);
                if free > 0 {
                    chunks += 1;
                    left = left.saturating_sub(free);
                }
            }
            chunks + left.div_ceil(cb)
        };
        let held = space.reserved();
        let waiting = if kind == ChunkKind::Data {
            held.data
        } else {
            held.dup
        };
        let data = if pages == 0 {
            0
        } else {
            touched(kind, pages.saturating_add(waiting)) + pages.div_ceil(u64::from(BIG))
        };
        // The chunk tree has a chunk of its own, and may need a second.
        let chunks = data + touched(ChunkKind::Meta, nodes.saturating_add(held.meta)) + 2;
        let each = crate::space::pages(cb);
        let blocks = chunks.saturating_mul(each);
        // A leaf that is a quarter full holds 8 pointers, or fewer if it shares them with receipts
        // and lists: the room that the other terms leave covers that. Written twice at the most: a commit
        // goes over its own trees again until they name every block it took.
        let all = (map.iter().count() as u64 + chunks).saturating_mul(each);
        blocks.saturating_add(2 * blocks.min(all.div_ceil(8) + 1))
    }

    // Hash accepted bytes before committing the undo point. Verify the
    // pinned point independently before the first live edit.
    fn preimage(&mut self, q: &Job, saved: Option<&SnapshotReader>) -> Result<Digest, Error> {
        let mut h = blake3::Hasher::new_derive_key("Kura restore pre-image v1");
        let uuid = self.vol(q.dest)?.uuid;
        let mut bytes = vec![0; 65536];
        let mut total = 0u64;
        for a in &q.actions {
            let Action::Remove {
                parent,
                name,
                expected,
            } = a
            else {
                continue;
            };
            let found = match saved {
                Some(rd) => self.snapshot_lookup(rd, *parent, name)?,
                None => self.lookup(q.dest, *parent, name)?,
            };
            if found != Some(*expected) {
                return Err(Error::Busy);
            }
            let st = match saved {
                Some(rd) => self.snapshot_stat(rd, *expected)?,
                None => self.stat(q.dest, *expected)?,
            };
            h.update(&crate::version_identity(uuid, *expected, st));
            if st.kind != ObjKind::File {
                continue;
            }
            total = total
                .checked_add(st.size)
                .filter(|n| *n <= 2 * MAX_DATA)
                .ok_or(Error::TooBig)?;
            let mut off = 0;
            while off < st.size {
                let n = (st.size - off).min(bytes.len() as u64) as usize;
                let dst = bytes.get_mut(..n).ok_or(Error::Invalid)?;
                let got = match saved {
                    Some(rd) => self.snapshot_read(rd, *expected, off, dst)?,
                    None => self.read(q.dest, *expected, off, dst)?,
                };
                if got != n {
                    return Err(Error::Invalid);
                }
                h.update(dst);
                off += n as u64;
            }
        }
        Ok(*h.finalize().as_bytes())
    }
    /// Compare hole placement for equal-length files during exact planning.
    /// Include dirty pages without committing the caller's generation.
    pub fn recovery_layout_matches(
        &mut self,
        reader: &SnapshotReader,
        src: ObjId,
        dest: VolId,
        live: ObjId,
        size: u64,
    ) -> Result<bool, Error> {
        let saved = self.saved_view(reader)?;
        let expected = self.restore_ranges(saved, src, size)?;
        let actual = if self.uncommitted() {
            let mut view = self.trial();
            view.materialise()?;
            view.restore_ranges(dest.into(), live, size)?
        } else {
            self.restore_ranges(dest.into(), live, size)?
        };
        Ok(expected == actual)
    }

    fn restore_ranges(
        &mut self,
        view: snapshot::View,
        src: ObjId,
        size: u64,
    ) -> Result<Vec<(u64, u64)>, Error> {
        use crate::data::{decode_extent, extent_key, extents_end};
        let mut start = 0;
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        if self
            .view_get(view, &crate::data::inline_key(src))?
            .is_some()
        {
            ranges.push((0, size));
        }
        loop {
            let page = self.view_range(view, &extent_key(src, start), &extents_end(src), 16)?;
            if page.is_empty() {
                break;
            }
            for (k, v) in page {
                let ptr = decode_extent(k.off, &v).map_err(|_| Error::Invalid)?;
                start = k
                    .off
                    .checked_add(u64::from(ptr.blocks) * BLOCK as u64)
                    .ok_or(Error::Invalid)?;
                if k.off >= size || ranges.len() > 2048 {
                    return Err(Error::TooBig);
                }
                if let Some(t) = ranges.last_mut()
                    && t.1 == k.off
                {
                    t.1 = start.min(size)
                } else {
                    ranges.push((k.off, start.min(size)))
                }
            }
            if start >= size {
                break;
            }
        }
        Ok(ranges)
    }

    fn restore_bytes(
        &mut self,
        q: &Job,
        src: ObjId,
        id: ObjId,
        size: u64,
        total: &mut u64,
    ) -> Result<(), Error> {
        let view = self.saved_view(&q.source)?;
        let ranges = self.restore_ranges(view, src, size)?;
        self.set_size(q.dest, id, size, q.now)?;
        let mut buf = vec![0; 65536];
        for (mut off, end) in ranges {
            *total = total
                .checked_add(end - off)
                .filter(|n| *n <= MAX_DATA)
                .ok_or(Error::TooBig)?;
            while off < end {
                let n = (end - off).min(buf.len() as u64) as usize;
                let b = buf.get_mut(..n).ok_or(Error::Invalid)?;
                if self.snapshot_read(&q.source, src, off, b)? != n
                    || self.write(q.dest, id, off, b, q.now)? != n
                {
                    return Err(Error::Invalid);
                }
                off += n as u64;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_refuses_damaged_phase_id_scope_and_destination() {
        let mut op = [4; 16];
        op[..8].copy_from_slice(&12u64.to_le_bytes());
        let k = binding_key(TY_RECOVERY, op);
        let row = ResultRow {
            op,
            uid: 501,
            scope: [2; 32],
            intent: [3; 32],
            phase: MERGE,
            commit: 14,
            number: 2,
            utc: 1,
            undo: [1; 16],
            name: b"home/test/a".to_vec(),
        };
        let bytes = row.bytes();
        assert_eq!(ResultRow::parse(k, &bytes, 14).unwrap(), row);
        for len in 0..=110 {
            assert!(ResultRow::parse(k, &bytes[..len], 14).is_err())
        }
        assert!(ResultRow::parse(k, &bytes, 13).is_err());
        for range in [0..1, 1..2, 6..38, 38..70, 70..78, 78..94, 94..102, 78..102] {
            let mut torn = bytes.clone();
            torn[range.clone()].fill(0);
            assert!(ResultRow::parse(k, &torn, 14).is_err(), "{range:?}");
        }
        for name in [
            b"/abs".as_slice(),
            b"a//b",
            b"a/../b",
            b".versions/target",
            b"bad/\xff",
        ] {
            let mut torn = bytes[..110].to_vec();
            torn.extend_from_slice(name);
            assert!(ResultRow::parse(k, &torn, 14).is_err(), "{name:?}");
        }
    }
}
