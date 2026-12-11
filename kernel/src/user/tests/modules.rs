//! The boot modules in place (phase 7.8 Task 1; invariants B2, M5, M6, M12, J13): the
//! memory objects of the ramdisk and the system image are the modules' own frames, charged to
//! no job, freed by nobody, and frozen from birth: every write, writable mapping and DMA pin
//! is refused by the object itself, from the kernel side and through the system calls
//! (`frozen_rules`, in ring 3).

use alloc::sync::Arc;

use sumi_abi::{DMA_RIGHTS, Error, SYSIMAGE_RIGHTS, rights};
use x86_64::PhysAddr;

use super::{Exited, child_job, ended_within, start_with};
use crate::boot;
use crate::ktest::ktest;
use crate::mm::vmm::Access;
use crate::mm::{heap, pmm};
use crate::object::dma::Dma;
use crate::object::dma::tests::ABSENT;
use crate::object::job::Job;
use crate::object::memory::MemoryObject;
use crate::object::{DEBUG_LOG_RIGHTS, Object};
use crate::user::{TEST_FROZEN_RULES_ELF, initrd, initrd_module, sysimage, sysimage_module};

const PAGE: u64 = 4096;

/// Both modules' objects, each with the module's bytes: the system image's, then the
/// ramdisk's.
fn both() -> [(Arc<MemoryObject>, &'static [u8], &'static str); 2] {
    [
        (
            sysimage(),
            sysimage_module().expect("the system image module is loaded"),
            "the system image",
        ),
        (
            initrd().0,
            initrd_module().expect("the ramdisk module is loaded"),
            "the ramdisk",
        ),
    ]
}

/// The physical address of `bytes[at]`, a byte of memory the HHDM maps.
fn phys_of(bytes: &[u8], at: usize) -> PhysAddr {
    PhysAddr::new(bytes.as_ptr() as u64 + at as u64 - boot::hhdm_offset())
}

/// A sum of every 8-byte word of `bytes` (and its last bytes), each weighted by its place:
/// enough to tell whether a module changed.
fn checksum(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks::<8>();
    let sum = words.iter().enumerate().fold(0u64, |sum, (i, w)| {
        sum.wrapping_add(u64::from_le_bytes(*w).wrapping_mul(i as u64 | 1))
    });
    rest.iter()
        .fold(sum, |sum, &b| sum.rotate_left(8).wrapping_add(u64::from(b)))
}

ktest!(module_object_pages_are_the_modules, {
    // Each object's pages are the module's frames, in order, not copies: the first, a middle
    // and the last page; and what the kernel reads through the object, at an odd offset, is
    // the module's bytes.
    for (object, module, what) in both() {
        let pages = (module.len() as u64).div_ceil(PAGE);
        assert_eq!(object.page_count(), pages, "{what}");
        assert!(object.has_all_frames() && !object.is_slice(), "{what}");
        for page in [0, pages / 2, pages - 1] {
            assert_eq!(
                object.frame(page),
                phys_of(module, (page * PAGE) as usize),
                "{what}: page {page}"
            );
        }
        let at = (module.len() / 2) | 1;
        let mut ours = [0u8; 64];
        object.read(at as u64, &mut ours).expect("in range");
        assert_eq!(ours[..], module[at..at + 64], "{what}");
    }
});

ktest!(module_objects_charge_no_frames, {
    // Making both objects once more charges no job a frame and takes none from the
    // allocator: their pages are the modules' memory, which the allocator never had. Only
    // their records are the root job's (kernel bytes).
    let root = Job::root();
    let (charged, free) = (root.usage().frames, pmm::free_frames());
    let objects = both();
    assert_eq!(
        (root.usage().frames, pmm::free_frames()),
        (charged, free),
        "frames charged to the root job, and free frames, with both objects made"
    );
    drop(objects);
    heap::settle_releases();
    assert_eq!((root.usage().frames, pmm::free_frames()), (charged, free));
});

ktest!(dropping_a_module_object_frees_nothing, {
    // An object over a module, mapped read-only and sliced, then all of it dropped: no frame
    // goes back to the allocator (it would panic: they are not its), and the module still
    // holds the same bytes.
    let job = child_job();
    let free = pmm::free_frames();
    for (object, module, what) in both() {
        let before = checksum(module);
        let mapping = object.mapped(Access::Read).expect("read-only is fine");
        let slice = object.slice(&job, 0, PAGE).expect("room for a slice");
        assert_eq!(slice.frame(0), object.frame(0), "{what}");
        assert_eq!(object.mappings(), 1, "{what}");
        drop((mapping, slice, object));
        assert_eq!(pmm::free_frames(), free, "{what}");
        assert_eq!(checksum(module), before, "{what}: the module changed");
    }
    heap::settle_releases();
    assert_eq!(job.usage(), sumi_abi::JobLimits::default());
});

ktest!(module_objects_are_frozen, {
    // Frozen from birth: the object refuses a write from the kernel side, a writable mapping
    // and a DMA pin, whatever a handle says; so does a slice of it, which answers for its
    // parent. Reading and an executable mapping work as on any object.
    let job = child_job();
    for (object, module, what) in both() {
        assert!(object.is_frozen(), "{what}");
        assert_eq!(object.writer().err(), Some(Error::Invalid), "{what}");
        assert_eq!(object.write(0, b"x"), Err(Error::Invalid), "{what}");
        assert_eq!(object.write(0, b""), Err(Error::Invalid), "{what}");
        assert_eq!(
            object.mapped(Access::ReadWrite).err(),
            Some(Error::Invalid),
            "{what}"
        );
        assert_eq!(object.pin().err(), Some(Error::Invalid), "{what}");
        // No refusal left a count behind.
        assert_eq!(
            (object.mappings(), object.writable(), object.pins()),
            (0, 0, 0),
            "{what}"
        );
        let slice = object.slice(&job, PAGE, PAGE).expect("room for a slice");
        assert!(slice.is_frozen(), "{what}: a slice answers for its parent");
        let executable = object
            .mapped(Access::ReadExecute)
            .expect("nothing writes it, so it maps executable");
        let mut first = [0u8; 16];
        object.read(0, &mut first).expect("in range");
        assert_eq!(first[..], module[..16], "{what}");
        drop((executable, slice));
    }

    // From ring 3, with a handle to the image that has WRITE as well (only a test can make
    // one) and a DMA object.
    let image = sysimage();
    let dma = Dma::create(&job, ABSENT).expect("the function is free");
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start_with(
            &job,
            TEST_FROZEN_RULES_ELF,
            "frozen_rules",
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (
                    Object::Memory(image.clone()),
                    SYSIMAGE_RIGHTS | rights::WRITE
                ),
                (Object::Dma(dma.clone()), DMA_RIGHTS),
            ],
            b"debug_log\0image\0dma\0",
        );
        result = Some(ended_within(&process, 60));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    // Nothing is pinned, mapped or counted as written, and the image is what it was.
    assert_eq!(dma.pin_count(), 0);
    assert_eq!(
        (image.mappings(), image.writable(), image.pins()),
        (0, 0, 0)
    );
    let module = sysimage_module().expect("the system image module is loaded");
    let mut first = [0u8; 64];
    image.read(0, &mut first).expect("in range");
    assert_eq!(first[..], module[..64]);
    drop((dma, image));
    heap::settle_releases();
    assert_eq!(job.usage(), sumi_abi::JobLimits::default());
});

ktest!(module_tail_reads_zero, {
    // A module that is not whole pages: the rest of its last page reads as zeros through the
    // object, whatever was there. Two frames of the allocator's stand in for a module (the
    // test frees them itself: the object frees nothing).
    let free = pmm::free_frames();
    let (low, high) = adjacent_frames();
    for frame in [low, high] {
        // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps
        // it.
        unsafe {
            core::ptr::write_bytes(
                (boot::hhdm_offset() + frame.as_u64()) as *mut u8,
                0xee,
                PAGE as usize,
            )
        };
    }
    // SAFETY: the two frames are adjacent, so `low`'s HHDM address starts 8192 bytes of them;
    // they stay allocated, and nothing but the object refers to them, until it is dropped
    // below and they are freed after it.
    let bytes: &'static [u8] = unsafe {
        core::slice::from_raw_parts((boot::hhdm_offset() + low.as_u64()) as *const u8, 5000)
    };
    let object = MemoryObject::over_module(bytes);
    assert_eq!(object.size(), 2 * PAGE);
    assert_eq!((object.frame(0), object.frame(1)), (low, high));
    let mut all = [0u8; 8192];
    object.read(0, &mut all).expect("in range");
    assert!(all[..5000].iter().all(|&b| b == 0xee), "the module's bytes");
    assert!(all[5000..].iter().all(|&b| b == 0), "the tail is zeros");
    drop(object);
    assert_eq!(pmm::free_frames(), free - 2, "the object freed a frame");
    pmm::free_frame(low);
    pmm::free_frame(high);
    assert_eq!(pmm::free_frames(), free);
});

/// Two frames from the allocator, the second right after the first in physical memory. The
/// allocator hands out free frames in order, so a few tries find a pair; the others are
/// freed.
fn adjacent_frames() -> (PhysAddr, PhysAddr) {
    const TRIES: usize = 64;
    let mut taken = [PhysAddr::zero(); TRIES];
    for i in 0..TRIES {
        taken[i] = pmm::alloc_frame().expect("a frame");
        let pair = (0..i).find_map(|j| {
            let (a, b) = (taken[j], taken[i]);
            (b == a + PAGE)
                .then_some((j, i))
                .or((a == b + PAGE).then_some((i, j)))
        });
        if let Some((lo, hi)) = pair {
            for (k, &frame) in taken[..=i].iter().enumerate() {
                if k != lo && k != hi {
                    pmm::free_frame(frame);
                }
            }
            return (taken[lo], taken[hi]);
        }
    }
    panic!("no two adjacent frames in {TRIES} allocations");
}
