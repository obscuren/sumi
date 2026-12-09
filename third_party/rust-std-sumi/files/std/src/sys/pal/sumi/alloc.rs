//! The heap: `dlmalloc` (`std`'s own locked dependency, as on wasm and xous), growing by
//! mapping fresh memory objects of whole 64 KiB chunks upward from a random page in the first
//! 1 TiB of the heap's zone (`sumi_abi::layout::random_start(HEAP_BASE, r)`, picked at the
//! first allocation: invariant M9), the zone `sumi-rt`'s heap uses (`user/sumi-rt/src/heap.rs`):
//! one heap per process. It never gives memory back. A departure from consoles spec §15.3's
//! "`sumi-rt`'s heap" (plan 7b ruling G16): `std` cannot depend on `sumi-rt`, whose allocator
//! is not in the library's lock.
//!
//! One futex lock guards it (`sys::sync::Mutex`: no allocation, no thread-local), so threads
//! on any core may allocate.

use sumi_abi::layout::{HEAP_BASE, HEAP_END, random_start};
use sumi_sys::MAP_WRITE;

use crate::alloc::Layout;
use crate::cell::{Cell, UnsafeCell};
use crate::ptr;
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::tls::random_u64;
use crate::sys::sync::Mutex;

/// The heap grows by whole chunks of this many bytes (`dlmalloc`'s default granularity).
const CHUNK: usize = 64 * 1024;

/// The memory `dlmalloc` asks for: fresh memory objects at the heap's top.
struct Pages {
    /// The heap's random start plus every byte mapped so far; 0 until the first allocation
    /// picks the start. Only touched under the heap's lock.
    top: Cell<u64>,
}

// SAFETY: `dlmalloc` gets only memory mapped writable for the rest of the process's life,
// from a region nothing else maps in, each byte once; `remap` and the frees refuse (it keeps
// what it has).
unsafe impl dlmalloc::Allocator for Pages {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let failed = (ptr::null_mut(), 0, 0);
        let Some(size) = size.checked_next_multiple_of(CHUNK) else {
            return failed;
        };
        if self.top.get() == 0 {
            self.top.set(random_start(HEAP_BASE, random_u64()));
        }
        let top = self.top.get();
        let Some(end) = top.checked_add(size as u64).filter(|&end| end <= HEAP_END) else {
            return failed;
        };
        let Ok(vmo) = sumi_sys::vmo_create(size as u64) else {
            return failed;
        };
        let vmo = OwnedHandle::from_raw(vmo.0);
        // The mapping holds the object; the handle closes here.
        if sumi_sys::vmo_map(vmo.sys(), top, MAP_WRITE).is_err() {
            return failed;
        }
        self.top.set(end);
        (ptr::with_exposed_provenance_mut(top as usize), size, 0)
    }

    fn remap(&self, _ptr: *mut u8, _old: usize, _new: usize, _can_move: bool) -> *mut u8 {
        ptr::null_mut()
    }

    fn free_part(&self, _ptr: *mut u8, _old: usize, _new: usize) -> bool {
        false
    }

    fn free(&self, _ptr: *mut u8, _size: usize) -> bool {
        false
    }

    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }

    fn allocates_zeros(&self) -> bool {
        // `vmo_create` zeroes its pages.
        true
    }

    fn page_size(&self) -> usize {
        4096
    }
}

/// The allocator and its lock.
struct Heap {
    lock: Mutex,
    dlmalloc: UnsafeCell<dlmalloc::Dlmalloc<Pages>>,
}

// SAFETY: `dlmalloc` is reached only through `Heap::with`, under the lock, so by one thread
// at a time on any core: the lock's Acquire pairs with the Release of its last unlock, so
// each holder sees what the last one wrote.
unsafe impl Sync for Heap {}

static HEAP: Heap = Heap {
    lock: Mutex::new(),
    dlmalloc: UnsafeCell::new(dlmalloc::Dlmalloc::new_with_allocator(Pages {
        top: Cell::new(0),
    })),
};

impl Heap {
    /// Runs `f` on the allocator, under the lock.
    fn with<R>(&self, f: impl FnOnce(&mut dlmalloc::Dlmalloc<Pages>) -> R) -> R {
        struct Unlock<'a>(&'a Mutex);
        impl Drop for Unlock<'_> {
            fn drop(&mut self) {
                // SAFETY: this thread locked it in `with`.
                unsafe { self.0.unlock() };
            }
        }
        self.lock.lock();
        let _unlock = Unlock(&self.lock);
        // SAFETY: the lock is held, so this is the only reference.
        f(unsafe { &mut *self.dlmalloc.get() })
    }
}

#[inline]
pub unsafe fn alloc(layout: Layout) -> *mut u8 {
    // SAFETY: `GlobalAlloc::alloc`'s contract, which `malloc` shares.
    HEAP.with(|d| unsafe { d.malloc(layout.size(), layout.align()) })
}

#[inline]
pub unsafe fn alloc_zeroed(layout: Layout) -> *mut u8 {
    // SAFETY: as for `alloc`.
    HEAP.with(|d| unsafe { d.calloc(layout.size(), layout.align()) })
}

#[inline]
pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
    // SAFETY: `GlobalAlloc::dealloc`'s contract: `ptr` came from this heap with `layout`.
    HEAP.with(|d| unsafe { d.free(ptr, layout.size(), layout.align()) })
}

#[inline]
pub unsafe fn realloc(ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    // SAFETY: `GlobalAlloc::realloc`'s contract, which `realloc` shares.
    HEAP.with(|d| unsafe { d.realloc(ptr, layout.size(), layout.align(), new_size) })
}
