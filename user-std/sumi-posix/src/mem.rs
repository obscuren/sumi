//! Anonymous memory for `mmap` and `munmap` (consoles spec §18.3; Review Focus 3, ruling
//! 75-L3; phase 7.7 Task 2). musl's allocator maps memory and gives it back, sometimes a
//! part of a mapping.
//!
//! Each `mmap` is **one memory object**, mapped whole where the address allocator puts it
//! ([`Space::map`]: `sumi_rt::vm` on Sumi); the object's handle is closed at once (the mapping
//! keeps it alive). A `munmap` **unmaps the pages it names** that are in use, whatever part
//! of whichever mappings they are ([`Space::unmap_range`]: the kernel's `vm_unmap`, since
//! phase 7.7), and their addresses go back to the allocator at once, so a later `mmap` may
//! land there. So all this module keeps is which pages are in use ([`Mappings`]): the runs
//! of pages `mmap` handed out and `munmap` has not taken back.
//!
//! What a partial `munmap` does not give back is the *memory* of an object that still has a
//! page mapped: the kernel frees an object's frames when its last page goes (invariant M5),
//! and these objects have all their frames from the start. (musl's mallocng gives back whole
//! groups, so that is rare; recorded in the follow-ups, L3.)
//!
//! As on Linux, a `munmap` of pages that are not mapped is no error, and lengths are rounded
//! up to whole pages; the address must be page-aligned. And as on Linux a `munmap` that would
//! cut a mapping in two can fail with `ENOMEM` (the kernel needs a record for the second
//! part, charged to the job): the pages of that call's run then stay in use.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::errno::{EINVAL, ENOMEM, Errno};

/// A page.
pub const PAGE: u64 = 4096;

/// Where mappings go: maps a new memory object of `len` bytes (whole pages) read-write at an
/// address of its choosing, and unmaps pages, taking their addresses back.
pub trait Space {
    /// Maps a fresh, zeroed object of `len` bytes (a multiple of [`PAGE`]); its address.
    fn map(&mut self, len: u64) -> Result<u64, Errno>;
    /// Unmaps the pages `start .. start + len` (whole pages, every one of them mapped by
    /// [`map`](Self::map) and not unmapped since; they may be parts of several mappings)
    /// and takes their addresses back for later mappings. On an error nothing has changed.
    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), Errno>;
}

/// The pages of the process's anonymous mappings that are in use.
#[derive(Clone, Debug, Default)]
pub struct Mappings {
    /// Runs of pages in use, start to end (exclusive): disjoint, and no two touch (mappings
    /// that lie next to each other are one run).
    live: BTreeMap<u64, u64>,
}

/// `len` rounded up to whole pages; `None` if it overflows.
fn pages(len: u64) -> Option<u64> {
    len.checked_next_multiple_of(PAGE)
}

impl Mappings {
    /// None.
    pub const fn new() -> Mappings {
        Mappings {
            live: BTreeMap::new(),
        }
    }

    /// Notes `start .. end` as in use, joined with the runs it touches. No page of it is in
    /// use before.
    fn insert(&mut self, mut start: u64, mut end: u64) {
        if let Some((&before, &before_end)) = self.live.range(..start).next_back()
            && before_end == start
        {
            start = before;
        }
        if let Some(after_end) = self.live.remove(&end) {
            end = after_end;
        }
        self.live.insert(start, end);
    }

    /// Maps `len` bytes (rounded up to pages) of fresh memory in `space`; the address.
    /// `EINVAL` for 0, `ENOMEM` if it is too large or `space` has no room.
    pub fn mmap(&mut self, space: &mut impl Space, len: u64) -> Result<u64, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        let len = pages(len).ok_or(ENOMEM)?;
        let start = space.map(len)?;
        self.insert(start, start + len);
        Ok(start)
    }

    /// Unmaps the pages of `addr .. addr + len` (rounded up to pages) that are in use, run by
    /// run in address order, and gives their addresses back. `EINVAL` for an address that is
    /// not page-aligned or a length of 0 (or one that overflows); `space`'s error if it
    /// refuses a run, which then stays in use with the runs after it (the ones before it are
    /// unmapped).
    pub fn munmap(&mut self, space: &mut impl Space, addr: u64, len: u64) -> Result<(), Errno> {
        if !addr.is_multiple_of(PAGE) || len == 0 {
            return Err(EINVAL);
        }
        let end = pages(len)
            .and_then(|len| addr.checked_add(len))
            .ok_or(EINVAL)?;
        // Every run that starts before `end` and ends after `addr`: the one that holds
        // `addr`, if any, and those that start inside the range.
        let first = self
            .live
            .range(..=addr)
            .next_back()
            .filter(|&(_, &run_end)| run_end > addr)
            .map(|(&start, &run_end)| (start, run_end));
        let touched: Vec<(u64, u64)> = first
            .into_iter()
            .chain(
                self.live
                    .range(addr.saturating_add(1)..end)
                    .map(|(&start, &run_end)| (start, run_end)),
            )
            .collect();
        for (start, run_end) in touched {
            let (low, high) = (start.max(addr), run_end.min(end));
            space.unmap_range(low, high - low)?;
            self.live.remove(&start);
            if start < low {
                self.live.insert(start, low);
            }
            if high < run_end {
                self.live.insert(high, run_end);
            }
        }
        Ok(())
    }

    /// Whether the page holding `addr` is mapped and in use.
    pub fn is_live(&self, addr: u64) -> bool {
        self.live
            .range(..=addr)
            .next_back()
            .is_some_and(|(_, &end)| addr < end)
    }

    /// Whether any page of `start .. end` is mapped and in use.
    pub fn touches(&self, start: u64, end: u64) -> bool {
        self.live
            .range(..end)
            .next_back()
            .is_some_and(|(_, &run_end)| run_end > start)
    }

    /// The runs of pages in use, in address order (mappings next to each other are one run).
    pub fn live_ranges(&self) -> Vec<(u64, u64)> {
        self.live
            .iter()
            .map(|(&start, &end)| (start, end))
            .collect()
    }
}
