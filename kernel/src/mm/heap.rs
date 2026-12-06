//! Kernel heap: a fixed, eagerly mapped region behind `linked_list_allocator`.

use linked_list_allocator::LockedHeap;
use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use crate::klog::kinfo;
use crate::mm::{pmm, vmm};

pub const HEAP_START: u64 = 0xFFFF_E000_0000_0000;
pub const HEAP_SIZE: u64 = 16 << 20;

// `LockedHeap`'s spin lock does not disable interrupts. That is fine while interrupts are off
// (until Task 9); once interrupt handlers may allocate, this must become IRQ-safe
// (revisited in Tasks 9/10).
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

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
        ALLOCATOR
            .lock()
            .init(HEAP_START as *mut u8, HEAP_SIZE as usize)
    };
    kinfo!(tag: "heap", "{} MiB at {:#x}", HEAP_SIZE >> 20, HEAP_START);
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
