//! A purge never exposes a partially rewritten pool. Before activation
//! all writes go to free blocks. From activation through the last clear,
//! every normal open refuses the pool. Reentry reads both immutable
//! manifests from disk and re-proves exclusion against the final root.
use super::*;
use crate::{SECTOR, chunks::ChunkMap, format::rd64, quota::Trial};
use alloc::vec;
type Block = [u8; BLOCK];
const LAST: usize = BLOCK - SECTOR;
const MAX_WIPE: usize = 65536;
// One header, one old image per mirrored slot and one replacement.
const BASE: usize = 2 + RING_SLOTS;
const MAX_PAGES: usize = BASE + (MAX_WIPE * 8).div_ceil(BLOCK);

fn invalid<T>(_: T) -> Error {
    Error::Invalid
}
fn put(d: &mut impl Disk, at: u64, b: &Block) -> Result<(), Error> {
    d.write(at * BLOCK as u64, b).map_err(Error::Disk)
}
fn flush(d: &mut impl Disk) -> Result<(), Error> {
    d.flush().map_err(Error::Disk)
}
fn step(d: &mut impl Disk, at: u64, b: &Block) -> Result<(), Error> {
    d.write(at * BLOCK as u64 + LAST as u64, &b[LAST..])
        .map_err(Error::Disk)?;
    flush(d)?;
    if read(d, at)? != *b {
        return Err(Error::Disk(DiskError::Io));
    }
    Ok(())
}
fn pool_label(d: &mut impl Disk) -> Result<Label, Error> {
    let bytes = d.size();
    if !(MIN_POOL_BYTES..=MAX_INSPECT).contains(&bytes) || !bytes.is_multiple_of(BLOCK as u64) {
        return Err(Error::TooBig);
    }
    let b = read(d, 0)?;
    let l = Label::decode(&b).map_err(invalid)?;
    if l.version != FORMAT_VERSION
        || l.pool_blocks != bytes / BLOCK as u64
        || l.encode() != b
        || read(d, l.pool_blocks - 1)? != b
    {
        return Err(Error::Invalid);
    }
    Ok(l)
}
fn allocated<D: Disk>(p: &Pool<D>) -> Result<Blocks, Error> {
    let mut out = Blocks::new();
    let map = p.store.chunks();
    for c in map.iter() {
        let bits = p.store.space().bitmap(c.index).ok_or(Error::Invalid)?;
        for off in 0..map.chunk_blocks() {
            if bits.get((off / 8) as usize).ok_or(Error::Invalid)? & (1 << (off % 8)) != 0 {
                for &s in c.used_stripes() {
                    out.insert(s + off);
                }
            }
        }
    }
    Ok(out)
}

/// Extend the same bounded physical set used for staging and both
/// manifests. A free position on either stripe of a retired chunk is
/// unavailable. A required wipe has its own check against actual exclusions.
fn hold_quarantine(map: &ChunkMap, used: &mut Blocks) {
    for e in &map.ledger().exclusions {
        used.extend(e.start..e.start + e.blocks);
    }
    for c in map.iter().filter(|c| map.retired(c.index)) {
        for &at in c.used_stripes() {
            used.extend(at..at + map.chunk_blocks());
        }
    }
}

/// Exclusive boundaries for manifests, staging and wiping. Stop at
/// the emergency region even if all its blocks appear unused.
fn scratch_bounds(label: &Label) -> Result<[u64; 2], Error> {
    let n = label.pool_blocks;
    let [lo, hi] = fence_blocks(n);
    if !STAGE6 {
        return Ok([lo, hi]);
    }
    let (_, end) = crate::chunks::ChunkMap::for_pool(n, label.chunk_blocks)?.data_region();
    // Past the ledger page and the first installation record copy (6L-1).
    Ok([lo + 2, end.min(hi - 1)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Marker {
    generation: u64,
    location: [u64; 2],
    pages: u64,
    digest: [u8; 32],
}
impl Marker {
    // One sector carries every field that differs from canonical clear.
    fn block(&self, uuid: Guid, at: u64) -> Block {
        let mut b = clear_fence(uuid, at);
        let mut tail = b[LAST..].as_chunks_mut::<8>().0.iter_mut();
        for (dst, x) in tail.by_ref().zip([
            self.generation,
            self.location[0],
            self.location[1],
            self.pages,
        ]) {
            dst.copy_from_slice(&x.to_le_bytes());
        }
        b[LAST + 32..LAST + 64].copy_from_slice(&self.digest);
        let hash = blake3::hash(&b[..BLOCK - 32]);
        b[BLOCK - 32..].copy_from_slice(hash.as_bytes());
        b
    }
    fn parse(l: &Label, at: u64, b: &Block) -> Result<Option<Self>, Error> {
        if b == &clear_fence(l.pool_uuid, at) {
            return Ok(None);
        }
        let m = Self {
            generation: rd64(b, LAST),
            location: [rd64(b, LAST + 8), rd64(b, LAST + 16)],
            pages: rd64(b, LAST + 24),
            digest: b[LAST + 32..LAST + 64].try_into().map_err(invalid)?,
        };
        let [a, z] = scratch_bounds(l)?;
        if m.generation == 0
            || !(BASE as u64..=MAX_PAGES as u64).contains(&m.pages)
            || m.location[0] <= a
            || m.location[0].saturating_add(m.pages) > m.location[1]
            || m.location[1].saturating_add(m.pages) > z
            || *b != m.block(l.pool_uuid, at)
        {
            return Err(Error::Invalid);
        }
        Ok(Some(m))
    }
    fn load(&self, d: &mut impl Disk) -> Result<Vec<Block>, Error> {
        let mut bytes = Vec::new();
        for i in 0..self.pages {
            let page = read(d, self.location[0] + i)?;
            if read(d, self.location[1] + i)? != page {
                return Err(Error::Invalid);
            }
            bytes.push(page);
        }
        if *blake3::hash(bytes.as_flattened()).as_bytes() != self.digest {
            return Err(Error::Invalid);
        }
        Ok(bytes)
    }
}
fn free_pair(label: &Label, len: u64, used: &Blocks) -> Result<[u64; 2], Error> {
    let [lo, hi] = scratch_bounds(label)?;
    let mut a = lo + 1;
    let mut next = || {
        let mut count = 0;
        while a < hi {
            let at = a;
            a += 1;
            if used.contains(&at) {
                count = 0;
            } else {
                count += 1;
            }
            if count == len {
                return Ok(a - len);
            }
        }
        Err(Error::NoSpace)
    };
    Ok([next()?, next()?])
}
struct Manifest<'a> {
    label: &'a Label,
    mark: Marker,
    pages: &'a [Block; BASE],
    wipe: Blocks,
    op: Guid,
    actor: u32,
    args: [u8; 32],
}
impl<'a> Manifest<'a> {
    fn parse(label: &'a Label, mark: Marker, pages: &'a [Block]) -> Result<Self, Error> {
        const HEADER_END: usize = if STAGE6 { 112 } else { 80 };
        let header = pages.first().ok_or(Error::Invalid)?;
        let count = usize::try_from(rd64(header, 72)).map_err(invalid)?;
        if header[..16] != label.pool_uuid
            || count > MAX_WIPE
            || pages.len() != BASE + (count * 8).div_ceil(BLOCK)
            || header[HEADER_END..].iter().any(|&x| x != 0)
        {
            return Err(Error::Invalid);
        }
        let op = header[16..32].try_into().map_err(invalid)?;
        let actor = u32::try_from(rd64(header, 32)).map_err(invalid)?;
        let args = header[40..72].try_into().map_err(invalid)?;
        let (pages, data) = pages.split_first_chunk::<BASE>().ok_or(Error::Invalid)?;
        let slot = Slot::decode(&pages[1]).map_err(invalid)?;
        if slot.commit != mark.generation || slot.encode()? != pages[1] {
            return Err(Error::Invalid);
        }
        let mut newest = 0;
        for (pos, b) in pages[2..BASE].iter().enumerate() {
            if b == &[0; BLOCK] {
                continue;
            }
            let s = Slot::decode(b).map_err(invalid)?;
            if s.encode()? != *b
                || STAGE6
                    && (s.devices != slot.devices
                        || !supports_incompat(s.incompat, s.incompat)
                        || s.ro_compat & !KNOWN_RO_COMPAT != 0
                        || s.compat != 0)
                || s.commit >= slot.commit
                || pos < RECENT_SLOTS && recent_pos(s.commit) != pos
            {
                return Err(Error::Invalid);
            }
            newest = newest.max(s.commit);
        }
        if newest == 0 || rd64(header, 16) != newest || rd64(header, 24) == 0 {
            return Err(Error::Invalid);
        }
        let mut wipe = Blocks::new();
        let data = data.as_flattened();
        let [lo, hi] = scratch_bounds(label)?;
        for i in 0..count {
            let at = rd64(data, 8 * i);
            if at <= lo
                || at >= hi
                || mark
                    .location
                    .iter()
                    .any(|&x| (x..x + mark.pages).contains(&at))
                || wipe.last().is_some_and(|&last| last >= at)
            {
                return Err(Error::Invalid);
            }
            wipe.insert(at);
        }
        if data
            .get(count * 8..)
            .ok_or(Error::Invalid)?
            .iter()
            .any(|&x| x != 0)
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            label,
            mark,
            pages,
            wipe,
            op,
            actor,
            args,
        })
    }
    fn final_slot(&self, pos: usize) -> &Block {
        if pos == recent_pos(self.mark.generation) {
            &self.pages[1]
        } else {
            &[0; BLOCK]
        }
    }
    fn ring(&self, d: &mut impl Disk) -> Result<(bool, bool), Error> {
        let (mut original, mut published) = (true, true);
        for copy in 0..2 {
            for pos in 0..RING_SLOTS {
                let b = read(d, slot_block(self.label.pool_blocks, copy, pos))?;
                let old = self.pages.get(pos + 2).ok_or(Error::Invalid)?;
                let end = self.final_slot(pos);
                original &= b == *old;
                published &= b == *end;
                if b.as_chunks::<SECTOR>()
                    .0
                    .iter()
                    .zip(old.as_chunks::<SECTOR>().0.iter())
                    .zip(end.as_chunks::<SECTOR>().0.iter())
                    .any(|((cur, prior), next)| cur != prior && cur != next)
                {
                    return Err(Error::Invalid);
                }
            }
        }
        Ok((original, published))
    }
    // Revision 6 reserves header bytes 80..112 for the ledger fixed by
    // the review. Check writable admission independently of the overlay.
    fn check_ledger(&self, d: &mut impl Disk) -> Result<(), Error> {
        if STAGE6 {
            let slot = Slot::decode(&self.pages[1]).map_err(invalid)?;
            let [device] = slot.devices.as_slice() else {
                return Err(Error::Invalid);
            };
            if !supports_incompat(slot.incompat, slot.incompat)
                || slot.ro_compat & !KNOWN_RO_COMPAT != 0
                || slot.compat != 0
            {
                return Err(Error::Invalid);
            }
            let ledger = crate::pool::read_ledger(d, self.label, *device, Mode::ReadWrite)?;
            if self.pages[0][80..112] != ledger_digest(self.label, device, &ledger)? {
                return Err(Error::ReadOnly);
            }
        }
        Ok(())
    }
    // A read-only reopen under the proposed ring is independent of the
    // planner. Check both replicas, the receipt, allocation and all trees.
    fn prove(&self, d: &mut impl Disk) -> Result<(), Error> {
        self.check_ledger(d)?;
        let mut image = Trial::new(d);
        let n = self.label.pool_blocks;
        for at in fence_blocks(n) {
            put(&mut image, at, &clear_fence(self.label.pool_uuid, at))?;
        }
        for copy in 0..2 {
            for pos in 0..RING_SLOTS {
                put(&mut image, slot_block(n, copy, pos), self.final_slot(pos))?;
            }
        }
        // A post-purge reopen must have room before any due releases.
        let (mut p, publication_room) = Pool::open_for_inspection(image).map_err(invalid)?;
        if !publication_room {
            return Err(Error::NoSpace);
        }
        let check = p.check()?;
        if !check.is_clean()
            || !check.repaired.is_empty()
            || p.last != self.mark.generation
            || !p.unread_bitmaps.is_empty()
            || p.outcome(self.op, u64::from(self.actor) | (1 << 32), &self.args)?
                .is_none_or(|o| o.commit != self.mark.generation)
        {
            return Err(Error::Invalid);
        }
        let map = p.store.chunks();
        let mut used = allocated(&p)?;
        if !self.wipe.is_disjoint(&used) {
            return Err(Error::Invalid);
        }
        if STAGE6 {
            if self.pages[0][80..112]
                != ledger_digest(self.label, p.selected_device()?, map.ledger())?
                || self.wipe.iter().any(|&at| map.excluded(at, 1))
            {
                return Err(Error::ReadOnly);
            }
            hold_quarantine(map, &mut used);
        }
        if self
            .mark
            .location
            .iter()
            .any(|&at| used.range(at..at + self.mark.pages).next().is_some())
        {
            return Err(Error::Invalid);
        }
        drop(p);
        self.check_ledger(d)
    }
    fn finish(&self, d: &mut impl Disk, count: usize) -> Result<(), Error> {
        let (old, new) = self.ring(d)?;
        let guards = fence_blocks(self.label.pool_blocks);
        if count != 2 && !(old || count == 1 && new) {
            return Err(Error::Invalid);
        }
        self.prove(d)?;
        if count < 2 && old {
            for at in guards {
                step(d, at, &self.mark.block(self.label.pool_uuid, at))?;
            }
        }
        if !new {
            for empty in [false, true] {
                for copy in 0..2 {
                    for pos in 0..RING_SLOTS {
                        let data = self.final_slot(pos);
                        if (*data == [0; BLOCK]) == empty {
                            let at = slot_block(self.label.pool_blocks, copy, pos);
                            if read(d, at)? != *data {
                                put(d, at, data)?;
                            }
                        }
                    }
                }
                flush(d)?;
            }
        }
        if !self.ring(d)?.1 {
            return Err(Error::Invalid);
        }
        if !new || count == 2 {
            for at in guards {
                if read(d, at)? != self.mark.block(self.label.pool_uuid, at) {
                    return Err(Error::Invalid);
                }
            }
            for &at in &self.wipe {
                put(d, at, &[0; BLOCK])?;
            }
            flush(d)?;
        }
        for &at in &self.wipe {
            if read(d, at)? != [0; BLOCK] {
                return Err(Error::Disk(DiskError::Io));
            }
        }
        for at in guards {
            step(d, at, &clear_fence(self.label.pool_uuid, at))?;
        }
        Ok(())
    }
}

/// A dedicated maintenance entry point. Never run from an inspector or
/// a host image refresh. Normal opens continue to refuse either guard.
pub fn resume(d: &mut impl Disk) -> Result<bool, Error> {
    let label = crate::pool::read_label(d).map_err(invalid)?;
    let n = label.pool_blocks;
    if n < MIN_POOL_BYTES / BLOCK as u64 || n > d.size() / BLOCK as u64 {
        return Err(Error::Invalid);
    }
    let guards = fence_blocks(n);
    let mut marker = None;
    let mut count = 0;
    for at in guards {
        if let Some(found) = Marker::parse(&label, at, &read(d, at)?)? {
            if marker.replace(found).is_some_and(|prev| prev != found) {
                return Err(Error::Invalid);
            }
            count += 1;
        }
    }
    let Some(mark) = marker else { return Ok(false) };
    let label = pool_label(d)?;
    let pages = mark.load(d)?;
    Manifest::parse(&label, mark, &pages)?.finish(d, count)?;
    Ok(true)
}

// Issued by the trusted server only after the one-use approval matched
// the full selection. All work before activation is disposable.
impl<D: Disk> Pool<D> {
    pub fn review_purge(&mut self, volume: &str, path: &str) -> Result<Review, Error> {
        self.writable()?;
        if self.dirty()
            || self.has_background_work()
            || self.history.pinned()
            || !self.store.space().held().is_empty()
        {
            return Err(Error::Busy);
        }
        if STAGE6
            && (crate::pool::checked_header(self.store.disk_mut()) != Ok(self.label)
                || self.confirm_ledger(Mode::ReadWrite).is_err())
        {
            self.failed = true;
            return Err(Error::ReadOnly);
        }
        let r = if STAGE6 {
            let device = Device {
                pool: self.label.pool_uuid,
                device: self.selected_device()?.uuid,
                blocks: self.label.pool_blocks,
            };
            let ledger = self.store.chunks().ledger().clone();
            let mut source = Source::new(self.store.disk_mut());
            source.watch(device, &ledger)?;
            let result = inspect_source(&mut source, volume, path);
            if source.lost {
                self.failed = true;
                return Err(Error::ReadOnly);
            }
            result?
        } else {
            inspect(self.store.disk_mut(), volume, path)?
        };
        if r.newest != self.last || r.pool != self.uuid() {
            return Err(Error::Busy);
        }
        if STAGE6 {
            let map = self.store.chunks();
            if r.ledger != ledger_digest(&self.label, self.selected_device()?, map.ledger())? {
                self.failed = true;
                return Err(Error::ReadOnly);
            }
            // Even a healthy recovery claim is outside the manifest's
            // wipe range. Refuse before asking for confirmation.
            let [lo, hi] = scratch_bounds(&self.label)?;
            if r.data
                .union(&r.metadata)
                .any(|&at| at <= lo || at >= hi || map.excluded(at, 1))
            {
                return Err(Error::ReadOnly);
            }
        }
        Ok(r)
    }
    pub fn purge_authorized(&mut self, request: Authorized<'_>) -> Result<u64, Error> {
        let Authorized {
            volume,
            path,
            review,
            actor,
            op,
            request_hash,
            ..
        } = request;
        if &self.review_purge(volume, path)? != review {
            return Err(Error::Busy);
        }
        let vol = self.volume(volume)?.ok_or(Error::NotFound)?;
        // Purge can destroy blocks independently of ordinary release.
        self.invalidate_scrub();
        let mut used = allocated(self)?;
        let wipe: Blocks = review.data.union(&review.metadata).copied().collect();
        if wipe.len() > MAX_WIPE || !wipe.is_subset(&used) {
            return Err(Error::Invalid);
        }
        if STAGE6 {
            hold_quarantine(self.store.chunks(), &mut used);
        }
        let label = pool_label(self.store.disk_mut())?;
        let n = label.pool_blocks;
        let [lo, hi] = scratch_bounds(&label)?;
        // The live evidence, so the purge commit names what is unsaved
        // and the reload below keeps it (K-I1).
        let live = self.store.integrity.clone();
        let mut trial = self.trial();
        trial.store.integrity = live;
        let generation = rebuild::stage(&mut trial, vol, &request)?;
        let live = core::mem::take(&mut trial.store.integrity);
        let usage = trial.volume_usage(vol, generation)?;
        if usage.limits.limit != 0 && usage.charged() > usage.limits.limit {
            return Err(Error::NoSpace);
        }
        let mut overlay = trial.into_disk();
        let mut pages = vec![[0; BLOCK]; BASE + (wipe.len() * 8).div_ceil(BLOCK)];
        let (fixed, ranges) = pages
            .split_first_chunk_mut::<BASE>()
            .ok_or(Error::Invalid)?;
        let header = &mut fixed[0];
        header[..16].copy_from_slice(&label.pool_uuid);
        header[16..32].copy_from_slice(&op);
        header[32..40].copy_from_slice(&u64::from(actor).to_le_bytes());
        header[40..72].copy_from_slice(&request_hash);
        header[72..80].copy_from_slice(&(wipe.len() as u64).to_le_bytes());
        if STAGE6 {
            header[80..112].copy_from_slice(&review.ledger);
        }
        for (b, at) in ranges
            .as_flattened_mut()
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(&wipe)
        {
            b.copy_from_slice(&at.to_le_bytes());
        }
        fixed[1] = read(&mut overlay, slot_block(n, 0, recent_pos(generation)))?;
        let writes = overlay.into_writes();
        let disk = self.store.disk_mut();
        for (pos, page) in fixed.iter_mut().skip(2).enumerate() {
            *page = read(disk, slot_block(n, 0, pos))?;
        }
        let length = pages.len() as u64;
        for (&off, data) in &writes {
            let at = off / BLOCK as u64;
            if !off.is_multiple_of(BLOCK as u64) || !data.len().is_multiple_of(BLOCK) {
                return Err(Error::Invalid);
            }
            if at <= lo || at >= hi {
                let [guard_lo, guard_hi] = fence_blocks(n);
                // Only complete slot images may be omitted from staging.
                let slot = (1..guard_lo).contains(&at) || (guard_hi + 1..n - 1).contains(&at);
                if !slot || data.len() != BLOCK {
                    return Err(Error::Invalid);
                }
                continue;
            }
            for i in 0..data.len() / BLOCK {
                let b = at + i as u64;
                if b >= hi || !used.insert(b) {
                    return Err(Error::Invalid);
                }
            }
        }
        let mark = Marker {
            generation,
            location: free_pair(&label, length, &used)?,
            pages: length,
            digest: *blake3::hash(pages.as_flattened()).as_bytes(),
        };
        let m = Manifest::parse(&label, mark, &pages)?;
        if !m.ring(disk)?.0 {
            return Err(Error::Busy);
        }
        // The entire trial ran on an isolated overlay. Revalidate under
        // serialization before issuing even the first real staging write.
        if STAGE6
            && (crate::pool::checked_header(disk) != Ok(label) || m.check_ledger(disk).is_err())
        {
            self.failed = true;
            return Err(Error::ReadOnly);
        }
        // From the first real staging write a failed flush, readback or
        // ledger check must stop the revision 6 writer. Only reload after
        // successful completion can restore its authority.
        if STAGE6 {
            self.failed = true;
        }
        for (off, data) in writes {
            let at = off / BLOCK as u64;
            if at > lo && at < hi {
                disk.write(off, &data).map_err(Error::Disk)?;
            }
        }
        for start in mark.location {
            for (i, b) in pages.iter().enumerate() {
                put(disk, start + i as u64, b)?;
            }
        }
        flush(disk)?;
        mark.load(disk)?;
        m.prove(disk)?;
        // From the first possible active sector, an I/O failure requires
        // maintenance re-entry. Never return to the old in-memory allocator.
        self.failed = true;
        m.finish(disk, 0)?;
        self.reload(generation)?;
        self.store.integrity.carry(live);
        Ok(generation)
    }
}

pub struct Authorized<'a> {
    pub volume: &'a str,
    pub path: &'a str,
    pub review: &'a Review,
    pub actor: u32,
    pub op: Guid,
    pub request_hash: [u8; 32],
    pub now: u64,
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod quarantine_tests;

#[cfg(all(test, feature = "stage6-fixtures"))]
#[test]
fn emergency_blocks_cannot_hold_manifests_or_wipes() {
    let n = MIN_POOL_BYTES / BLOCK as u64;
    let label = Label {
        version: FORMAT_VERSION,
        pool_uuid: [1; 16],
        pool_blocks: n,
        chunk_blocks: 256,
        created_ns: 0,
    };
    let end = n - 256 - 1024;
    let [a, z] = scratch_bounds(&label).unwrap();
    assert_eq!(z, end);
    // The exclusive lower bound is the first installation record copy (6L-1).
    let place = crate::format::install::Place {
        pool: label.pool_uuid,
        blocks: n,
    };
    let [first, last] = place.copies().unwrap();
    assert_eq!(a, first);
    assert!(last >= z);
    assert_eq!(
        free_pair(&label, 1, &Blocks::new()),
        Ok([first + 1, first + 2])
    );
    let len = BASE as u64;
    let mut used: Blocks = (a + 1..end - 2 * len).collect();
    assert_eq!(
        free_pair(&label, len, &used),
        Ok([end - 2 * len, end - len])
    );
    used.insert(end - 1);
    assert_eq!(free_pair(&label, len, &used), Err(Error::NoSpace));
    let mark = Marker {
        generation: 1,
        location: [end - 2 * len, end - len + 1],
        pages: len,
        digest: [0; 32],
    };
    let at = fence_blocks(n)[0];
    let encoded = mark.block(label.pool_uuid, at);
    assert!(matches!(
        Marker::parse(&label, at, &encoded),
        Err(Error::Invalid)
    ));
}
