//! Static thread-local storage (the target's `has-thread-local`), x86_64 variant II: a
//! thread's block holds the program's TLS template (`.tdata` copied, `.tbss` zeroed) and ends
//! at the thread pointer, which is the thread's FS base and points at the thread control
//! block: one word holding its own address (`fs:0`, which compiled code reads). Thread-locals
//! are reached at negative offsets from it (local-exec: the program is static and non-PIE).
//!
//! The template's bounds and alignment come from symbols `user-std.ld` defines. Areas (block
//! and control block) are memory objects mapped in the port's own region, from [`REGION`]
//! upward, each followed by an unmapped guard page, never reused (plan 7b ruling G11: thread
//! stacks go there too, plan 7b Task 5). This task makes the main thread's.

use sumi_sys::{Error, MAP_WRITE};

use crate::ptr;
use crate::sync::atomic::{AtomicU64, Ordering};
use crate::sys::pal::handle::OwnedHandle;

/// Where the port maps thread-local areas and thread stacks: above `sumi-rt`'s thread stacks
/// (`0x6000_0000_0000`), below the top of user space; nothing else maps there.
pub const REGION: u64 = 0x6800_0000_0000;
/// The end of the region (the top of user space).
const REGION_END: u64 = 0x8000_0000_0000;
const PAGE: u64 = 4096;

/// Where the next mapping in [`REGION`] goes.
static NEXT: AtomicU64 = AtomicU64::new(REGION);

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

/// Maps a fresh, zeroed, writable memory object of `bytes` (whole pages) in [`REGION`];
/// returns its address. `NoMemory` when the job has no room, or the region is full.
pub fn map_in_region(bytes: u64) -> Result<u64, Error> {
    // Relaxed: only the addresses handed out matter, and each is handed out once. The guard
    // page after the mapping stays unmapped.
    let at = NEXT.fetch_add(bytes + PAGE, Ordering::Relaxed);
    if at.checked_add(bytes).is_none_or(|end| end > REGION_END) {
        return Err(Error::NoMemory);
    }
    let vmo = OwnedHandle::from_raw(sumi_sys::vmo_create(bytes)?.0);
    // The mapping holds the object; the handle closes on return.
    sumi_sys::vmo_map(vmo.sys(), at, MAP_WRITE)?;
    Ok(at)
}

/// Gives the calling thread, the main one, its thread-local area and points its FS base at
/// the thread pointer.
///
/// # Safety
/// Called once, by the main thread, before anything touches a thread-local.
pub unsafe fn init_main() -> Result<(), Error> {
    let template = Template::get();
    let area = map_in_region(template.area_size())?;
    // SAFETY: `area` was just mapped for this alone, `area_size` bytes.
    let tp = unsafe { template.init_area(area) };
    sumi_sys::set_fs_base(tp)
}
