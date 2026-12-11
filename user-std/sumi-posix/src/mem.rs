//! Memory for `mmap`, `munmap` and `mprotect` (consoles spec §18.3; Review Focus 3, ruling
//! 75-L3; phase 7.7 Tasks 2 and 7; invariants P9 and P10). musl's allocator maps anonymous
//! memory and gives it back, sometimes a part of a mapping; its run-time linker maps a
//! library's file, segment by segment.
//!
//! **Anonymous memory.** Each `mmap` without a file and without `MAP_FIXED` is **one memory
//! object**, mapped whole where the address allocator puts it ([`Space::map`]: `sumi_rt::vm`
//! on Sumi); the object's handle is closed at once (the mapping keeps it alive). A `munmap`
//! **unmaps the pages it names** that are in use, whatever part of whichever mappings they
//! are ([`Space::unmap_range`]: the kernel's `vm_unmap`, since phase 7.7), and their
//! addresses go back to the allocator at once, so a later `mmap` may land there. So all
//! this module keeps of them is which pages are in use: the runs of pages `mmap` handed out
//! and `munmap` has not taken back.
//!
//! What a partial `munmap` does not give back is the *memory* of an object that still has a
//! page mapped: the kernel frees an object's frames when its last page goes (invariant M5),
//! and these objects have all their frames from the start. (musl's mallocng gives back whole
//! groups, so that is rare; recorded in the follow-ups, L3.)
//!
//! **Reservations** (phase 7.7 Task 7). An `mmap` of a file without `MAP_FIXED` takes the
//! whole length asked as addresses ([`Space::reserve`]) and maps into it the pages the file
//! has; the rest holds nothing. That span is a *reservation*, and it is the only place a
//! `MAP_FIXED` mapping may go: musl's linker asks for a library's whole span first and then
//! maps each segment, and its zero pages, at a fixed address inside it. A fixed mapping
//! anywhere else (the program, `libc.so`, the stack, the allocator's memory, addresses
//! nobody has) is refused before anything is asked of the system
//! ([`Mappings::in_one_reservation`]). This module keeps what each page of a reservation is
//! ([`Page`]). A `munmap` of pages of a reservation unmaps them ([`Space::unmap_held`]) and
//! keeps their addresses with the reservation, so nothing else can land between a library's
//! segments; the addresses go back ([`Space::release`]) when every page of the reservation
//! has been unmapped.
//!
//! **Lowered memory.** `mprotect` with `PROT_READ` alone takes write away for good (the
//! kernel's `vm_protect`); the pages are remembered here ([`Mappings::lower`]), inside a
//! reservation or not, and write is never given back there
//! ([`Mappings::never_writable`]). An anonymous page's mark goes when the page is unmapped.
//!
//! As on Linux, a `munmap` of pages that are not mapped is no error, and lengths are rounded
//! up to whole pages; the address must be page-aligned. And as on Linux a `munmap` that would
//! cut a mapping in two can fail with `ENOMEM` (the kernel needs a record for the second
//! part, charged to the job): the pages of that call's run then stay in use.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use sumi_abi::Handle;

use crate::errno::{EINVAL, ENOMEM, Errno};

/// A page.
pub const PAGE: u64 = 4096;

/// What a mapping of an object's pages may be used for, besides being read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read only.
    Read,
    /// Read and written.
    Write,
    /// Read and run. Never with write (W^X).
    Exec,
}

/// Where mappings go: the address allocator and the kernel's memory objects.
pub trait Space {
    /// Maps a fresh, zeroed object of `len` bytes (a multiple of [`PAGE`]) read-write at an
    /// address of the allocator's choosing; its address.
    fn map(&mut self, len: u64) -> Result<u64, Errno>;
    /// Unmaps the pages `start .. start + len` (whole pages, every one of them mapped by
    /// [`map`](Self::map) and not unmapped since; they may be parts of several mappings)
    /// and takes their addresses back for later mappings. On an error nothing has changed.
    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), Errno>;
    /// Takes `len` bytes (whole pages) of addresses from the allocator and maps nothing
    /// there; the first address.
    fn reserve(&mut self, len: u64) -> Result<u64, Errno>;
    /// Gives the addresses `start .. start + len` back to the allocator: a whole range
    /// [`reserve`](Self::reserve) gave, with nothing mapped there now.
    fn release(&mut self, start: u64, len: u64);
    /// Unmaps the pages `start .. start + len` (whole pages inside a reserved range; some
    /// may hold nothing) and keeps their addresses reserved. On an error nothing has
    /// changed.
    fn unmap_held(&mut self, start: u64, len: u64) -> Result<(), Errno>;
    /// A fresh, zeroed memory object of `len` bytes (whole pages): its handle, the caller's
    /// to close.
    fn object(&mut self, len: u64) -> Result<Handle, Errno>;
    /// Copies `bytes` into `object` at `offset`.
    fn write_object(&mut self, object: Handle, offset: u64, bytes: &[u8]) -> Result<(), Errno>;
    /// Fills `buf` from `object` at `offset` (a file's own object, to copy a part of it:
    /// phase 7.8 Task 6).
    fn read_object(&mut self, object: Handle, offset: u64, buf: &mut [u8]) -> Result<(), Errno>;
    /// Maps the pages `offset .. offset + len` of `object` at `at` (all whole pages, inside
    /// a reserved range) for `access`; with `replace`, in place of whatever pages are mapped
    /// there, in one step (the kernel's `vmo_map_range` with `MAP_REPLACE`). On an error
    /// nothing has changed.
    fn map_object(
        &mut self,
        object: Handle,
        at: u64,
        offset: u64,
        len: u64,
        access: Access,
        replace: bool,
    ) -> Result<(), Errno>;
}

/// What a page of a reservation holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// Nothing, and it was never unmapped: reserved for a later fixed mapping (or a page
    /// past the end of the file the reservation was made for).
    Hole,
    /// Nothing: a `munmap` took it. Still the reservation's address.
    Gone,
    /// A page of a file's own object (the image's, or a frozen snapshot of the file), shared
    /// with every process that maps the same object: read or run, never written.
    Shared,
    /// A page of an object of this process's alone, read and written.
    Private,
    /// A page of an object of this process's alone that cannot be written: `mprotect` took
    /// write away, or it is a read-only copy of a file's bytes.
    Lowered,
}

/// A span of addresses taken for a file mapping, page by page.
#[derive(Clone, Debug)]
struct Reservation {
    pages: Vec<Page>,
}

impl Reservation {
    fn len(&self) -> u64 {
        self.pages.len() as u64 * PAGE
    }
}

/// Runs of pages, start to end (exclusive): disjoint, and no two touch.
#[derive(Clone, Debug, Default)]
struct Runs(BTreeMap<u64, u64>);

impl Runs {
    const fn new() -> Runs {
        Runs(BTreeMap::new())
    }

    /// The runs that share a page with `start .. end`, in address order.
    fn touching(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        // The one that holds `start`, if any, and those that start inside the range.
        let first = self
            .0
            .range(..=start)
            .next_back()
            .filter(|&(_, &run_end)| run_end > start)
            .map(|(&s, &e)| (s, e));
        first
            .into_iter()
            .chain(
                self.0
                    .range(start.saturating_add(1)..end)
                    .map(|(&s, &e)| (s, e)),
            )
            .collect()
    }

    /// Whether any page of `start .. end` is in a run.
    fn touches(&self, start: u64, end: u64) -> bool {
        self.0
            .range(..end)
            .next_back()
            .is_some_and(|(_, &run_end)| run_end > start)
    }

    /// Adds `start .. end`, joined with every run it shares a page with or touches.
    fn add(&mut self, mut start: u64, mut end: u64) {
        for (s, e) in self.touching(start.saturating_sub(1), end.saturating_add(1)) {
            self.0.remove(&s);
            start = start.min(s);
            end = end.max(e);
        }
        self.0.insert(start, end);
    }

    /// Takes `start .. end` out of every run.
    fn remove(&mut self, start: u64, end: u64) {
        for (s, e) in self.touching(start, end) {
            self.0.remove(&s);
            if s < start {
                self.0.insert(s, start);
            }
            if end < e {
                self.0.insert(end, e);
            }
        }
    }
}

/// What the process's `mmap`s made: the anonymous pages in use, the reservations, and the
/// pages `mprotect` made read-only for good.
#[derive(Clone, Debug, Default)]
pub struct Mappings {
    /// Runs of anonymous pages in use (mappings that lie next to each other are one run).
    live: Runs,
    /// The reservations, by their first address: disjoint.
    reserved: BTreeMap<u64, Reservation>,
    /// Pages outside every reservation that lost write for good.
    lowered: Runs,
}

/// `len` rounded up to whole pages; `None` if it overflows.
fn pages(len: u64) -> Option<u64> {
    len.checked_next_multiple_of(PAGE)
}

impl Mappings {
    /// None.
    pub const fn new() -> Mappings {
        Mappings {
            live: Runs::new(),
            reserved: BTreeMap::new(),
            lowered: Runs::new(),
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
        self.live.add(start, start + len);
        Ok(start)
    }

    /// Reserves `len` bytes (rounded up to pages) of addresses in `space`, every page a
    /// [`Page::Hole`]; the first address. `EINVAL` for 0, `ENOMEM` if it is too large,
    /// `space` has no room, or the heap has none for the note of its pages (a byte a page:
    /// the addresses then go back to `space`).
    pub fn reserve(&mut self, space: &mut impl Space, len: u64) -> Result<u64, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        let len = pages(len).ok_or(ENOMEM)?;
        let count = usize::try_from(len / PAGE).map_err(|_| ENOMEM)?;
        let start = space.reserve(len)?;
        // Never `vec![..; count]`: that ends the program when the heap has no room, and
        // `count` is the caller's number (a file `mmap`'s length).
        let mut pages = Vec::new();
        if pages.try_reserve_exact(count).is_err() {
            space.release(start, len);
            return Err(ENOMEM);
        }
        pages.resize(count, Page::Hole);
        self.reserved.insert(start, Reservation { pages });
        Ok(start)
    }

    /// Gives back the reservation that starts at `start`, into which nothing was mapped
    /// (the mapping it was made for failed).
    pub fn unreserve(&mut self, space: &mut impl Space, start: u64) {
        if let Some(r) = self.reserved.remove(&start) {
            space.release(start, r.len());
        }
    }

    /// The reservation that holds the page at `addr`: its first address.
    fn reservation_at(&self, addr: u64) -> Option<u64> {
        self.reserved
            .range(..=addr)
            .next_back()
            .filter(|&(&start, r)| addr < start + r.len())
            .map(|(&start, _)| start)
    }

    /// Whether `start .. end` (whole pages, not empty) lies inside one reservation: the
    /// only place a fixed mapping may go.
    pub fn in_one_reservation(&self, start: u64, end: u64) -> bool {
        start < end
            && self
                .reservation_at(start)
                .is_some_and(|r| end <= r + self.reserved[&r].len())
    }

    /// Notes what the pages `start .. end` hold now. They lie inside one reservation
    /// ([`in_one_reservation`](Self::in_one_reservation)); nothing is noted otherwise.
    pub fn set_pages(&mut self, start: u64, end: u64, page: Page) {
        let Some(r) = self.reservation_at(start) else {
            return;
        };
        let pages = &mut self.reserved.get_mut(&r).expect("found above").pages;
        let (first, last) = (((start - r) / PAGE) as usize, ((end - r) / PAGE) as usize);
        if let Some(run) = pages.get_mut(first..last) {
            run.fill(page);
        }
    }

    /// What the page at `addr` holds, if it is a reservation's.
    pub fn page(&self, addr: u64) -> Option<Page> {
        let r = self.reservation_at(addr)?;
        self.reserved[&r]
            .pages
            .get(((addr - r) / PAGE) as usize)
            .copied()
    }

    /// The reservations and the part of each that lies in `start .. end`: its first address,
    /// and the part's start and end.
    fn reserved_in(&self, start: u64, end: u64) -> Vec<(u64, u64, u64)> {
        let first = self.reservation_at(start);
        first
            .into_iter()
            .chain(
                self.reserved
                    .range(start.saturating_add(1)..end)
                    .map(|(&r, _)| r),
            )
            .map(|r| (r, r.max(start), (r + self.reserved[&r].len()).min(end)))
            .collect()
    }

    /// Unmaps the pages of `addr .. addr + len` (rounded up to pages) that are in use, run by
    /// run in address order, and gives their addresses back: at once for anonymous pages,
    /// and for a reservation's when its last page is unmapped. `EINVAL` for an address that
    /// is not page-aligned or a length of 0 (or one that overflows); `space`'s error if it
    /// refuses a run, which then stays in use with the runs after it (the ones before it are
    /// unmapped).
    pub fn munmap(&mut self, space: &mut impl Space, addr: u64, len: u64) -> Result<(), Errno> {
        if !addr.is_multiple_of(PAGE) || len == 0 {
            return Err(EINVAL);
        }
        let end = pages(len)
            .and_then(|len| addr.checked_add(len))
            .ok_or(EINVAL)?;
        for (start, run_end) in self.live.touching(addr, end) {
            let (low, high) = (start.max(addr), run_end.min(end));
            space.unmap_range(low, high - low)?;
            self.live.remove(low, high);
            self.lowered.remove(low, high);
        }
        for (r, low, high) in self.reserved_in(addr, end) {
            let pages = &mut self.reserved.get_mut(&r).expect("listed above").pages;
            let part = &mut pages[((low - r) / PAGE) as usize..((high - r) / PAGE) as usize];
            if part.iter().any(|p| !matches!(p, Page::Hole | Page::Gone)) {
                space.unmap_held(low, high - low)?;
            }
            part.fill(Page::Gone);
            if pages.iter().all(|&p| p == Page::Gone) {
                let len = pages.len() as u64 * PAGE;
                self.reserved.remove(&r);
                space.release(r, len);
            }
        }
        Ok(())
    }

    /// Notes that the pages `start .. end` lost write for good (the kernel's `vm_protect`
    /// went through): a reservation's private pages are [`Page::Lowered`] from now, and
    /// every page outside the reservations is remembered.
    pub fn lower(&mut self, start: u64, end: u64) {
        let mut at = start;
        for (r, low, high) in self.reserved_in(start, end) {
            if at < low {
                self.lowered.add(at, low);
            }
            let pages = &mut self.reserved.get_mut(&r).expect("listed above").pages;
            for page in &mut pages[((low - r) / PAGE) as usize..((high - r) / PAGE) as usize] {
                if *page == Page::Private {
                    *page = Page::Lowered;
                }
            }
            at = high;
        }
        if at < end {
            self.lowered.add(at, end);
        }
    }

    /// Whether a page of `start .. end` can never be written: one that lost write
    /// ([`lower`](Self::lower)), a file's shared page, or a read-only copy.
    pub fn never_writable(&self, start: u64, end: u64) -> bool {
        self.lowered.touches(start, end)
            || self
                .reserved_in(start, end)
                .into_iter()
                .any(|(r, low, high)| {
                    self.reserved[&r].pages
                        [((low - r) / PAGE) as usize..((high - r) / PAGE) as usize]
                        .iter()
                        .any(|p| matches!(p, Page::Shared | Page::Lowered))
                })
    }

    /// Whether the page holding `addr` is an anonymous mapping's, in use.
    pub fn is_live(&self, addr: u64) -> bool {
        self.live.touches(addr, addr.saturating_add(1))
    }

    /// Whether any page of `start .. end` is an anonymous mapping's, in use.
    pub fn touches(&self, start: u64, end: u64) -> bool {
        self.live.touches(start, end)
    }

    /// The runs of anonymous pages in use, in address order (mappings next to each other
    /// are one run).
    pub fn live_ranges(&self) -> Vec<(u64, u64)> {
        self.live
            .0
            .iter()
            .map(|(&start, &end)| (start, end))
            .collect()
    }

    /// The reservations, in address order: each one's first address and its pages.
    pub fn reservations(&self) -> Vec<(u64, Vec<Page>)> {
        self.reserved
            .iter()
            .map(|(&start, r)| (start, r.pages.clone()))
            .collect()
    }
}
