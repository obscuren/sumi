//! Virtual memory: address spaces over x86_64 4-level page tables.
//!
//! Every address space shares the kernel half: `init` pre-allocates all 256 upper-half PML4
//! entries, so later kernel mappings land in tables that every address space already points at.
//!
//! A user address space owns its lower half: the page tables there and every frame mapped
//! there are freed when it is dropped. The shared kernel half is never touched by a user
//! address space (`map` refuses addresses at or above `USER_TOP`).
//!
//! A user address space belongs to a job: its page tables (the PML4 included) and the pages
//! allocated by [`AddressSpace::map_new`] are charged to that job as `Frames`, each before it
//! is allocated, and released when the address space is dropped.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::registers::model_specific::{Efer, EferFlags};
use x86_64::structures::paging::mapper::{MapToError, UnmapError as MapperUnmapError};
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use sumi_elf::USER_TOP;

use crate::boot;
use crate::klog::kok;
use crate::mm::pmm;
use crate::object::job::{Charge, ChargeKind, Job};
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
    /// No physical frame was available (for the page, or an intermediate page table), or the
    /// job's frame limit was reached.
    OutOfFrames,
    /// A huge page covers the address, so it cannot be mapped at 4 KiB granularity.
    HugePage,
    /// A user address space was asked to map an address at or above `USER_TOP` (the shared
    /// kernel half).
    NotUserAddress,
    /// The virtual or the physical address is not 4 KiB aligned.
    Unaligned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmapError {
    /// Nothing is mapped at the page (or it is part of a huge page, or in the shared kernel
    /// half of a user address space).
    NotMapped,
    /// The address is not 4 KiB aligned.
    Unaligned,
}

/// One virtual address space, identified by its PML4 frame.
pub struct AddressSpace {
    pml4: PhysFrame,
    /// `Some` for a user address space (from [`AddressSpace::new_user`]), which maps only below
    /// `USER_TOP` and frees its lower half on drop: the frames charged to its job (its page
    /// tables and the pages from `map_new`). `None` for the kernel address space, which is
    /// never dropped.
    frames: Option<Charge>,
}

/// Hands out page-table frames from the physical frame allocator, each charged first to
/// `charge` (if any).
struct PmmFrames<'a>(Option<&'a mut Charge>);

// SAFETY: `pmm::alloc_frame` returns frames that are unused and owned by the caller.
unsafe impl FrameAllocator<Size4KiB> for PmmFrames<'_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        if let Some(charge) = self.0.as_deref_mut() {
            charge.grow(1).ok()?;
        }
        let frame = pmm::alloc_frame();
        if frame.is_none()
            && let Some(charge) = self.0.as_deref_mut()
        {
            charge.shrink(1);
        }
        frame.map(PhysFrame::containing_address)
    }
}

static KERNEL: spin::Once<IrqSpinLock<AddressSpace>> = spin::Once::new();
/// The kernel PML4's physical address, readable without the [`KERNEL`] lock (it never changes).
static KERNEL_PML4: AtomicU64 = AtomicU64::new(0);
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);

/// Pointer to the page table held in physical frame `phys`, through the HHDM.
fn table_ptr(phys: PhysAddr) -> *mut PageTable {
    (boot::hhdm_offset() + phys.as_u64()) as *mut PageTable
}

/// Allocates a zeroed frame for a page table, or `None` if physical memory ran out.
fn try_alloc_table() -> Option<PhysFrame> {
    let frame = pmm::alloc_frame()?;
    // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps it.
    unsafe { (*table_ptr(frame)).zero() };
    Some(PhysFrame::containing_address(frame))
}

/// Allocates a zeroed frame for a page table. Panics if physical memory ran out.
fn alloc_table() -> PhysFrame {
    try_alloc_table().expect("vmm: out of frames for a page table")
}

/// Builds the kernel address space and switches to it.
pub fn init() {
    assert!(KERNEL.get().is_none(), "vmm::init called twice");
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
    let space = AddressSpace { pml4, frames: None };
    space.activate();
    KERNEL_PML4.store(pml4.start_address().as_u64(), Ordering::Relaxed);
    KERNEL.call_once(|| IrqSpinLock::new(space));
    kok!(tag: "vmm", "kernel address space ready");
}

/// The kernel address space.
pub fn kernel() -> &'static IrqSpinLock<AddressSpace> {
    KERNEL.get().expect("vmm: used before init")
}

/// Makes `space` — or, for `None`, the kernel address space — the active one, unless it already
/// is. The scheduler calls this on every switch, so a kernel thread never keeps a user address
/// space (that may be freed later) in CR3.
pub fn switch_to(space: Option<&AddressSpace>) {
    let target = match space {
        Some(s) => s.pml4,
        None => PhysFrame::containing_address(PhysAddr::new(KERNEL_PML4.load(Ordering::Relaxed))),
    };
    if Cr3::read().0 != target {
        // SAFETY: `target` is a live PML4 (the kernel's, or one owned by `space`, which the
        // caller keeps alive while it is active); every PML4 shares the kernel half, so the
        // running code and data stay mapped.
        unsafe { Cr3::write(target, Cr3Flags::empty()) };
    }
}

impl AddressSpace {
    /// A fresh user address space of `job`: empty lower half, kernel half shared with the
    /// kernel. `None` if there is no free frame for its PML4, or the job has no room for it.
    pub fn new_user(job: &Arc<Job>) -> Option<AddressSpace> {
        let charge = Job::charge(job, ChargeKind::Frames, 1).ok()?;
        // On `None` the charge is dropped, released.
        let pml4 = try_alloc_table()?;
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
        Some(AddressSpace {
            pml4,
            frames: Some(charge),
        })
    }

    fn is_user(&self) -> bool {
        self.frames.is_some()
    }

    /// The page tables under `pml4`, the PML4 frame of an address space; the exclusive borrow
    /// of that field stands for exclusive access to the address space.
    fn mapper(pml4: &mut PhysFrame) -> OffsetPageTable<'_> {
        // SAFETY: `pml4` is a valid PML4 frame owned by its address space, and the `&mut`
        // borrow of that address space's field makes this the only live reference to it; the
        // HHDM maps all physical memory at `hhdm_offset`.
        unsafe {
            OffsetPageTable::new(
                &mut *table_ptr(pml4.start_address()),
                VirtAddr::new(boot::hhdm_offset()),
            )
        }
    }

    /// Maps a new zeroed page at `virt` (user address spaces only) and returns its frame,
    /// which the address space owns. The page and any page table it needs are charged to the
    /// job first. On error nothing stays allocated or charged.
    pub fn map_new(&mut self, virt: VirtAddr, flags: PageTableFlags) -> Result<PhysAddr, MapError> {
        let Some(charge) = self.frames.as_mut() else {
            panic!("vmm: map_new in the kernel address space");
        };
        charge.grow(1).map_err(|_| MapError::OutOfFrames)?;
        let Some(frame) = pmm::alloc_frame() else {
            charge.shrink(1);
            return Err(MapError::OutOfFrames);
        };
        // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps it.
        unsafe {
            core::ptr::write_bytes((boot::hhdm_offset() + frame.as_u64()) as *mut u8, 0, 4096)
        };
        self.map(virt, frame, flags).inspect_err(|_| {
            pmm::free_frame(frame);
            if let Some(charge) = self.frames.as_mut() {
                charge.shrink(1);
            }
        })?;
        Ok(frame)
    }

    /// Maps the 4 KiB page at `virt` to the frame at `phys`. Intermediate tables are created as
    /// needed and become user accessible when `flags` contains `USER_ACCESSIBLE`.
    ///
    /// In a user address space `virt` must lie below `USER_TOP`, and the frame becomes owned by
    /// the address space (freed when it is dropped); new page tables are charged to its job.
    /// Fails with `Unaligned` if `virt` or `phys` is not page aligned.
    pub fn map(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        let page = Page::<Size4KiB>::from_start_address(virt).map_err(|_| MapError::Unaligned)?;
        let frame = PhysFrame::from_start_address(phys).map_err(|_| MapError::Unaligned)?;
        if self.is_user() && virt.as_u64() >= USER_TOP {
            return Err(MapError::NotUserAddress);
        }
        let parent = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | (flags & PageTableFlags::USER_ACCESSIBLE);
        // SAFETY: the caller owns `phys` (or it is MMIO) and `virt` is not in use by Rust code
        // that assumes another backing; the mapper rejects already-mapped pages.
        let res = unsafe {
            Self::mapper(&mut self.pml4).map_to_with_table_flags(
                page,
                frame,
                flags,
                parent,
                &mut PmmFrames(self.frames.as_mut()),
            )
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
    /// mapped (the caller decides whether to free it). A user address space never unmaps at or
    /// above `USER_TOP`: that is the shared kernel half. A user address space keeps the
    /// frame's charge until it is dropped.
    pub fn unmap(&mut self, virt: VirtAddr) -> Result<PhysAddr, UnmapError> {
        let page = Page::<Size4KiB>::from_start_address(virt).map_err(|_| UnmapError::Unaligned)?;
        if self.is_user() && virt.as_u64() >= USER_TOP {
            return Err(UnmapError::NotMapped);
        }
        match Self::mapper(&mut self.pml4).unmap(page) {
            Ok((frame, flush)) => {
                flush.flush();
                Ok(frame.start_address())
            }
            Err(
                MapperUnmapError::PageNotMapped
                | MapperUnmapError::ParentEntryHugePage
                | MapperUnmapError::InvalidFrameAddress(_),
            ) => Err(UnmapError::NotMapped),
        }
    }

    /// The physical address `virt` maps to, with the flags of the leaf entry.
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

    /// Whether this address space is the one in CR3.
    pub fn is_active(&self) -> bool {
        Cr3::read().0 == self.pml4
    }

    #[cfg(feature = "ktest")]
    fn table(&self) -> &PageTable {
        // SAFETY: the PML4 is mapped by the HHDM; tests only read it while no mapping changes.
        unsafe { &*table_ptr(self.pml4.start_address()) }
    }
}

impl Drop for AddressSpace {
    /// Frees the lower half — every mapped frame and every page table below `USER_TOP` — and
    /// the PML4. The shared kernel half (PML4 entries 256–511) is left alone. The frames'
    /// charge is released right after (when the field is dropped).
    fn drop(&mut self) {
        assert!(
            self.is_user(),
            "vmm: the kernel address space is never dropped"
        );
        assert!(!self.is_active(), "vmm: dropping the active address space");
        let pml4 = self.pml4.start_address();
        free_lower_tables(pml4, 4, 0..256);
        pmm::free_frame(pml4);
    }
}

/// Frees what the entries `range` of the level-`level` table at `table` point to: for level 1
/// the mapped frames, otherwise the lower-level tables and (recursively) everything below them.
fn free_lower_tables(table: PhysAddr, level: u8, range: core::ops::Range<usize>) {
    for i in range {
        // SAFETY: `table` is a page table owned by an address space being dropped, so nothing
        // else uses it; the HHDM maps it. The entry is copied out, no reference is kept.
        let (flags, next) = unsafe {
            let table = &*table_ptr(table);
            (table[i].flags(), table[i].addr())
        };
        if !flags.contains(PageTableFlags::PRESENT) {
            continue;
        }
        assert!(
            level == 1 || !flags.contains(PageTableFlags::HUGE_PAGE),
            "vmm: huge page in a user address space"
        );
        if level > 1 {
            free_lower_tables(next, level - 1, 0..512);
        }
        pmm::free_frame(next);
    }
}

/// Maps `len` bytes of device memory at `phys` uncached and returns the matching virtual
/// address. Unaligned `phys`/`len` map the whole covering pages.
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
    use sumi_abi::JobLimits;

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
        assert_eq!(kernel().lock().unmap(va), Ok(frame));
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

    ktest!(user_space_maps_only_below_user_top, {
        let mut user = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let frame = pmm::alloc_frame().expect("a frame");
        // USER_TOP itself is not canonical; the kernel half starts at 0xFFFF_8000_0000_0000.
        for va in [0xFFFF_8000_0000_0000, 0xFFFF_C000_0000_0000] {
            assert_eq!(
                user.map(VirtAddr::new(va), frame, flags),
                Err(MapError::NotUserAddress)
            );
        }
        pmm::free_frame(frame);
        assert_eq!(
            user.map_new(VirtAddr::new(0xFFFF_8000_0000_0000), flags),
            Err(MapError::NotUserAddress)
        );
        // Below USER_TOP the new frame is the address space's (freed with it).
        let frame = user
            .map_new(VirtAddr::new(USER_TOP - 0x1000), flags)
            .expect("map below USER_TOP");
        assert_eq!(
            user.translate(VirtAddr::new(USER_TOP - 0x1000))
                .map(|t| t.0),
            Some(frame)
        );
    });

    ktest!(user_space_frames_are_charged, {
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED).unwrap();
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let free = pmm::free_frames();
        let mut user = AddressSpace::new_user(&job).expect("a PML4 frame");
        assert_eq!(job.usage().frames, 1);
        // The page, and a PDPT, a PD and a PT for it.
        user.map_new(VirtAddr::new(0x40_0000), flags).unwrap();
        assert_eq!(job.usage().frames, 5);
        assert_eq!(pmm::free_frames(), free - 5);
        drop(user);
        assert_eq!(job.usage().frames, 0);
        assert_eq!(pmm::free_frames(), free);
        // At the limit: the failed map leaves nothing allocated or charged, whichever frame
        // (the page or one of its tables) did not fit.
        for limit in 1..5 {
            let tight = Job::new_child(
                &Job::root(),
                JobLimits {
                    frames: limit,
                    ..JobLimits::UNLIMITED
                },
            )
            .unwrap();
            let mut user = AddressSpace::new_user(&tight).expect("a PML4 frame");
            assert_eq!(
                user.map_new(VirtAddr::new(0x40_0000), flags),
                Err(MapError::OutOfFrames)
            );
            assert_eq!(user.translate(VirtAddr::new(0x40_0000)), None);
            drop(user);
            assert_eq!(tight.usage().frames, 0);
            assert_eq!(pmm::free_frames(), free, "limit {limit}");
        }
    });

    ktest!(map_rejects_unaligned, {
        let mut user = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let frame = pmm::alloc_frame().expect("a frame");
        assert_eq!(
            user.map(VirtAddr::new(0x40_0001), frame, flags),
            Err(MapError::Unaligned)
        );
        assert_eq!(
            user.map(VirtAddr::new(0x40_0000), frame + 1u64, flags),
            Err(MapError::Unaligned)
        );
        assert_eq!(
            user.unmap(VirtAddr::new(0x40_0001)),
            Err(UnmapError::Unaligned)
        );
        assert_eq!(
            user.unmap(VirtAddr::new(0x40_0000)),
            Err(UnmapError::NotMapped)
        );
        // The kernel half is not a user address space's to unmap.
        assert_eq!(
            user.unmap(VirtAddr::new(0xFFFF_8000_0000_0000)),
            Err(UnmapError::NotMapped)
        );
        pmm::free_frame(frame);
    });

    ktest!(user_space_shares_kernel_half, {
        let user = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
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
