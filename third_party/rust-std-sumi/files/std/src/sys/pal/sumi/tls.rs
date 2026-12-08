//! Static thread-local storage (the target's `has-thread-local`), x86_64 variant II: a
//! thread's block holds the program's TLS template (`.tdata` copied, `.tbss` zeroed) and ends
//! at the thread pointer, which is the thread's FS base and points at the thread control
//! block: one word holding its own address (`fs:0`, which compiled code reads). Thread-locals
//! are reached at negative offsets from it (local-exec: the program is static and non-PIE).
//!
//! The template's bounds and alignment come from symbols `user-std.ld` defines. Areas (block
//! and control block) are memory objects mapped in the port's own region, from [`REGION`]
//! upward, each followed by an unmapped guard page. The main thread's area is mapped alone
//! ([`init_main`]); a new thread's sits above its stack, in one memory object
//! ([`ThreadArea`]), which is unmapped once the thread has ended (joined, or reaped after it
//! was detached: `thread.rs`). An unmapped range goes on a free list and is mapped again by
//! the next request of its size before the region grows (plan 7b Task 5 fix round, I2: the
//! kernel keeps page tables after an unmap, so fresh addresses would cost new ones forever).
//! The region therefore only ever holds the ranges of the most areas alive at once.
//!
//! Lock order: the free list's lock is taken under the detached-thread list's (`thread.rs`)
//! and takes the heap's (a `Vec` that grows); none of them is taken under it.

use sumi_sys::{Error, MAP_WRITE};

use crate::cell::UnsafeCell;
use crate::ptr;
use crate::sync::atomic::{AtomicU64, Ordering};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::sync::Mutex;

/// Where the port maps thread-local areas and thread stacks: above `sumi-rt`'s thread stacks
/// (`0x6000_0000_0000`), below the process's main stack; nothing else maps there.
pub const REGION: u64 = 0x6800_0000_0000;
/// The end of the region: 4 GiB below the main stack's guard page (the kernel puts the main
/// stack just under the top of user space, `loader.rs` `USER_STACK_TOP`), so nothing here
/// can reach it.
const REGION_END: u64 = 0x7FFF_0000_0000;
const PAGE: u64 = 4096;

/// Where the next mapping in [`REGION`] goes once no free range fits.
static NEXT: AtomicU64 = AtomicU64::new(REGION);

/// Ranges of [`REGION`] that were mapped and are not now: `(bytes, address)`, each followed
/// by its guard page. One list for every size (most threads have the default size); a request
/// takes a range of exactly its size.
static FREE: Locked<Vec<(u64, u64)>> = Locked::new(Vec::new());

/// A value behind `sys::sync::Mutex`, a futex lock that touches no thread-local, so it may be
/// taken before a thread's FS base is set (the main thread's [`init_main`]).
pub(crate) struct Locked<T> {
    lock: Mutex,
    value: UnsafeCell<T>,
}

// SAFETY: the value is reached only through `with`, under the lock, so by one thread at a time
// on any core: the lock's Acquire pairs with the Release of its last unlock, so each holder
// sees what the last one wrote. `T: Send`, as it moves between threads that way.
unsafe impl<T: Send> Sync for Locked<T> {}

impl<T> Locked<T> {
    pub(crate) const fn new(value: T) -> Locked<T> {
        Locked {
            lock: Mutex::new(),
            value: UnsafeCell::new(value),
        }
    }

    /// Runs `f` on the value, under the lock.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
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
        f(unsafe { &mut *self.value.get() })
    }
}

// SAFETY: `user-std.ld` defines these symbols; only their addresses are used, never their
// values.
unsafe extern "C" {
    static __tdata_start: u8;
    static __tdata_end: u8;
    static __tbss_end: u8;
    /// An absolute symbol: its address is the template's alignment.
    static __tls_align: u8;
}

/// The program's TLS template.
#[derive(Clone, Copy)]
pub struct Template {
    /// The initialised bytes (`.tdata`).
    data: *const u8,
    data_len: usize,
    /// The whole template, `.tbss` included.
    size: usize,
    /// A power of two, at least 8 (the control block's).
    align: usize,
}

impl Template {
    /// The program's template, from the linker's symbols.
    pub fn get() -> Template {
        // Only the symbols' addresses are taken.
        let start = (&raw const __tdata_start).addr();
        let data_end = (&raw const __tdata_end).addr();
        let end = (&raw const __tbss_end).addr();
        let align = (&raw const __tls_align).addr();
        Template {
            data: &raw const __tdata_start,
            data_len: data_end - start,
            size: end - start,
            align: align.max(8).next_power_of_two(),
        }
    }

    /// The bytes the block takes before the thread pointer: the template's size rounded up
    /// to its alignment (the offsets the linker gave thread-locals count back from there).
    fn block(&self) -> usize {
        self.size.next_multiple_of(self.align)
    }

    /// The bytes an area needs from a page-aligned start: room to align the thread pointer,
    /// the block and the control block, in whole pages.
    pub fn area_size(&self) -> u64 {
        let bytes = self.block() + self.align + 8;
        (bytes as u64).next_multiple_of(PAGE)
    }

    /// Lays out a thread's area at `area` (`area_size` zeroed bytes, page-aligned): copies
    /// the initialised bytes, points the control block at itself; returns the thread pointer.
    ///
    /// # Safety
    /// `area .. area + area_size()` is writable memory nothing else uses.
    pub unsafe fn init_area(&self, area: u64) -> u64 {
        let tp = (area + self.block() as u64).next_multiple_of(self.align as u64);
        let block = tp - self.block() as u64;
        // SAFETY: `block .. tp + 8` lies inside the area (`area_size` counts the alignment
        // padding, the block and the word), which the caller hands over; the template's
        // initialised bytes are the program's own, read-only.
        unsafe {
            let block = ptr::with_exposed_provenance_mut::<u8>(block as usize);
            ptr::copy_nonoverlapping(self.data, block, self.data_len);
            ptr::write_bytes(block.add(self.data_len), 0, self.block() - self.data_len);
            ptr::with_exposed_provenance_mut::<u64>(tp as usize).write(tp);
        }
        tp
    }
}

/// Maps a fresh, zeroed, writable memory object of `bytes` (whole pages) in [`REGION`]: in a
/// free range of that size if there is one, else past the last; returns its address. The page
/// below it and the page above it stay unmapped (the region's start, or the guard page after
/// the range before it). `NoMemory` when the job has no room, or the region is full.
pub(crate) fn map_in_region(bytes: u64) -> Result<u64, Error> {
    // The object first: a size the job cannot hold fails here and takes no addresses from the
    // region (an absurd `stack_size` must not burn it).
    let vmo = OwnedHandle::from_raw(sumi_sys::vmo_create(bytes)?.0);
    let reused = FREE.with(|free| {
        let i = free.iter().position(|&(size, _)| size == bytes)?;
        Some(free.swap_remove(i).1)
    });
    let at = match reused {
        Some(at) => at,
        // Relaxed: only the addresses handed out matter, and each is handed out once. `NEXT`
        // only moves while the mapping and its guard page fit, so it never passes `REGION_END`.
        None => NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |at| {
                at.checked_add(bytes)?
                    .checked_add(PAGE)
                    .filter(|&next| next <= REGION_END)
            })
            .map_err(|_| Error::NoMemory)?,
    };
    // The mapping holds the object; the handle closes on return.
    match sumi_sys::vmo_map(vmo.sys(), at, MAP_WRITE) {
        Ok(_) => Ok(at),
        Err(e) => {
            // Nothing is mapped there: the range is free for the next request of its size.
            free_range(bytes, at);
            Err(e)
        }
    }
}

/// Unmaps the object at `at` (`bytes` long, from [`map_in_region`]), whose memory nothing uses
/// any more, and lists its range as free.
pub(crate) fn unmap_in_region(bytes: u64, at: u64) {
    // It fails only for an address with no mapping: then the range is not listed, never to be
    // mapped twice.
    if sumi_sys::vmo_unmap(at).is_ok() {
        free_range(bytes, at);
    }
}

/// Lists the unmapped range `at .. at + bytes` as free. Without the memory to list it, the
/// range is simply never used again.
fn free_range(bytes: u64, at: u64) {
    FREE.with(|free| {
        if free.try_reserve(1).is_ok() {
            free.push((bytes, at));
        }
    });
}

/// Gives the calling thread, the main one, its thread-local area and points its FS base at
/// the thread pointer.
///
/// # Safety
/// Called once, by the main thread, before anything touches a thread-local.
pub(crate) unsafe fn init_main() -> Result<(), Error> {
    let template = Template::get();
    let area = map_in_region(template.area_size())?;
    // SAFETY: `area` was just mapped for this alone, `area_size` bytes.
    let tp = unsafe { template.init_area(area) };
    sumi_sys::set_fs_base(tp)
}

/// The least stack a new thread gets, whatever it asks for: room for `std`'s own start of a
/// thread and the closure's first frames.
const MIN_STACK: u64 = 16 * 1024;

/// A new thread's memory: one memory object in [`REGION`] holding its stack, then its
/// thread-local area. The stack grows down towards the unmapped page below the object, so an
/// overflow faults there rather than reaching anything mapped; nothing lies above the area
/// but another unmapped page.
pub struct ThreadArea {
    /// Where the object is mapped: the bottom of the stack ([`unmap_in_region`]'s address).
    pub base: u64,
    /// The object's size: the stack and the thread-local area.
    pub bytes: u64,
    /// The stack pointer the thread starts with: 8 below the stack's (16-byte aligned) top,
    /// as a function entered by a `call` expects.
    pub stack_top: u64,
    /// The thread pointer its FS base must hold before it touches a thread-local.
    pub tp: u64,
}

impl ThreadArea {
    /// Maps a new thread's stack of `stack` bytes (whole pages, at least [`MIN_STACK`]) and
    /// lays its thread-local area out above it. `NoMemory` when the job has no room, the region
    /// is full or `stack` is too large to map.
    pub(crate) fn map(stack: usize) -> Result<ThreadArea, Error> {
        let template = Template::get();
        let stack = u64::try_from(stack)
            .ok()
            .and_then(|s| s.max(MIN_STACK).checked_next_multiple_of(PAGE))
            .ok_or(Error::NoMemory)?;
        let bytes = stack
            .checked_add(template.area_size())
            .ok_or(Error::NoMemory)?;
        let base = map_in_region(bytes)?;
        // SAFETY: `base + stack ..` is the last `area_size` bytes of the object just mapped
        // (page-aligned, zeroed), which nothing else knows of yet.
        let tp = unsafe { template.init_area(base + stack) };
        Ok(ThreadArea {
            base,
            bytes,
            stack_top: base + stack - 8,
            tp,
        })
    }
}
