//! Anonymous memory for `mmap` and `munmap` (consoles spec §18.3; Review Focus 3, ruling
//! 75-L3). musl's allocator maps memory and gives it back, sometimes a part of a mapping.
//!
//! Each `mmap` is **one memory object**, mapped whole where the address allocator puts it
//! ([`Space::map`]: `sumi_rt::vm` on Sumi); the object's handle is closed at once (the mapping
//! keeps it alive). Sumi unmaps a mapping only whole (`vmo_unmap`), and 7.5 changes no kernel
//! call, so a `munmap` of part of one **only marks those pages free here**: nothing is
//! unmapped, and the mapping's range is not given back, so no later `mmap` can land on the
//! pages still in use. When a mapping's last page is freed, it is unmapped and its range given
//! back ([`Space::unmap`]). Pages freed from the middle of a mapping stay committed until then
//! (musl's mallocng gives back whole groups, so that is rare; recorded in the follow-ups).
//!
//! As on Linux, a `munmap` of pages that are not mapped is no error, and lengths are rounded
//! up to whole pages; the address must be page-aligned.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::errno::{EINVAL, ENOMEM, Errno};

/// A page.
pub const PAGE: u64 = 4096;

/// Where mappings go: maps a new memory object of `len` bytes (whole pages) read-write at an
/// address of its choosing, and unmaps one whole, giving its range back.
pub trait Space {
    /// Maps a fresh, zeroed object of `len` bytes (a multiple of [`PAGE`]); its address.
    fn map(&mut self, len: u64) -> Result<u64, Errno>;
    /// Unmaps the mapping [`map`](Self::map) made at `start` with `len`.
    fn unmap(&mut self, start: u64, len: u64);
}

/// One mapping: its length and the page ranges of it still in use.
#[derive(Clone, Debug)]
struct Mapping {
    len: u64,
    /// Disjoint `[start, end)` ranges, absolute, in order.
    live: Vec<(u64, u64)>,
}

/// The process's anonymous mappings, by start address.
#[derive(Clone, Debug, Default)]
pub struct Mappings {
    map: BTreeMap<u64, Mapping>,
}

/// `len` rounded up to whole pages; `None` if it overflows.
fn pages(len: u64) -> Option<u64> {
    len.checked_next_multiple_of(PAGE)
}

impl Mappings {
    /// None.
    pub const fn new() -> Mappings {
        Mappings {
            map: BTreeMap::new(),
        }
    }

    /// Maps `len` bytes (rounded up to pages) of fresh memory in `space`; the address.
    /// `EINVAL` for 0, `ENOMEM` if it is too large or `space` has no room.
    pub fn mmap(&mut self, space: &mut impl Space, len: u64) -> Result<u64, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        let len = pages(len).ok_or(ENOMEM)?;
        let start = space.map(len)?;
        self.map.insert(
            start,
            Mapping {
                len,
                live: alloc::vec![(start, start + len)],
            },
        );
        Ok(start)
    }

    /// Frees the pages of `addr .. addr + len` (rounded up to pages); unmaps every mapping all
    /// of whose pages are then free. `EINVAL` for an address that is not page-aligned or a
    /// length of 0 (or one that overflows).
    pub fn munmap(&mut self, space: &mut impl Space, addr: u64, len: u64) -> Result<(), Errno> {
        if !addr.is_multiple_of(PAGE) || len == 0 {
            return Err(EINVAL);
        }
        let end = pages(len)
            .and_then(|len| addr.checked_add(len))
            .ok_or(EINVAL)?;
        // Every mapping that starts before `end` and ends after `addr`.
        let touched: Vec<u64> = self
            .map
            .range(..end)
            .filter(|(start, m)| *start + m.len > addr)
            .map(|(start, _)| *start)
            .collect();
        for start in touched {
            let m = self.map.get_mut(&start).expect("just found");
            let mut live = Vec::with_capacity(m.live.len() + 1);
            for &(a, b) in &m.live {
                if b <= addr || a >= end {
                    live.push((a, b));
                    continue;
                }
                if a < addr {
                    live.push((a, addr));
                }
                if b > end {
                    live.push((end, b));
                }
            }
            m.live = live;
            if m.live.is_empty() {
                let len = m.len;
                self.map.remove(&start);
                space.unmap(start, len);
            }
        }
        Ok(())
    }

    /// Whether the page holding `addr` is mapped and in use.
    pub fn is_live(&self, addr: u64) -> bool {
        self.map
            .range(..=addr)
            .next_back()
            .is_some_and(|(_, m)| m.live.iter().any(|&(a, b)| a <= addr && addr < b))
    }

    /// The ranges still in use of the mapping that starts at `start` (none if there is none).
    pub fn live_ranges(&self, start: u64) -> Vec<(u64, u64)> {
        self.map
            .get(&start)
            .map(|m| m.live.clone())
            .unwrap_or_default()
    }
}
