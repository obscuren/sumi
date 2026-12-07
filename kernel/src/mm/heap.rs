//! Kernel heap: a fixed, eagerly mapped region behind `linked_list_allocator`.
//!
//! Not bounded by invariant L7 (docs/invariants.md, "Open gaps"): the allocator is first-fit
//! over a free list that users can fragment, every allocation and free walks it with
//! interrupts off, and its lock is an unfair test-and-set lock, not the ticket `IrqSpinLock`.
//! An O(1) allocator behind the ticket lock is planned for phase 7.

use core::alloc::{GlobalAlloc, Layout};

use linked_list_allocator::LockedHeap;
use x86_64::VirtAddr;
use x86_64::instructions::interrupts;
use x86_64::structures::paging::PageTableFlags;

use crate::klog::kok;
use crate::mm::{pmm, vmm};

pub const HEAP_START: u64 = 0xFFFF_E000_0000_0000;
pub const HEAP_SIZE: u64 = 64 << 20;

/// `LockedHeap`'s spin lock does not disable interrupts, so an interrupt handler allocating
/// while the interrupted code holds the heap lock would deadlock. This wrapper runs every
/// operation with interrupts disabled (the previous IF state is restored afterwards).
struct IrqSafeHeap(LockedHeap);

// SAFETY: every method delegates to `LockedHeap`, which upholds the `GlobalAlloc` contract;
// disabling interrupts around the call only adds mutual exclusion against handlers.
unsafe impl GlobalAlloc for IrqSafeHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded under the caller's `GlobalAlloc::alloc` contract.
        interrupts::without_interrupts(|| unsafe { self.0.alloc(layout) })
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded under the caller's `GlobalAlloc::dealloc` contract.
        interrupts::without_interrupts(|| unsafe { self.0.dealloc(ptr, layout) })
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded under the caller's `GlobalAlloc::realloc` contract.
        interrupts::without_interrupts(|| unsafe { self.0.realloc(ptr, layout, new_size) })
    }
}

#[global_allocator]
static ALLOCATOR: IrqSafeHeap = IrqSafeHeap(LockedHeap::empty());

/// Maps the whole heap region and hands it to the allocator.
pub fn init() {
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    {
        let mut k = vmm::kernel().lock();
        for off in (0..HEAP_SIZE).step_by(4096) {
            let frame = pmm::alloc_frame().expect("heap: out of frames");
            k.map(VirtAddr::new(HEAP_START + off), frame, flags)
                .expect("heap: mapping failed");
        }
    }
    // SAFETY: the region was just mapped writable, is used by nothing else, and `init` runs
    // once, before the first allocation.
    unsafe {
        interrupts::without_interrupts(|| {
            ALLOCATOR
                .0
                .lock()
                .init(HEAP_START as *mut u8, HEAP_SIZE as usize)
        })
    };
    kok!(tag: "heap", "{} MiB at {:#x}", HEAP_SIZE >> 20, HEAP_START);
}

#[cfg(feature = "ktest")]
mod tests {
    use crate::ktest::ktest;
    use alloc::boxed::Box;
    use alloc::vec::Vec;

    ktest!(heap_box_and_vec, {
        let b = Box::new(0x1234_5678u64);
        assert_eq!(*b, 0x1234_5678);
        let v: Vec<u32> = (0..10_000).collect();
        assert_eq!(v.len(), 10_000);
        assert_eq!(v.iter().map(|&x| x as u64).sum::<u64>(), 49_995_000);
    });
}
