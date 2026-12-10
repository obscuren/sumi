//! An allocator of virtual addresses for memory-object mappings (spec §10.1):
//! [`map_anywhere`] picks a free range in its zone, `VM_BASE .. VM_END`, and maps an object
//! there; [`unmap`] removes the mapping and keeps its range for reuse. The first mapping goes
//! to a random page in the zone's first 1 TiB (`sumi_abi::layout::random_start`, from 8
//! random bytes: invariant M9), and the ones after it follow on.
//!
//! Since phase 7.7 a mapping can also be unmapped in part ([`unmap_range`]: the kernel's
//! `vm_unmap`), its addresses reusable at once, and addresses can be taken from the zone
//! with nothing mapped there ([`reserve`], [`release`]): for a caller that maps objects
//! into the range itself, page range by page range (`vmo_map_range`), as a C program's
//! `mmap` does for a library.
//!
//! Its state is a bump pointer and a list of unmapped ranges, behind a
//! [`sync::Mutex`](crate::sync::Mutex) (pre-flight ruling F31): a mapping takes the first
//! free range big enough (an unmapped range is reused first-fit, so a mapping of the size that
//! was unmapped gets its address back), else bumps. An unmapped range is merged with its free
//! neighbours, and with the never-used top. The list may allocate while the lock is held; the
//! heap never calls this module, so the lock order is `vm` → heap.
//!
//! It is separate from `spawn_thread`'s (`no_std` only) stack zone
//! (`layout::RT_THREADS`, never reused; pre-flight ruling F33) and from the heap's below
//! [`VM_BASE`]. A program that uses it must not map objects at fixed addresses inside its
//! zone.
//!
//! A program on `std` also has `std`'s own zone for its threads' stacks and thread-local
//! blocks (`layout::STD_THREADS`, below the main stack's): an ended
//! thread's are unmapped and their range mapped again for a later thread (ruling G11 as amended in
//! plan 7b Task 5's fix round; `third_party/rust-std-sumi/SUMI.md`). Nothing here maps there.

use alloc::vec::Vec;

use sumi_abi::layout::random_start;

use crate::sync::Mutex;
use crate::{Error, Handle, random_u64, vm_unmap, vmo_map, vmo_unmap};

/// The base of the zone. Mappings start at a random page in its first 1 TiB.
pub const VM_BASE: u64 = sumi_abi::layout::VM_BASE;
/// Where the zone ends: below `spawn_thread`'s stacks, and clear of the fixed addresses
/// older test programs map at (`0x5000_0000_0000`).
pub const VM_END: u64 = sumi_abi::layout::VM_END;
const PAGE: u64 = 4096;

/// The zone's bookkeeping.
struct Ranges {
    /// Everything from here to [`VM_END`] has never been handed out. 0 until the first
    /// mapping, which picks the random start.
    next: u64,
    /// Unmapped ranges below `next`, `(start, size)`, in no particular order.
    free: Vec<(u64, u64)>,
}

static RANGES: Mutex<Ranges> = Mutex::new(Ranges {
    next: 0,
    free: Vec::new(),
});

impl Ranges {
    /// A range of `size` bytes (whole pages): the first free one big enough, else a fresh
    /// one. `NoMemory` if the zone is full.
    fn take(&mut self, size: u64) -> Result<u64, Error> {
        if self.next == 0 {
            // The first mapping: the zone is used from a random page on.
            self.next = random_start(VM_BASE, random_u64());
        }
        if let Some(i) = self.free.iter().position(|&(_, len)| len >= size) {
            let (start, len) = self.free[i];
            if len == size {
                self.free.remove(i);
            } else {
                self.free[i] = (start + size, len - size);
            }
            return Ok(start);
        }
        let end = self
            .next
            .checked_add(size)
            .filter(|&end| end <= VM_END)
            .ok_or(Error::NoMemory)?;
        let start = self.next;
        self.next = end;
        Ok(start)
    }

    /// Takes back the range `start .. start + size`, no longer mapped: merged with the free
    /// ranges next to it, and with the never-used top if it reaches `next` (which then moves
    /// down). So free ranges never touch each other or `next`, and once everything is unmapped
    /// the list is empty and `next` is back at the random start.
    fn give(&mut self, start: u64, size: u64) {
        let (mut start, mut end) = (start, start + size);
        while let Some(i) = self
            .free
            .iter()
            .position(|&(s, len)| s + len == start || s == end)
        {
            let (s, len) = self.free.swap_remove(i);
            start = start.min(s);
            end = end.max(s + len);
        }
        if end == self.next {
            self.next = start;
        } else {
            self.free.push((start, end - start));
        }
    }
}

/// `size` rounded up to whole pages; `Invalid` for 0 or a size that overflows.
fn pages(size: u64) -> Result<u64, Error> {
    match size.checked_next_multiple_of(PAGE) {
        Some(0) | None => Err(Error::Invalid),
        Some(size) => Ok(size),
    }
}

/// Maps the whole memory object `vmo` (whose size is `size`, rounded up to pages) at a free
/// address of the region, as `vmo_map` does with `flags`; returns the address. `NoMemory` if
/// the region is full; `vmo_map`'s errors otherwise, and the range stays free.
pub fn map_anywhere(vmo: Handle, size: u64, flags: u64) -> Result<u64, Error> {
    let size = pages(size)?;
    let addr = RANGES.lock().take(size)?;
    match vmo_map(vmo, addr, flags) {
        Ok(_) => Ok(addr),
        Err(e) => {
            RANGES.lock().give(addr, size);
            Err(e)
        }
    }
}

/// `size` rounded up to whole pages, if `addr .. addr + size` is whole pages of the zone;
/// `Invalid` otherwise.
fn inside(addr: u64, size: u64) -> Result<u64, Error> {
    let size = pages(size)?;
    let inside = addr.is_multiple_of(PAGE)
        && addr >= VM_BASE
        && addr.checked_add(size).is_some_and(|end| end <= VM_END);
    if inside {
        Ok(size)
    } else {
        Err(Error::Invalid)
    }
}

/// Removes the mapping [`map_anywhere`] made at `addr` for an object of `size` bytes, and
/// keeps the range for reuse. `Invalid` if `addr` is not a page of the region, or nothing is
/// mapped there (and then nothing is kept). `size` must be the one given to `map_anywhere`.
/// For a mapping no part of which was unmapped before ([`unmap_range`]).
pub fn unmap(addr: u64, size: u64) -> Result<(), Error> {
    let size = inside(addr, size)?;
    vmo_unmap(addr)?;
    RANGES.lock().give(addr, size);
    Ok(())
}

/// Unmaps the pages `addr .. addr + size` (`size` rounded up to pages) and keeps their
/// addresses for reuse: all of a mapping [`map_anywhere`] made, or any part of one, or
/// pages mapped into a range from [`reserve`]. The pages around them stay mapped; the
/// object of a mapping unmapped in part lives, with its frames, until its last page goes.
///
/// The caller owns every address of the range: each was handed out by this module, is not
/// free now, and is given back by this call alone. (Addresses of the range that hold no
/// page are no error to the kernel, so a reserved range may be given back this way whether
/// or not something was mapped into it.)
///
/// `Invalid` if the range is not whole pages of the zone; the kernel's errors otherwise
/// (`vm_unmap`: `NoMemory` if a mapping must be cut in two and the job has no room for the
/// record, `Invalid` for part of a fill-on-touch mapping). On an error nothing is unmapped
/// and no address is given back.
pub fn unmap_range(addr: u64, size: u64) -> Result<(), Error> {
    let size = inside(addr, size)?;
    vm_unmap(addr, size)?;
    RANGES.lock().give(addr, size);
    Ok(())
}

/// Takes `size` bytes (rounded up to pages) of addresses from the zone and maps nothing
/// there: the caller maps what it wants into the range (`vmo_map_range`) and gives the
/// addresses back with [`release`] (nothing mapped there any more) or [`unmap_range`].
/// `None` for a size of 0 or one that overflows, and if the zone is full.
pub fn reserve(size: u64) -> Option<u64> {
    let size = pages(size).ok()?;
    RANGES.lock().take(size).ok()
}

/// Gives the addresses `addr .. addr + size` (`size` rounded up to pages) back to the zone:
/// all or part of a range [`reserve`] handed out, with nothing mapped there now (the
/// caller's to see to: a later mapping may land there). The caller owns the addresses as
/// for [`unmap_range`]. A range that is not whole pages of the zone is ignored.
pub fn release(addr: u64, size: u64) {
    if let Ok(size) = inside(addr, size) {
        RANGES.lock().give(addr, size);
    }
}
