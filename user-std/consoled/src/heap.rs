//! `consoled`'s heap, counted (the final fix wave): [`Counting`] is the program's global
//! allocator, `std`'s own with a count of the bytes live, so the console can hold its terminal
//! to its budget by measurement ([`crate::history::Bounded`]) rather than by an estimate of
//! what a cell takes. The host tests install it too, and read [`live`] and [`peak`].
//!
//! Each allocation counts what it takes from Sumi's heap ([`cost`]: `dlmalloc`'s chunk, the
//! size and an 8-byte header rounded up to 16, at least 32), not only the bytes asked for: a
//! terminal of small allocations (a cell's marks are 56 and 16 bytes) takes a third more than
//! it asks, and a count of the bytes asked let a console's heap pass its cap.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `std`'s allocator, counting the bytes live and the most there have been.
pub struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The bytes allocated and not yet freed, through [`Counting`] (0 where it is not the global
/// allocator).
pub fn live() -> usize {
    // Relaxed: a count, read by the thread that allocates (one thread works in `consoled`);
    // it orders nothing else.
    LIVE.load(Ordering::Relaxed)
}

/// The most bytes live since the last [`reset_peak`].
pub fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// Starts a new peak at what is live now, and returns that.
pub fn reset_peak() -> usize {
    let now = live();
    PEAK.store(now, Ordering::Relaxed);
    now
}

/// What an allocation of `size` bytes takes from the heap: `dlmalloc`'s chunk for it (an 8-byte
/// header, 16-byte granules, 32 bytes at least).
pub fn cost(size: usize) -> usize {
    size.saturating_add(8).max(32).next_multiple_of(16)
}

fn grew(bytes: usize) {
    let now = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

fn shrank(bytes: usize) {
    LIVE.fetch_sub(bytes, Ordering::Relaxed);
}

// SAFETY: every call forwards to `System` with the caller's arguments, unchanged; the counts
// are only arithmetic on the sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's layout, as `GlobalAlloc::alloc` requires.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            grew(cost(layout.size()));
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as for `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            grew(cost(layout.size()));
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from this allocator with `layout`.
        unsafe { System.dealloc(ptr, layout) };
        shrank(cost(layout.size()));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `GlobalAlloc::realloc`'s contract, passed on.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            let (old, new) = (cost(layout.size()), cost(new_size));
            if new >= old {
                grew(new - old);
            } else {
                shrank(old - new);
            }
        }
        p
    }
}
