//! A header count read from a file never sizes an allocation by itself (phase 7.8 Task 8's
//! review, m2): `elfcheck` runs `layout::headers` on Sumi over a user's file, so a 64-byte file
//! that claims 65 535 program headers must cost nothing like 65 535 × 40 bytes before its first
//! header turns out to be missing. This binary's allocator records the largest allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The system allocator, noting the largest size asked of it.
struct Largest;

/// The largest allocation since it was last set to 0. `Relaxed`: one test thread reads what it
/// itself caused; any other thread's allocation only raises the number.
static LARGEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to `System` with the caller's own arguments; only a counter is added.
unsafe impl GlobalAlloc for Largest {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract for `alloc`, passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with `layout` (every allocation here does).
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LARGEST.fetch_max(new_size, Ordering::Relaxed);
        // SAFETY: the caller's contract for `realloc`, passed on.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Largest = Largest;

#[test]
fn a_header_count_sizes_no_allocation() {
    // A 64-bit little-endian x86_64 header and nothing else, claiming 65 535 headers of 56
    // bytes right after it.
    let mut elf = vec![0u8; 64];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[16..18].copy_from_slice(&3u16.to_le_bytes());
    elf[18..20].copy_from_slice(&62u16.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
    LARGEST.store(0, Ordering::Relaxed);
    let got = sumi_elf::layout::headers(&elf);
    let largest = LARGEST.load(Ordering::Relaxed);
    assert_eq!(got.err().as_deref(), Some("is cut short"));
    assert!(
        largest < 64 * 1024,
        "a 64-byte file made an allocation of {largest} bytes"
    );
}
