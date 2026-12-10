//! Anonymous mappings (Review Focus 3, ruling 75-L3; phase 7.7 Task 2): one memory object per
//! `mmap`; a `munmap` unmaps exactly the pages it names that are in use (`vm_unmap`, through
//! [`Space::unmap_range`]) and gives their addresses back, so a later `mmap` may get them
//! again while the rest of the old mapping stays in use.

use sumi_posix::errno::{EINVAL, ENOMEM};
use sumi_posix::mem::{Mappings, PAGE, Space};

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
