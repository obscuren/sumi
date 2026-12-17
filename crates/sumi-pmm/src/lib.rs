//! Bitmap physical frame allocator. Pure logic: the caller supplies the bitmap storage.
#![no_std]

pub const FRAME_SIZE: u64 = 4096;

/// A span of physical memory that is free to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub len: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeError {
    NotAligned,
    NotManaged,
    NotAllocated,
}

/// Whole, aligned frames inside `r` as a half-open frame-number range; frame 0 is excluded.
fn frame_range(r: &Region) -> Option<(u64, u64)> {
    let end = r.start.saturating_add(r.len);
    let first = r.start.div_ceil(FRAME_SIZE).max(1);
    let last = end / FRAME_SIZE;
    (first < last).then_some((first, last))
}

/// Overall `[lowest, highest)` frame numbers covered by the regions, or `None` if no frames.
fn span(regions: &[Region]) -> Option<(u64, u64)> {
    regions
        .iter()
        .filter_map(frame_range)
        .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
}

/// Words per bit-plane (one bit per frame in the span).
fn plane_words(regions: &[Region]) -> usize {
    span(regions).map_or(0, |(lo, hi)| (hi - lo).div_ceil(64) as usize)
}

/// Number of `u64` words the storage for `regions` needs: a "used" plane followed by a
/// "managed" plane (frames that lie inside a usable region), so holes can never be freed.
pub fn bitmap_words_needed(regions: &[Region]) -> usize {
    2 * plane_words(regions)
}

/// Tracks free frames in `[lowest, highest)`. Used plane: bit set = frame used (holes are
/// permanently used). Managed plane: bit set = frame belongs to a usable region.
pub struct FrameAllocator<'a> {
    bitmap: &'a mut [u64],
    /// Words per plane; the managed plane starts at this offset.
    plane: usize,
    base: u64,
    frames: u64,
    free: usize,
    hint: u64,
}

impl<'a> FrameAllocator<'a> {
    /// Regions may be unsorted and overlapping; the union is free. Only whole aligned frames
    /// are free, never frame 0. Panics if `bitmap` is smaller than `bitmap_words_needed`.
    pub fn new(regions: &[Region], bitmap: &'a mut [u64]) -> Self {
        let (base, frames) = span(regions).map_or((0, 0), |(lo, hi)| (lo, hi - lo));
        assert!(
            bitmap.len() >= bitmap_words_needed(regions),
            "pmm bitmap too small"
        );
        let plane = plane_words(regions);
        bitmap[..plane].fill(u64::MAX);
        bitmap[plane..2 * plane].fill(0);
        let mut a = Self {
            bitmap,
            plane,
            base,
            frames,
            free: 0,
            hint: 0,
        };
        for (first, last) in regions.iter().filter_map(frame_range) {
            for f in first..last {
                let i = f - base;
                let (w, b) = ((i / 64) as usize, i % 64);
                a.bitmap[plane + w] |= 1 << b;
                if a.bitmap[w] & (1 << b) != 0 {
                    a.bitmap[w] &= !(1 << b);
                    a.free += 1;
                }
            }
        }
        a
    }

    /// Marks every frame overlapping `[start, start + len)` as used.
    pub fn reserve(&mut self, start: u64, len: u64) {
        if len == 0 {
            return;
        }
        let first = start / FRAME_SIZE;
        let last = start.saturating_add(len).div_ceil(FRAME_SIZE);
        let first = first.max(self.base);
        let last = last.min(self.base + self.frames);
        for f in first..last.max(first) {
            let i = f - self.base;
            let (w, b) = ((i / 64) as usize, i % 64);
            if self.bitmap[w] & (1 << b) == 0 {
                self.bitmap[w] |= 1 << b;
                self.free -= 1;
            }
        }
    }

    /// Allocates one frame (next-fit by word: the scan starts at the word holding the hint),
    /// returning its physical address. Scans 64 frames per step; the padding bits past the last
    /// frame are set (used) by `new`, so they are never handed out.
    pub fn alloc(&mut self) -> Option<u64> {
        if self.free == 0 {
            return None;
        }
        let start = (self.hint / 64) as usize;
        for step in 0..self.plane {
            let w = (start + step) % self.plane;
            if let Some(addr) = self.take_word(w, 0) {
                return Some(addr);
            }
        }
        None
    }

    /// Take the lowest free frame starting at or above a physical byte address.
    /// Like alloc, advance the next-fit hint on success. Never wrap to lower frames.
    pub fn alloc_at_or_above(&mut self, addr: u64) -> Option<u64> {
        let first = addr.div_ceil(FRAME_SIZE).saturating_sub(self.base);
        if first >= self.frames {
            return None;
        }
        let start = (first / 64) as usize;
        self.take_word(start, first % 64)
            .or_else(|| (start + 1..self.plane).find_map(|w| self.take_word(w, 0)))
    }

    fn take_word(&mut self, w: usize, skip: u64) -> Option<u64> {
        let free_bits = !self.bitmap[w] & (u64::MAX << skip);
        if free_bits == 0 {
            return None;
        }
        let b = u64::from(free_bits.trailing_zeros());
        let i = w as u64 * 64 + b;
        debug_assert!(i < self.frames, "pmm: padding bit {i} was free");
        self.bitmap[w] |= 1 << b;
        self.free -= 1;
        self.hint = i + 1;
        Some((self.base + i) * FRAME_SIZE)
    }

    /// Does any managed frame, including a reservation, overlap this byte range?
    pub fn manages_any(&self, start: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let first = (start / FRAME_SIZE).max(self.base);
        let last = start
            .saturating_add(len)
            .div_ceil(FRAME_SIZE)
            .min(self.base + self.frames);
        (first..last).any(|f| {
            let i = f - self.base;
            self.bitmap[self.plane + (i / 64) as usize] & (1 << (i % 64)) != 0
        })
    }

    pub fn free(&mut self, addr: u64) -> Result<(), FreeError> {
        if !addr.is_multiple_of(FRAME_SIZE) {
            return Err(FreeError::NotAligned);
        }
        let f = addr / FRAME_SIZE;
        if f < self.base || f >= self.base + self.frames {
            return Err(FreeError::NotManaged);
        }
        let i = f - self.base;
        let (w, b) = ((i / 64) as usize, i % 64);
        if self.bitmap[self.plane + w] & (1 << b) == 0 {
            return Err(FreeError::NotManaged);
        }
        if self.bitmap[w] & (1 << b) == 0 {
            return Err(FreeError::NotAllocated);
        }
        self.bitmap[w] &= !(1 << b);
        self.free += 1;
        self.hint = self.hint.min(i);
        Ok(())
    }

    pub fn free_frames(&self) -> usize {
        self.free
    }

    /// Whether the frame at `addr` (any address inside it) is one this allocator manages and
    /// has handed out (or reserved), and not freed since. False for frames it does not manage,
    /// holes between regions included.
    pub fn is_allocated(&self, addr: u64) -> bool {
        let f = addr / FRAME_SIZE;
        if f < self.base || f >= self.base + self.frames {
            return false;
        }
        let i = f - self.base;
        let (w, b) = ((i / 64) as usize, i % 64);
        self.bitmap[self.plane + w] & (1 << b) != 0 && self.bitmap[w] & (1 << b) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn make(regions: &[Region]) -> (Vec<u64>, usize) {
        (std::vec![0u64; bitmap_words_needed(regions)], 0)
    }

    fn r(start: u64, len: u64) -> Region {
        Region { start, len }
    }

    fn drain(a: &mut FrameAllocator) -> Vec<u64> {
        let mut v = Vec::new();
        while let Some(f) = a.alloc() {
            v.push(f);
        }
        v.sort();
        v
    }

    #[test]
    fn high_probe_seeds_next_fit_across_a_large_reserved_gap() {
        let boundary = 1u64 << 32;
        let high = boundary + 1024 * FRAME_SIZE;
        let regions = [r(FRAME_SIZE, FRAME_SIZE), r(high, FRAME_SIZE)];
        let (mut storage, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut storage);
        assert_eq!(a.alloc_at_or_above(boundary), Some(high));
        a.free(high).unwrap();
        assert_eq!(a.alloc(), Some(high));
        assert_eq!(a.alloc(), Some(FRAME_SIZE));
        assert_eq!(a.alloc(), None);
    }

    #[test]
    fn high_frames_skip_holes_reservations_and_low_bits_in_the_same_word() {
        let boundary = 1u64 << 32;
        let regions = [
            r(boundary - 3 * FRAME_SIZE, 2 * FRAME_SIZE),
            r(boundary + FRAME_SIZE, 3 * FRAME_SIZE),
        ];
        let (mut storage, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut storage);
        assert!(!a.manages_any(boundary - FRAME_SIZE, 2 * FRAME_SIZE));
        assert!(a.manages_any(boundary, FRAME_SIZE + 1));
        assert!(!a.manages_any(boundary + FRAME_SIZE, 0));
        assert_eq!(a.free(boundary), Err(FreeError::NotManaged));
        let kept = boundary + FRAME_SIZE;
        a.reserve(kept, 1);
        let before = a.free_frames();
        let high = a.alloc_at_or_above(boundary).unwrap();
        assert_eq!(high, kept + FRAME_SIZE);
        assert_eq!(a.free_frames(), before - 1);
        assert_eq!(a.alloc_at_or_above(high + 1), Some(high + FRAME_SIZE));
        assert_eq!(a.alloc_at_or_above(boundary), None);
        assert_eq!(a.alloc_at_or_above(u64::MAX), None);
        assert_eq!(a.alloc(), Some(boundary - 3 * FRAME_SIZE));
        a.free(high).unwrap();
        assert_eq!(a.alloc_at_or_above(boundary), Some(high));
        assert!(a.is_allocated(kept));
    }

    #[test]
    fn trims_unaligned_regions() {
        let regions = [r(0x1001, 0x5fff - 0x1001)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(a.free_frames(), 3);
        assert_eq!(drain(&mut a), [0x2000, 0x3000, 0x4000]);
    }

    #[test]
    fn never_returns_frame_zero() {
        let regions = [r(0, 0x4000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(drain(&mut a), [0x1000, 0x2000, 0x3000]);
    }

    #[test]
    fn ignores_tiny_regions() {
        let regions = [r(0x1000, 4095), r(0x8800, 100)];
        let (mut bm, _) = make(&regions);
        let a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(a.free_frames(), 0);
    }

    #[test]
    fn no_double_allocation() {
        let regions = [r(0x10000, 0x20000), r(0x100000, 0x8000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        let n = a.free_frames();
        assert_eq!(n, 32 + 8);
        let all = drain(&mut a);
        assert_eq!(all.len(), n);
        assert!(all.windows(2).all(|w| w[0] != w[1]));
        assert_eq!(a.alloc(), None);
        assert_eq!(a.free_frames(), 0);
    }

    #[test]
    fn free_then_reuse() {
        let regions = [r(0x1000, 0x3000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        let all = drain(&mut a);
        assert_eq!(a.free(all[1]), Ok(()));
        assert_eq!(a.free_frames(), 1);
        assert_eq!(a.alloc(), Some(all[1]));
    }

    #[test]
    fn is_allocated_follows_alloc_and_free() {
        // Two regions with a hole between them.
        let regions = [r(0x1000, 0x2000), r(0x5000, 0x1000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        for addr in [0x1000, 0x2000, 0x5000] {
            assert!(!a.is_allocated(addr), "{addr:#x} starts free");
        }
        let f = a.alloc().unwrap();
        assert!(a.is_allocated(f));
        assert!(a.is_allocated(f + 0x123), "any address inside the frame");
        a.free(f).unwrap();
        assert!(!a.is_allocated(f));
        a.reserve(0x5000, 0x1000);
        assert!(a.is_allocated(0x5000), "reserved counts as handed out");
        // Frames it does not manage: frame 0, the hole, past the end, far away.
        for addr in [0, 0x3000, 0x4000, 0x6000, u64::MAX] {
            assert!(!a.is_allocated(addr), "{addr:#x} is not managed");
        }
    }

    #[test]
    fn double_free_is_error() {
        let regions = [r(0x1000, 0x3000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        let f = a.alloc().unwrap();
        assert_eq!(a.free(f), Ok(()));
        assert_eq!(a.free(f), Err(FreeError::NotAllocated));
    }

    #[test]
    fn free_foreign_is_error() {
        let regions = [r(0x10000, 0x3000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(a.free(0x1000), Err(FreeError::NotManaged));
        assert_eq!(a.free(0x90000), Err(FreeError::NotManaged));
        assert_eq!(a.free(0x10800), Err(FreeError::NotAligned));
    }

    #[test]
    fn free_hole_is_error() {
        let regions = [r(0x1000, 0x2000), r(0x8000, 0x2000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(a.free(0x4000), Err(FreeError::NotManaged));
        a.reserve(0x4000, 0x1000); // reserve never frees a hole either
        assert_eq!(a.free_frames(), 4);
        let all = drain(&mut a);
        assert_eq!(all, [0x1000, 0x2000, 0x8000, 0x9000]);
        assert!(all.iter().all(|f| !(0x3000..0x8000).contains(f)));
    }

    #[test]
    fn reserve_removes_frames() {
        let regions = [r(0x10000, 0x8000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        a.reserve(0x11800, 0x1000); // overlaps frames 0x11000 and 0x12000
        a.reserve(0x11000, 0x1000); // already used: no double count
        assert_eq!(a.free_frames(), 6);
        let all = drain(&mut a);
        assert!(!all.contains(&0x11000) && !all.contains(&0x12000));
    }

    /// Storage for 128 frames (indices 0..128, frame `i` at `0x1000 + i * FRAME_SIZE`): exactly
    /// two bitmap words.
    fn only_free() -> (Vec<u64>, [Region; 1]) {
        let regions = [r(0x1000, 128 * FRAME_SIZE)];
        let (bm, _) = make(&regions);
        (bm, regions)
    }

    fn reserve_all_but(a: &mut FrameAllocator, free: &[u64]) {
        for i in 0..128 {
            if !free.contains(&i) {
                a.reserve(0x1000 + i * FRAME_SIZE, FRAME_SIZE);
            }
        }
    }

    #[test]
    fn alloc_across_the_word_boundary() {
        let free = [63, 64, 127];
        let (mut bm, regions) = only_free();
        let mut a = FrameAllocator::new(&regions, &mut bm);
        reserve_all_but(&mut a, &free);
        assert_eq!(a.free_frames(), 3);
        let frame = |i: u64| 0x1000 + i * FRAME_SIZE;
        assert_eq!(a.alloc(), Some(frame(63)));
        assert_eq!(a.alloc(), Some(frame(64)));
        assert_eq!(a.alloc(), Some(frame(127)));
        assert_eq!(a.alloc(), None);
        // Freed frames behind the next-fit hint are found again, in either word.
        assert_eq!(a.free(frame(64)), Ok(()));
        assert_eq!(a.free(frame(63)), Ok(()));
        assert_eq!(a.alloc(), Some(frame(63)));
        assert_eq!(a.alloc(), Some(frame(64)));
        assert_eq!(a.free(frame(127)), Ok(()));
        assert_eq!(a.alloc(), Some(frame(127)));
        assert_eq!(a.alloc(), None);
    }

    #[test]
    fn alloc_wraps_past_the_last_frame() {
        // The hint ends past the last frame (index 127); the next scan wraps to the start.
        let free = [0, 127];
        let (mut bm, regions) = only_free();
        let mut a = FrameAllocator::new(&regions, &mut bm);
        reserve_all_but(&mut a, &free);
        let frame = |i: u64| 0x1000 + i * FRAME_SIZE;
        assert_eq!(a.alloc(), Some(frame(0)));
        assert_eq!(a.alloc(), Some(frame(127)));
        assert_eq!(a.free(frame(0)), Ok(()));
        assert_eq!(a.alloc(), Some(frame(0)));
        assert_eq!(a.alloc(), None);
    }

    #[test]
    fn partial_last_word_is_never_handed_out() {
        // 65 frames: the second word has one real frame and 63 padding bits.
        let regions = [r(0x1000, 65 * FRAME_SIZE)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        assert_eq!(a.free_frames(), 65);
        let all = drain(&mut a);
        assert_eq!(all.len(), 65);
        assert_eq!(all.last(), Some(&(65 * FRAME_SIZE)));
    }

    #[test]
    fn unsorted_and_overlapping_regions() {
        let regions = [r(0x8000, 0x4000), r(0x1000, 0x2000), r(0x9000, 0x5000)];
        let (mut bm, _) = make(&regions);
        let mut a = FrameAllocator::new(&regions, &mut bm);
        // 0x1000,0x2000 + union 0x8000..0xe000 (6 frames); hole 0x3000..0x8000 stays used.
        assert_eq!(a.free_frames(), 8);
        assert_eq!(
            drain(&mut a),
            [
                0x1000, 0x2000, 0x8000, 0x9000, 0xa000, 0xb000, 0xc000, 0xd000
            ]
        );
    }
}
