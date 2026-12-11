//! Anonymous mappings (Review Focus 3, ruling 75-L3; phase 7.7 Task 2): one memory object per
//! `mmap`; a `munmap` unmaps exactly the pages it names that are in use (`vm_unmap`, through
//! [`Space::unmap_range`]) and gives their addresses back, so a later `mmap` may get them
//! again while the rest of the old mapping stays in use.
//!
//! Reservations (phase 7.7 Task 7): a span of addresses taken for a file mapping, whose
//! pages are unmapped where they are and whose addresses go back only when the last page is
//! gone; and the pages `mprotect` made read-only, which stay so.

use sumi_abi::Handle;
use sumi_posix::errno::{EINVAL, ENOMEM};
use sumi_posix::mem::{Access, Mappings, PAGE, Page, Space};

/// An address allocator like `sumi_rt::vm`: first fit among the ranges given back, else bump.
#[derive(Default)]
struct FakeSpace {
    next: u64,
    free: Vec<(u64, u64)>,
    mapped: Vec<(u64, u64)>,
    /// Every `unmap_range` call that was not refused, in order.
    unmapped: Vec<(u64, u64)>,
    full: bool,
    /// What `unmap_range` answers instead of unmapping (the kernel had no room for the
    /// record a mapping cut in two needs).
    refuse: Option<i32>,
    /// The ranges reserved and not released, and every `release` and `unmap_held` call.
    reserved: Vec<(u64, u64)>,
    released: Vec<(u64, u64)>,
    unmapped_held: Vec<(u64, u64)>,
}

impl FakeSpace {
    fn new() -> FakeSpace {
        FakeSpace {
            next: 0x2000_0000_0000,
            ..FakeSpace::default()
        }
    }
}

impl Space for FakeSpace {
    fn map(&mut self, len: u64) -> Result<u64, i32> {
        if self.full {
            return Err(ENOMEM);
        }
        let at = if let Some(i) = self.free.iter().position(|&(_, l)| l >= len) {
            let (s, l) = self.free.remove(i);
            if l > len {
                self.free.push((s + len, l - len));
            }
            s
        } else {
            self.next += len;
            self.next - len
        };
        self.mapped.push((at, len));
        Ok(at)
    }

    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), i32> {
        if let Some(e) = self.refuse {
            return Err(e);
        }
        self.unmapped.push((start, len));
        self.free.push((start, len));
        Ok(())
    }

    fn reserve(&mut self, len: u64) -> Result<u64, i32> {
        if self.full {
            return Err(ENOMEM);
        }
        self.next += len;
        self.reserved.push((self.next - len, len));
        Ok(self.next - len)
    }

    fn release(&mut self, start: u64, len: u64) {
        let at = self.reserved.iter().position(|&r| r == (start, len));
        self.reserved
            .remove(at.expect("a release of a whole reserved range"));
        self.released.push((start, len));
        self.free.push((start, len));
    }

    fn unmap_held(&mut self, start: u64, len: u64) -> Result<(), i32> {
        if let Some(e) = self.refuse {
            return Err(e);
        }
        self.unmapped_held.push((start, len));
        Ok(())
    }

    fn object(&mut self, _len: u64) -> Result<Handle, i32> {
        unreachable!("the bookkeeping makes no objects")
    }

    fn write_object(&mut self, _object: Handle, _offset: u64, _bytes: &[u8]) -> Result<(), i32> {
        unreachable!("the bookkeeping writes no objects")
    }

    fn read_object(&mut self, _object: Handle, _offset: u64, _buf: &mut [u8]) -> Result<(), i32> {
        unreachable!("the bookkeeping reads no objects")
    }

    fn map_object(
        &mut self,
        _object: Handle,
        _at: u64,
        _offset: u64,
        _len: u64,
        _access: Access,
        _replace: bool,
    ) -> Result<(), i32> {
        unreachable!("the bookkeeping maps no objects")
    }
}

/// Which of the `pages` pages from `a` on are in use.
fn live(m: &Mappings, a: u64, pages: u64) -> Vec<bool> {
    (0..pages).map(|p| m.is_live(a + p * PAGE)).collect()
}

/// Phase 7.7 Task 2: a `munmap` of part of a mapping unmaps those pages and gives their
/// addresses back; the pages around them stay in use, and a later `mmap` may get the freed
/// addresses again.
#[test]
fn partial_munmap_unmaps() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 8 * PAGE).unwrap();
    m.munmap(&mut s, a + 2 * PAGE, 3 * PAGE).unwrap();
    // Exactly the three pages, in one call.
    assert_eq!(s.unmapped, [(a + 2 * PAGE, 3 * PAGE)]);
    assert_eq!(
        live(&m, a, 8),
        [true, true, false, false, false, true, true, true]
    );
    assert_eq!(
        m.live_ranges(),
        vec![(a, a + 2 * PAGE), (a + 5 * PAGE, a + 8 * PAGE)]
    );
    // A later mapping of that size lands on the freed addresses, between the two parts
    // still in use, and all eight pages are in use again.
    let b = m.mmap(&mut s, 3 * PAGE).unwrap();
    assert_eq!(b, a + 2 * PAGE);
    assert_eq!(live(&m, a, 8), [true; 8]);
    assert_eq!(m.live_ranges(), vec![(a, a + 8 * PAGE)]);
    // Freeing the first mapping's old span takes the new mapping's pages with it (as on
    // Linux, `munmap` goes by address): one call for the whole run.
    m.munmap(&mut s, a, 8 * PAGE).unwrap();
    assert_eq!(s.unmapped[1..], [(a, 8 * PAGE)]);
    assert_eq!(live(&m, a, 8), [false; 8]);
    assert!(m.live_ranges().is_empty());
}

#[test]
fn every_page_is_unmapped_once() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 4 * PAGE).unwrap();
    m.munmap(&mut s, a + PAGE, PAGE).unwrap();
    m.munmap(&mut s, a, PAGE).unwrap();
    m.munmap(&mut s, a + 3 * PAGE, PAGE).unwrap();
    m.munmap(&mut s, a + 2 * PAGE, PAGE).unwrap();
    assert_eq!(
        s.unmapped,
        [
            (a + PAGE, PAGE),
            (a, PAGE),
            (a + 3 * PAGE, PAGE),
            (a + 2 * PAGE, PAGE)
        ]
    );
    // Freeing it again is no error, and unmaps nothing more (as on Linux): the addresses may
    // be another mapping's by now, or nobody's.
    m.munmap(&mut s, a, 4 * PAGE).unwrap();
    m.munmap(&mut s, a + PAGE, PAGE).unwrap();
    assert_eq!(s.unmapped.len(), 4);
    assert!(!m.is_live(a));
    // Nor does a range that was never mapped, below, above or far away.
    m.munmap(&mut s, a - 4 * PAGE, 2 * PAGE).unwrap();
    m.munmap(&mut s, a + 4 * PAGE, 16 * PAGE).unwrap();
    m.munmap(&mut s, 0, PAGE).unwrap();
    assert_eq!(s.unmapped.len(), 4);
}

#[test]
fn a_range_over_holes_unmaps_only_what_is_in_use() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 8 * PAGE).unwrap();
    m.munmap(&mut s, a + 2 * PAGE, PAGE).unwrap();
    m.munmap(&mut s, a + 5 * PAGE, PAGE).unwrap();
    s.unmapped.clear();
    // Pages 1 to 6, with holes at 2 and 5: the parts in use, each once, in address order;
    // the holes (which may be someone else's by now) are not named to the system.
    m.munmap(&mut s, a + PAGE, 6 * PAGE).unwrap();
    assert_eq!(
        s.unmapped,
        [
            (a + PAGE, PAGE),
            (a + 3 * PAGE, 2 * PAGE),
            (a + 6 * PAGE, PAGE)
        ]
    );
    assert_eq!(
        m.live_ranges(),
        vec![(a, a + PAGE), (a + 7 * PAGE, a + 8 * PAGE)]
    );
}

#[test]
fn munmap_across_mappings_and_whole() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 2 * PAGE).unwrap();
    let b = m.mmap(&mut s, 2 * PAGE).unwrap();
    assert_eq!(b, a + 2 * PAGE);
    // One call covering the end of one and the start of the next: they lie next to each
    // other, so it is one range to the system (which cuts each mapping's record).
    m.munmap(&mut s, a + PAGE, 2 * PAGE).unwrap();
    assert_eq!(s.unmapped, [(a + PAGE, 2 * PAGE)]);
    assert_eq!(live(&m, a, 4), [true, false, false, true]);
    m.munmap(&mut s, a, 4 * PAGE).unwrap();
    assert_eq!(s.unmapped[1..], [(a, PAGE), (b + PAGE, PAGE)]);
    assert!(m.live_ranges().is_empty());
}

/// The system may refuse an unmap (no room for the record of a mapping cut in two:
/// `ENOMEM`, as Linux answers when a `munmap` would make one mapping too many): the pages
/// stay in use and are not handed out again.
#[test]
fn a_refused_unmap_changes_nothing() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 4 * PAGE).unwrap();
    s.refuse = Some(ENOMEM);
    assert_eq!(m.munmap(&mut s, a + PAGE, 2 * PAGE), Err(ENOMEM));
    assert!(s.unmapped.is_empty());
    assert_eq!(live(&m, a, 4), [true; 4]);
    let b = m.mmap(&mut s, 2 * PAGE).unwrap();
    assert!(b >= a + 4 * PAGE, "{b:#x} inside {a:#x}");
    // Once the system has room again the same call goes through.
    s.refuse = None;
    m.munmap(&mut s, a + PAGE, 2 * PAGE).unwrap();
    assert_eq!(s.unmapped, [(a + PAGE, 2 * PAGE)]);
    assert_eq!(live(&m, a, 4), [true, false, false, true]);
}

#[test]
fn lengths_round_up_and_bad_arguments_are_einval() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    assert_eq!(m.mmap(&mut s, 0), Err(EINVAL));
    let a = m.mmap(&mut s, 1).unwrap();
    assert_eq!(s.mapped, [(a, PAGE)]);
    assert_eq!(m.munmap(&mut s, a + 1, PAGE), Err(EINVAL));
    assert_eq!(m.munmap(&mut s, a, 0), Err(EINVAL));
    assert_eq!(m.munmap(&mut s, a, u64::MAX), Err(EINVAL));
    assert_eq!(m.munmap(&mut s, u64::MAX - PAGE + 1, 2 * PAGE), Err(EINVAL));
    assert!(s.unmapped.is_empty());
    // A length of one byte frees its whole page.
    m.munmap(&mut s, a, 1).unwrap();
    assert_eq!(s.unmapped, [(a, PAGE)]);
    // Too large to round up.
    assert_eq!(m.mmap(&mut s, u64::MAX), Err(ENOMEM));
    s.full = true;
    assert_eq!(m.mmap(&mut s, PAGE), Err(ENOMEM));
}

/// Phase 7.7 Task 7: a reservation is one span; a range lies "inside one reservation" only
/// if every page of it is that reservation's, which is where a fixed mapping may go.
#[test]
fn a_range_is_inside_one_reservation_or_not() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let anon = m.mmap(&mut s, 2 * PAGE).unwrap();
    let a = m.reserve(&mut s, 3 * PAGE + 1).unwrap();
    let b = m.reserve(&mut s, 2 * PAGE).unwrap();
    // Rounded up to pages, and next to each other here.
    assert_eq!((a, b), (anon + 2 * PAGE, a + 4 * PAGE));
    assert_eq!(
        m.reservations(),
        [(a, vec![Page::Hole; 4]), (b, vec![Page::Hole; 2])]
    );
    for (start, end, inside) in [
        (a, a + 4 * PAGE, true),
        (a + PAGE, a + 2 * PAGE, true),
        (a + 3 * PAGE, a + 4 * PAGE, true),
        (b, b + 2 * PAGE, true),
        // Across the two, though the addresses are all reserved.
        (a + 3 * PAGE, b + PAGE, false),
        (a, b + 2 * PAGE, false),
        // Past an end, before a start, the anonymous mapping, nothing at all, empty.
        (b + PAGE, b + 3 * PAGE, false),
        (anon + PAGE, a + PAGE, false),
        (anon, anon + PAGE, false),
        (b + 2 * PAGE, b + 3 * PAGE, false),
        (0, PAGE, false),
        (a + PAGE, a + PAGE, false),
    ] {
        assert_eq!(
            m.in_one_reservation(start, end),
            inside,
            "{start:#x}..{end:#x}"
        );
    }
    assert_eq!(m.reserve(&mut s, 0), Err(EINVAL));
    assert_eq!(m.reserve(&mut s, u64::MAX), Err(ENOMEM));
    s.full = true;
    assert_eq!(m.reserve(&mut s, PAGE), Err(ENOMEM));
    // A reservation nothing was mapped into goes back whole.
    m.unreserve(&mut s, b);
    assert_eq!(s.released, [(b, 2 * PAGE)]);
    assert!(!m.in_one_reservation(b, b + PAGE));
}

/// A `munmap` of a reservation's pages unmaps the part that holds pages, in place: the
/// addresses stay the reservation's (a fixed mapping may still go there, and no other
/// mapping can) until its last page is unmapped; then the whole span goes back.
#[test]
fn a_reservation_goes_back_when_its_last_page_is_unmapped() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.reserve(&mut s, 5 * PAGE).unwrap();
    m.set_pages(a, a + 2 * PAGE, Page::Shared);
    m.set_pages(a + 2 * PAGE, a + 3 * PAGE, Page::Private);
    assert_eq!(m.page(a + PAGE), Some(Page::Shared));
    assert_eq!(m.page(a + 4 * PAGE), Some(Page::Hole));
    assert_eq!(m.page(a + 5 * PAGE), None);
    // One page out of the middle: unmapped where it is, nothing released.
    m.munmap(&mut s, a + PAGE, PAGE).unwrap();
    assert_eq!(s.unmapped_held, [(a + PAGE, PAGE)]);
    assert!(s.released.is_empty() && s.unmapped.is_empty());
    assert_eq!(m.page(a + PAGE), Some(Page::Gone));
    assert!(m.in_one_reservation(a, a + 5 * PAGE));
    // The address allocator still does not hand the page out.
    let other = m.mmap(&mut s, PAGE).unwrap();
    assert_eq!(other, a + 5 * PAGE);
    // Pages that hold nothing: nothing to unmap, and still nothing released.
    m.munmap(&mut s, a + 3 * PAGE, 2 * PAGE).unwrap();
    assert_eq!(s.unmapped_held.len(), 1);
    assert!(s.released.is_empty());
    // A refused unmap (no room for a record) changes nothing.
    s.refuse = Some(ENOMEM);
    assert_eq!(m.munmap(&mut s, a, PAGE), Err(ENOMEM));
    assert_eq!(m.page(a), Some(Page::Shared));
    s.refuse = None;
    // The rest, with a range that reaches past both ends (and over the anonymous page
    // after it, which goes at once): one call for the reservation's part, then its
    // addresses go back.
    m.munmap(&mut s, a - PAGE, 8 * PAGE).unwrap();
    assert_eq!(s.unmapped_held[1..], [(a, 5 * PAGE)]);
    assert_eq!(s.released, [(a, 5 * PAGE)]);
    assert_eq!(s.unmapped, [(other, PAGE)]);
    assert!(m.reservations().is_empty());
    assert!(!m.in_one_reservation(a, a + PAGE));
    // Again: no error and no call.
    m.munmap(&mut s, a, 5 * PAGE).unwrap();
    assert_eq!((s.unmapped_held.len(), s.released.len()), (2, 1));
}

/// The 7.7 fix wave (Task 7's review, m3): the bookkeeping keeps a byte a page, so a
/// reservation of a length the address allocator still takes can be more than the heap can
/// note. It answers `ENOMEM` (as its documentation and P9 say), gives the addresses back
/// and keeps nothing; it used to end the program in the allocator ("memory allocation of
/// .. bytes failed"), from a C program's file `mmap` with a huge length.
#[test]
fn a_reservation_too_large_to_note_is_enomem() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    // 2^48 pages: a note of 256 TiB, more than any heap gives.
    let len = PAGE << 48;
    assert_eq!(m.reserve(&mut s, len), Err(ENOMEM));
    assert!(m.reservations().is_empty());
    assert!(s.reserved.is_empty(), "{:?}", s.reserved);
    assert_eq!(s.released.len(), 1);
    assert_eq!(s.released[0].1, len);
    // And the bookkeeping still works.
    let a = m.reserve(&mut s, 2 * PAGE).unwrap();
    assert!(m.in_one_reservation(a, a + 2 * PAGE));
}

/// Pages that lost write are remembered, in a reservation or not, and joined; an anonymous
/// page's mark goes with the page, and a reservation's with a new mapping of the page.
#[test]
fn lowered_pages_are_never_writable() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let anon = m.mmap(&mut s, 4 * PAGE).unwrap();
    let a = m.reserve(&mut s, 4 * PAGE).unwrap();
    m.set_pages(a, a + PAGE, Page::Shared);
    m.set_pages(a + PAGE, a + 3 * PAGE, Page::Private);
    let far = 0x40_0000u64;
    // A file's shared pages are never writable, lowered or not; private ones are.
    assert!(m.never_writable(a, a + PAGE));
    assert!(m.never_writable(a - PAGE, a + 2 * PAGE));
    assert!(!m.never_writable(a + PAGE, a + 4 * PAGE));
    assert!(!m.never_writable(anon, anon + 4 * PAGE));
    assert!(!m.never_writable(far, far + PAGE));
    // Lowered: two anonymous pages, one private page of the reservation, and memory this
    // module never mapped (the program's own).
    m.lower(anon + PAGE, anon + 3 * PAGE);
    m.lower(a + PAGE, a + 2 * PAGE);
    m.lower(far, far + 2 * PAGE);
    m.lower(far + 2 * PAGE, far + 3 * PAGE);
    assert_eq!(m.page(a + PAGE), Some(Page::Lowered));
    assert_eq!(m.page(a + 2 * PAGE), Some(Page::Private));
    for (start, end, never) in [
        (anon, anon + PAGE, false),
        (anon, anon + 2 * PAGE, true),
        (anon + 2 * PAGE, anon + 3 * PAGE, true),
        (anon + 3 * PAGE, anon + 4 * PAGE, false),
        (a + PAGE, a + 2 * PAGE, true),
        (a + 2 * PAGE, a + 4 * PAGE, false),
        (far - PAGE, far, false),
        (far + 2 * PAGE, far + 3 * PAGE, true),
        (far + 3 * PAGE, far + 4 * PAGE, false),
    ] {
        assert_eq!(m.never_writable(start, end), never, "{start:#x}..{end:#x}");
    }
    // One range over an anonymous run and a reservation: each part is noted its own way.
    m.lower(anon + 3 * PAGE, a + 3 * PAGE);
    assert!(m.never_writable(anon + 3 * PAGE, anon + 4 * PAGE));
    assert_eq!(m.page(a + 2 * PAGE), Some(Page::Lowered));
    assert_eq!(m.page(a), Some(Page::Shared));
    assert_eq!(m.page(a + 3 * PAGE), Some(Page::Hole));
    // An unmapped anonymous page is forgotten: the address may be a new mapping's.
    m.munmap(&mut s, anon + PAGE, PAGE).unwrap();
    assert!(!m.never_writable(anon + PAGE, anon + 2 * PAGE));
    assert!(m.never_writable(anon + 2 * PAGE, anon + 3 * PAGE));
    let again = m.mmap(&mut s, PAGE).unwrap();
    assert_eq!(again, anon + PAGE);
    assert!(!m.never_writable(again, again + PAGE));
    // A page of a reservation mapped anew is what the new mapping says.
    m.set_pages(a + PAGE, a + 2 * PAGE, Page::Private);
    assert!(!m.never_writable(a + PAGE, a + 2 * PAGE));
}
