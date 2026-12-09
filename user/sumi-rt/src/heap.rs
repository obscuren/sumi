//! The heap (spec §10.1): the program's `#[global_allocator]`, a `linked_list_allocator` free
//! list behind [`sync::Mutex`](crate::sync::Mutex).
//!
//! The heap starts empty at a random address in its zone (`sumi_abi::layout::random_start`
//! of [`HEAP_BASE`], picked from 8 random bytes when it first grows: invariant M9) and grows
//! upwards, contiguously: when no free block
//! fits a request, it maps a new memory object of `max(HEAP_CHUNK, round_up(size, 4096) +
//! align)` bytes (rounded up to a page) at its end and adds it to the free list. It never
//! shrinks: freed memory is reused, not returned. A program that never allocates maps nothing.
//!
//! When the memory object cannot be made or mapped (the job's limit, or the region is full)
//! the program logs `out of memory` through the panic log handle (`debug_log`, once taken)
//! and exits with 101, which its supervisor sees as a crash. That includes fallible
//! allocations such as `try_reserve`: no allocation returns null.
//!
//! Growing calls only `vmo_create`, `vmo_map` and `handle_close`, never [`vm`](crate::vm), and
//! the heap lock is the innermost lock of `sumi-rt` (pre-flight ruling F31): `vm` may allocate
//! under its own lock, so the order is `vm` → heap, never the reverse.
//!
//! A program on `std` has `std`'s heap instead: `dlmalloc` growing over the same zone,
//! `HEAP_BASE .. HEAP_END` (`third_party/rust-std-sumi/SUMI.md`). A process has one heap, so a
//! program never has both: built with this crate's feature `std`, this module is left out
//! (`std-rules`' `one_heap` checks that a `std` program linking this crate allocates from one
//! heap only).

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{self, NonNull};

use linked_list_allocator::Heap;

use sumi_abi::layout::random_start;

use crate::sync::Mutex;
use crate::{MAP_WRITE, handle_close, out_of_memory, random_u64, vmo_create, vmo_map};

/// The base of the heap's zone, `HEAP_BASE .. HEAP_END`: nothing else maps there. The heap
/// starts at a random page in its first 1 TiB.
pub const HEAP_BASE: u64 = sumi_abi::layout::HEAP_BASE;
/// The least the heap grows by, in bytes.
pub const HEAP_CHUNK: u64 = 65_536;
/// Where the heap's zone ends: [`vm`](crate::vm)'s starts.
pub const HEAP_END: u64 = sumi_abi::layout::HEAP_END;
const PAGE: u64 = 4096;

/// The free list, and the end of the memory mapped for it.
struct State {
    heap: Heap,
    /// The heap's start plus every byte mapped so far; the free list covers exactly up to
    /// it. 0 until the heap first grows, which picks the start.
    top: u64,
}

static HEAP: Mutex<State> = Mutex::new(State {
    heap: Heap::empty(),
    top: 0,
});

impl State {
    /// Maps a new chunk big enough for `layout` at the heap's end and adds it to the free
    /// list. `None` if the chunk could not be made or mapped.
    fn grow(&mut self, layout: Layout) -> Option<()> {
        let need = (layout.size() as u64)
            .checked_next_multiple_of(PAGE)?
            .checked_add(layout.align() as u64)?;
        let size = need.max(HEAP_CHUNK).checked_next_multiple_of(PAGE)?;
        if self.top == 0 {
            // The first growth: the heap starts at a random page of its zone.
            self.top = random_start(HEAP_BASE, random_u64());
        }
        let end = self.top.checked_add(size).filter(|&end| end <= HEAP_END)?;
        let vmo = vmo_create(size).ok()?;
        let mapped = vmo_map(vmo, self.top, MAP_WRITE);
        // The mapping holds the object.
        let _ = handle_close(vmo);
        mapped.ok()?;
        let start = ptr::with_exposed_provenance_mut::<u8>(self.top as usize);
        if self.heap.bottom().is_null() {
            // SAFETY: `start .. start + size` was just mapped writable, for the rest of the
            // process's life, and nothing else uses the heap's region; the heap is empty.
            unsafe { self.heap.init(start, size as usize) };
        } else {
            // SAFETY: as for `init`, and the chunk begins at the heap's top: every chunk is
            // whole pages, so the free list ends exactly at `self.top`.
            unsafe { self.heap.extend(size as usize) };
        }
        self.top = end;
        Some(())
    }
}

/// How many times an allocation grows the heap before it gives up. One chunk always fits the
/// request; the second try is a margin against the free list's padding rules.
const GROW_TRIES: usize = 2;

/// The global allocator over [`HEAP`].
struct Allocator;

// SAFETY: every block comes from the free list under its lock, which hands each byte to one
// allocation at a time; `grow` adds only fresh memory, mapped for the process's life.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut state = HEAP.lock();
        for _ in 0..GROW_TRIES {
            if let Ok(block) = state.heap.allocate_first_fit(layout) {
                return block.as_ptr();
            }
            if state.grow(layout).is_none() {
                break;
            }
        }
        if let Ok(block) = state.heap.allocate_first_fit(layout) {
            return block.as_ptr();
        }
        drop(state);
        out_of_memory()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `GlobalAlloc`'s contract: `ptr` came from `alloc` with this `layout` (so it
        // is not null), and is freed once.
        unsafe {
            HEAP.lock()
                .heap
                .deallocate(NonNull::new_unchecked(ptr), layout)
        };
    }
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;
