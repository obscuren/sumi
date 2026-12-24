//! File data (spec §5.2 item 12, §5.4): [`Pool::read`], [`Pool::write`], [`Pool::set_size`] and
//! [`Pool::replace_contents`] on a file object, its bytes inline in its volume's tree or in
//! extents of data blocks.
//!
//! # Items
//!
//! ```text
//! TY_INLINE  volume tree, obj = the file, off 0: the file's first L bytes, L <= INLINE_MAX (the
//!            rest of the file, up to its size, reads as zeros). Only a file of at most
//!            INLINE_MAX bytes with no extent has one.
//! TY_EXTENT  volume tree, obj = the file, off = the extent's first byte in the file (a multiple
//!            of 4 KiB for 1 block, of 128 KiB for a BIG one of 32 blocks, below MAX_FILE):
//!            the 96-byte BlockPtr of the data: kind KIND_DATA, level 0, blocks 1 or BIG, birth
//!            = the commit that wrote it, the BLAKE3 checksum of all its bytes. Extents never
//!            overlap; a 128 KiB window holds one BIG extent or 1-block ones only. The bytes of
//!            an extent past the file's size are zeros.
//! ```
//!
//! A byte that no extent or inline item holds is a hole: it reads as zero and takes no space.
//! Anything else in an item is `Damaged(Decode)`; damage found reading a file is tagged with its
//! volume and object, and the file's other ranges still read (decision 5).
//!
//! # Dirty data
//!
//! A write, a replacement or `set_size` changes the file's inode (size, mtime, ctime, and 1 more
//! `data_gen`, R87) in the volume tree at once, and its bytes in memory: the 4 KiB pages it touches
//! become *dirty* (a [`Dirt`] per file, kept on its volume), and reads see them. When a page first
//! becomes dirty, what it holds is read (from its extent, the inline item, or zeros for a hole)
//! and the extent or inline item leaves the tree, its blocks released by the next commit
//! (below). A page inside a BIG extent makes the whole window dirty: the extent is read once and
//! all 32 of its pages kept (decision 1), so a commit never reads file data, and no dirty page
//! is ever also under an extent.
//! Everything a call reads is read before it changes anything: a damaged or unreadable extent
//! fails the call with nothing changed. A page wholly overwritten is not read.
//!
//! # A commit's data phase
//!
//! First in the volume phase (volume.rs), before the volume trees are written: the extents each
//! volume let go since the last commit are released (below), then each dirty file:
//! - of at most `INLINE_MAX` bytes with page 0 dirty: page 0's first `size` bytes become its
//!   `TY_INLINE` item, no data block;
//! - otherwise each 128 KiB window with dirty pages: all 32 dirty, one BIG extent; else one
//!   1-block extent per dirty page that starts inside the file. (A whole window goes one block
//!   a page too when its BIG extent would take a chunk place the reserved metadata needs:
//!   `Alloc::big_fits`, pool.rs "Space".)
//!
//! A window's pages leave memory once its extent is in the tree, so a retried phase goes on
//! where it stopped. The data blocks are allocated with the allocator's log off (pool.rs), so
//! they are in this commit's bitmaps. A commit allocates at most one data block per dirty page.
//! (The brief's rule also counts pages "past the old end" towards a BIG extent; counting those
//! past the new end would make a 1 025-byte file, or one byte at 1 GiB, a BIG extent, and
//! counting the holes a file grew over would fill them with zeros; so only dirty pages count.)
//!
//! # Shrinking
//!
//! `set_size` to a smaller size releases every extent wholly past it; the extent that holds the
//! new end is read and kept dirty with zeros after the end (a BIG one as its whole window, so it
//! stays BIG); dirty pages wholly past the end are dropped and are never written. So the bytes
//! between a cut and a later end read as zeros (Review Focus 1).
//!
//! # Replacing
//!
//! `replace_contents` is a cut to nothing and a write from 0 as one change: one reservation, one
//! new inode, nothing changed when it is refused, and no commit between the two. So a crash or a
//! refusal leaves the old contents or the new ones, never an empty file or a mix. It reads none
//! of the old data (a file whose data is damaged can be replaced), and it is a change even when
//! the bytes are the same or none.
//!
//! What it reserves: every old dirty page goes before the new ones come, so all
//! `ceil(length / 4 KiB)` new pages are counted as newly dirty and staying dirty, also those that
//! take the place of a page dirty already (its older reservation stays until the commit), and one
//! for contents short enough to go inline, since a later call may grow the file past
//! `INLINE_MAX` without dirtying page 0 again. The old extents need no data block: none is kept
//! in part, not even a BIG one's window. They count as a cut to 0 counts them. It reserves as
//! `Normal`: until the commit is durable, and as long as K4 keeps older roots, both the old and
//! the new contents take room.
//!
//! # Freed data
//!
//! Extents leave the tree when overwritten or replaced, cut off by `set_size`, or with their file
//! (`remove_object`, including rename over a target). A tail of more than
//! 32 extents becomes a separate tree in the same commit, with its own
//! bounded retirement cursor. Smaller releases stay on the volume until the commit,
//! whose data phase assigns it to the latest covering cut or releases it
//! to pending (with the wipe flag for service storage). Every such extent
//! is still in the root the volume last
//! committed, so a volume removed before the commit drops the list, and its walk (volume.rs)
//! releases them with the rest, once. The walk releases the extents of each leaf it visits, and
//! its budget counts their blocks. An extent left without being read that does not decode, or
//! whose blocks the allocator does not hold as allocated, not pending, in a DATA chunk, is not
//! released: it leaks (the check finds it), and the pool goes on.

mod replace;
mod salvage;
pub use salvage::{DamagedUnit, Salvage};

use crate::Event;
use crate::allocator::{Need, Purpose};
use crate::chunks::ChunkKind;
use crate::format::{BlockPtr, KIND_DATA, Key, Node, TY_EXTENT, TY_INLINE};
use crate::object::Inode;
use crate::pool::Pool;
use crate::volume::in_vol;
use crate::{
    BIG, BLOCK, Damage, DamageKind, Disk, Error, INLINE_MAX, MAX_FILE, ObjId, ObjKind, VolId,
    VolumeKind,
};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

/// Bytes of a page (a block).
const PAGE: u64 = BLOCK as u64;
/// Pages of a window (a BIG extent).
const WINDOW_PAGES: u64 = BIG as u64;
/// Bytes of a window: 128 KiB.
const WINDOW: u64 = PAGE * WINDOW_PAGES;
/// Extents a window holds at most (32 of one block).
const WINDOW_EXTENTS: usize = BIG as usize;

/// A file's data not written yet (module header).
#[derive(Debug, Default, Clone)]
pub(crate) struct Dirt {
    /// Page index -> its `BLOCK` bytes. Bytes past the file's size are zeros.
    pages: BTreeMap<u64, Vec<u8>>,
    /// Windows read whole from a BIG extent: all 32 of their pages are in `pages`, and a cut
    /// inside one zeroes its pages past the end instead of dropping them (it stays BIG).
    big: BTreeSet<u64>,
}

impl Dirt {
    /// Its dirty pages: blocks the next commit writes.
    pub(crate) fn page_count(&self) -> u64 {
        self.pages.len() as u64
    }

    /// Copies `data` in at file offset `at` (its pages are there already: staged or dirty).
    fn put(&mut self, at: u64, data: &[u8]) {
        let mut done = 0usize;
        while done < data.len() {
            let pos = at + done as u64;
            let start = pos - pos % PAGE;
            let o = (pos - start) as usize;
            let n = (BLOCK - o).min(data.len() - done);
            let page = self
                .pages
                .entry(start / PAGE)
                .or_insert_with(|| vec![0; BLOCK]);
            if let (Some(dst), Some(src)) = (page.get_mut(o..o + n), data.get(done..done + n)) {
                dst.copy_from_slice(src);
            }
            done += n;
        }
    }

    /// Cuts the file at `size`: pages wholly past it go (but the pages of a BIG window that holds
    /// the end stay, zeroed), and every byte past it in what is left is zero.
    fn cut(&mut self, size: u64) {
        let end_window = size / WINDOW;
        let end_big = self.big.contains(&end_window);
        let keep = !size.is_multiple_of(WINDOW) && end_big;
        self.big
            .retain(|&w| w < end_window || (keep && w == end_window));
        let gone: Vec<u64> = self
            .pages
            .range(size.div_ceil(PAGE)..)
            .map(|(&i, _)| i)
            .filter(|&i| !stays(i, size, end_big))
            .collect();
        for i in gone {
            self.pages.remove(&i);
        }
        zero_from(&mut self.pages, size);
    }
}

/// Whether dirty page `i` stays when the file is cut at `size`, `end_big` telling whether the
/// window holding `size` is a dirty BIG window: pages wholly past the end go, but the pages of
/// a BIG window that holds the end stay (zeroed past it). [`Dirt::cut`] and a cut's reservation
/// both go by it.
fn stays(i: u64, size: u64, end_big: bool) -> bool {
    i < size.div_ceil(PAGE)
        || (end_big && !size.is_multiple_of(WINDOW) && i / WINDOW_PAGES == size / WINDOW)
}

/// Zeroes every byte at or past file offset `size` in `pages`.
fn zero_from(pages: &mut BTreeMap<u64, Vec<u8>>, size: u64) {
    for (&i, page) in pages.range_mut(size / PAGE..) {
        let from = size.saturating_sub(i * PAGE).min(PAGE) as usize;
        if let Some(tail) = page.get_mut(from..) {
            tail.fill(0);
        }
    }
}

/// Copies into `out` (file bytes from `at`) the part of `src` (file bytes from `src_at`) that
/// overlaps it.
pub(crate) fn copy_overlap(out: &mut [u8], at: u64, src_at: u64, src: &[u8]) {
    let lo = at.max(src_at);
    let hi = at
        .saturating_add(out.len() as u64)
        .min(src_at.saturating_add(src.len() as u64));
    if lo >= hi {
        return;
    }
    let (o, s, n) = (
        (lo - at) as usize,
        (lo - src_at) as usize,
        (hi - lo) as usize,
    );
    if let (Some(dst), Some(src)) = (out.get_mut(o..o + n), src.get(s..s + n)) {
        dst.copy_from_slice(src);
    }
}

pub(crate) fn inline_key(obj: ObjId) -> Key {
    Key {
        obj: obj.0,
        ty: TY_INLINE,
        off: 0,
    }
}

/// Pending-list and clone-table reservations have different costs. Only
/// count table changes made by this call, never a later range transfer.
#[derive(Default, Clone, Copy)]
pub(crate) struct Releases {
    pub(crate) total: u64,
    pub(crate) shared: u64,
}

const DIRECT: usize = 32;
pub(crate) fn extent_key(obj: ObjId, off: u64) -> Key {
    Key {
        obj: obj.0,
        ty: TY_EXTENT,
        off,
    }
}

/// The key just past every extent of `obj`.
pub(crate) fn extents_end(obj: ObjId) -> Key {
    Key {
        obj: obj.0,
        ty: TY_EXTENT + 1,
        off: 0,
    }
}

fn encode_extent(p: &BlockPtr) -> [u8; 96] {
    let mut out = [0u8; 96];
    p.encode(&mut out);
    out
}

/// The data pointer of a `TY_EXTENT` item at file offset `off` (module header), else `Decode`.
pub(crate) fn decode_extent(off: u64, v: &[u8]) -> Result<BlockPtr, DamageKind> {
    let b: &[u8; 96] = v.try_into().map_err(|_| DamageKind::Decode)?;
    let p = BlockPtr::decode(b)?;
    let aligned = match p.blocks {
        1 => off.is_multiple_of(PAGE),
        BIG => off.is_multiple_of(WINDOW),
        _ => false,
    };
    if p.is_null() || p.kind != KIND_DATA || p.level != 0 || !aligned || off >= MAX_FILE {
        return Err(DamageKind::Decode);
    }
    Ok(p)
}

/// The file data extents a leaf of a volume's tree holds (those that decode).
pub(crate) fn leaf_extents(node: &Node) -> Vec<BlockPtr> {
    match node {
        Node::Leaf { items, .. } => items
            .iter()
            .filter(|(k, _)| k.ty == TY_EXTENT)
            .filter_map(|(k, v)| decode_extent(k.off, v).ok())
            .collect(),
        Node::Interior { .. } => Vec::new(),
    }
}

/// What releasing a node of a dead volume's tree releases, in blocks: the node and the file data
/// it holds.
pub(crate) fn weigh(node: &Node) -> u64 {
    leaf_extents(node)
        .iter()
        .fold(1u64, |w, p| w.saturating_add(u64::from(p.blocks)))
}

/// `Damaged` of object `obj` in volume `vol` at `addr`.
fn bad(vol: VolId, obj: ObjId, addr: u64) -> Error {
    Error::Damaged(Damage {
        addr,
        what: DamageKind::Decode,
        vol: Some(vol),
        obj: Some(obj),
    })
}

/// The extents of one window of a file.
struct Window {
    big: Option<BlockPtr>,
    /// 1-block extents by page index.
    small: BTreeMap<u64, BlockPtr>,
}

/// What a write, a replacement or `set_size` found before it changes anything.
struct Stage {
    vol: VolId,
    obj: ObjId,
    /// The file's size before the call.
    size: u64,
    /// Pages that become dirty, with what they hold now (`apply` zeroes what is past `size`).
    pages: BTreeMap<u64, Vec<u8>>,
    /// Windows read whole from a BIG extent.
    big: Vec<u64>,
    /// Items that leave the tree, with the data extent each held.
    gone: Vec<(Key, Option<BlockPtr>)>,
}

impl<D: Disk> Pool<D> {
    /// Object `obj` as a file: `IsDir` for a directory, `Invalid` for a symlink.
    fn file_inode(&mut self, vol: VolId, obj: ObjId) -> Result<Inode, Error> {
        self.file_inode_in(vol.into(), obj)
    }
    fn file_inode_in(&mut self, view: crate::snapshot::View, obj: ObjId) -> Result<Inode, Error> {
        let inode = self.view_inode(view, obj)?;
        match inode.kind {
            ObjKind::File => Ok(inode),
            ObjKind::Dir => Err(Error::IsDir),
            ObjKind::Symlink => Err(Error::Invalid),
        }
    }

    /// File `obj`'s dirty pages, if it has any.
    fn dirt(&self, vol: VolId, obj: ObjId) -> Option<&Dirt> {
        self.vols.live.get(&vol.0)?.data.get(&obj.0)
    }

    fn is_dirty(&self, vol: VolId, obj: ObjId, page: u64) -> bool {
        self.dirt(vol, obj)
            .is_some_and(|d| d.pages.contains_key(&page))
    }

    fn is_big(&self, vol: VolId, obj: ObjId, window: u64) -> bool {
        self.dirt(vol, obj).is_some_and(|d| d.big.contains(&window))
    }

    /// The value under `key` in the file's volume tree; damage tagged with the file.
    fn fget(&mut self, vol: VolId, obj: ObjId, key: &Key) -> Result<Option<Vec<u8>>, Error> {
        self.vget(vol, key).map_err(|e| in_vol(e, vol, Some(obj)))
    }

    /// The items of the file's volume tree from `from` to `to` (exclusive), at most `max`;
    /// damage tagged with the file.
    fn frange(
        &mut self,
        vol: VolId,
        obj: ObjId,
        from: &Key,
        to: &Key,
        max: usize,
    ) -> Result<Vec<(Key, Vec<u8>)>, Error> {
        self.vrange(vol, from, to, max)
            .map_err(|e| in_vol(e, vol, Some(obj)))
    }

    /// An extent's bytes, verified; damage tagged with the file.
    fn read_extent(&mut self, vol: VolId, obj: ObjId, p: &BlockPtr) -> Result<Vec<u8>, Error> {
        self.store.read(p).map_err(|e| in_vol(e, vol, Some(obj)))
    }

    /// The extents of window `w` of file `obj`, checked: `Decode` for one that does not decode,
    /// or a BIG one beside others.
    fn window(&mut self, vol: VolId, obj: ObjId, w: u64) -> Result<Window, Error> {
        let lo = w * WINDOW;
        let items = self.frange(
            vol,
            obj,
            &extent_key(obj, lo),
            &extent_key(obj, lo + WINDOW),
            WINDOW_EXTENTS + 1,
        )?;
        let mut win = Window {
            big: None,
            small: BTreeMap::new(),
        };
        for (k, v) in &items {
            let p = decode_extent(k.off, v).map_err(|_| bad(vol, obj, 0))?;
            if p.blocks == BIG {
                win.big = Some(p);
            } else {
                win.small.insert(k.off / PAGE, p);
            }
        }
        if let Some(p) = win.big
            && items.len() > 1
        {
            return Err(bad(vol, obj, p.addr));
        }
        Ok(win)
    }

    /// Reads file `obj` from `offset` into `buf`: the bytes read, 0 at or past its end. `IsDir`
    /// for a directory. A damaged part is `Damaged` (its volume and object named).
    pub fn read(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, Error> {
        self.read_at_time(vol, obj, offset, buf, 0)
    }

    /// As [`read`](Self::read), dating a verification of the whole live
    /// file that this read completes. Pass wall time in nanoseconds that
    /// the caller validated against its high-water mark, as for scrub
    /// timing, or zero when the clock is unknown or has regressed.
    pub fn read_at_time(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
        utc_ns: u64,
    ) -> Result<usize, Error> {
        self.usable()?;
        self.read_in(vol.into(), None, obj, offset, buf, utc_ns)
    }

    /// Read bytes from a pinned cut, even while the live object is dirty or gone.
    pub fn snapshot_read(
        &mut self,
        reader: &crate::SnapshotReader,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, Error> {
        let view = self.saved_view(reader)?;
        self.read_in(view, Some(reader.id().number), obj, offset, buf, 0)
    }
    fn read_in(
        &mut self,
        view: crate::snapshot::View,
        snapshot: Option<u64>,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
        utc_ns: u64,
    ) -> Result<usize, Error> {
        let vol = view.vol;
        let inode = self.file_inode_in(view, obj)?;
        let size = inode.size;
        let left = size.saturating_sub(offset);
        let n = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
        let Some(out) = buf.get_mut(..n).filter(|o| !o.is_empty()) else {
            return Ok(0);
        };
        out.fill(0);
        // `offset + n <= size`: no overflow below.
        let end = offset + n as u64;
        if let Some(v) = self
            .view_get(view, &inline_key(obj))
            .map_err(|e| in_vol(e, vol, Some(obj)))?
        {
            if v.len() > INLINE_MAX {
                return Err(bad(vol, obj, 0));
            }
            copy_overlap(out, offset, 0, &v);
        }
        // A read-only store records no evidence, unless it is the mount
        // that opted in to keep it in memory (`Store::observing`).
        let records = !self.store.is_read_only() || self.store.observing();
        let identity = if crate::format::STAGE6 && records {
            let volume = match snapshot {
                Some(number) => {
                    self.history
                        .catalogue
                        .rows
                        .get(&(vol.0, number))
                        .ok_or(Error::NotFound)?
                        .volume
                }
                None => self.vol(vol)?.uuid,
            };
            Some(crate::FileRange {
                volume,
                object: obj,
                owner: inode.uid,
                data_generation: inode.data_gen,
                offset: 0,
                length: size,
                snapshot,
            })
        } else {
            None
        };
        let live = identity.filter(|id| {
            id.snapshot.is_none() && !self.policy.preview && self.dirt(vol, obj).is_none()
        });
        // The extents that may hold [offset, end): from the start of offset's window.
        let mut from = extent_key(obj, offset - offset % WINDOW);
        let to = extent_key(obj, end);
        let mut covered = 0u64;
        loop {
            let items = self
                .view_range(view, &from, &to, 64)
                .map_err(|e| in_vol(e, vol, Some(obj)))?;
            for (k, v) in &items {
                let p = decode_extent(k.off, v).map_err(|_| bad(vol, obj, 0))?;
                if k.off < covered {
                    return Err(bad(vol, obj, p.addr));
                }
                // `k.off < MAX_FILE`: no overflow.
                covered = k.off + u64::from(p.blocks) * PAGE;
                if covered > offset {
                    let file = identity.map(|id| crate::FileRange {
                        offset: k.off,
                        ..id
                    });
                    let bytes = self
                        .store
                        .read_for(&p, file, live.map(|_| vol))
                        .map_err(|e| in_vol(e, vol, Some(obj)))?;
                    copy_overlap(out, offset, k.off, &bytes);
                }
            }
            match items.last() {
                Some((k, _)) if items.len() == 64 => from = extent_key(obj, k.off + 1),
                _ => break,
            }
        }
        if view.root.is_none()
            && let Some(d) = self.dirt(vol, obj)
        {
            for (&i, page) in d.pages.range(offset / PAGE..=(end - 1) / PAGE) {
                copy_overlap(out, offset, i * PAGE, page);
            }
        }
        if let Some(id) = live
            && !self.vol(vol)?.tree.is_dirty()
        {
            self.store
                .integrity
                .read(vol, crate::FileRange { offset, ..id }, n as u64, utc_ns);
        }
        Ok(n)
    }

    /// Writes `data` into file `obj` at `offset`, all of it or nothing: `TooBig` if it would
    /// pass `MAX_FILE`, `IsDir` for a directory. Sets its `mtime` and `ctime` to `now_ns` and
    /// adds 1 to its `data_gen` (R87). A zero-length write changes nothing (P13).
    pub fn write(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        data: &[u8],
        now_ns: u64,
    ) -> Result<usize, Error> {
        self.write_with_rewind_check(vol, obj, offset, data, now_ns, None)
    }

    /// Like [`Pool::write`]. If requested, report whether this exact reservation was
    /// refused but would fit if blocks held by older pool rewind points
    /// were available. The check leaves the newest four points in place
    /// and never counts a named snapshot. It uses a private copy of pool
    /// state only on a settled pool after a reservation refusal.
    /// The output is false on success and whenever the cause is uncertain.
    /// No retention decision or estimate of future space depends on it.
    pub fn write_with_rewind_check(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        data: &[u8],
        now_ns: u64,
        mut blocked: Option<&mut bool>,
    ) -> Result<usize, Error> {
        if let Some(out) = blocked.as_deref_mut() {
            *out = false;
        }
        self.writable()?;
        let mut inode = self.file_inode(vol, obj)?;
        self.admit(vol, |p| p.write(vol, obj, offset, data, now_ns))?;
        let len = u64::try_from(data.len()).map_err(|_| Error::TooBig)?;
        let end = offset
            .checked_add(len)
            .filter(|&e| e <= MAX_FILE)
            .ok_or(Error::TooBig)?;
        if len == 0 {
            return Ok(0);
        }
        inode.data_gen = inode.data_gen.checked_add(1).ok_or(Error::TooBig)?;
        let mut st = Self::stage(vol, obj, inode.size);
        self.stage_inline(&mut st)?;
        self.stage_write(&mut st, offset, end)?;
        let size = inode.size.max(end);
        let releases = self.staged_releases(&st)?;
        let need = self.need(&st, None, 0)?;
        if let Err(e) = self.reserve_volume(vol, need, releases, Purpose::Normal) {
            if e == Error::NoSpace
                && let Some(out) = blocked
            {
                *out = self.rewind_blocks_write(vol, need, releases);
            }
            return Err(e);
        }
        inode.size = size;
        inode.mtime = now_ns;
        inode.ctime = now_ns;
        let r = self.apply(st, &inode, None, Some((offset, data)));
        self.settled(r.map(|()| data.len()))
    }

    /// Makes `data` the whole contents of file `obj` in one step (module header "Replacing"):
    /// after a refusal, or a crash before the next commit is durable, it has its old contents,
    /// never a part of either. The file stays the same object, with its names, owner and mode.
    /// Sets its `mtime` and `ctime` to `now_ns` and adds 1 to its `data_gen` (R87), also when
    /// `data` is empty or what the file holds already. `TooBig` for more than `MAX_FILE` bytes,
    /// `IsDir` for a directory.
    pub fn replace_contents(
        &mut self,
        vol: VolId,
        obj: ObjId,
        data: &[u8],
        now_ns: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        let mut inode = self.file_inode(vol, obj)?;
        let size = u64::try_from(data.len())
            .ok()
            .filter(|&n| n <= MAX_FILE)
            .ok_or(Error::TooBig)?;
        self.admit(vol, |p| p.replace_contents(vol, obj, data, now_ns))?;
        inode.data_gen = inode.data_gen.checked_add(1).ok_or(Error::TooBig)?;
        let mut st = Self::stage(vol, obj, inode.size);
        self.stage_inline(&mut st)?;
        let releases = self.cut_releases(&st, 0)?;
        // Not `need`, which counts the staged (old) pages: the cut drops them all.
        let pages = size.div_ceil(PAGE);
        let need = self.pages_need(vol, pages, pages, releases.total)?;
        self.reserve_volume(vol, need, releases, Purpose::Normal)?;
        inode.size = size;
        inode.mtime = now_ns;
        inode.ctime = now_ns;
        let r = self.apply(st, &inode, Some(0), Some((0, data)));
        self.settled(r)
    }

    /// Makes file `obj` `size` bytes long: what was past a smaller size is gone, a larger one
    /// reads zeros up to it (`TooBig` past `MAX_FILE`). Sets its `mtime` and `ctime` to
    /// `now_ns` and adds 1 to its `data_gen` (R87) when the size changes.
    pub fn set_size(
        &mut self,
        vol: VolId,
        obj: ObjId,
        size: u64,
        now_ns: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        let mut inode = self.file_inode(vol, obj)?;
        if size > MAX_FILE {
            return Err(Error::TooBig);
        }
        if size > inode.size {
            self.admit(vol, |p| p.set_size(vol, obj, size, now_ns))?;
        }
        if size == inode.size {
            return Ok(());
        }
        inode.data_gen = inode.data_gen.checked_add(1).ok_or(Error::TooBig)?;
        let mut st = Self::stage(vol, obj, inode.size);
        let cut = if size < inode.size {
            self.stage_inline(&mut st)?;
            self.stage_end(&mut st, size)?;
            // What it lets go of: the extents from the new end on, and the one holding the end.
            let releases = self.cut_releases(&st, size)?;
            let need = self.need(&st, Some(size), releases.total)?;
            self.reserve_volume(vol, need, releases, Purpose::Freeing)?;
            Some(size)
        } else {
            if size > INLINE_MAX as u64 {
                self.stage_inline(&mut st)?;
            }
            let releases = self.staged_releases(&st)?;
            self.reserve_volume(vol, self.need(&st, None, 0)?, releases, Purpose::Normal)?;
            None
        };
        inode.size = size;
        inode.mtime = now_ns;
        inode.ctime = now_ns;
        let r = self.apply(st, &inode, cut, None);
        self.settled(r)
    }

    fn shared_pointer(&mut self, vol: VolId, p: BlockPtr) -> Result<bool, Error> {
        Ok(self.ro_compat & crate::format::history::CLONE_RO != 0
            && self.vget(vol, &crate::clone::key(p.addr))?.is_some())
    }

    fn staged_releases(&mut self, st: &Stage) -> Result<Releases, Error> {
        let mut releases = Releases::default();
        for p in st.gone.iter().filter_map(|(_, p)| *p) {
            releases.total += 1;
            releases.shared += u64::from(self.shared_pointer(st.vol, p)?);
        }
        Ok(releases)
    }

    /// What a change that leaves `st` staged and cuts the file at `size` lets go of.
    fn cut_releases(&mut self, st: &Stage, size: u64) -> Result<Releases, Error> {
        let mut releases = self.retirement_need(st.vol, st.obj, size)?;
        let held = self.staged_releases(st)?;
        releases.total += held.total;
        releases.shared += held.shared;
        Ok(releases)
    }

    /// Probe one leaf's worth, independent of file length. Oversized
    /// operations split two paths instead of reserving a pending list
    /// proportional to the whole file.
    pub(crate) fn retirement_need(
        &mut self,
        vol: VolId,
        obj: ObjId,
        from: u64,
    ) -> Result<Releases, Error> {
        let items = self.frange(
            vol,
            obj,
            &extent_key(obj, from),
            &extents_end(obj),
            DIRECT + 1,
        )?;
        let mut releases = Releases {
            total: items.len() as u64,
            shared: 0,
        };
        if items.len() > DIRECT {
            self.admit_range()?;
        } else if self.ro_compat & crate::format::history::CLONE_RO != 0 {
            for (k, v) in items {
                if let Ok(p) = decode_extent(k.off, &v) {
                    releases.shared += u64::from(self.shared_pointer(vol, p)?);
                }
            }
        }
        Ok(releases)
    }

    pub(crate) fn release_tail(&mut self, vol: VolId, obj: ObjId, from: u64) -> Result<(), Error> {
        let start = extent_key(obj, from);
        let end = extents_end(obj);
        let items = self.frange(vol, obj, &start, &end, DIRECT + 1)?;
        if items.len() > DIRECT {
            return self.detach_range(vol, start, end);
        }
        for (k, v) in items {
            self.vdel(vol, &k)?;
            self.drop_item(vol, &k, &v)?;
        }
        Ok(())
    }

    /// Only newly materialized bytes follow the current policy. Reads and
    /// releases of older extents must follow their actual chunk mapping.
    pub(crate) fn data_kind(&self, vol: VolId) -> Result<ChunkKind, Error> {
        match self.vol(vol)?.room.copies {
            1 => Ok(ChunkKind::Data),
            2 if crate::format::STAGE6 => Ok(ChunkKind::DataDup),
            _ => Err(Error::Invalid),
        }
    }

    /// What a call reserves (pool.rs "Space") that leaves `st` staged, cuts the file at `cut`
    /// if it is a cut, and lets go of `extents` extents: a data block for every staged page that
    /// stays dirty after it. So every dirty page has had its block reserved since the call that
    /// made it dirty (a page leaves the dirt only at the commit that writes it, or with a cut),
    /// and a commit, which writes at most one block per dirty page (none for a file it writes
    /// inline), never writes more than was reserved; what it does not use it gives back.
    fn need(&self, st: &Stage, cut: Option<u64>, extents: u64) -> Result<Need, Error> {
        let staged = st.pages.len() as u64;
        let stay = match cut {
            None => staged,
            Some(size) => {
                let w = size / WINDOW;
                let end_big = st.big.contains(&w)
                    || self
                        .dirt(st.vol, st.obj)
                        .is_some_and(|d| d.big.contains(&w));
                st.pages
                    .keys()
                    .filter(|&&i| stays(i, size, end_big))
                    .count() as u64
            }
        };
        self.pages_need(st.vol, staged, stay, extents)
    }

    /// What a call reserves that newly dirties `pages` pages, of which `stay` stay dirty after
    /// it, and lets go of `extents` extents: the data blocks of the kind `vol` writes now.
    fn pages_need(&self, vol: VolId, pages: u64, stay: u64, extents: u64) -> Result<Need, Error> {
        let dup = self.data_kind(vol)? == ChunkKind::DataDup;
        Ok(Need {
            data: if dup { 0 } else { stay },
            dup: if dup { stay } else { 0 },
            ..Need::call(pages, extents)
        })
    }

    fn stage(vol: VolId, obj: ObjId, size: u64) -> Stage {
        Stage {
            vol,
            obj,
            size,
            pages: BTreeMap::new(),
            big: Vec::new(),
            gone: Vec::new(),
        }
    }

    /// The inline item, if the file has one, becomes page 0.
    fn stage_inline(&mut self, st: &mut Stage) -> Result<(), Error> {
        let Some(v) = self.fget(st.vol, st.obj, &inline_key(st.obj))? else {
            return Ok(());
        };
        if v.len() > INLINE_MAX {
            return Err(bad(st.vol, st.obj, 0));
        }
        if !self.is_dirty(st.vol, st.obj, 0) {
            let mut page = vec![0u8; BLOCK];
            copy_overlap(&mut page, 0, 0, &v);
            st.pages.insert(0, page);
        }
        st.gone.push((inline_key(st.obj), None));
        Ok(())
    }

    /// Stages window `w` whole from its BIG extent `p`, read unless `whole` (every page of it
    /// is overwritten).
    fn stage_big(&mut self, st: &mut Stage, w: u64, p: BlockPtr, whole: bool) -> Result<(), Error> {
        let bytes = if whole {
            vec![0u8; WINDOW as usize]
        } else {
            self.read_extent(st.vol, st.obj, &p)?
        };
        for (k, page) in bytes.chunks(BLOCK).enumerate() {
            let i = w * WINDOW_PAGES + k as u64;
            if !self.is_dirty(st.vol, st.obj, i) {
                st.pages.entry(i).or_insert_with(|| page.to_vec());
            }
        }
        st.big.push(w);
        st.gone.push((extent_key(st.obj, w * WINDOW), Some(p)));
        Ok(())
    }

    /// Stages every page of `[offset, end)` not dirty yet (decision 1: a page inside a BIG
    /// extent brings its whole window).
    fn stage_write(&mut self, st: &mut Stage, offset: u64, end: u64) -> Result<(), Error> {
        let (first, last) = (offset / PAGE, (end - 1) / PAGE);
        let full = |i: u64| i * PAGE >= offset && (i + 1) * PAGE <= end;
        for w in first / WINDOW_PAGES..=last / WINDOW_PAGES {
            if self.is_big(st.vol, st.obj, w) {
                continue;
            }
            let win = self.window(st.vol, st.obj, w)?;
            let pages = w * WINDOW_PAGES..(w + 1) * WINDOW_PAGES;
            if let Some(p) = win.big {
                let whole = pages.clone().all(full);
                self.stage_big(st, w, p, whole)?;
                continue;
            }
            for i in pages.filter(|i| (first..=last).contains(i)) {
                if self.is_dirty(st.vol, st.obj, i) || st.pages.contains_key(&i) {
                    continue;
                }
                let page = match win.small.get(&i) {
                    Some(p) => {
                        st.gone.push((extent_key(st.obj, i * PAGE), Some(*p)));
                        if full(i) {
                            vec![0u8; BLOCK]
                        } else {
                            self.read_extent(st.vol, st.obj, p)?
                        }
                    }
                    None => vec![0u8; BLOCK],
                };
                st.pages.insert(i, page);
            }
        }
        Ok(())
    }

    /// Stages what holds the new end `size` of a cut: its BIG extent's whole window, or its
    /// 1-block extent's page (decision 2).
    fn stage_end(&mut self, st: &mut Stage, size: u64) -> Result<(), Error> {
        let w = size / WINDOW;
        if size.is_multiple_of(WINDOW) || self.is_big(st.vol, st.obj, w) {
            return Ok(());
        }
        let win = self.window(st.vol, st.obj, w)?;
        if let Some(p) = win.big {
            self.stage_big(st, w, p, false)?;
        } else if !size.is_multiple_of(PAGE) {
            let i = size / PAGE;
            if let Some(p) = win.small.get(&i)
                && !self.is_dirty(st.vol, st.obj, i)
            {
                let page = self.read_extent(st.vol, st.obj, p)?;
                st.gone.push((extent_key(st.obj, i * PAGE), Some(*p)));
                st.pages.insert(i, page);
            }
        }
        Ok(())
    }

    /// Makes a staged change: the items it replaces leave the tree (their data released), the
    /// extents past a cut go, the pages become dirty (every byte past the old size zero, then
    /// `data` written into them at its offset), and the inode is put.
    fn apply(
        &mut self,
        mut st: Stage,
        inode: &Inode,
        cut: Option<u64>,
        data: Option<(u64, &[u8])>,
    ) -> Result<(), Error> {
        let (vol, obj) = (st.vol, st.obj);
        zero_from(&mut st.pages, st.size);
        for (key, ptr) in &st.gone {
            self.vdel(vol, key)?;
            if let Some(p) = ptr {
                self.let_go(vol, *p)?;
            }
        }
        if let Some(size) = cut {
            self.release_tail(vol, obj, size)?;
        }
        let v = self.vol_mut(vol)?;
        let dirt = v.data.entry(obj.0).or_default();
        for (i, page) in st.pages {
            dirt.pages.entry(i).or_insert(page);
        }
        dirt.big.extend(st.big);
        if let Some(size) = cut {
            dirt.cut(size);
        }
        if let Some((offset, bytes)) = data {
            dirt.put(offset, bytes);
        }
        if dirt.pages.is_empty() {
            v.data.remove(&obj.0);
        }
        self.put_inode(vol, obj, inode)
    }

    /// Data extent `p` has left volume `vol`'s tree: the next commit releases it (module header).
    fn let_go(&mut self, vol: VolId, p: BlockPtr) -> Result<(), Error> {
        self.vol_mut(vol)?.let_go.push(p);
        Ok(())
    }

    /// Releases data extent `p` under `commit` (wiped when it comes free if `wipe`), unless the
    /// allocator does not hold it as allocated, not pending, in a DATA chunk: then it leaks
    /// with [`Event::DataSkipped`] (module header).
    pub(crate) fn free_data(
        &mut self,
        vol: VolId,
        p: BlockPtr,
        commit: u64,
        wipe: bool,
    ) -> Result<(), Error> {
        if !self
            .store
            .space()
            .releasable(ChunkKind::Data, p.addr, p.blocks)
        {
            self.events.push(Event::DataSkipped { addr: p.addr });
            return Ok(());
        }
        if !wipe && self.drop_reference(vol, p)? {
            return Ok(());
        }
        self.retire_volume(vol, p, commit, wipe)
    }

    /// The data phase of commit `n` (module header): the extents let go since the last commit
    /// released, then every dirty file's pages written, as extents or inline items, into its
    /// volume's tree.
    pub(crate) fn write_data(&mut self, n: u64) -> Result<(), Error> {
        let ids: Vec<u64> = self.vols.live.keys().copied().collect();
        for id in ids {
            let vol = self.vol_mut(VolId(id))?;
            let wipe = vol.kind == VolumeKind::Service;
            for p in core::mem::take(&mut vol.let_go) {
                self.free_data(VolId(id), p, n, wipe)?;
            }
        }
        let files: Vec<(u64, u64)> = self
            .vols
            .live
            .iter()
            .flat_map(|(&v, vol)| vol.data.keys().map(move |&o| (v, o)))
            .collect();
        for (v, o) in files {
            self.write_file(VolId(v), ObjId(o), n)?;
        }
        Ok(())
    }

    fn write_file(&mut self, vol: VolId, obj: ObjId, n: u64) -> Result<(), Error> {
        let size = self.inode(vol, obj)?.size;
        if size <= INLINE_MAX as u64 {
            let page0 = self
                .dirt(vol, obj)
                .and_then(|d| d.pages.get(&0))
                .and_then(|p| p.get(..size as usize))
                .map(<[u8]>::to_vec);
            if let Some(b) = page0.filter(|b| !b.is_empty()) {
                self.vput(vol, inline_key(obj), &b)?;
            }
            self.vol_mut(vol)?.data.remove(&obj.0);
            return Ok(());
        }
        let kind = self.data_kind(vol)?;
        // Window by window, the lowest first.
        while let Some(w) = self
            .dirt(vol, obj)
            .and_then(|d| d.pages.keys().next())
            .map(|i| i / WINDOW_PAGES)
        {
            let pages: Vec<u64> = self
                .dirt(vol, obj)
                .map(|d| {
                    d.pages
                        .range(w * WINDOW_PAGES..(w + 1) * WINDOW_PAGES)
                        .map(|(&i, _)| i)
                        .collect()
                })
                .unwrap_or_default();
            // A whole window is one BIG extent, unless its 32 blocks would take a chunk place the
            // reserved metadata needs (pool.rs "Space"): then one block per page.
            if pages.len() == WINDOW_EXTENTS && self.store.space().big_fits_for(kind, BIG) {
                let mut bytes = Vec::with_capacity(WINDOW as usize);
                for i in &pages {
                    let page = self.dirt(vol, obj).and_then(|d| d.pages.get(i));
                    bytes.extend_from_slice(page.ok_or(Error::Invalid)?);
                }
                self.write_extent(vol, obj, w * WINDOW, &bytes, n, kind)?;
            } else {
                for &i in &pages {
                    if i * PAGE < size {
                        let page = self.dirt(vol, obj).and_then(|d| d.pages.get(&i)).cloned();
                        self.write_extent(
                            vol,
                            obj,
                            i * PAGE,
                            &page.ok_or(Error::Invalid)?,
                            n,
                            kind,
                        )?;
                    }
                    self.drop_pages(vol, obj, i..i + 1)?;
                }
            }
            self.drop_pages(vol, obj, w * WINDOW_PAGES..(w + 1) * WINDOW_PAGES)?;
            if let Some(v) = self.vols.live.get_mut(&vol.0)
                && let Some(d) = v.data.get_mut(&obj.0)
            {
                d.big.remove(&w);
            }
        }
        self.vol_mut(vol)?.data.remove(&obj.0);
        Ok(())
    }

    /// Writes `bytes` (one block or a window) as a new extent of the file at `off`.
    fn write_extent(
        &mut self,
        vol: VolId,
        obj: ObjId,
        off: u64,
        bytes: &[u8],
        n: u64,
        kind: ChunkKind,
    ) -> Result<(), Error> {
        let p = self
            .store
            .write_new(kind, bytes, n, 0, KIND_DATA, Purpose::Freeing)?;
        self.vput(vol, extent_key(obj, off), &encode_extent(&p))
    }

    /// Forgets the dirty pages `range` of the file (written now).
    fn drop_pages(
        &mut self,
        vol: VolId,
        obj: ObjId,
        range: core::ops::Range<u64>,
    ) -> Result<(), Error> {
        let d = self
            .vol_mut(vol)?
            .data
            .get_mut(&obj.0)
            .ok_or(Error::Invalid)?;
        let gone: Vec<u64> = d.pages.range(range).map(|(&i, _)| i).collect();
        for i in gone {
            d.pages.remove(&i);
        }
        Ok(())
    }

    /// Lets go of what a removed object's item held: an extent's data is released by the next
    /// commit (the object's own dirty pages are forgotten by the caller).
    pub(crate) fn drop_item(&mut self, vol: VolId, key: &Key, value: &[u8]) -> Result<(), Error> {
        match decode_extent(key.off, value) {
            Ok(p) if key.ty == TY_EXTENT => self.let_go(vol, p),
            _ => Ok(()),
        }
    }
}

/// Test access.
#[cfg(test)]
impl<D: Disk> Pool<D> {
    /// File `obj`'s extents in the tree: (offset, pointer).
    pub(crate) fn file_extents(
        &mut self,
        vol: VolId,
        obj: ObjId,
    ) -> Result<Vec<(u64, BlockPtr)>, Error> {
        let items = self.vrange(vol, &extent_key(obj, 0), &extents_end(obj), usize::MAX)?;
        items
            .into_iter()
            .map(|(k, v)| {
                decode_extent(k.off, &v)
                    .map(|p| (k.off, p))
                    .map_err(|_| bad(vol, obj, 0))
            })
            .collect()
    }

    /// File `obj`'s inline item.
    pub(crate) fn inline_bytes(
        &mut self,
        vol: VolId,
        obj: ObjId,
    ) -> Result<Option<Vec<u8>>, Error> {
        self.vget(vol, &inline_key(obj))
    }
}
