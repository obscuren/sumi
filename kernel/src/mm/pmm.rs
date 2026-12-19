//! Kernel physical frame allocator: `sumi-pmm` over the bootloader's usable memory, and, once
//! boot is done, its bootloader-reclaimable memory (`mm::boot_memory`).

use crate::arch::vm::PhysAddr;
use sumi_pmm::{AdoptError, FRAME_SIZE, FrameAllocator, FreeError, Region, bitmap_words_needed};

use crate::boot;

use crate::sync::IrqSpinLock;

/// Upper bound on the usable and bootloader-reclaimable memory-map entries we can track (the
/// boot snapshot keeps at most 256 entries of every kind).
const MAX_REGIONS: usize = 256;

static PMM: IrqSpinLock<Option<FrameAllocator<'static>>> = IrqSpinLock::new(None);

/// Builds the allocator from `USABLE` memory-map entries; every other type (reserved, ACPI,
/// unknown values) is treated as not usable. Bootloader-reclaimable entries are in the
/// allocator's span but withheld (not managed: never handed out, and `free_frame` on one
/// panics) until [`release_boot_memory`] hands them over. The panic's kept page
/// (`panic_page::kept_page`, found usable by `panic_page::init`, which runs first) is taken out
/// before anything is handed out, and the bitmap is never placed on it (nor anywhere but in
/// usable memory). Call once: a second call panics (it would hand out every allocated frame
/// again).
pub fn init(kept: Option<u64>) -> usize {
    assert!(PMM.lock().is_none(), "pmm::init called twice");
    let mut spans = [Region { start: 0, len: 0 }; MAX_REGIONS];
    let mut n = 0;
    let mut usable_count = 0;
    // Usable regions first (the bitmap goes in one of them), then the reclaimable ones.
    for want in [boot::memmap::USABLE, boot::memmap::BOOTLOADER_RECLAIMABLE] {
        for e in boot::memory_map() {
            if e.kind == want {
                assert!(n < MAX_REGIONS, "pmm: too many memory regions");
                spans[n] = Region {
                    start: e.base,
                    len: e.length,
                };
                n += 1;
            }
        }
        if want == boot::memmap::USABLE {
            usable_count = n;
        }
    }
    let spans = &spans[..n];
    let regions = &spans[..usable_count];

    let words = bitmap_words_needed(spans);
    let bytes = words as u64 * 8;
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
    let mut alloc = FrameAllocator::new(spans, bitmap);
    for r in &spans[usable_count..] {
        alloc.withhold(r.start, r.len);
    }
    alloc.reserve(bitmap_phys, bytes);
    if let Some(k) = kept {
        alloc.reserve(k, FRAME_SIZE);
    }
    let free = alloc.free_frames();
    // Exercise the real map before publishing it. Leave next-fit at the high
    // word so subsequent boot allocations also use high memory when available.
    if let Some(frame) = alloc.alloc_at_or_above((1 << 32) + FRAME_SIZE) {
        for entry in boot::memory_map() {
            if entry.kind != boot::memmap::USABLE {
                assert!(
                    !alloc.manages_any(entry.base, entry.length),
                    "pmm: reserved map overlap"
                );
            }
        }
        assert!(frame > 1 << 32 && alloc.is_allocated(frame));
        assert_eq!(alloc.free_frames(), free - 1);
        assert!(
            regions
                .iter()
                .any(|r| r.start <= frame && frame + FRAME_SIZE <= r.start.saturating_add(r.len))
        );
        assert!(frame < bitmap_phys || frame >= bitmap_phys + bytes);
        assert_ne!(Some(frame), kept);
        let ptr = (boot::hhdm_offset() + frame) as *mut u64;
        // SAFETY: this newly allocated frame belongs exclusively to this
        // probe, and the HHDM maps usable RAM writable on both architectures.
        unsafe {
            ptr.write_volatile(0xa55a_3cc3_dead_beef);
            assert_eq!(ptr.read_volatile(), 0xa55a_3cc3_dead_beef);
            ptr.write_volatile(0);
        }
        alloc.free(frame).expect("pmm: high frame release");
        assert!(!alloc.is_allocated(frame));
        assert_eq!(alloc.free_frames(), free);
        assert!(
            (0..bytes.div_ceil(FRAME_SIZE))
                .all(|i| alloc.is_allocated(bitmap_phys + i * FRAME_SIZE))
        );
        if let Some(k) = kept {
            assert!(alloc.is_allocated(k));
        }
        crate::klog::kok!(tag: "pmm", "high frame above 4 GiB verified, {usable_count} usable regions");
    }
    *PMM.lock() = Some(alloc);
    free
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

/// Hands every whole bootloader-reclaimable frame for which `keep` is false over to the
/// allocator, free, and returns how many it handed over and how many it kept (withheld for
/// good). Only `mm::boot_memory` calls it, once, when nothing uses those frames any more but
/// the ones it keeps.
#[cfg_attr(arm_boot_check, allow(dead_code))]
pub fn release_boot_memory(keep: impl Fn(u64) -> bool) -> (usize, usize) {
    let (mut freed, mut kept) = (0, 0);
    for e in boot::memory_map() {
        if e.kind != boot::memmap::BOOTLOADER_RECLAIMABLE {
            continue;
        }
        let first = e.base.next_multiple_of(FRAME_SIZE).max(FRAME_SIZE);
        let end = e.base.saturating_add(e.length) & !(FRAME_SIZE - 1);
        with(|a| {
            for frame in (first..end).step_by(FRAME_SIZE as usize) {
                if keep(frame) {
                    kept += 1;
                    continue;
                }
                match a.adopt(frame) {
                    Ok(()) => freed += 1,
                    Err(AdoptError::Managed) => {
                        panic!("pmm: boot frame {frame:#x} was managed before its release")
                    }
                    Err(e) => panic!("pmm: boot frame {frame:#x} cannot be adopted: {e:?}"),
                }
            }
        });
    }
    (freed, kept)
}

/// Whether `frame` is allocated: handed out and not freed since (ktest builds; false for a
/// frame the allocator does not manage).
#[cfg(feature = "ktest")]
pub fn is_allocated(frame: PhysAddr) -> bool {
    with(|a| a.is_allocated(frame.as_u64()))
}

/// Whether the allocator manages `frame`: free or handed out (ktest builds).
#[cfg(feature = "ktest")]
pub fn is_managed(frame: u64) -> bool {
    with(|a| a.is_managed(frame))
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
        init(crate::panic_page::kept_page());
    });

    ktest!(should_panic(expected = "frame is not allocated (double free?)") pmm_double_free_panics, {
        let f = alloc_frame().expect("a frame");
        free_frame(f);
        free_frame(f);
    });
}
