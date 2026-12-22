//! Directories: a directory's clusters read whole into memory, its entries parsed once and
//! indexed by folded name and short name, then kept up to date as entries are written.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Timestamp;
use crate::le;
use crate::name::{self, Short};

pub(crate) const SLOT: usize = 32;
/// The most slots a directory may have (FAT's limit, 2 MiB of entries).
pub(crate) const MAX_SLOTS: usize = 65_536;

pub(crate) const ATTR_READ_ONLY: u8 = 0x01;
pub(crate) const ATTR_HIDDEN: u8 = 0x02;
pub(crate) const ATTR_SYSTEM: u8 = 0x04;
pub(crate) const ATTR_VOLUME: u8 = 0x08;
pub(crate) const ATTR_DIR: u8 = 0x10;
pub(crate) const ATTR_ARCHIVE: u8 = 0x20;
pub(crate) const ATTR_LFN: u8 = ATTR_READ_ONLY | ATTR_HIDDEN | ATTR_SYSTEM | ATTR_VOLUME;

pub(crate) const DELETED: u8 = 0xE5;

/// A directory's bytes, the clusters they came from, and an index of its entries.
pub(crate) struct DirImage {
    pub first: u32,
    pub clusters: Vec<u32>,
    pub bytes: Vec<u8>,
    /// The first slot whose first byte is 0 (or `slots()`): it and every slot after it are
    /// free.
    end: usize,
    /// No slot below this one is free.
    low: usize,
    /// Live entries by their short entry's slot.
    entries: BTreeMap<usize, Entry>,
    /// Folded long and short names, to the slots of the entries that answer them.
    names: BTreeMap<Vec<char>, Vec<usize>>,
    /// Short names stored, with how many entries hold each.
    shorts: BTreeMap<Short, u32>,
    /// Per short-name basis, the numeric tail to try first.
    tails: BTreeMap<Short, u32>,
}

impl DirImage {
    /// Count visible short slots before allocating the parsed entries
    /// or either name index. A VFAT long name occupies extra slots but
    /// contributes just its final short entry. Stop at FAT's end marker.
    pub fn exceeds_limit(bytes: &[u8], limit: usize) -> bool {
        bytes
            .chunks_exact(SLOT)
            .take_while(|slot| slot[0] != 0)
            .filter(|slot| {
                slot[0] != DELETED
                    && slot[11] & ATTR_VOLUME == 0
                    && &slot[..11] != b".          "
                    && &slot[..11] != b"..         "
            })
            .nth(limit)
            .is_some()
    }

    pub fn new(first: u32, clusters: Vec<u32>, bytes: Vec<u8>) -> Self {
        let mut d = DirImage {
            first,
            clusters,
            bytes,
            end: 0,
            low: 0,
            entries: BTreeMap::new(),
            names: BTreeMap::new(),
            shorts: BTreeMap::new(),
            tails: BTreeMap::new(),
        };
        d.end = (0..d.slots())
            .find(|&i| d.slot(i).first() == Some(&0))
            .unwrap_or(d.slots());
        d.low = (0..d.slots()).find(|&i| d.is_free(i)).unwrap_or(d.slots());
        for e in parse(&d.bytes, 0, d.end) {
            d.index(e);
        }
        d
    }

    pub fn slots(&self) -> usize {
        self.bytes.len() / SLOT
    }

    pub fn slot(&self, i: usize) -> &[u8] {
        self.bytes.get(i * SLOT..(i + 1) * SLOT).unwrap_or(&[])
    }

    pub fn end(&self) -> usize {
        self.end
    }

    fn is_free(&self, i: usize) -> bool {
        i >= self.end || self.slot(i).first() == Some(&DELETED)
    }

    fn free(&self, i: usize, also: Option<(usize, usize)>) -> bool {
        self.is_free(i) || also.is_some_and(|(a, b)| i >= a && i < b)
    }

    /// The first run of `n` free slots, counting the slots in `also` (start, end) as free.
    pub fn find_run(&self, n: usize, also: Option<(usize, usize)>) -> Option<usize> {
        let start = also.map_or(self.low, |(a, _)| a.min(self.low));
        let mut run = 0;
        for i in start..self.slots() {
            if self.free(i, also) {
                run += 1;
                if run == n {
                    return Some(i + 1 - n);
                }
            } else {
                run = 0;
            }
        }
        None
    }

    /// Free slots at the very end of the directory (which a new cluster would continue).
    pub fn free_tail(&self, also: Option<(usize, usize)>) -> usize {
        (0..self.slots())
            .rev()
            .take_while(|&i| self.free(i, also))
            .count()
    }

    /// Live entries in slot order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    /// The first entry (in slot order) answering a folded name.
    pub fn find(&self, folded: &[char]) -> Option<&Entry> {
        let slot = self.names.get(folded)?.iter().min()?;
        self.entries.get(slot)
    }

    pub fn entry_at(&self, short_slot: usize) -> Option<&Entry> {
        self.entries.get(&short_slot)
    }

    /// Whether an entry other than the one at `except` answers the folded name.
    pub fn name_taken(&self, folded: &[char], except: Option<usize>) -> bool {
        self.names
            .get(folded)
            .is_some_and(|v| v.iter().any(|&s| Some(s) != except))
    }

    /// Whether a short name is stored, or shown as some other entry's name, apart from the
    /// entry at `except`.
    pub fn short_taken(&self, s: &Short, except: Option<usize>) -> bool {
        let mine = except.and_then(|x| self.entries.get(&x)).map(|e| e.short);
        let held = self.shorts.get(s).copied().unwrap_or(0);
        let held = held.saturating_sub(u32::from(mine.as_ref() == Some(s)));
        held > 0 || self.name_taken(&name::fold(&name::short_display(s, 0)), except)
    }

    pub fn tail_hint(&self, basis: &Short) -> u32 {
        self.tails.get(basis).copied().unwrap_or(1)
    }

    pub fn set_tail_hint(&mut self, basis: Short, next: u32) {
        self.tails.insert(basis, next);
    }

    fn keys(e: &Entry) -> [Vec<char>; 2] {
        [name::fold(&e.name), name::fold(&e.short_name())]
    }

    fn index(&mut self, e: Entry) {
        let slot = e.short_slot;
        let [a, b] = Self::keys(&e);
        let same = a == b;
        self.names.entry(a).or_default().push(slot);
        if !same {
            self.names.entry(b).or_default().push(slot);
        }
        *self.shorts.entry(e.short).or_insert(0) += 1;
        self.entries.insert(slot, e);
    }

    fn unindex(&mut self, short_slot: usize) -> Option<Entry> {
        let e = self.entries.remove(&short_slot)?;
        for k in Self::keys(&e) {
            if let Some(v) = self.names.get_mut(&k) {
                v.retain(|&s| s != short_slot);
                if v.is_empty() {
                    self.names.remove(&k);
                }
            }
        }
        if let Some(n) = self.shorts.get_mut(&e.short) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.shorts.remove(&e.short);
            }
        }
        Some(e)
    }

    /// Writes `entries` (one name: its long-name parts and its short entry) into slots from
    /// `at`, and indexes it. Slots past the end marker that the caller wants as zeros it has
    /// zeroed already ([`DirImage::zero_after_end`]).
    pub fn put(&mut self, at: usize, entries: &[[u8; SLOT]]) -> Option<()> {
        for (k, e) in entries.iter().enumerate() {
            self.bytes
                .get_mut((at + k) * SLOT..(at + k + 1) * SLOT)?
                .copy_from_slice(e);
        }
        let after = at + entries.len();
        if after > self.end {
            self.end = after;
        }
        while self.low < self.slots() && !self.is_free(self.low) {
            self.low += 1;
        }
        for e in parse(&self.bytes, at, after) {
            self.index(e);
        }
        Some(())
    }

    /// Zeroes bytes `from..to` of the directory, which must lie at or past the end marker
    /// (free slots, not indexed). Answers whether any byte was not zero already.
    pub fn zero_after_end(&mut self, from: usize, to: usize) -> bool {
        if from < self.end * SLOT {
            return false;
        }
        match self.bytes.get_mut(from..to) {
            Some(b) if b.iter().any(|&x| x != 0) => {
                b.fill(0);
                true
            }
            _ => false,
        }
    }

    /// Marks an entry's slots deleted and drops it from the index.
    pub fn delete(&mut self, e: &Entry) {
        for i in e.first_slot..=e.short_slot {
            if let Some(b) = self.bytes.get_mut(i * SLOT) {
                *b = DELETED;
            }
        }
        self.unindex(e.short_slot);
        self.low = self.low.min(e.first_slot);
    }

    /// Sets the first cluster and size of the entry whose short entry is at `slot`.
    pub fn set_extent(&mut self, slot: usize, cluster: u32, size: u32) -> Option<()> {
        let s = self.bytes.get_mut(slot * SLOT..(slot + 1) * SLOT)?;
        set_cluster(s, cluster);
        le::put32(s, 28, size);
        let e = self.entries.get_mut(&slot)?;
        e.first_cluster = cluster;
        e.size = size;
        set_cluster(&mut e.raw, cluster);
        le::put32(&mut e.raw, 28, size);
        Some(())
    }

    /// Appends a zeroed cluster.
    pub fn push_cluster(&mut self, c: u32, cluster_bytes: usize) {
        self.clusters.push(c);
        let len = self.bytes.len();
        self.bytes.resize(len + cluster_bytes, 0);
    }
}

/// A file or directory in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The long name when a valid one is stored, else the short name as readers show it.
    pub name: String,
    pub(crate) short: Short,
    pub(crate) nt: u8,
    pub(crate) attr: u8,
    pub(crate) first_cluster: u32,
    pub(crate) size: u32,
    pub(crate) has_long: bool,
    pub(crate) first_slot: usize,
    pub(crate) short_slot: usize,
    pub(crate) raw: [u8; SLOT],
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attr & ATTR_DIR != 0
    }

    /// The file's length in bytes (0 for a directory).
    pub fn len(&self) -> u64 {
        u64::from(self.size)
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// The short (8.3) name as readers show it.
    pub fn short_name(&self) -> String {
        name::short_display(&self.short, self.nt)
    }

    /// Whether a long name is stored (a name that is already an uppercase 8.3 name has none).
    pub fn has_long_name(&self) -> bool {
        self.has_long
    }

    pub fn attributes(&self) -> u8 {
        self.attr
    }

    pub fn first_cluster(&self) -> u32 {
        self.first_cluster
    }

    pub fn modified(&self) -> Option<Timestamp> {
        Timestamp::from_fat(le::u16(&self.raw, 24), le::u16(&self.raw, 22), 0)
    }

    pub fn created(&self) -> Option<Timestamp> {
        let tenth = self.raw.get(13).copied().unwrap_or(0);
        Timestamp::from_fat(le::u16(&self.raw, 16), le::u16(&self.raw, 14), tenth)
    }

    /// The access date (FAT keeps no access time).
    pub fn accessed(&self) -> Option<Timestamp> {
        Timestamp::from_fat(le::u16(&self.raw, 18), 0, 0)
    }
}

pub(crate) fn cluster_of(raw: &[u8]) -> u32 {
    (u32::from(le::u16(raw, 20)) << 16) | u32::from(le::u16(raw, 26))
}

pub(crate) fn set_cluster(raw: &mut [u8], c: u32) {
    le::put16(raw, 20, (c >> 16) as u16);
    le::put16(raw, 26, c as u16);
}

struct Pending {
    count: u8,
    next: u8,
    sum: u8,
    start: usize,
    units: Vec<u16>,
}

/// Every live entry of slots `from..to` but `.`, `..` and the volume label, in slot order.
/// A long name counts only when its parts are complete, in order and match the short name's
/// checksum; otherwise the short name stands.
fn parse(bytes: &[u8], from: usize, to: usize) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut pending: Option<Pending> = None;
    for i in from..to {
        let s = bytes.get(i * SLOT..(i + 1) * SLOT).unwrap_or(&[]);
        let Some(&b0) = s.first() else { break };
        if b0 == 0 {
            break;
        }
        let attr = s.get(11).copied().unwrap_or(0);
        if b0 == DELETED {
            pending = None;
            continue;
        }
        if attr & 0x3F == ATTR_LFN {
            let ord = b0 & 0x1F;
            let sum = s.get(13).copied().unwrap_or(0);
            if b0 & 0x40 != 0 {
                pending = (1..=20).contains(&ord).then(|| Pending {
                    count: ord,
                    next: ord,
                    sum,
                    start: i,
                    units: alloc::vec![0xFFFF; usize::from(ord) * 13],
                });
            } else if let Some(p) = pending.as_mut() {
                if ord == 0 || ord + 1 != p.next || sum != p.sum {
                    pending = None;
                } else {
                    p.next = ord;
                }
            }
            if let Some(p) = pending.as_mut() {
                let base = usize::from(p.next - 1) * 13;
                for (k, &off) in name::LFN_OFFSETS.iter().enumerate() {
                    if let Some(u) = p.units.get_mut(base + k) {
                        *u = le::u16(s, off);
                    }
                }
            }
            continue;
        }
        let p = pending.take();
        if attr & ATTR_VOLUME != 0 {
            continue;
        }
        let mut short = [0u8; 11];
        if let Some(n) = s.get(..11) {
            short.copy_from_slice(n);
        }
        if &short == b".          " || &short == b"..         " {
            continue;
        }
        let nt = s.get(12).copied().unwrap_or(0);
        let long = p
            .filter(|p| p.next == 1 && p.count > 0 && p.sum == name::checksum(&short))
            .and_then(|p| {
                let n = p
                    .units
                    .iter()
                    .position(|&u| u == 0)
                    .unwrap_or(p.units.len());
                let units = p.units.get(..n)?;
                if units.is_empty() {
                    return None;
                }
                let text: String = char::decode_utf16(units.iter().copied())
                    .map(|r| r.unwrap_or('\u{FFFD}'))
                    .collect();
                Some((text, p.start))
            });
        let mut raw = [0u8; SLOT];
        raw.copy_from_slice(s.get(..SLOT).unwrap_or(&[0; SLOT]));
        let (name, has_long, first_slot) = match long {
            Some((t, start)) => (t, true, start),
            None => (name::short_display(&short, nt), false, i),
        };
        out.push(Entry {
            name,
            short,
            nt,
            attr,
            first_cluster: cluster_of(s),
            size: le::u32(s, 28),
            has_long,
            first_slot,
            short_slot: i,
            raw,
        });
    }
    out
}

/// A short directory entry.
pub(crate) fn short_entry(
    short: &Short,
    attr: u8,
    cluster: u32,
    size: u32,
    t: &crate::FileTimes,
) -> [u8; SLOT] {
    let mut e = [0u8; SLOT];
    if let Some(n) = e.get_mut(..11) {
        n.copy_from_slice(short);
    }
    if let Some(a) = e.get_mut(11) {
        *a = attr;
    }
    if let Some(x) = e.get_mut(13) {
        *x = t.created.fat_tenth();
    }
    le::put16(&mut e, 14, t.created.fat_time());
    le::put16(&mut e, 16, t.created.fat_date());
    le::put16(&mut e, 18, t.accessed.fat_date());
    le::put16(&mut e, 22, t.modified.fat_time());
    le::put16(&mut e, 24, t.modified.fat_date());
    set_cluster(&mut e, cluster);
    le::put32(&mut e, 28, size);
    e
}
