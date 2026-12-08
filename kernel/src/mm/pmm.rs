//! Kernel physical frame allocator: `sumi-pmm` over the bootloader's usable memory.

use sumi_pmm::{FRAME_SIZE, FrameAllocator, FreeError, Region, bitmap_words_needed};
use x86_64::PhysAddr;

use crate::boot;
use crate::klog::kok;
use crate::sync::IrqSpinLock;

/// Upper bound on usable memory-map entries we can track.
const MAX_REGIONS: usize = 128;

static PMM: IrqSpinLock<Option<FrameAllocator<'static>>> = IrqSpinLock::new(None);

/// Builds the allocator from `USABLE` memory-map entries only; every other type (reserved,
/// ACPI, bootloader-reclaimable, unknown values) is treated as not usable. The panic's kept
/// page (`panic_page::kept_page`, found usable by `panic_page::init`, which runs first) is
/// taken out before anything is handed out, and the bitmap is never placed on it. Call once: a
/// second call panics (it would hand out every allocated frame again).
pub fn init() {
    assert!(PMM.lock().is_none(), "pmm::init called twice");
    let mut regions = [Region { start: 0, len: 0 }; MAX_REGIONS];
    let mut n = 0;
    for e in boot::memory_map() {
        if e.kind == boot::memmap::USABLE {
            assert!(n < MAX_REGIONS, "pmm: too many usable memory regions");
            regions[n] = Region {
                start: e.base,
                len: e.length,
            };
            n += 1;
        }
    }
    let regions = &regions[..n];

    let words = bitmap_words_needed(regions);
    let bytes = words as u64 * 8;
    let kept = crate::panic_page::kept_page();
    // Place the bitmap in the first usable region that can hold it (frame 0 is never used),
    // after the kept page if it would cover it.
    let bitmap_phys = regions
        .iter()
        .find_map(|r| {
            let mut start = r.start.next_multiple_of(FRAME_SIZE).max(FRAME_SIZE);
            if let Some(k) = kept
                && start < k.checked_add(FRAME_SIZE)?
                && k < start.checked_add(bytes)?
            {
                start = k + FRAME_SIZE;
            }
            (start.checked_add(bytes)? <= r.start.saturating_add(r.len)).then_some(start)
        })
        .expect("pmm: no usable region large enough for the frame bitmap");

    // SAFETY: the range lies inside a USABLE region, so nothing else owns it; the HHDM maps all
    // physical memory; it is 8-byte aligned (page aligned) and, once `reserve`d below, is never
    // handed out, so this is the only reference to it for the rest of the kernel's life.
    let bitmap: &'static mut [u64] = unsafe {
        core::slice::from_raw_parts_mut((boot::hhdm_offset() + bitmap_phys) as *mut u64, words)
    };
    let mut alloc = FrameAllocator::new(regions, bitmap);
    alloc.reserve(bitmap_phys, bytes);
    if let Some(k) = kept {
        alloc.reserve(k, FRAME_SIZE);
    }
    let free = alloc.free_frames();
    *PMM.lock() = Some(alloc);
    kok!(tag: "pmm", "{} MiB free", (free as u64 * FRAME_SIZE) >> 20);
}

fn with<R>(f: impl FnOnce(&mut FrameAllocator<'static>) -> R) -> R {
    f(PMM.lock().as_mut().expect("pmm: used before init"))
}

/// Allocates one 4 KiB physical frame.
pub fn alloc_frame() -> Option<PhysAddr> {
    with(|a| a.alloc()).map(PhysAddr::new)
}

/// Returns a frame to the allocator. A bad free (double free, foreign address) is a kernel bug.
pub fn free_frame(frame: PhysAddr) {
    if let Err(e) = with(|a| a.free(frame.as_u64())) {
        let why = match e {
            FreeError::NotAligned => "address is not frame aligned",
            FreeError::NotManaged => "address is not managed by the allocator",
            FreeError::NotAllocated => "frame is not allocated (double free?)",
        };
        panic!("pmm: free_frame({:#x}): {}", frame.as_u64(), why);
    }
}

/// Number of free frames.
pub fn free_frames() -> usize {
    with(|a| a.free_frames())
}

/// Whether `frame` is allocated: handed out and not freed since (ktest builds; false for a
/// frame the allocator does not manage).
#[cfg(feature = "ktest")]
pub fn is_allocated(frame: PhysAddr) -> bool {
    with(|a| a.is_allocated(frame.as_u64()))
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(pmm_alloc_free_roundtrip, {
        let before = free_frames();
        let f = alloc_frame().expect("a frame");
        assert_eq!(free_frames(), before - 1);
        let p = (boot::hhdm_offset() + f.as_u64()) as *mut u64;
        // SAFETY: `f` was just allocated so we own it; the HHDM maps it writable.
        unsafe {
            p.write_volatile(0xdead_beef_cafe_f00d);
            assert_eq!(p.read_volatile(), 0xdead_beef_cafe_f00d);
        }
        assert!(is_allocated(f));
        free_frame(f);
        assert!(!is_allocated(f));
        assert_eq!(free_frames(), before);
    });

    ktest!(kept_page_is_never_handed_out, {
        // QEMU's 512 MiB: the default address (64 MiB) is usable RAM, so the kept report is
        // on, and its page is out of the allocator from the start (reserved, never freed).
        let kept = crate::panic_page::kept_page().expect("the kept report is on under QEMU");
        assert_eq!(kept, crate::panic_page::KEEP_DEFAULT);
        assert!(is_allocated(PhysAddr::new(kept)));
    });

    ktest!(should_panic(expected = "pmm::init called twice") pmm_init_twice_panics, {
        init();
    });

    ktest!(should_panic(expected = "frame is not allocated (double free?)") pmm_double_free_panics, {
        let f = alloc_frame().expect("a frame");
        free_frame(f);
        free_frame(f);
    });
}
