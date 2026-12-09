//! Anonymous mappings (Review Focus 3, ruling 75-L3): one memory object per `mmap`; a `munmap`
//! of part of one only marks its pages free, the object is unmapped (and its range given back)
//! once its last page is, and a range part of which is still live is never handed out again.

use sumi_posix::errno::{EINVAL, ENOMEM};
use sumi_posix::mem::{Mappings, PAGE, Space};

/// An address allocator like `sumi_rt::vm`: first fit among the ranges given back, else bump.
#[derive(Default)]
struct FakeSpace {
    next: u64,
    free: Vec<(u64, u64)>,
    mapped: Vec<(u64, u64)>,
    unmapped: Vec<(u64, u64)>,
    full: bool,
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

    fn unmap(&mut self, start: u64, len: u64) {
        self.mapped.retain(|&m| m != (start, len));
        self.unmapped.push((start, len));
        self.free.push((start, len));
    }
}

#[test]
fn munmap_middle_keeps_the_rest() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 8 * PAGE).unwrap();
    m.munmap(&mut s, a + 2 * PAGE, 3 * PAGE).unwrap();
    // Nothing unmapped: the object holds pages 0–1 and 5–7, still in use.
    assert!(s.unmapped.is_empty());
    for page in 0..8 {
        assert_eq!(
            m.is_live(a + page * PAGE),
            !(2..5).contains(&page),
            "{page}"
        );
    }
    assert_eq!(
        m.live_ranges(a),
        vec![(a, a + 2 * PAGE), (a + 5 * PAGE, a + 8 * PAGE)]
    );
}

#[test]
fn munmap_last_part_unmaps_once() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 4 * PAGE).unwrap();
    m.munmap(&mut s, a + PAGE, PAGE).unwrap();
    m.munmap(&mut s, a, PAGE).unwrap();
    m.munmap(&mut s, a + 3 * PAGE, PAGE).unwrap();
    assert!(s.unmapped.is_empty());
    // The last live page goes: the whole object is unmapped, once.
    m.munmap(&mut s, a + 2 * PAGE, PAGE).unwrap();
    assert_eq!(s.unmapped, [(a, 4 * PAGE)]);
    // Freeing it again is no error, and unmaps nothing more (as on Linux).
    m.munmap(&mut s, a, 4 * PAGE).unwrap();
    assert_eq!(s.unmapped.len(), 1);
    assert!(!m.is_live(a));
}

#[test]
fn range_not_reused_while_partly_live() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 4 * PAGE).unwrap();
    m.munmap(&mut s, a, 2 * PAGE).unwrap();
    // A new mapping of the freed size does not land on the old one's pages.
    let b = m.mmap(&mut s, 2 * PAGE).unwrap();
    assert!(
        b + 2 * PAGE <= a || b >= a + 4 * PAGE,
        "{b:#x} inside {a:#x}"
    );
    assert!(m.is_live(a + 2 * PAGE));
    // Once all of it is free, its range can be handed out again.
    m.munmap(&mut s, a + 2 * PAGE, 2 * PAGE).unwrap();
    let c = m.mmap(&mut s, 4 * PAGE).unwrap();
    assert_eq!(c, a);
}

#[test]
fn munmap_across_mappings_and_whole() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    let a = m.mmap(&mut s, 2 * PAGE).unwrap();
    let b = m.mmap(&mut s, 2 * PAGE).unwrap();
    assert_eq!(b, a + 2 * PAGE);
    // One call covering the end of one and the start of the next.
    m.munmap(&mut s, a + PAGE, 2 * PAGE).unwrap();
    assert!(s.unmapped.is_empty());
    m.munmap(&mut s, a, 4 * PAGE).unwrap();
    assert_eq!(s.unmapped, [(a, 2 * PAGE), (b, 2 * PAGE)]);
}

#[test]
fn lengths_round_up_and_bad_arguments_are_einval() {
    let (mut m, mut s) = (Mappings::new(), FakeSpace::new());
    assert_eq!(m.mmap(&mut s, 0), Err(EINVAL));
    let a = m.mmap(&mut s, 1).unwrap();
    assert_eq!(s.mapped, [(a, PAGE)]);
    assert_eq!(m.munmap(&mut s, a + 1, PAGE), Err(EINVAL));
    assert_eq!(m.munmap(&mut s, a, 0), Err(EINVAL));
    // A length of one byte frees its whole page.
    m.munmap(&mut s, a, 1).unwrap();
    assert_eq!(s.unmapped, [(a, PAGE)]);
    // Too large to round up.
    assert_eq!(m.mmap(&mut s, u64::MAX), Err(ENOMEM));
    s.full = true;
    assert_eq!(m.mmap(&mut s, PAGE), Err(ENOMEM));
}
