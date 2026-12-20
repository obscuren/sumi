//! Salvage reads (6K-2; recovery spec "Export and partial recovery"):
//! [`Pool::read_salvage`] and [`Pool::snapshot_read_salvage`] read what they
//! can of a file and say, for every byte of the range, which of three it is:
//!
//! - **verified**: a copy verified against its extent's checksum (a good twin
//!   included), the inline item, or a dirty page held in memory; the bytes
//!   are in the buffer;
//! - **unreadable**: no copy verifies, or the item that maps the bytes is
//!   damaged; zeros in the buffer, clipped to the read. Each damage is also
//!   reported per verification unit: one checksum covers a whole extent, so
//!   a bad BIG extent is reported as all of its 128 KiB (a [`DamagedUnit`]
//!   with `whole_extent`), even bytes past the read;
//! - **hole**: no extent or inline item holds it (sparse, or past an inline
//!   item): zeros by the format, not damage.
//!
//! Damage to file data never fails the call. Everything else stays an
//! error, as [`Pool::read`] answers it: `Failed` for a stopped pool (live
//! reads; a snapshot read follows [`Pool::snapshot_read`]), `NotFound` for
//! no such volume or object and for a stale or replaced snapshot reader,
//! `IsDir` for a directory, `Invalid` for a symlink, `Damaged` for damage
//! to the file's metadata (its inode or the tree nodes that hold its items:
//! without them no byte can be placed), and `Disk(Gone)` for a lost device.
//! A disk error on every copy of one extent is local media damage: the
//! extent is unreadable (`DamageKind::Unreadable`), where `read` fails the
//! whole call with the disk's error.
//!
//! A salvage read is never evidence (K-I1): it records no verified range,
//! finding or coverage, queues no repair and writes nothing, on a writable
//! pool and on a read-only mount that keeps findings in memory alike. File
//! data goes through `Store::salvage` (store/salvage.rs), which has no such
//! side effects at all; the metadata lookups run under `Pool::hold_quiet`
//! (integrity/read_only.rs), the store held read-only and not observing as
//! a status page resolves a file, both switches restored on every return.
//! A metadata node read under the hold stays in the node cache, so a bad
//! copy it met is queued only once the node leaves the cache and an
//! ordinary read meets it again, or a scrub finds it.

use super::{PAGE, WINDOW, copy_overlap, decode_extent, extent_key, inline_key};
use crate::snapshot::View;
use crate::volume::in_vol;
use crate::{DamageKind, Disk, Error, INLINE_MAX, ObjId, Pool, VolId};
use alloc::vec::Vec;
use core::ops::Range;

/// What a salvage read found, for the bytes it covers: `offset..offset +
/// len`. `verified`, `unreadable` and `holes` are sorted, disjoint and
/// merged, and together cover exactly those bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Salvage {
    /// Bytes of the buffer the read covers, from its start: the file's bytes
    /// from the offset, at most the buffer's length; 0 at or past the end.
    pub len: usize,
    /// File byte ranges whose bytes are in the buffer.
    pub verified: Vec<Range<u64>>,
    /// File byte ranges no copy verifies, zeros in the buffer.
    pub unreadable: Vec<Range<u64>>,
    /// File byte ranges no extent or inline item holds, zeros in the
    /// buffer: not damage.
    pub holes: Vec<Range<u64>>,
    /// Each damaged unit the read met, whole, in file order. Its bytes in
    /// the read are in `unreadable`, unless a dirty page holds them.
    pub damaged: Vec<DamagedUnit>,
}

/// One verification unit no copy verifies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamagedUnit {
    /// The unit's whole file range, which can reach past the read: the
    /// extent, or for an item that does not decode every byte it could map
    /// (to the next item, at most the 128 KiB a BIG extent spans where one
    /// could start, else to the end of its block).
    pub extent: Range<u64>,
    /// The unit is wider than one block and cannot be split: one checksum
    /// covers a BIG extent whole, so no part of it verifies on its own. The
    /// same width rule holds for the other units, each damaged as one: an
    /// item that does not decode (its span) and an overlapping extent.
    /// False for a unit of at most one block, an inline item included.
    pub whole_extent: bool,
    /// `Checksum`, `Unreadable` (every copy a disk error) or `Decode` (the
    /// pointer, the item or the file's extent map is bad).
    pub what: DamageKind,
}

/// What a range of the file holds. Where ranges overlap, `emit` decides:
/// dirty, then unreadable, then verified; a hole where none covers it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Hole,
    Verified,
    Unreadable,
    /// A dirty page: the newest bytes, in memory.
    Dirty,
}

impl<D: Disk> Pool<D> {
    /// Reads what can be read of file `obj` from `offset` into `buf` (module
    /// docs): never `Damaged` for its data, never a repair, evidence or a
    /// write.
    pub fn read_salvage(
        &mut self,
        vol: VolId,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<Salvage, Error> {
        self.usable()?;
        self.salvage_held(vol.into(), obj, offset, buf)
    }

    /// As [`read_salvage`](Self::read_salvage), from a pinned cut.
    pub fn snapshot_read_salvage(
        &mut self,
        reader: &crate::SnapshotReader,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<Salvage, Error> {
        let view = self.saved_view(reader)?;
        self.salvage_held(view, obj, offset, buf)
    }

    /// The salvage under [`Pool::hold_quiet`], so a bad metadata copy is
    /// neither queued nor noted; the guard restores the store's switches on
    /// every return, an error included.
    fn salvage_held(
        &mut self,
        view: View,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<Salvage, Error> {
        let quiet = self.hold_quiet();
        quiet.pool.salvage_in(view, obj, offset, buf)
    }

    fn salvage_in(
        &mut self,
        view: View,
        obj: ObjId,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<Salvage, Error> {
        let vol = view.vol;
        let size = self.file_inode_in(view, obj)?.size;
        let left = size.saturating_sub(offset);
        let n = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
        let Some(out) = buf.get_mut(..n).filter(|o| !o.is_empty()) else {
            return Ok(Salvage::default());
        };
        out.fill(0);
        // `offset + n <= size`: no overflow below.
        let end = offset + n as u64;
        let mut marks: Vec<(Range<u64>, Class)> = Vec::new();
        let mut damaged = Vec::new();
        if let Some(v) = self
            .view_get(view, &inline_key(obj))
            .map_err(|e| in_vol(e, vol, Some(obj)))?
        {
            let held = 0..v.len() as u64;
            if v.len() <= INLINE_MAX {
                copy_overlap(out, offset, 0, &v);
                marks.push((held, Class::Verified));
            } else if held.end > offset {
                // Defensive, as in `read`: a node that decodes holds no
                // value over VALUE_MAX, which equals INLINE_MAX.
                damaged.push(unit(held.clone(), DamageKind::Decode));
                marks.push((held, Class::Unreadable));
            }
        }
        let items = self.salvage_items(view, obj, offset, end)?;
        let mut covered = 0u64;
        for (i, (off, v)) in items.iter().enumerate() {
            let off = *off;
            let Ok(p) = decode_extent(off, v) else {
                // Its length is unknown: every byte it could map, by the
                // alignment rules (data.rs header), up to the next item.
                // Saturating: a corrupt size can put the item near the end
                // of the offsets, and its bytes must not become a hole.
                let mut bound = if off.is_multiple_of(WINDOW) {
                    off.saturating_add(WINDOW)
                } else {
                    (off / PAGE + 1).saturating_mul(PAGE)
                };
                if let Some((next, _)) = items.get(i + 1) {
                    bound = bound.min(*next);
                }
                if bound <= offset {
                    continue;
                }
                damaged.push(unit(off..bound, DamageKind::Decode));
                marks.push((off..bound, Class::Unreadable));
                continue;
            };
            // `off < MAX_FILE`: no overflow.
            let extent = off..off + u64::from(p.blocks) * PAGE;
            if extent.end <= offset {
                covered = covered.max(extent.end);
                continue;
            }
            if off < covered {
                // Overlapping extents: the map is bad here.
                damaged.push(unit(extent.clone(), DamageKind::Decode));
                marks.push((extent, Class::Unreadable));
                continue;
            }
            covered = extent.end;
            match self
                .store
                .salvage(&p)
                .map_err(|e| in_vol(e, vol, Some(obj)))?
            {
                Ok(bytes) => {
                    copy_overlap(out, offset, off, &bytes);
                    marks.push((extent, Class::Verified));
                }
                Err(what) => {
                    damaged.push(unit(extent.clone(), what));
                    marks.push((extent, Class::Unreadable));
                }
            }
        }
        if view.root.is_none()
            && let Some(d) = self.dirt(vol, obj)
        {
            for (&i, page) in d.pages.range(offset / PAGE..=(end - 1) / PAGE) {
                copy_overlap(out, offset, i * PAGE, page);
                marks.push((i * PAGE..(i + 1) * PAGE, Class::Dirty));
            }
        }
        let mut s = partition(offset, end, &marks);
        for r in &s.unreadable {
            if let Some(zeros) = out.get_mut((r.start - offset) as usize..(r.end - offset) as usize)
            {
                zeros.fill(0);
            }
        }
        s.len = n;
        s.damaged = damaged;
        Ok(s)
    }

    /// The extent items that may hold `[offset, end)`, from the start of
    /// offset's window: (file offset, value).
    fn salvage_items(
        &mut self,
        view: View,
        obj: ObjId,
        offset: u64,
        end: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, Error> {
        let mut from = extent_key(obj, offset - offset % WINDOW);
        let to = extent_key(obj, end);
        let mut all = Vec::new();
        loop {
            let items = self
                .view_range(view, &from, &to, 64)
                .map_err(|e| in_vol(e, view.vol, Some(obj)))?;
            let full = items.len() == 64;
            let last = items.last().map(|(k, _)| k.off);
            all.extend(items.into_iter().map(|(k, v)| (k.off, v)));
            match last {
                Some(off) if full => from = extent_key(obj, off + 1),
                _ => return Ok(all),
            }
        }
    }
}

fn unit(extent: Range<u64>, what: DamageKind) -> DamagedUnit {
    DamagedUnit {
        whole_extent: extent.end - extent.start > PAGE,
        extent,
        what,
    }
}

/// Splits `[lo, hi)` by `marks`: each byte takes the strongest class that
/// covers it, a hole where none does; a dirty page counts as verified.
fn partition(lo: u64, hi: u64, marks: &[(Range<u64>, Class)]) -> Salvage {
    let mut edges: Vec<(u64, Class, bool)> = Vec::new();
    for (r, class) in marks {
        let (a, b) = (r.start.max(lo), r.end.min(hi));
        if a < b {
            edges.push((a, *class, true));
            edges.push((b, *class, false));
        }
    }
    edges.sort_unstable_by_key(|&(at, _, _)| at);
    let mut open = [0usize; 4];
    let mut s = Salvage::default();
    let mut at = lo;
    for (pos, class, starts) in edges {
        if pos > at {
            emit(&mut s, &open, at..pos);
            at = pos;
        }
        if let Some(count) = open.get_mut(class as usize) {
            *count = if starts {
                *count + 1
            } else {
                count.saturating_sub(1)
            };
        }
    }
    if at < hi {
        emit(&mut s, &open, at..hi);
    }
    s
}

/// Adds `range` to the list of the strongest class `open` counts, merged
/// with the range before it.
fn emit(s: &mut Salvage, open: &[usize; 4], range: Range<u64>) {
    let class = [Class::Dirty, Class::Unreadable, Class::Verified]
        .into_iter()
        .find(|&c| open.get(c as usize).is_some_and(|&n| n > 0))
        .unwrap_or(Class::Hole);
    let list = match class {
        Class::Dirty | Class::Verified => &mut s.verified,
        Class::Unreadable => &mut s.unreadable,
        Class::Hole => &mut s.holes,
    };
    match list.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => list.push(range),
    }
}
