//! Virtual memory: address spaces over x86_64 4-level page tables.
//!
//! Every address space shares the kernel half: `init` pre-allocates all 256 upper-half PML4
//! entries, so later kernel mappings land in tables that every address space already points at.

use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::registers::model_specific::{Efer, EferFlags};
use x86_64::structures::paging::mapper::{MapToError, UnmapError};
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::boot;
use crate::klog::kinfo;
use crate::mm::pmm;
use crate::sync::IrqSpinLock;

const PAGE_SIZE: u64 = 4096;

/// Uncached MMIO mappings are bump-allocated from here up to the kernel heap.
const MMIO_BASE: u64 = 0xFFFF_D000_0000_0000;
const MMIO_END: u64 = 0xFFFF_E000_0000_0000;

/// Physical address bits of a page-table entry.
const ENTRY_ADDR_MASK: u64 = 0x000f_ffff_ffff_f000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// The page already has a mapping.
    AlreadyMapped,
    /// No physical frame was available for an intermediate page table.
    OutOfFrames,
    /// A huge page covers the address, so it cannot be mapped at 4 KiB granularity.
    HugePage,
}

/// One virtual address space, identified by its PML4 frame.
pub struct AddressSpace {
    pml4: PhysFrame,
}

/// Hands out page-table frames from the physical frame allocator.
struct PmmFrames;

// SAFETY: `pmm::alloc_frame` returns frames that are unused and owned by the caller.
unsafe impl FrameAllocator<Size4KiB> for PmmFrames {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        pmm::alloc_frame().map(PhysFrame::containing_address)
    }
}

static KERNEL: spin::Once<IrqSpinLock<AddressSpace>> = spin::Once::new();
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);

/// Pointer to the page table held in physical frame `phys`, through the HHDM.
fn table_ptr(phys: PhysAddr) -> *mut PageTable {
    (boot::hhdm_offset() + phys.as_u64()) as *mut PageTable
}

/// Allocates a zeroed frame for a page table.
fn alloc_table() -> PhysFrame {
    let frame = pmm::alloc_frame().expect("vmm: out of frames for a page table");
    // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps it.
    unsafe { (*table_ptr(frame)).zero() };
    PhysFrame::containing_address(frame)
}

/// Builds the kernel address space and switches to it.
pub fn init() {
    // SAFETY: NX is supported by every CPU we target (QEMU `-cpu max`); enabling it only gives
    // the NO_EXECUTE page bit its meaning and changes no existing mapping.
    unsafe { Efer::update(|f| f.insert(EferFlags::NO_EXECUTE_ENABLE)) };

    let (limine, _) = Cr3::read();
    let pml4 = alloc_table();
    // SAFETY: `pml4` is freshly allocated and Limine's PML4 is live but no longer written by
    // anyone; both are mapped by the HHDM and distinct.
    let (new, old) = unsafe {
        (
            &mut *table_ptr(pml4.start_address()),
            &*table_ptr(limine.start_address()),
        )
    };
    // The lower half is copied too: Limine's identity mappings may still be in use.
    for i in 0..512 {
        new[i] = old[i].clone();
    }
    for entry in new.iter_mut().skip(256) {
        if entry.is_unused() {
            entry.set_frame(
                alloc_table(),
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
            );
        }
    }
    let space = AddressSpace { pml4 };
    space.activate();
    KERNEL.call_once(|| IrqSpinLock::new(space));
    kinfo!(tag: "vmm", "kernel address space ready");
}

/// The kernel address space.
pub fn kernel() -> &'static IrqSpinLock<AddressSpace> {
    KERNEL.get().expect("vmm: used before init")
}

impl AddressSpace {
    /// A fresh user address space: empty lower half, kernel half shared with the kernel.
    #[allow(dead_code)] // first used by user processes (Task 12)
    pub fn new_user() -> AddressSpace {
        let pml4 = alloc_table();
        let kernel = kernel().lock();
        // SAFETY: `pml4` is freshly allocated (no other reference); the kernel PML4 is only
        // written with the kernel lock held, which we hold.
        let (new, k) = unsafe {
            (
                &mut *table_ptr(pml4.start_address()),
                &*table_ptr(kernel.pml4.start_address()),
            )
        };
        for i in 256..512 {
            new[i] = k[i].clone();
        }
        AddressSpace { pml4 }
    }

    fn mapper(&mut self) -> OffsetPageTable<'_> {
        // SAFETY: `pml4` is a valid PML4 frame owned by this address space and `&mut self`
        // makes this the only live reference to it; the HHDM maps all physical memory at
        // `hhdm_offset`.
        unsafe {
            OffsetPageTable::new(
                &mut *table_ptr(self.pml4.start_address()),
                VirtAddr::new(boot::hhdm_offset()),
            )
        }
    }

    /// Maps the 4 KiB page at `virt` to the frame at `phys`. Intermediate tables are created as
    /// needed and become user accessible when `flags` contains `USER_ACCESSIBLE`.
    pub fn map(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        let page = Page::<Size4KiB>::from_start_address(virt).expect("vmm: unaligned virt");
        let frame = PhysFrame::from_start_address(phys).expect("vmm: unaligned phys");
        let parent = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | (flags & PageTableFlags::USER_ACCESSIBLE);
        // SAFETY: the caller owns `phys` (or it is MMIO) and `virt` is not in use by Rust code
        // that assumes another backing; the mapper rejects already-mapped pages.
        let res = unsafe {
            self.mapper()
                .map_to_with_table_flags(page, frame, flags, parent, &mut PmmFrames)
        };
        match res {
            Ok(flush) => {
                flush.flush();
                Ok(())
            }
            Err(MapToError::PageAlreadyMapped(_)) => Err(MapError::AlreadyMapped),
            Err(MapToError::FrameAllocationFailed) => Err(MapError::OutOfFrames),
            Err(MapToError::ParentEntryHugePage) => Err(MapError::HugePage),
        }
    }

    /// Removes the 4 KiB mapping at `virt`, flushes its TLB entry and returns the frame it
    /// mapped (the caller decides whether to free it).
    pub fn unmap(&mut self, virt: VirtAddr) -> Option<PhysAddr> {
        let page = Page::<Size4KiB>::from_start_address(virt).expect("vmm: unaligned virt");
        match self.mapper().unmap(page) {
            Ok((frame, flush)) => {
                flush.flush();
                Some(frame.start_address())
            }
            Err(
                UnmapError::PageNotMapped
                | UnmapError::ParentEntryHugePage
                | UnmapError::InvalidFrameAddress(_),
            ) => None,
        }
    }

    /// The physical address `virt` maps to, with the flags of the leaf entry.
    #[allow(dead_code)] // first non-test use: user-pointer validation (Task 12)
    pub fn translate(&self, virt: VirtAddr) -> Option<(PhysAddr, PageTableFlags)> {
        let indices = [
            virt.p4_index(),
            virt.p3_index(),
            virt.p2_index(),
            virt.p1_index(),
        ];
        let mut table = self.pml4.start_address();
        for (level, index) in indices.into_iter().enumerate() {
            let entry_ptr =
                (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *const u64;
            // SAFETY: `table` is a page-table frame reachable from our PML4, mapped by the HHDM;
            // a raw volatile read creates no reference that could alias a concurrent `&mut`.
            let raw = unsafe { entry_ptr.read_volatile() };
            let flags = PageTableFlags::from_bits_truncate(raw);
            if !flags.contains(PageTableFlags::PRESENT) {
                return None;
            }
            let page_size = match level {
                1 if flags.contains(PageTableFlags::HUGE_PAGE) => 1 << 30,
                2 if flags.contains(PageTableFlags::HUGE_PAGE) => 1 << 21,
                3 => PAGE_SIZE,
                _ => {
                    table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
                    continue;
                }
            };
            let base = raw & ENTRY_ADDR_MASK & !(page_size - 1);
            return Some((
                PhysAddr::new(base + (virt.as_u64() & (page_size - 1))),
                flags,
            ));
        }
        unreachable!("a level-1 entry always ends the walk")
    }

    /// Switches the CPU to this address space.
    pub fn activate(&self) {
        // SAFETY: the kernel half of every address space is identical, so the code and data
        // in use stay mapped across the switch.
        unsafe { Cr3::write(self.pml4, Cr3Flags::empty()) };
    }

    #[cfg(feature = "ktest")]
    fn table(&self) -> &PageTable {
        // SAFETY: the PML4 is mapped by the HHDM; tests only read it while no mapping changes.
        unsafe { &*table_ptr(self.pml4.start_address()) }
    }
}

/// Maps `len` bytes of device memory at `phys` uncached and returns the matching virtual
/// address. Unaligned `phys`/`len` map the whole covering pages.
#[allow(dead_code)] // first used by the Local APIC (Task 9)
pub fn map_mmio(phys: PhysAddr, len: usize) -> VirtAddr {
    assert!(len > 0, "vmm: empty MMIO mapping");
    let start = phys.align_down(PAGE_SIZE);
    let end = (phys + len as u64).align_up(PAGE_SIZE);
    let size = end - start;
    let base = MMIO_NEXT.fetch_add(size, Ordering::Relaxed);
    assert!(
        base.checked_add(size).is_some_and(|e| e <= MMIO_END),
        "vmm: MMIO window exhausted"
    );
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH
        | PageTableFlags::NO_EXECUTE;
    let mut k = kernel().lock();
    for off in (0..size).step_by(PAGE_SIZE as usize) {
        k.map(VirtAddr::new(base + off), start + off, flags)
            .expect("vmm: MMIO mapping failed");
    }
    VirtAddr::new(base + (phys - start))
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;

    ktest!(map_translate_unmap, {
        let va = VirtAddr::new(0xFFFF_C000_0000_0000);
        let frame = pmm::alloc_frame().expect("a frame");
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        kernel().lock().map(va, frame, flags).expect("map");
        // SAFETY: `va` was just mapped to `frame`, which we own; the HHDM maps it too.
        unsafe {
            va.as_mut_ptr::<u64>().write_volatile(0x5eed_f00d);
            let via_hhdm = (boot::hhdm_offset() + frame.as_u64()) as *const u64;
            assert_eq!(via_hhdm.read_volatile(), 0x5eed_f00d);
        }
        let (pa, got) = kernel().lock().translate(va).expect("mapped");
        assert_eq!(pa, frame);
        assert!(got.contains(flags));
        assert_eq!(kernel().lock().unmap(va), Some(frame));
        assert_eq!(kernel().lock().translate(va), None);
        pmm::free_frame(frame);
    });

    ktest!(map_mmio_unaligned, {
        // Only page-table entries are inspected; the device range is never accessed.
        let phys = PhysAddr::new(0xFED0_0123);
        let va = map_mmio(phys, 0x1000);
        assert_eq!(va.as_u64() & 0xfff, 0x123);
        assert!((MMIO_BASE..MMIO_END).contains(&va.as_u64()));
        let k = kernel().lock();
        let (pa, flags) = k.translate(va).expect("mapped");
        assert_eq!(pa, phys);
        assert!(flags.contains(
            PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH | PageTableFlags::NO_EXECUTE
        ));
        // The range straddles a page boundary, so the next page is mapped too.
        let (pa2, _) = k.translate(va + 0x1000u64).expect("second page mapped");
        assert_eq!(pa2, PhysAddr::new(0xFED0_1123));
    });

    ktest!(user_space_shares_kernel_half, {
        let user = AddressSpace::new_user();
        let k = kernel().lock();
        for i in 0..256 {
            assert!(user.table()[i].is_unused(), "lower half must be empty");
        }
        for i in 256..512 {
            assert!(
                !k.table()[i].is_unused(),
                "kernel PML4 entry {i} not pre-allocated"
            );
            assert_eq!(user.table()[i].addr(), k.table()[i].addr());
            assert_eq!(user.table()[i].flags(), k.table()[i].flags());
        }
    });
}
