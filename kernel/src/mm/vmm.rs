//! Virtual memory: address spaces over x86_64 4-level page tables.
//!
//! Every address space shares the kernel half: `init` pre-allocates all 256 upper-half PML4
//! entries, so later kernel mappings land in tables that every address space already points at.
//!
//! A user address space owns its lower half: the page tables there and the pages it got from
//! [`AddressSpace::map_new`] are freed when it is dropped. The shared kernel half is never
//! touched by a user address space (nothing maps or unmaps at or above `USER_TOP` in one).
//!
//! It can also map memory objects ([`AddressSpace::map_object`]). Their pages stay the
//! object's: unmapping them, or dropping the address space, takes them out of the page tables
//! without freeing them. Each mapping holds its object, so the object outlives its mappings.
//!
//! A mapping is kept as records by page range (`Mapping`, invariant M13): one for a whole
//! object mapped by `map_object`, one for the pages [`AddressSpace::map_range`] maps. The
//! range calls work on pages, not on objects: [`AddressSpace::unmap_range`] takes a range out
//! of whatever the program mapped there, `map_range` can replace it in the same step, and
//! [`AddressSpace::protect_range`] takes write away for good (invariant M14). A record they
//! cut becomes two or three, each holding the object and counted in its uses by its own
//! access, so an object lives until its last page is unmapped. They never touch a page the
//! program was loaded with (one the address space owns, or one of a record the loader made:
//! [`AddressSpace::map_loaded`]) other than to take write from it, and never cut a
//! fill-on-touch mapping. Each makes every check, every record and every page table it needs
//! before its first change, so a call that fails has changed nothing.
//!
//! A user address space belongs to a job: its page tables (the PML4 included) and the pages
//! allocated by [`AddressSpace::map_new`] are charged to that job as `Frames`, each before it
//! is allocated, and so is each mapping's record (as `KernelBytes`); all of it is released
//! when the address space is dropped (a record also when its mapping is removed). Nothing
//! else can be put in a user address space: the raw [`AddressSpace::map`] and
//! [`AddressSpace::unmap`] are for the kernel address space only, so every frame a user
//! address space maps is either its own and charged, or a memory object's.
//!
//! An unmap is complete only once no core still translates the old pages (`tlb`). A user
//! address space keeps the set of cores that have it loaded ([`switch_to`] maintains it), and
//! [`AddressSpace::unmap_object`] and its teardown shoot those cores down before the object or
//! any page table can go; a kernel page that is freed (`kstack::free`) is shot down on every
//! core. [`AddressSpace::give_back`], which frees pages of a mapping that stays, does the
//! same before it frees a frame. So do the range calls, before a record they removed stops
//! counting on its object or a record they protected stops counting as writable, and before
//! they return: once one has returned, no core reaches a page as it was.

use alloc::collections::LinkedList;
use alloc::sync::Arc;
use core::ops::Range;
use core::ptr::NonNull;
use core::sync::atomic::{self, AtomicU64, Ordering};

use crate::arch::vm::{self, PageTableFlags, PhysAddr, PhysFrame, VirtAddr};
#[cfg(target_arch = "x86_64")]
use x86_64::registers::model_specific::{Efer, EferFlags};
#[cfg(target_arch = "x86_64")]
use x86_64::structures::paging::mapper::{MapToError, UnmapError as MapperUnmapError};
#[cfg(target_arch = "x86_64")]
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, Size4KiB,
};

use sumi_abi::Error;
use sumi_elf::USER_TOP;

use crate::arch::{percpu, tlb};
use crate::boot;
use crate::klog::kok;
use crate::mm::{heap, pmm};
use crate::object::job::{Charge, ChargeKind, Job, entry_headroom};
use crate::object::memory::{MappedObject, MemoryObject};
use crate::object::wait;
use crate::sync::IrqSpinLock;

const PAGE_SIZE: u64 = 4096;

/// Uncached MMIO mappings are bump-allocated from here up to the kernel heap.
#[cfg(all(target_arch = "aarch64", feature = "ktest"))]
const MMIO_BASE: u64 = 0xffff_d000_4000_0000;
#[cfg(target_arch = "x86_64")]
const MMIO_BASE: u64 = 0xFFFF_D000_0000_0000;
#[cfg(any(feature = "ktest", target_arch = "x86_64"))]
const MMIO_END: u64 = 0xFFFF_E000_0000_0000;

/// Physical address bits of a page-table entry.
#[cfg(target_arch = "aarch64")]
const ENTRY_ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;
#[cfg(target_arch = "x86_64")]
const ENTRY_ADDR_MASK: u64 = 0x000f_ffff_ffff_f000;

/// How many pages [`AddressSpace::map_object`] walks between checks for a kill of the calling
/// thread: an object can be as large as its creator's quota (or, a physical one, its range),
/// and a killed thread must not finish a walk of a size user code chose (invariant L6.8).
const KILL_CHECK_PAGES: u64 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// The page already has a mapping.
    AlreadyMapped,
    /// No physical frame was available (for the page, or an intermediate page table), or the
    /// job's frame limit was reached.
    OutOfFrames,
    /// The job has no room for the record of a memory-object mapping (kernel heap).
    OutOfMemory,
    /// A huge page covers the address, so it cannot be mapped at 4 KiB granularity.
    HugePage,
    /// A user address space was asked to map an address at or above `USER_TOP` (the shared
    /// kernel half), or a range that would end above it.
    NotUserAddress,
    /// The virtual or the physical address is not 4 KiB aligned.
    Unaligned,
    /// The memory object would be writable and executable at once: it is mapped executable
    /// somewhere and this mapping would be writable, or the reverse (W^X across mappings; see
    /// `memory`).
    WriteExecute,
    /// The calling thread was killed while it mapped a memory object (checked every
    /// [`KILL_CHECK_PAGES`] pages).
    Killed,
}

/// Fills that found their page there already (ktest builds): see [`fills_found_present`].
#[cfg(feature = "ktest")]
static FILLS_FOUND_PRESENT: AtomicU64 = AtomicU64::new(0);

/// How many calls of [`AddressSpace::fill`] since boot found the page there already, with
/// the access asked for (ktest builds): another thread filled it between the touch and the
/// lock, or a system call's fill walked over a page that was never missing. The race tests
/// report it, to show that they do race.
#[cfg(feature = "ktest")]
pub fn fills_found_present() -> u64 {
    FILLS_FOUND_PRESENT.load(Ordering::Relaxed)
}

/// The most pages a fill done for a system call covers in one hold of the address-space lock
/// (`usercopy::fill_user`), and the most `vmo_write` fills of an object between two checks
/// for a kill of the calling thread: a range of a size user code chose is never walked whole
/// in one go (invariant L6.8).
pub const FILL_PAGES_MAX: u64 = KILL_CHECK_PAGES;

/// Give-backs that took pages out of page tables (ktest builds): see [`give_backs`].
#[cfg(feature = "ktest")]
static GIVE_BACKS: AtomicU64 = AtomicU64::new(0);

/// How many times since boot [`AddressSpace::give_back`] took pages out of an address
/// space's page tables (ktest builds), counted under that address space's lock right after
/// the entries are cleared. A system call whose copy under a lock found a fill-on-touch
/// page missing asks whether this moved since the call began (`usercopy::settle_miss`): if
/// it did, a give-back may have taken the page between the call's fill and its copy, which
/// is no fault of the call's.
#[cfg(feature = "ktest")]
pub fn give_backs() -> u64 {
    // Relaxed: a count; what orders it for `settle_miss` is the address-space lock.
    GIVE_BACKS.load(Ordering::Relaxed)
}

/// Why [`AddressSpace::fill`] put no page in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillError {
    /// The address is in no fill-on-touch mapping that allows the access (or the page is
    /// there and does not allow it): a fault there is a fault.
    NotFillable,
    /// The page could be filled, but the job that made the object has no frame left for it
    /// (or the address space's job none for a page table), or memory ran out.
    NoMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmapError {
    /// Nothing is mapped at the page (or it is part of a huge page, or in the shared kernel
    /// half of a user address space); for [`AddressSpace::unmap_object`], no memory-object
    /// mapping starts at the address.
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
    /// The cores that have this address space loaded (user address spaces only; see
    /// [`Active`]).
    active: Option<Active>,
    /// The memory objects mapped here (user address spaces only).
    mappings: LinkedList<Mapping>,
}

/// The set of cores that have a user address space loaded: bit `i` for core `i`, kept by
/// [`switch_to`]. A core joins (sets its bit) *before* it loads the address space into CR3 and
/// leaves (clears it) *after* it has loaded another one; Sumi uses no PCIDs and maps no user
/// page global, so a core that has left holds no translation of the address space. An unmap
/// reads the set ([`AddressSpace::active_cores`]) after changing the page tables, and shoots
/// down every core in it (`tlb::shootdown`).
///
/// The mask is in an allocation of its own, which never moves while the address space lives
/// (the address space itself moves, into its process), so that the scheduler reaches it through
/// a [`Root`] without the address-space lock. An `Arc`, not a `Box`: a `Box` would claim unique
/// access to the mask whenever the address space is borrowed mutably, while other cores update
/// it. It is allocated for the address space's job ([`ACTIVE_HEADROOM`]).
///
/// The same allocation holds the address space's count of resident pages ([`Counts`]), for
/// the same reason: it is read without the address-space lock, by `process_info`.
struct Active {
    counts: Arc<Counts>,
}

/// The counts of a user address space that are read without its lock: the cores that have it
/// loaded ([`Active`]) and its resident pages ([`Resident`]).
struct Counts {
    cores: AtomicU64,
    /// The user pages mapped present (phase 7.6, invariant J14): one more as an entry turns
    /// present, one less as it is cleared, in every path that writes a leaf entry
    /// (`map_page`, `map_page_with_pat`, `unmap_page`, `clear_present` and the entry writes
    /// of `map_range_as`), all under the `&mut self` borrow. Pages of device memory (a
    /// physical object, the framebuffer: entries with [`DEVICE`]) are not counted. Back to 0
    /// when the address space is dropped.
    resident: AtomicU64,
}

/// The headroom of an address space's [`Counts`]: an `Arc` allocation of two `u64`s, in the
/// same size class as the one `u64` it held before phase 7.6.
const ACTIVE_HEADROOM: u64 = heap::arc_headroom::<Counts>();

/// A software bit of a user page-table entry (ignored by the hardware): the page is device
/// memory (a page of a physical object or of the framebuffer), which is not counted as
/// resident ([`Counts::resident`]). Set by `map_object_as` and `map_range_as` from
/// [`MemoryObject::is_physical`]; `protect_range` keeps it, as it keeps every bit but write.
#[cfg(target_arch = "aarch64")]
const DEVICE: PageTableFlags = PageTableFlags::DEVICE_OWNED;
#[cfg(target_arch = "x86_64")]
const DEVICE: PageTableFlags = PageTableFlags::BIT_9;

/// Whether a leaf entry `raw` of a user address space counts as a resident page: present,
/// and not device memory.
fn counts_resident(raw: u64) -> bool {
    raw & PageTableFlags::PRESENT.bits() != 0 && raw & DEVICE.bits() == 0
}

/// The resident pages of a user address space ([`AddressSpace::resident`]), readable without
/// its lock, and after it is gone (then 0): its process keeps one.
#[derive(Clone)]
pub struct Resident(Arc<Counts>);

impl Resident {
    /// The user pages mapped present now, device memory not counted.
    pub fn pages(&self) -> u64 {
        // Relaxed: a count, changed under the address-space lock and read as it is.
        self.0.resident.load(Ordering::Relaxed)
    }
}

/// What a memory-object mapping allows besides reading. Never writing and executing both
/// (W^X), nor, across mappings, one object writable in one and executable in another (see
/// `memory`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
    ReadExecute,
}

/// The memory type of a page, as its page-table entry picks it: the index of an entry of the
/// PAT (page attribute table), `PAT << 2 | PCD << 1 | PWT`. Sumi leaves the PAT as Limine set
/// it (Limine's `PROTOCOL.md`, "Caching": 0 write-back, 1 write-through, 2 UC-, 3 uncached,
/// 4 write-protect, 5 write-combining, 6 UC-, 7 uncached).
///
/// The bits sit in different places by page size: PWT is bit 3 and PCD bit 4 in every entry,
/// but PAT is bit 7 in a 4 KiB page's entry (where a directory entry has its huge-page bit,
/// `PageTableFlags::HUGE_PAGE`) and bit 12 in a 2 MiB or 1 GiB page's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheType(u8);

/// PAT's place in a 4 KiB page's entry (bit 7).
#[cfg(target_arch = "x86_64")]
const PAT_4K: u64 = 1 << 7;
/// PAT's place in a 2 MiB or 1 GiB page's entry (bit 12).
#[cfg(target_arch = "x86_64")]
const PAT_HUGE: u64 = 1 << 12;
/// PWT and PCD (bits 3 and 4), in every entry.
#[cfg(target_arch = "x86_64")]
const PWT: u64 = 1 << 3;
#[cfg(target_arch = "x86_64")]
const PCD: u64 = 1 << 4;

impl CacheType {
    #[cfg(target_arch = "aarch64")]
    fn of_leaf(raw: u64, _huge: bool) -> Self {
        if vm::uncached(raw) {
            Self::UNCACHED
        } else {
            Self::WRITE_BACK
        }
    }
    #[cfg(target_arch = "aarch64")]
    fn flags(self) -> PageTableFlags {
        if self == Self::UNCACHED {
            PageTableFlags::NO_CACHE
        } else {
            PageTableFlags::empty()
        }
    }
    /// Write-back: RAM, and every page of a memory object with frames of its own.
    pub const WRITE_BACK: CacheType = CacheType(0);
    /// Uncached (`PCD | PWT`): device memory (a physical memory object).
    pub const UNCACHED: CacheType = CacheType(0b011);

    /// The type a leaf entry `raw` picks; `huge` for a 2 MiB or 1 GiB page's entry.
    #[cfg(target_arch = "x86_64")]
    fn of_leaf(raw: u64, huge: bool) -> CacheType {
        let pat = raw & if huge { PAT_HUGE } else { PAT_4K } != 0;
        CacheType((u8::from(pat) << 2) | (u8::from(raw & PCD != 0) << 1) | u8::from(raw & PWT != 0))
    }

    /// Its PWT and PCD bits, as flags of a 4 KiB page's entry.
    #[cfg(target_arch = "x86_64")]
    fn flags(self) -> PageTableFlags {
        let mut flags = PageTableFlags::empty();
        if self.0 & 0b001 != 0 {
            flags |= PageTableFlags::WRITE_THROUGH;
        }
        if self.0 & 0b010 != 0 {
            flags |= PageTableFlags::NO_CACHE;
        }
        flags
    }

    /// Whether it needs the PAT bit (bit 7 of a 4 KiB page's entry), which the mapper cannot
    /// set (it takes bit 7 for the huge-page bit and refuses it in a 4 KiB entry).
    fn pat(self) -> bool {
        self.0 & 0b100 != 0
    }
}

/// The memory type of the kernel's own mapping of `virt`, if it is mapped (B8: the
/// framebuffer's, which a display manager's mapping must share; no page is mapped with two
/// memory types).
pub fn kernel_cache_type(virt: VirtAddr) -> Option<CacheType> {
    let kernel = kernel().lock();
    let (raw, size) = kernel.leaf(virt)?;
    Some(CacheType::of_leaf(raw, size != PAGE_SIZE))
}

/// One mapping record: `pages` pages of a memory object, from its page `first_page` on,
/// mapped at `start` (invariant M13). The record holds the object and is counted in its uses
/// by its own access ([`MappedObject`]). A record that a range call cuts
/// ([`AddressSpace::unmap_range`], [`AddressSpace::map_range`] with `replace`,
/// [`AddressSpace::protect_range`]) becomes two or three records, each holding the object
/// and counted by itself, so the object lives until its last page is unmapped everywhere.
/// A fill-on-touch object's record is always the whole object and is never cut; nor is one
/// the loader made.
///
/// The records of an address space never overlap and are kept in the order of their
/// addresses.
struct Mapping {
    start: u64,
    /// The object, and what the record allows ([`MappedObject::access`]).
    object: MappedObject,
    /// The object's page that is at `start`.
    first_page: u64,
    /// How many pages the record covers: at least one.
    pages: u64,
    /// Whether this is the main stack the loader gave the program
    /// ([`AddressSpace::map_main_stack`]): a touch of it the job has no room for is logged as
    /// a stack page's (`user::fault`). The tag goes with the record, so a program that unmaps
    /// its main stack and maps something else there has no main stack any more.
    main_stack: bool,
    /// Whether the loader made the record ([`AddressSpace::map_loaded`]: pages of a
    /// program's file shared from the system image). To every range call its pages are pages
    /// the program was loaded with, like those of [`AddressSpace::map_new`]: never replaced,
    /// never unmapped, never cut.
    loader: bool,
}

impl Mapping {
    /// The addresses it covers: all of them are the mapping's, whether a page is there or not
    /// (a fill-on-touch object's pages appear as they are touched).
    fn range(&self) -> Range<u64> {
        self.start..self.start + self.pages * PAGE_SIZE
    }

    /// What it allows besides reading.
    fn access(&self) -> Access {
        self.object.access()
    }

    /// Whether a range call may cut or lower it: a writable record of the program's own
    /// (`vm_protect` changes no other).
    fn lowers(&self) -> bool {
        !self.loader && self.access() == Access::ReadWrite
    }
}

/// The records a range call took out of an address space ([`AddressSpace::unmap_range`],
/// [`AddressSpace::map_range`]): their pages are out of the page tables and shot down, and
/// their objects no longer count them. The caller drops it once it has released the
/// address-space lock: a record may hold its object's last reference, and an object's
/// teardown is not for under that lock.
#[must_use = "dropped after the address-space lock is released"]
pub struct Removed {
    /// Held only to be dropped.
    _records: LinkedList<Mapping>,
}

/// What a range call needs of the range before it changes anything
/// ([`AddressSpace::survey`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Survey {
    /// Nothing there: no record covers a page of it, and no page is mapped
    /// (`vmo_map_range` without `MAP_REPLACE`).
    Free,
    /// Only what the program may take out: no page the loader made, no record of the
    /// loader's, and a fill-on-touch record only whole (`vm_unmap`, `MAP_REPLACE`).
    Removable,
    /// Every page mapped, none in a fill-on-touch record (`vm_protect`).
    Mapped,
}

/// A fill-on-touch mapping that covers an address ([`AddressSpace::on_touch_mapping`]).
pub struct OnTouchMapping<'a> {
    mapping: &'a Mapping,
}

impl OnTouchMapping<'_> {
    /// The addresses the mapping covers.
    pub fn range(&self) -> Range<u64> {
        self.mapping.range()
    }

    /// Whether the mapping allows writes.
    pub fn writable(&self) -> bool {
        self.mapping.object.access() == Access::ReadWrite
    }

    /// Whether the mapping is the program's main stack
    /// ([`AddressSpace::map_main_stack`]).
    pub fn is_main_stack(&self) -> bool {
        self.mapping.main_stack
    }

    /// The frame the object has for the page at `virt` (inside [`range`](Self::range)), if
    /// that page was ever touched, through this mapping or not; `None`: it reads as zeros.
    pub fn frame_if_present(&self, virt: u64) -> Option<PhysAddr> {
        let page = self.mapping.first_page + (virt - self.mapping.start) / PAGE_SIZE;
        self.mapping.object.object().frame_if_present(page)
    }
}

/// The range `start..start + size` (`size` > 0, ending at or below `USER_TOP`) for
/// `tlb::shootdown`. It ends at the range's last byte: `start + size` may be `USER_TOP`, which
/// is not canonical; the shootdown flushes whole pages, the last one included.
fn user_range(start: u64, size: u64) -> Range<VirtAddr> {
    VirtAddr::new(start)..VirtAddr::new(start + size - 1)
}

/// The end of the range `start..start + len` for a range call: `Invalid` unless `start` and
/// `len` are page aligned, `len` is not 0 and the range lies in user space (it ends at or
/// below `USER_TOP`, without overflow).
fn user_end(start: u64, len: u64) -> Result<u64, Error> {
    if len == 0 || !start.is_multiple_of(PAGE_SIZE) || !len.is_multiple_of(PAGE_SIZE) {
        return Err(Error::Invalid);
    }
    match start.checked_add(len) {
        Some(end) if end <= USER_TOP => Ok(end),
        _ => Err(Error::Invalid),
    }
}

/// The page-table flags of a memory-object page mapped with `access`: readable by user code,
/// plus writable or executable.
fn access_flags(access: Access) -> PageTableFlags {
    PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | match access {
            Access::Read => PageTableFlags::NO_EXECUTE,
            Access::ReadWrite => PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            Access::ReadExecute => PageTableFlags::empty(),
        }
}

/// The headroom of one mapping record, allocated for the address space's job: its list
/// entry.
const MAPPING_HEADROOM: u64 = entry_headroom::<Mapping>();

/// The PML4 of a user address space and its set of active cores, to make it the active one
/// with [`switch_to`]. Valid while that address space lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    pml4: PhysFrame,
    /// The address space's [`Active`] mask, an atomic in an `Arc` the address space owns.
    active: NonNull<AtomicU64>,
}

impl Root {
    /// Whether this address space is the running core's active one (CR3 holds its PML4).
    /// Takes no lock.
    pub fn is_active(&self) -> bool {
        vm::current() == self.pml4
    }

    /// Whether the page at `virt` (below `USER_TOP`) is mapped present and user-accessible
    /// right now, and writable if `write`: a walk of the page tables that takes no lock, for
    /// a thread of the address space's own process (`usercopy::fill_user`, to skip the
    /// address-space lock when there is nothing to fill). Only a hint: another thread may
    /// map or unmap the page at any moment, as it may right after a walk under the lock.
    ///
    /// Sound without the lock: a user address space's page tables are freed only when it is
    /// dropped (`Drop for AddressSpace`; an unmap clears entries and frees no table), an
    /// entry that names a table never changes once set, and the calling thread's process
    /// keeps the address space alive while the thread runs. Each entry is read with one
    /// aligned load, which another core's write cannot tear.
    pub fn present(&self, virt: VirtAddr, write: bool) -> bool {
        let user = PageTableFlags::PRESENT.bits() | PageTableFlags::USER_ACCESSIBLE.bits();
        let need = user
            | if write {
                PageTableFlags::WRITABLE.bits()
            } else {
                0
            };
        let mut table = self.pml4.start_address();
        for index in [virt.p4_index(), virt.p3_index(), virt.p2_index()] {
            let entry = (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *const u64;
            // SAFETY: `table` is a page-table frame of this address space (see above: alive,
            // never freed while a thread of its process runs), mapped by the HHDM; a raw
            // volatile read creates no reference.
            let raw = unsafe { entry.read_volatile() };
            // A huge page is never user memory here (a user address space has none).
            if raw & PageTableFlags::PRESENT.bits() == 0 || vm::block(raw) {
                return false;
            }
            table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
        }
        let entry =
            (boot::hhdm_offset() + table.as_u64() + u64::from(virt.p1_index()) * 8) as *const u64;
        // SAFETY: as above, for the page table itself.
        let raw = unsafe { entry.read_volatile() };
        raw & need == need
    }
}

// SAFETY: a `Root` only carries addresses: the PML4 frame's, and that of an atomic that it is
// only ever used to update atomically (by `switch_to`, under its caller's guarantee that the
// address space is alive). Any core may hold it and use it so.
unsafe impl Send for Root {}
// SAFETY: as for `Send`: shared use is atomic updates of the mask only.
unsafe impl Sync for Root {}

/// Hands out page-table frames from the physical frame allocator, each charged first to
/// `charge` (if any), and each **cleared before it is handed out**.
///
/// The mapper (`x86_64`'s `map_to`) writes a new table's frame into the parent entry first
/// and clears the table after. In an address space other threads are running in, on other
/// cores, the hardware may walk through that entry in between: it would read what the frame
/// held in its last use as page-table entries, and fault on their reserved bits, or
/// translate through them to memory that is not the process's. A page of a fill-on-touch
/// mapping (a thread's stack) is touched with no lock held, so this happens whenever two
/// threads first touch neighbouring pages at once. Cleared here, the table is empty from the
/// moment the parent names it: a walk finds nothing, faults as for any page not there, and
/// the handler waits for the address-space lock.
struct PmmFrames<'a>(Option<&'a mut Charge>);

// SAFETY: `pmm::alloc_frame` returns frames that are unused and owned by the caller.
#[cfg(target_arch = "x86_64")]
unsafe impl FrameAllocator<Size4KiB> for PmmFrames<'_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        PmmFrames::allocate_frame(self)
    }
}
impl PmmFrames<'_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        if let Some(charge) = self.0.as_deref_mut() {
            charge.grow(1).ok()?;
        }
        // Cleared (`try_alloc_table`) before the mapper links it: see the type's docs.
        let frame = try_alloc_table();
        if frame.is_none()
            && let Some(charge) = self.0.as_deref_mut()
        {
            charge.shrink(1);
        }
        frame
    }
}

static KERNEL: spin::Once<IrqSpinLock<AddressSpace>> = spin::Once::new();
/// The kernel PML4's physical address, readable without the [`KERNEL`] lock (it never changes).
static KERNEL_PML4: AtomicU64 = AtomicU64::new(0);
#[cfg(any(feature = "ktest", target_arch = "x86_64"))]
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);

/// Pointer to the page table held in physical frame `phys`, through the HHDM.
#[cfg(target_arch = "x86_64")]
fn table_ptr(phys: PhysAddr) -> *mut PageTable {
    (boot::hhdm_offset() + phys.as_u64()) as *mut PageTable
}

/// Allocates a zeroed frame for a page table, or `None` if physical memory ran out.
///
/// The zeroing is done, as far as any other core can see, before this returns
/// ([`zeroed_before_linked`]): the caller links the table where another core's page walk
/// reads it with no lock (invariant M11).
fn try_alloc_table() -> Option<PhysFrame> {
    let frame = pmm::alloc_frame()?;
    // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps it.
    unsafe {
        core::ptr::write_bytes(
            (boot::hhdm_offset() + frame.as_u64()) as *mut u8,
            0,
            PAGE_SIZE as usize,
        )
    };
    zeroed_before_linked();
    Some(PhysFrame::containing_address(frame))
}

/// Called between the zeroing of a fresh frame and the store that links it where another
/// core can reach it with no lock held (a page-table entry the hardware walks): keeps the
/// compiler from moving the link above the zeroing, and from dropping the zeroing as a store
/// that something later overwrites (the mapper clears a new table again after linking it).
/// x86 itself keeps one core's stores in order as other cores see them, so a compiler fence
/// is all it takes (what Linux's `smp_wmb` is on x86, in `pmd_install`).
#[inline(always)]
pub fn zeroed_before_linked() {
    atomic::compiler_fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    vm::publish();
}

/// Allocates a zeroed frame for a page table. Panics if physical memory ran out.
#[cfg(target_arch = "x86_64")]
fn alloc_table() -> PhysFrame {
    try_alloc_table().expect("vmm: out of frames for a page table")
}

/// Builds the kernel address space and switches to it.
pub fn init() {
    assert!(KERNEL.get().is_none(), "vmm::init called twice");
    #[cfg(target_arch = "aarch64")]
    let pml4 = vm::kernel();
    #[cfg(target_arch = "x86_64")]
    let pml4 = {
        // SAFETY: NX is supported by every CPU we target (QEMU `-cpu max`); enabling it only gives
        // the NO_EXECUTE page bit its meaning and changes no existing mapping.
        unsafe { Efer::update(|f| f.insert(EferFlags::NO_EXECUTE_ENABLE)) };

        let limine = vm::current();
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
        pml4
    };
    let space = AddressSpace {
        pml4,
        frames: None,
        active: None,
        mappings: LinkedList::new(),
    };
    #[cfg(target_arch = "x86_64")]
    space.activate();
    KERNEL_PML4.store(vm::current().start_address().as_u64(), Ordering::Relaxed);
    KERNEL.call_once(|| IrqSpinLock::new(space));
    kok!(tag: "vmm", "kernel address space ready");
}

/// The physical address of the kernel address space's PML4 (what a core loads into CR3 to
/// run on the kernel's page tables).
#[cfg(target_arch = "x86_64")]
pub fn kernel_pml4() -> PhysAddr {
    let pml4 = KERNEL_PML4.load(Ordering::Relaxed);
    assert!(pml4 != 0, "vmm: used before init");
    PhysAddr::new(pml4)
}

/// The kernel address space.
pub fn kernel() -> &'static IrqSpinLock<AddressSpace> {
    KERNEL.get().expect("vmm: used before init")
}

/// Makes the address space with root `to` — or, for `None`, the kernel address space — the
/// active one on the running core, unless it already is; `from` is the one the outgoing thread
/// ran on (`None` for a kernel thread). The scheduler calls this on every switch, so a kernel
/// thread never keeps a user address space (that may be freed later) in CR3.
///
/// The running core joins `to`'s set of active cores *before* it writes CR3, and leaves
/// `from`'s *after* (see [`Active`]): an unmap that reads the set and misses this core finds
/// its page-table change already made when this core first walks the new tables.
///
/// # Safety
///
/// Interrupts are off. `from` and `to` come from address spaces that are alive (the caller
/// keeps them alive while they are active), and `from` is the address space whose set of
/// active cores this core is in, if any.
pub unsafe fn switch_to(from: Option<Root>, to: Option<Root>) {
    let target = match to {
        Some(root) => root.pml4,
        None => PhysFrame::containing_address(PhysAddr::new(KERNEL_PML4.load(Ordering::Relaxed))),
    };
    let bit = 1u64 << percpu::index();
    if let Some(to) = to
        && from != Some(to)
    {
        // SAFETY: the caller keeps the address space alive, and with it its mask.
        let active = unsafe { to.active.as_ref() };
        // SeqCst, a locked read-modify-write: the bit is visible to every core before this
        // core loads CR3 and walks the tables (it pairs with the fence of `active_cores`).
        active.fetch_or(bit, Ordering::SeqCst);
    }
    if vm::current() != target {
        // SAFETY: `target` is a live PML4 (the kernel's, or one owned by an address space the
        // caller keeps alive while it is active); every PML4 shares the kernel half, so the
        // running code and data stay mapped.
        unsafe { vm::activate(target) };
    }
    if let Some(from) = from
        && Some(from) != to
    {
        // SAFETY: as above.
        let active = unsafe { from.active.as_ref() };
        // After the CR3 write (serializing; the asm is a compiler barrier too): this core
        // holds no translation of `from` any more once another core can see the bit clear.
        active.fetch_and(!bit, Ordering::Release);
    }
}

impl AddressSpace {
    /// A fresh user address space of `job`: empty lower half, kernel half shared with the
    /// kernel. `None` if there is no free frame for its PML4, or the job has no room for it.
    pub fn new_user(job: &Arc<Job>) -> Option<AddressSpace> {
        let charge = Job::charge(job, ChargeKind::Frames, 1).ok()?;
        let counts = heap::charging(job, ACTIVE_HEADROOM, || {
            Arc::new(Counts {
                cores: AtomicU64::new(0),
                resident: AtomicU64::new(0),
            })
        })
        .ok()?;
        // On `None` the charge and the mask are dropped, released.
        let pml4 = try_alloc_table()?;
        #[cfg(target_arch = "x86_64")]
        {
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
        }
        Some(AddressSpace {
            pml4,
            frames: Some(charge),
            active: Some(Active { counts }),
            mappings: LinkedList::new(),
        })
    }

    fn is_user(&self) -> bool {
        self.frames.is_some()
    }

    /// The PML4 and the set of active cores, for [`switch_to`]; it never changes. User
    /// address spaces only (the kernel's is `switch_to(_, None)`).
    pub fn root(&self) -> Root {
        let active = self
            .active
            .as_ref()
            .expect("vmm: root of the kernel address space");
        Root {
            pml4: self.pml4,
            active: NonNull::from(&active.counts.cores),
        }
    }

    /// Its resident pages, to read without the lock (user address spaces only).
    pub fn resident(&self) -> Resident {
        let active = self
            .active
            .as_ref()
            .expect("vmm: resident pages of the kernel address space");
        Resident(active.counts.clone())
    }

    /// Counts `n` more resident pages (`gained`) or fewer; nothing in the kernel address
    /// space. Under the `&mut self` borrow of every path that changes a leaf entry.
    fn count_resident(&self, n: u64, gained: bool) {
        if let Some(active) = &self.active
            && n != 0
        {
            // Relaxed: a count; the borrow orders every change of it.
            if gained {
                active.counts.resident.fetch_add(n, Ordering::Relaxed);
            } else {
                active.counts.resident.fetch_sub(n, Ordering::Relaxed);
            }
        }
    }

    /// The user pages mapped present in this address space by a walk of its page tables,
    /// leaving out the pages of every record whose object is device memory (ktest builds):
    /// what [`resident`](Self::resident) must read. Also checks that a page carries
    /// [`DEVICE`] exactly when it lies in such a record.
    #[cfg(feature = "ktest")]
    pub fn resident_by_walk(&self) -> u64 {
        let device = |at: u64| {
            self.mappings
                .iter()
                .any(|m| m.range().contains(&at) && m.object.object().is_physical())
        };
        let mut pages = 0;
        let mut walk = |at: u64, raw: u64| {
            let flagged = raw & DEVICE.bits() != 0;
            assert_eq!(
                flagged,
                device(at),
                "vmm: the device bit of the page at {at:#x}"
            );
            if !flagged {
                pages += 1;
            }
        };
        let pml4 = self.pml4.start_address();
        walk_present(pml4, 4, 0, 0..256, &mut walk);
        pages
    }

    /// The cores that have this address space loaded, for a shootdown after a page-table
    /// change (0 for the kernel address space, whose changes go to every core). The fence
    /// orders the change before the read: a core that joins later (see [`switch_to`]) walks
    /// the changed tables, and a core this read misses has not loaded them yet.
    fn active_cores(&self) -> u64 {
        atomic::fence(Ordering::SeqCst);
        self.active
            .as_ref()
            .map_or(0, |a| a.counts.cores.load(Ordering::SeqCst))
    }

    /// Marks this address space active on the cores of `mask` as well (ktest builds): as if
    /// they had it loaded, so that an unmap shoots them down.
    #[cfg(feature = "ktest")]
    pub fn mark_active(&self, mask: u64) {
        if let Some(active) = &self.active {
            active.counts.cores.fetch_or(mask, Ordering::SeqCst);
        }
    }

    /// The page tables under `pml4`, the PML4 frame of an address space; the exclusive borrow
    /// of that field stands for exclusive access to the address space.
    #[cfg(target_arch = "x86_64")]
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
    /// job first. On error the page is freed and its charge released; page tables created on
    /// the way stay with the address space, charged to its job, until it is dropped.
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
        // Another thread of the process may read the page the moment its entry is written.
        zeroed_before_linked();
        self.map_page(virt, frame, flags).inspect_err(|_| {
            pmm::free_frame(frame);
            if let Some(charge) = self.frames.as_mut() {
                charge.shrink(1);
            }
        })?;
        Ok(frame)
    }

    /// Maps the 4 KiB page at `virt` to the frame at `phys` in the kernel address space.
    /// Intermediate tables are created as needed. Fails with `Unaligned` if `virt` or `phys`
    /// is not page aligned.
    ///
    /// Kernel address space only (heap, kernel stacks, MMIO): a user address space takes pages
    /// only through [`map_new`](Self::map_new) and [`map_object`](Self::map_object), which
    /// charge them. Panics on a user address space.
    pub fn map(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        assert!(
            !self.is_user(),
            "vmm: raw map in a user address space (use map_new or map_object)"
        );
        self.map_page(virt, phys, flags)
    }

    /// Maps the 4 KiB page at `virt` to the frame at `phys`. Intermediate tables are created as
    /// needed and become user accessible when `flags` contains `USER_ACCESSIBLE`; in a user
    /// address space they are charged to its job, and `virt` must lie below `USER_TOP`.
    #[cfg(target_arch = "aarch64")]
    fn map_page(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        if (virt.as_u64() | phys.as_u64()) & (PAGE_SIZE - 1) != 0 {
            return Err(MapError::Unaligned);
        }
        if self.is_user() && virt.as_u64() >= USER_TOP {
            return Err(MapError::NotUserAddress);
        }
        assert!(
            !flags.contains(PageTableFlags::WRITABLE) || flags.contains(PageTableFlags::NO_EXECUTE)
        );
        let mut table = self.pml4.start_address();
        for index in [virt.p4_index(), virt.p3_index(), virt.p2_index()] {
            let slot = (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *mut u64;
            // SAFETY: this address space owns the table and serializes writers.
            let raw = unsafe { slot.read_volatile() };
            if raw & 1 == 0 {
                table = PmmFrames(self.frames.as_mut())
                    .allocate_frame()
                    .ok_or(MapError::OutOfFrames)?
                    .start_address();
                unsafe { slot.write_volatile(table.as_u64() | 3) };
                vm::publish();
            } else if vm::block(raw) {
                return Err(MapError::HugePage);
            } else {
                table = PhysAddr::new(raw & ENTRY_ADDR_MASK)
            }
        }
        let slot = self.entry_4k(virt).expect("just allocated tables");
        // SAFETY: the walk above verified every parent.
        if unsafe { slot.read_volatile() } & 1 != 0 {
            return Err(MapError::AlreadyMapped);
        }
        let new = vm::leaf(phys, flags);
        unsafe { slot.write_volatile(new) };
        vm::publish();
        self.count_resident(u64::from(counts_resident(new)), true);
        Ok(())
    }
    #[cfg(target_arch = "x86_64")]
    fn map_page(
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
                self.count_resident(u64::from(counts_resident(flags.bits())), true);
                Ok(())
            }
            Err(MapToError::PageAlreadyMapped(_)) => Err(MapError::AlreadyMapped),
            Err(MapToError::FrameAllocationFailed) => Err(MapError::OutOfFrames),
            Err(MapToError::ParentEntryHugePage) => Err(MapError::HugePage),
        }
    }

    /// Removes the 4 KiB mapping at `virt` from the kernel address space, flushes its TLB
    /// entry and returns the frame it mapped (the caller decides whether to free it).
    ///
    /// The flush is the running core's only: before the caller frees the frame or reuses the
    /// address, it shoots the page down on every core (`tlb::shootdown(tlb::all_cores(), ..)`,
    /// after releasing the kernel lock), as `kstack::free` does.
    ///
    /// Kernel address space only: a user address space gives pages back only through
    /// [`unmap_object`](Self::unmap_object), or by being dropped. Panics on a user address
    /// space.
    pub fn unmap(&mut self, virt: VirtAddr) -> Result<PhysAddr, UnmapError> {
        assert!(
            !self.is_user(),
            "vmm: raw unmap in a user address space (use unmap_object)"
        );
        self.unmap_page(virt)
    }

    /// Maps the 4 KiB page at `virt` to `phys` with `flags` and the PAT bit set (a memory type
    /// of PAT entry 4–7, [`CacheType::pat`]), as [`map_page`](Self::map_page) does otherwise.
    /// The mapper writes the entry not present (it refuses bit 7 in a 4 KiB entry, taking it
    /// for the huge-page bit), and the whole entry is then written at once, so the page is
    /// never present with another memory type.
    #[cfg(target_arch = "x86_64")]
    fn map_page_with_pat(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        self.map_page(virt, phys, flags - PageTableFlags::PRESENT)?;
        let entry = self
            .entry_4k(virt)
            .expect("vmm: the tables of a page just mapped are present");
        let raw = phys.as_u64() | (flags | PageTableFlags::PRESENT).bits() | PAT_4K;
        // SAFETY: the entry of a page this address space just mapped (not present), in one of
        // its page tables, which the `&mut self` borrow lets only us write. An aligned 8-byte
        // write is atomic, so a page walk sees the old entry or the new one.
        unsafe { entry.write_volatile(raw) };
        vm::invalidate_page(virt);
        self.count_resident(u64::from(counts_resident(raw)), true);
        Ok(())
    }

    /// Removes the 4 KiB mapping at `virt`, flushes its TLB entry and returns the frame it
    /// mapped. A user address space never unmaps at or above `USER_TOP`: that is the shared
    /// kernel half.
    #[cfg(target_arch = "aarch64")]
    fn unmap_page(&mut self, virt: VirtAddr) -> Result<PhysAddr, UnmapError> {
        if virt.as_u64() & (PAGE_SIZE - 1) != 0 {
            return Err(UnmapError::Unaligned);
        }
        if self.is_user() && virt.as_u64() >= USER_TOP {
            return Err(UnmapError::NotMapped);
        }
        let slot = self.entry_4k(virt).ok_or(UnmapError::NotMapped)?;
        // SAFETY: owned leaf, serialized against other writers.
        let raw = unsafe { slot.read_volatile() };
        if raw & 1 == 0 {
            return Err(UnmapError::NotMapped);
        }
        unsafe { slot.write_volatile(0) };
        vm::invalidate_page(virt);
        self.count_resident(u64::from(counts_resident(raw)), false);
        Ok(PhysAddr::new(raw & ENTRY_ADDR_MASK))
    }
    #[cfg(target_arch = "x86_64")]
    fn unmap_page(&mut self, virt: VirtAddr) -> Result<PhysAddr, UnmapError> {
        let page = Page::<Size4KiB>::from_start_address(virt).map_err(|_| UnmapError::Unaligned)?;
        if self.is_user() && virt.as_u64() >= USER_TOP {
            return Err(UnmapError::NotMapped);
        }
        // A page with the PAT bit ([`map_page_with_pat`](Self::map_page_with_pat)): the mapper
        // would take bit 7 for a huge page and refuse it, so the entry is cleared here.
        let mut old = 0;
        if let Some(entry) = self.entry_4k(virt) {
            // SAFETY: as in `map_page_with_pat`: an entry of our own tables, read and written
            // under the `&mut self` borrow.
            let raw = unsafe { entry.read_volatile() };
            if raw & PageTableFlags::PRESENT.bits() != 0 && raw & PAT_4K != 0 {
                // SAFETY: as above; the aligned write is atomic.
                unsafe { entry.write_volatile(0) };
                vm::invalidate_page(virt);
                self.count_resident(u64::from(counts_resident(raw)), false);
                return Ok(PhysAddr::new(raw & ENTRY_ADDR_MASK));
            }
            old = raw;
        }
        match Self::mapper(&mut self.pml4).unmap(page) {
            Ok((frame, flush)) => {
                flush.flush();
                // The entry read above is the one the mapper cleared (present, or it fails).
                self.count_resident(u64::from(counts_resident(old)), false);
                Ok(frame.start_address())
            }
            Err(
                MapperUnmapError::PageNotMapped
                | MapperUnmapError::ParentEntryHugePage
                | MapperUnmapError::InvalidFrameAddress(_),
            ) => Err(UnmapError::NotMapped),
        }
    }

    /// Maps the whole memory object `object` at `start` (user address spaces only), readable
    /// by user code, plus writable or executable as `access` says, with the object's memory
    /// type ([`MemoryObject::cache_type`]): a physical object (device memory) uncached, with
    /// `NO_CACHE | WRITE_THROUGH`; the framebuffer as the kernel's own mapping of it; anything
    /// else write-back. Each page maps the object's frame,
    /// which stays the object's; the mapping holds the object until it is removed by
    /// [`unmap_object`](Self::unmap_object) or the address space is dropped.
    ///
    /// A fill-on-touch object (`memory`) is mapped with the pages it has so far, which may be
    /// none: the range is the mapping's all the same, and a page appears in it when it is
    /// first touched ([`fill`](Self::fill)).
    ///
    /// Fails with `Unaligned` if `start` is not page aligned, `NotUserAddress` if the range
    /// does not end at or below `USER_TOP`, `AlreadyMapped` if any page of it is mapped
    /// already (by a memory object, whether that page is there or not, or by the address
    /// space itself), `WriteExecute` if the
    /// object would be writable and executable at once (it counts the mapping from here on,
    /// see [`MemoryObject::mapped`]), `OutOfMemory` if the job has no room for the mapping's
    /// record, `OutOfFrames` if it has none for a page table, and `Killed` if the calling thread
    /// is killed meanwhile (checked every [`KILL_CHECK_PAGES`] pages). On error nothing is mapped,
    /// the record is gone (and the object no longer counts it) and its charge released; page
    /// tables created on the way stay with the address space (as for `map_new`). The pages
    /// mapped before the error are shot down on every core that has the address space loaded,
    /// as any unmap is, so it is called with interrupts on (under the address-space lock, which
    /// is never taken with them off).
    pub fn map_object(
        &mut self,
        start: VirtAddr,
        object: &Arc<MemoryObject>,
        access: Access,
    ) -> Result<(), MapError> {
        self.map_object_as(start, object, access, false)
    }

    /// Maps the fill-on-touch `object` at `start` as the program's main stack: readable and
    /// writable, as [`map_object`](Self::map_object) does (its errors and rules), with the
    /// mapping tagged as the main stack ([`OnTouchMapping::is_main_stack`]). The loader's;
    /// no page goes in until the program touches one.
    pub fn map_main_stack(
        &mut self,
        start: VirtAddr,
        object: &Arc<MemoryObject>,
    ) -> Result<(), MapError> {
        assert!(
            object.is_on_touch(),
            "vmm: a main stack is a fill-on-touch object"
        );
        self.map_object_as(start, object, Access::ReadWrite, true)
    }

    /// [`map_object`](Self::map_object), with the mapping's main-stack tag.
    fn map_object_as(
        &mut self,
        start: VirtAddr,
        object: &Arc<MemoryObject>,
        access: Access,
        main_stack: bool,
    ) -> Result<(), MapError> {
        let Some(frames) = self.frames.as_ref() else {
            panic!("vmm: map_object in the kernel address space");
        };
        let start = start.as_u64();
        if !start.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        match start.checked_add(object.size()) {
            Some(end) if end <= USER_TOP => {}
            _ => return Err(MapError::NotUserAddress),
        }
        // `start + i * PAGE_SIZE < USER_TOP`, so each page address is canonical.
        let page = |i: u64| VirtAddr::new(start + i * PAGE_SIZE);
        let pages = object.page_count();
        // The whole range of a mapping is taken, whether its pages are there or not: a page
        // of a fill-on-touch mapping that was never touched has no entry in the page tables,
        // so the walk below would not see it.
        if self.mapping_overlaps(start..start + object.size()) {
            return Err(MapError::AlreadyMapped);
        }
        // Every walk over the pages stops for a kill (L6.8): an object can be very large.
        let killed_at = |i: u64| i.is_multiple_of(KILL_CHECK_PAGES) && crate::sched::killed();
        for i in 0..pages {
            if killed_at(i) {
                return Err(MapError::Killed);
            }
            if self.translate(page(i)).is_some() {
                return Err(MapError::AlreadyMapped);
            }
        }
        // Counted before any page is mapped: from here on no other space can map the object
        // so that it is writable and executable at once. On error it is dropped (with `entry`
        // once that holds it) after the pages are out again.
        let mapped = object.mapped(access).map_err(|_| MapError::WriteExecute)?;
        // The list entry is allocated here, for the address space's job; it joins `mappings`
        // once every page is in.
        let mut entry = heap::charging(frames.job(), MAPPING_HEADROOM, || {
            let mut entry = LinkedList::new();
            entry.push_back(Mapping {
                start,
                object: mapped,
                first_page: 0,
                pages,
                main_stack,
                loader: false,
            });
            entry
        })
        .map_err(|_| MapError::OutOfMemory)?;
        let mut flags = access_flags(access);
        if object.is_on_touch() {
            // Only the pages the object has so far (always write-back); the rest appear by
            // `fill`. On error whatever went in is taken out again, and shot down as below.
            if let Err(e) = self.map_present(start, object, flags) {
                self.unmap_present(start, pages);
                tlb::shootdown(self.active_cores(), user_range(start, object.size()));
                return Err(e);
            }
            self.insert(&mut entry);
            return Ok(());
        }
        // Device memory uncached, so every access reaches the device in order; the framebuffer
        // as the kernel's own mapping of it (no page is mapped with two memory types); RAM
        // write-back.
        let cache = object.cache_type();
        flags |= cache.flags();
        if object.is_physical() {
            flags |= DEVICE;
        }
        for i in 0..pages {
            #[cfg(feature = "ktest")]
            if i == KILL_MAP_AT.load(Ordering::SeqCst) {
                crate::sched::kill(&crate::sched::current());
            }
            let mapped = if killed_at(i) {
                Err(MapError::Killed)
            } else if cache.pat() {
                #[cfg(target_arch = "x86_64")]
                {
                    self.map_page_with_pat(page(i), object.frame(i), flags)
                }
                #[cfg(target_arch = "aarch64")]
                unreachable!()
            } else {
                self.map_page(page(i), object.frame(i), flags)
            };
            if let Err(e) = mapped {
                for done in 0..i {
                    self.unmap_page(page(done))
                        .expect("vmm: a page just mapped is mapped");
                }
                // Another thread of the process, on another core, may have touched the pages
                // meanwhile and cached their translations: shoot them down like any unmap
                // (under the address-space lock, so with interrupts on; see `tlb`).
                tlb::shootdown(self.active_cores(), page(0)..page(i));
                return Err(e);
            }
        }
        self.insert(&mut entry);
        Ok(())
    }

    /// Removes the memory-object mapping that starts at `start`: takes its pages out of the
    /// page tables, shoots them down on every core that has this address space loaded
    /// (`tlb::shootdown`, which waits until each has), then drops its record and returns the
    /// object, whose frames are untouched. So the object can die, and stop counting the
    /// mapping as writable or executable (see `memory`), only once no core still translates
    /// to its frames. A mapping here is one record: the whole object as
    /// [`map_object`](Self::map_object) mapped it, or what the range calls left or made
    /// (invariant M13). `NotMapped` if no record starts at `start`, or the one that does is
    /// the loader's (pages the program was loaded with are never unmapped, the address
    /// space's own included).
    ///
    /// Waits for the shootdown with interrupts on: called under the address-space lock, which
    /// is never taken with interrupts off (see `tlb`'s docs).
    pub fn unmap_object(&mut self, start: VirtAddr) -> Result<Arc<MemoryObject>, UnmapError> {
        let start = start.as_u64();
        let i = self
            .mappings
            .iter()
            .position(|m| m.start == start && !m.loader)
            .ok_or(UnmapError::NotMapped)?;
        let mut tail = self.mappings.split_off(i);
        let mapping = tail.pop_front().expect("vmm: the mapping found above");
        self.mappings.append(&mut tail);
        self.unmap_pages(&mapping);
        tlb::shootdown(
            self.active_cores(),
            user_range(start, mapping.pages * PAGE_SIZE),
        );
        Ok(mapping.object.object().clone())
    }

    /// Takes the pages of `mapping` out of the page tables. Every page of an ordinary
    /// object's record is there (whatever the range calls did: they cut records, and never
    /// leave one with a page missing); of a fill-on-touch object's, whatever pages were filled
    /// through this mapping or were there when it was made, which only the page tables know
    /// (the object may have pages this mapping never saw, and the mapping none at all): so
    /// that goes by the page tables alone and expects nothing
    /// ([`unmap_present`](Self::unmap_present)).
    fn unmap_pages(&mut self, mapping: &Mapping) {
        let object = mapping.object.object();
        if object.is_on_touch() {
            self.unmap_present(mapping.start, mapping.pages);
            return;
        }
        for i in 0..mapping.pages {
            let page = VirtAddr::new(mapping.start + i * PAGE_SIZE);
            self.unmap_page(page)
                .expect("vmm: a memory-object mapping stays mapped");
        }
    }

    /// Puts the record in `entry` (a list of one) among the others, in the order of their
    /// addresses. Nothing is allocated: the list entry moves.
    fn insert(&mut self, entry: &mut LinkedList<Mapping>) {
        let Some(start) = entry.front().map(|m| m.start) else {
            return;
        };
        let at = self
            .mappings
            .iter()
            .position(|m| m.start > start)
            .unwrap_or(self.mappings.len());
        let mut after = self.mappings.split_off(at);
        self.mappings.append(entry);
        self.mappings.append(&mut after);
    }

    /// Maps `pages` pages of `object`, from its page `first_page` on, at `start`
    /// (`vmo_map_range`, invariant M13): readable by user code, plus writable or executable
    /// as `access` says, with the object's memory type, as
    /// [`map_object`](Self::map_object) maps a whole object. The pages get a record of
    /// their own, which holds the object.
    ///
    /// Without `replace` the range must be free: `Invalid` if a record covers any address of
    /// it or any page of it is mapped. With `replace` the pages of the program's own
    /// mappings in the range are taken out first, in this same hold of the address-space
    /// lock, as [`unmap_range`](Self::unmap_range) takes them (and refuses what it refuses:
    /// a page the loader made, a record of the loader's, part of a fill-on-touch mapping),
    /// and the records taken out whole are returned for the caller to drop once it has
    /// released the lock. No other thread of the process ever finds a page of the range
    /// missing in between, when `object` is not fill-on-touch: each page-table entry goes
    /// from the old page to the new one in one store.
    ///
    /// A fill-on-touch object is mapped whole or not at all (`Invalid` unless `first_page`
    /// is 0 and `pages` is all of it), and none of its pages goes in here: each appears when
    /// it is first touched ([`fill`](Self::fill)), the ones the object already has too.
    ///
    /// `Invalid` also if `start` is not page aligned, `pages` is 0, or the range does not
    /// lie in user space or inside the object, and if the object would be writable and
    /// executable at once (it is counted before anything is taken out, so a mapping that
    /// this call replaces still counts against the new one). `NoMemory` if the job has no
    /// room for the record, for the record of what is left of a mapping the range lies
    /// inside, or for a page table. The kill error if the calling thread was killed. **On
    /// any error nothing has changed**: every check, every record and every page table is
    /// made before the first change (a page table made on the way stays, charged, as after
    /// any failed mapping), and nothing after that point fails.
    ///
    /// A killed thread stops in the walks before the first change (checked every
    /// [`KILL_CHECK_PAGES`] steps). Without `replace` it also stops while the pages go in,
    /// and takes out what went in; with `replace` the change, once begun, runs to its end:
    /// half a replacement would leave pages that belong to no record. It is as long as the
    /// range, which lies inside one object.
    ///
    /// **Order (invariant M4).** The entries are written; then, if any page was mapped
    /// there before, the range is shot down on every core that has the address space
    /// loaded; only then do the records taken out stop counting on their objects
    /// ([`MappedObject::uncount`]), and only after the lock is released can an object die.
    /// Waits for the shootdown with interrupts on, as `unmap_object` does.
    pub fn map_range(
        &mut self,
        start: u64,
        object: &Arc<MemoryObject>,
        first_page: u64,
        pages: u64,
        access: Access,
        replace: bool,
    ) -> Result<Removed, Error> {
        self.map_range_as(start, object, first_page, pages, access, replace, false)
    }

    /// Maps `pages` pages of `object`, from its page `first_page` on, at `start`, as the
    /// loader maps the pages of a program's file that it shares instead of copying (phase
    /// 7.7): read-only or executable, never writable, and with the record tagged as the
    /// loader's, so that no range call replaces, unmaps or cuts it, and `vmo_unmap` does
    /// not take it (invariant M13). The range must be free. Errors as
    /// [`map_range`](Self::map_range) without `replace`.
    pub fn map_loaded(
        &mut self,
        start: u64,
        object: &Arc<MemoryObject>,
        first_page: u64,
        pages: u64,
        access: Access,
    ) -> Result<(), Error> {
        assert!(
            access != Access::ReadWrite && !object.is_on_touch(),
            "vmm: the loader shares pages read-only or executable"
        );
        // Nothing was replaced, so nothing is returned to drop.
        self.map_range_as(start, object, first_page, pages, access, false, true)
            .map(drop)
    }

    /// [`map_range`](Self::map_range), with the record's loader tag.
    #[allow(clippy::too_many_arguments)]
    fn map_range_as(
        &mut self,
        start: u64,
        object: &Arc<MemoryObject>,
        first_page: u64,
        pages: u64,
        access: Access,
        replace: bool,
        loader: bool,
    ) -> Result<Removed, Error> {
        assert!(self.is_user(), "vmm: map_range in the kernel address space");
        match first_page.checked_add(pages) {
            Some(last) if pages != 0 && last <= object.page_count() => {}
            _ => return Err(Error::Invalid),
        }
        // `pages` is within the object, so the product cannot overflow.
        let len = pages * PAGE_SIZE;
        let end = user_end(start, len)?;
        let on_touch = object.is_on_touch();
        if on_touch && pages != object.page_count() {
            return Err(Error::Invalid);
        }
        self.survey(
            start,
            end,
            if replace {
                Survey::Removable
            } else {
                Survey::Free
            },
        )?;
        // Counted before anything changes: from here on no other space can map the object so
        // that it is writable and executable at once. On an error below it is dropped (with
        // `entry` once that holds it), and nothing was mapped by it.
        let mapped = object.mapped(access).map_err(|_| Error::Invalid)?;
        let mut entry = self.record(Mapping {
            start,
            object: mapped,
            first_page,
            pages,
            main_stack: false,
            loader,
        })?;
        let mut tail = if replace {
            self.tail_record(end, |m| m.start < start)?
        } else {
            LinkedList::new()
        };
        if !on_touch {
            self.ensure_tables(start, pages)?;
        }
        if crate::sched::killed() {
            return Err(wait::KILLED);
        }

        // From here on nothing fails, but a kill without `replace` (below).
        let (mut removed, mut gone) = (LinkedList::new(), 0);
        if replace {
            self.cut_at(end, &mut tail);
            // A fill-on-touch object puts no page in: the old ones are cleared. Any other
            // writes every entry of the range, the old pages' among them.
            (removed, gone) = self.cut_records(start, end, on_touch);
        }
        if !on_touch {
            let pml4 = self.pml4.start_address();
            // Device memory uncached, the framebuffer as the kernel's own mapping of it,
            // RAM write-back: as `map_object`.
            let cache = object.cache_type();
            let device = if object.is_physical() {
                DEVICE
            } else {
                PageTableFlags::empty()
            };
            let flags = (access_flags(access) | cache.flags() | device).bits();
            #[cfg(target_arch = "x86_64")]
            let flags = flags | if cache.pat() { PAT_4K } else { 0 };
            for i in 0..pages {
                #[cfg(feature = "ktest")]
                if i == KILL_MAP_AT.load(Ordering::SeqCst) {
                    crate::sched::kill(&crate::sched::current());
                }
                if !replace && i.is_multiple_of(KILL_CHECK_PAGES) && crate::sched::killed() {
                    // Nothing was there before: what went in comes out, and is shot down
                    // like any unmap (another thread may have touched it meanwhile).
                    if i != 0 {
                        // SAFETY: our own PML4, borrowed mutably; the pages lie in the range.
                        let (_, resident) = unsafe { clear_present(pml4, start, i) };
                        self.count_resident(resident, false);
                        tlb::shootdown(self.active_cores(), user_range(start, i * PAGE_SIZE));
                    }
                    return Err(wait::KILLED);
                }
                // Inside the range, which ends at or below `USER_TOP`: canonical.
                let virt = VirtAddr::new(start + i * PAGE_SIZE);
                // SAFETY: our own PML4.
                let slot = unsafe { entry_4k_under(pml4, virt) }
                    .expect("vmm: the page tables of the range were just made");
                #[cfg(target_arch = "x86_64")]
                let new = object.frame(first_page + i).as_u64() | flags;
                #[cfg(target_arch = "aarch64")]
                let new = {
                    let frame = object.frame(first_page + i);
                    if !access_flags(access).contains(PageTableFlags::NO_EXECUTE) {
                        vm::sync_code(frame)
                    }
                    vm::leaf(frame, PageTableFlags::from_bits_truncate(flags))
                };
                // SAFETY: an entry of our own tables, read and written under the `&mut self`
                // borrow. The aligned write is atomic: a page walk on another core sees the
                // old page or the new one, never none.
                let old = unsafe { slot.read_volatile() };
                if old & PageTableFlags::PRESENT.bits() != 0 {
                    gone += 1;
                }
                // SAFETY: as above.
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    slot.write_volatile(new)
                };
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    vm::replace(slot, old, new)
                };
                self.count_resident(u64::from(counts_resident(old)), false);
                self.count_resident(u64::from(counts_resident(new)), true);
            }
        }
        self.insert(&mut entry);
        if gone != 0 {
            tlb::shootdown(self.active_cores(), user_range(start, len));
            // A fill-on-touch mapping's pages may have been among them, replaced by a
            // mapping with no page yet: to a copy under a lock on another thread that is a
            // give-back (see `give_backs`). Relaxed: a count, ordered by this lock.
            #[cfg(feature = "ktest")]
            if on_touch {
                GIVE_BACKS.fetch_add(1, Ordering::Relaxed);
            }
        }
        // The new pages are there, by another walk (ktest builds).
        #[cfg(feature = "ktest")]
        for i in 0..pages {
            let there = self.translate(VirtAddr::new(start + i * PAGE_SIZE));
            assert!(
                if on_touch {
                    there.is_none()
                } else {
                    there.is_some_and(|(frame, _)| frame == object.frame(first_page + i))
                },
                "vmm: a page of a range just mapped is not the object's"
            );
        }
        for old in removed.iter_mut() {
            old.object.uncount();
        }
        Ok(Removed { _records: removed })
    }

    /// Takes the pages of `start..start + len` out of every memory-object mapping of the
    /// program's own (`vm_unmap`, invariant M13). A record that lies wholly inside the range
    /// goes; one that reaches out of it is cut, and what is left of it stays a record that
    /// holds the object, counted by its own access (one the range lies inside becomes two).
    /// Addresses of the range that nothing maps are no error. The records that went are
    /// returned, for the caller to drop once it has released the address-space lock: an
    /// object's frames go back when its last record and its last handle are gone.
    ///
    /// `Invalid` if the range is not page aligned, is empty or does not lie in user space;
    /// if a page of it is one the program was loaded with (a page of the address space's
    /// own, [`map_new`](Self::map_new), or of a record of the loader's,
    /// [`map_loaded`](Self::map_loaded)); or if it holds part of a fill-on-touch mapping
    /// and not all of it (such a mapping is never cut: invariant M8's fills and give-backs
    /// go by whole mappings). `NoMemory` if the range lies inside one record and the job
    /// has no room for the record of what is left after it. The kill error if the calling
    /// thread was killed while the range was checked (every [`KILL_CHECK_PAGES`] steps;
    /// a stretch with no page table is one step, whatever its size). **On any error
    /// nothing has changed.** Once the checks have passed the call runs to its end: it is
    /// as long as what the program has mapped in the range.
    ///
    /// **Order (invariant M4).** (1) The entries are cleared; (2) the range is shot down on
    /// every core that has the address space loaded, which returns once each has dropped
    /// its translations (skipped only if no entry was cleared: nothing was translated);
    /// (3) the records that went stop counting on their objects, as writable or executable
    /// too; (4) the caller releases the lock, and only then can an object die and free a
    /// frame. Waits for the shootdown with interrupts on, as `unmap_object` does.
    pub fn unmap_range(&mut self, start: u64, len: u64) -> Result<Removed, Error> {
        assert!(
            self.is_user(),
            "vmm: unmap_range in the kernel address space"
        );
        let end = user_end(start, len)?;
        self.survey(start, end, Survey::Removable)?;
        let mut tail = self.tail_record(end, |m| m.start < start)?;
        // From here on nothing fails.
        self.cut_at(end, &mut tail);
        let (mut removed, cleared) = self.cut_records(start, end, true);
        if cleared != 0 {
            tlb::shootdown(self.active_cores(), user_range(start, len));
        }
        // Nothing of the range is left in the page tables or the records (ktest builds).
        #[cfg(feature = "ktest")]
        {
            assert!(
                !self.mapping_overlaps(start..end),
                "vmm: a record still covers an unmapped range"
            );
            let mut at = start;
            while at < end {
                // `at < end <= USER_TOP`: canonical.
                match self.absent_span(VirtAddr::new(at)) {
                    Some(span) => at = (at / span + 1) * span,
                    None => panic!("vmm: a page of an unmapped range is still mapped"),
                }
            }
        }
        for old in removed.iter_mut() {
            old.object.uncount();
        }
        Ok(Removed { _records: removed })
    }

    /// Takes write away from every page of `start..start + len`, for good (`vm_protect`,
    /// invariant M14): pages of the program's own mappings and pages it was loaded with
    /// alike. Read and execute stay as they were, and a page that was not writable is left
    /// alone (so a record of the loader's, never writable, is never changed or cut). A
    /// writable record that lies wholly inside the range becomes a read-only one and stops
    /// counting as a writable mapping of its object; one that reaches out of the range is
    /// cut first, and the part outside stays writable, a record of its own. Nothing gives
    /// write back: only a new mapping, which needs `WRITE` on a handle, and never over a
    /// page the program was loaded with.
    ///
    /// `Invalid` if the range is not page aligned, is empty or does not lie in user space,
    /// if any page of it is not mapped, or if any page of it lies in a fill-on-touch
    /// mapping (whose pages come and go by touches and give-backs: there is nothing
    /// lasting to protect). `NoMemory` if the job has no room for the record of a part
    /// that is cut off (at most two). The kill error if the calling thread was killed
    /// while the range was checked (every [`KILL_CHECK_PAGES`] pages). **On any error
    /// nothing has changed**: the records are made before the first change. Once the
    /// checks have passed the call runs to its end, over pages that are all mapped.
    ///
    /// **Order (invariants M4, M14).** (1) Write is cleared in the page-table entries; (2)
    /// the range is shot down on every core that has the address space loaded, which
    /// returns once each has dropped its writable translations (skipped only if no entry
    /// was writable); (3) only then do the records stop counting as writable on their
    /// objects ([`MappedObject::lower`]). So an object can be mapped executable only once
    /// no core can still write it. Waits for the shootdown with interrupts on.
    pub fn protect_range(&mut self, start: u64, len: u64) -> Result<(), Error> {
        assert!(
            self.is_user(),
            "vmm: protect_range in the kernel address space"
        );
        let end = user_end(start, len)?;
        self.survey(start, end, Survey::Mapped)?;
        // The parts that stay writable, each a record of its own: made from the records as
        // they are now, both before either is used.
        let mut head = self.tail_record(start, Mapping::lowers)?;
        let mut tail = self.tail_record(end, Mapping::lowers)?;
        // From here on nothing fails. The cuts change nothing a program can see.
        self.cut_at(start, &mut head);
        self.cut_at(end, &mut tail);
        let pml4 = self.pml4.start_address();
        let writable = PageTableFlags::WRITABLE.bits();
        let mut lowered = 0u64;
        let mut at = start;
        while at < end {
            // `at < end <= USER_TOP`: canonical.
            let virt = VirtAddr::new(at);
            // SAFETY: our own PML4.
            if let Some(slot) = unsafe { entry_4k_under(pml4, virt) } {
                // SAFETY: an entry of our own tables, read and written under the `&mut self`
                // borrow; the aligned write is atomic. Only the hardware writes the entry
                // meanwhile (its accessed and dirty bits, which nothing here reads).
                unsafe {
                    let raw = slot.read_volatile();
                    if raw & PageTableFlags::PRESENT.bits() != 0 && raw & writable != 0 {
                        slot.write_volatile(vm::readonly(raw));
                        vm::invalidate_page(virt);
                        lowered += 1;
                    }
                }
            }
            at += PAGE_SIZE;
        }
        if lowered != 0 {
            tlb::shootdown(self.active_cores(), user_range(start, len));
        }
        // No page of the range is writable any more, by another walk (ktest builds).
        #[cfg(feature = "ktest")]
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            assert!(
                self.translate(VirtAddr::new(page))
                    .is_some_and(|(_, flags)| !flags.contains(PageTableFlags::WRITABLE)),
                "vmm: a page of a protected range is writable or missing"
            );
        }
        // Only now, with no writable translation left on any core.
        for m in self.mappings.iter_mut() {
            if start <= m.start && m.range().end <= end && m.lowers() {
                m.object.lower();
            }
        }
        Ok(())
    }

    /// Checks the range `start..end` (page aligned, in user space) for a range call, as
    /// `need` says, changing nothing: `Invalid` if it is not so. One pass over the records,
    /// which are in the order of their addresses, and over the page tables of the stretches
    /// between them, where a page that is there is one the program was loaded with (the
    /// address space's own: only [`map_new`](Self::map_new) maps a page without a record).
    /// The kill error if the calling thread was killed meanwhile.
    fn survey(&self, start: u64, end: u64, need: Survey) -> Result<(), Error> {
        // Where the pass has come to.
        let mut at = start;
        for m in &self.mappings {
            let theirs = m.range();
            if theirs.end <= start {
                continue;
            }
            if end <= theirs.start {
                break;
            }
            if at < theirs.start {
                self.survey_gap(at, theirs.start, need)?;
            }
            let whole = start <= theirs.start && theirs.end <= end;
            let on_touch = m.object.object().is_on_touch();
            let refused = match need {
                Survey::Free => true,
                Survey::Removable => m.loader || (on_touch && !whole),
                Survey::Mapped => on_touch,
            };
            if refused {
                return Err(Error::Invalid);
            }
            at = theirs.end.min(end);
        }
        if at < end {
            self.survey_gap(at, end, need)?;
        }
        Ok(())
    }

    /// [`survey`](Self::survey) for `from..to`, which no record covers: for `Free` and
    /// `Removable` no page of it may be there (a walk that takes a stretch with no page
    /// table in one step, so a range of any size costs what the page tables under it hold);
    /// for `Mapped` every page must be.
    fn survey_gap(&self, from: u64, to: u64, need: Survey) -> Result<(), Error> {
        let mut at = from;
        let mut steps = 0u64;
        while at < to {
            if steps.is_multiple_of(KILL_CHECK_PAGES) && crate::sched::killed() {
                return Err(wait::KILLED);
            }
            steps += 1;
            // `at < to <= USER_TOP`: canonical.
            match (self.absent_span(VirtAddr::new(at)), need) {
                (None, Survey::Mapped) => at += PAGE_SIZE,
                (Some(span), Survey::Free | Survey::Removable) => at = (at / span + 1) * span,
                (None, Survey::Free | Survey::Removable) | (Some(_), Survey::Mapped) => {
                    return Err(Error::Invalid);
                }
            }
        }
        Ok(())
    }

    /// `None` if the page at `virt` is mapped; otherwise how much around `virt` the entry
    /// that is not there stands for: 4 KiB for the page's own, 2 MiB, 1 GiB or 512 GiB for
    /// a table's. No page of that aligned stretch is mapped.
    fn absent_span(&self, virt: VirtAddr) -> Option<u64> {
        let levels = [
            (virt.p4_index(), 1u64 << 39),
            (virt.p3_index(), 1 << 30),
            (virt.p2_index(), 1 << 21),
            (virt.p1_index(), PAGE_SIZE),
        ];
        let mut table = self.pml4.start_address();
        for (index, span) in levels {
            let entry = (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *const u64;
            // SAFETY: as in `leaf`: a page-table frame reachable from our PML4, mapped by the
            // HHDM; a raw volatile read.
            let raw = unsafe { entry.read_volatile() };
            if raw & PageTableFlags::PRESENT.bits() == 0 {
                return Some(span);
            }
            // A huge page (a user address space has none) would be mapped pages.
            if span == PAGE_SIZE || vm::block(raw) {
                return None;
            }
            table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
        }
        unreachable!("a level-1 entry always ends the walk")
    }

    /// A list of one entry holding `mapping`, allocated for the address space's job
    /// ([`MAPPING_HEADROOM`]): `NoMemory` if the job has no room, and then `mapping` is
    /// dropped (its object no longer counts it).
    fn record(&self, mapping: Mapping) -> Result<LinkedList<Mapping>, Error> {
        // SeqCst: a test's switch.
        #[cfg(feature = "ktest")]
        if RECORDS_LEFT.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            (left != u64::MAX).then(|| left.saturating_sub(1))
        }) == Ok(0)
        {
            return Err(Error::NoMemory);
        }
        let frames = self
            .frames
            .as_ref()
            .expect("vmm: a record in the kernel address space");
        heap::charging(frames.job(), MAPPING_HEADROOM, || {
            let mut entry = LinkedList::new();
            entry.push_back(mapping);
            entry
        })
        .map_err(|_| Error::NoMemory)
    }

    /// The record of what lies from `at` on of the record that `at` cuts (one that begins
    /// before `at` and ends after it), if there is one and `wanted` says so: a second record
    /// of the same mapping, which holds the object and is counted again, by the same access
    /// ([`MappedObject::split`]). An empty list if there is none. `NoMemory` if the job has
    /// no room for it. The record it is cut from is not touched: [`cut_at`](Self::cut_at)
    /// ends that one at `at` and puts this one in, and until then an object is only counted
    /// once too often, which refuses nothing that was allowed.
    fn tail_record(
        &self,
        at: u64,
        wanted: impl Fn(&Mapping) -> bool,
    ) -> Result<LinkedList<Mapping>, Error> {
        let Some(m) = self
            .mappings
            .iter()
            .find(|m| m.start < at && at < m.range().end)
            .filter(|m| wanted(m))
        else {
            return Ok(LinkedList::new());
        };
        assert!(
            !m.loader && !m.object.object().is_on_touch(),
            "vmm: a record that is never cut"
        );
        let before = (at - m.start) / PAGE_SIZE;
        self.record(Mapping {
            start: at,
            object: m.object.split(),
            first_page: m.first_page + before,
            pages: m.pages - before,
            main_stack: false,
            loader: false,
        })
    }

    /// Ends the record that `at` cuts there, and puts `tail` (from
    /// [`tail_record`](Self::tail_record) for the same `at`, made before any record
    /// changed) after it: one record becomes two that meet at `at`. Nothing if `tail` is
    /// empty. No page-table entry changes and nothing is allocated.
    fn cut_at(&mut self, at: u64, tail: &mut LinkedList<Mapping>) {
        if tail.is_empty() {
            return;
        }
        let i = self
            .mappings
            .iter()
            .position(|m| m.start < at && at < m.range().end)
            .expect("vmm: the record a tail was made for");
        let mut after = self.mappings.split_off(i + 1);
        let m = self
            .mappings
            .back_mut()
            .expect("vmm: the record found above");
        m.pages = (at - m.start) / PAGE_SIZE;
        self.mappings.append(tail);
        self.mappings.append(&mut after);
    }

    /// Takes `start..end` out of the records (surveyed as `Removable`; no record reaches
    /// out of both ends: [`cut_at`](Self::cut_at) came first): a record wholly inside is
    /// taken out of the list, one that reaches out of one end is shortened to what lies
    /// outside. With `clear`, the page-table entries of what the records covered in the
    /// range are cleared too. Returns the records taken out, still counted by their
    /// objects, and how many entries were cleared; the caller shoots the range down.
    /// Nothing is allocated or freed.
    fn cut_records(&mut self, start: u64, end: u64, clear: bool) -> (LinkedList<Mapping>, u64) {
        let pml4 = self.pml4.start_address();
        let first = self
            .mappings
            .iter()
            .position(|m| m.range().end > start)
            .unwrap_or(self.mappings.len());
        // The records that end after `start`, in order: those of the range come first.
        let mut rest = self.mappings.split_off(first);
        let mut removed = LinkedList::new();
        let mut cleared = 0;
        while rest.front().is_some_and(|m| m.start < end) {
            let after = rest.split_off(1);
            let m = rest.front_mut().expect("vmm: the record just looked at");
            let theirs = m.range();
            debug_assert!(
                start <= theirs.start || theirs.end <= end,
                "vmm: a record that reaches out of both ends was not cut first"
            );
            let inside = theirs.start.max(start)..theirs.end.min(end);
            if clear {
                // SAFETY: our own PML4, and the `&mut self` borrow is exclusive access to
                // the tables; the pages lie inside a record, below `USER_TOP`.
                let (n, resident) = unsafe {
                    clear_present(pml4, inside.start, (inside.end - inside.start) / PAGE_SIZE)
                };
                cleared += n;
                self.count_resident(resident, false);
            }
            if theirs.start < start {
                // Its head stays.
                m.pages = (start - theirs.start) / PAGE_SIZE;
                self.mappings.append(&mut rest);
            } else if end < theirs.end {
                // Its tail stays.
                let gone = (end - theirs.start) / PAGE_SIZE;
                m.start = end;
                m.first_page += gone;
                m.pages -= gone;
                self.mappings.append(&mut rest);
            } else {
                removed.append(&mut rest);
            }
            rest = after;
        }
        self.mappings.append(&mut rest);
        (removed, cleared)
    }

    /// Makes the page tables that the `pages` pages from `start` need (down to each page's
    /// own table), each frame charged to the job first and cleared before it is linked
    /// (invariant M11), so that mapping the pages afterwards cannot fail. `NoMemory` if the
    /// job has no room for one; the kill error if the calling thread was killed (checked at
    /// each table). Tables made before an error stay with the address space, as after any
    /// failed mapping. No page is mapped or unmapped.
    fn ensure_tables(&mut self, start: u64, pages: u64) -> Result<(), Error> {
        /// What one page table maps.
        const TABLE_SPAN: u64 = 512 * PAGE_SIZE;
        #[cfg(target_arch = "aarch64")]
        let parent = 3;
        #[cfg(target_arch = "x86_64")]
        let parent =
            (PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE)
                .bits();
        let end = start + pages * PAGE_SIZE;
        let mut at = start;
        while at < end {
            if crate::sched::killed() {
                return Err(wait::KILLED);
            }
            // `at < end <= USER_TOP`: canonical.
            let virt = VirtAddr::new(at);
            let mut table = self.pml4.start_address();
            for index in [virt.p4_index(), virt.p3_index(), virt.p2_index()] {
                let entry =
                    (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *mut u64;
                // SAFETY: a page-table frame of our own, mapped by the HHDM, read under the
                // `&mut self` borrow.
                let raw = unsafe { entry.read_volatile() };
                if raw & PageTableFlags::PRESENT.bits() == 0 {
                    // Charged, and cleared before the store below links it where another
                    // core's page walk reads it with no lock (`PmmFrames`).
                    let frame = PmmFrames(self.frames.as_mut())
                        .allocate_frame()
                        .ok_or(Error::NoMemory)?;
                    table = frame.start_address();
                    // SAFETY: as above; the aligned write is atomic, and the entry was not
                    // present, so no core holds a translation through it.
                    unsafe { entry.write_volatile(table.as_u64() | parent) };
                    #[cfg(target_arch = "aarch64")]
                    vm::publish();
                    continue;
                }
                assert!(!vm::block(raw), "vmm: huge page in a user address space");
                if raw & parent != parent {
                    // A table made for pages user code does not reach: the bits a user page
                    // under it needs. The table it names stays the same.
                    // SAFETY: as above.
                    unsafe { entry.write_volatile(raw | parent) };
                }
                table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
            }
            at = (at / TABLE_SPAN + 1) * TABLE_SPAN;
        }
        Ok(())
    }

    /// Whether a memory-object mapping covers any address of `range`.
    fn mapping_overlaps(&self, range: Range<u64>) -> bool {
        self.mappings.iter().any(|m| {
            let theirs = m.range();
            theirs.start < range.end && range.start < theirs.end
        })
    }

    /// The fill-on-touch mapping that covers `virt`, if one does. One walk of the list of
    /// mappings; the caller holds the address space's lock, so the mapping stays while the
    /// result lives.
    pub fn on_touch_mapping(&self, virt: u64) -> Option<OnTouchMapping<'_>> {
        self.mappings
            .iter()
            .find(|m| m.range().contains(&virt))
            .filter(|m| m.object.object().is_on_touch())
            .map(|mapping| OnTouchMapping { mapping })
    }

    /// The addresses of the program's main stack, if it still has the mapping the loader
    /// made ([`map_main_stack`](Self::map_main_stack)): the tests' way to find it, as its
    /// place is random.
    #[cfg(feature = "ktest")]
    pub fn main_stack(&self) -> Option<Range<u64>> {
        self.mappings
            .iter()
            .find(|m| m.main_stack)
            .map(Mapping::range)
    }

    /// Makes the page at `addr` (anywhere in it; below `USER_TOP`) present for a read, or
    /// for a write if `write`: the touch of a fill-on-touch mapping. `Ok` if the page is
    /// there already with that access (another thread filled it first, or it never was
    /// missing). Otherwise, if a fill-on-touch mapping that allows the access covers it, the
    /// object's page is filled ([`MemoryObject::fill_page`]: charged to the job that made the
    /// object, then zeroed; or the page the object already has, from another mapping or a
    /// write) and mapped here with the mapping's access; a page table it needs is charged to
    /// this address space's job. Exactly one page goes in.
    ///
    /// `NotFillable` if no such mapping covers the address, the mapping does not allow the
    /// access (a write through a read-only one), or the page is there without it;
    /// `NoMemory` if there is no room for the page or for a page table. A page table made on
    /// the way stays with the address space, and a page filled stays with the object (zeroed,
    /// charged), as after any failed mapping.
    ///
    /// Called under the address-space lock with interrupts on (it allocates and zeroes a
    /// page), by the page-fault path (`user::fault`) and by a system call's fill
    /// (`usercopy::fill_user`). A page going in needs no shootdown: no core caches a
    /// translation that is not there.
    pub fn fill(&mut self, addr: VirtAddr, write: bool) -> Result<(), FillError> {
        if !self.is_user() || addr.as_u64() >= USER_TOP {
            return Err(FillError::NotFillable);
        }
        let page = addr.align_down(PAGE_SIZE);
        if let Some((_, flags)) = self.translate(page) {
            let allowed = flags.contains(PageTableFlags::USER_ACCESSIBLE)
                && (!write || flags.contains(PageTableFlags::WRITABLE));
            return if allowed {
                // Relaxed: a count for the tests, ordered by nothing.
                #[cfg(feature = "ktest")]
                FILLS_FOUND_PRESENT.fetch_add(1, Ordering::Relaxed);
                Ok(())
            } else {
                Err(FillError::NotFillable)
            };
        }
        let (object, index, access) = {
            let Some(mapping) = self.on_touch_mapping(page.as_u64()) else {
                return Err(FillError::NotFillable);
            };
            if write && !mapping.writable() {
                return Err(FillError::NotFillable);
            }
            let mapping = mapping.mapping;
            (
                mapping.object.object().clone(),
                mapping.first_page + (page.as_u64() - mapping.start) / PAGE_SIZE,
                mapping.object.access(),
            )
        };
        let frame = object.fill_page(index).map_err(|_| FillError::NoMemory)?;
        match self.map_page(page, frame, access_flags(access)) {
            Ok(()) => Ok(()),
            Err(MapError::OutOfFrames) => Err(FillError::NoMemory),
            // The page was absent (checked above, under the `&mut self` borrow), the address
            // aligned and below `USER_TOP`, and a user address space has no huge page.
            Err(e) => unreachable!("vmm: filling a page: {e:?}"),
        }
    }

    /// Maps the pages the fill-on-touch `object` has now at `start`, with `flags`, a chunk
    /// of its table (64 pages) at a time, checking for a kill of the calling thread every
    /// [`KILL_CHECK_PAGES`] pages. `OutOfFrames` if there is no room for a page table,
    /// `Killed` if the thread was killed; pages mapped before the error stay (the caller
    /// takes them out).
    fn map_present(
        &mut self,
        start: u64,
        object: &Arc<MemoryObject>,
        flags: PageTableFlags,
    ) -> Result<(), MapError> {
        const CHUNK: u64 = crate::object::memory::CHUNK_PAGES;
        for chunk in 0..object.page_count().div_ceil(CHUNK) {
            if (chunk * CHUNK).is_multiple_of(KILL_CHECK_PAGES) && crate::sched::killed() {
                return Err(MapError::Killed);
            }
            let Some(frames) = object.chunk(chunk) else {
                continue;
            };
            for (i, frame) in frames.iter() {
                // Inside the range, which ends at or below `USER_TOP`: canonical.
                let page = VirtAddr::new(start + (chunk * CHUNK + i) * PAGE_SIZE);
                self.map_page(page, frame, flags)?;
            }
        }
        Ok(())
    }

    /// Takes whatever pages are present in the `pages` pages from `start` out of the page
    /// tables (the running core's TLB entry of each flushed; the caller shoots the range
    /// down): the unmap of a fill-on-touch mapping, which goes by the page tables and never
    /// expects a page to be there ([`clear_present`]). The frames stay their object's.
    fn unmap_present(&mut self, start: u64, pages: u64) {
        // SAFETY: our own PML4, and the `&mut self` borrow is exclusive access to the tables.
        let (_, resident) = unsafe { clear_present(self.pml4.start_address(), start, pages) };
        self.count_resident(resident, false);
        // Nothing of the range is left, by another walk (ktest builds).
        #[cfg(feature = "ktest")]
        for i in 0..pages {
            assert!(
                self.translate(VirtAddr::new(start + i * PAGE_SIZE))
                    .is_none(),
                "vmm: a page of an unmapped fill-on-touch range is still mapped"
            );
        }
    }

    /// Gives the touched pages of `addr..addr + len` back (`vm_give_back`, invariant M8):
    /// the range must be page aligned, not empty, and lie wholly inside **one**
    /// memory-object mapping of this address space whose object is fill-on-touch. Every page
    /// of the range that the object has is taken out of the page tables (of **every** mapping
    /// of that object here, since the pages are the object's and another mapping may show
    /// them), shot down on every core that has this address space loaded, and only then
    /// freed by the object ([`MemoryObject::give_back`]), whose charge shrinks by them.
    /// Returns how many frames were freed. The mapping, its record and the page tables stay;
    /// a page of the range is filled anew, zeroed, when it is next touched
    /// ([`fill`](Self::fill)).
    ///
    /// `Invalid`, and nothing changed, if the range is not as above (unaligned, empty,
    /// passing `USER_TOP`, not mapped, crossing a mapping's end, or of another kind of
    /// object), or if the object has a mapping that is not in this address space (a
    /// fill-on-touch object never leaves the process that made it, so there is none; were
    /// there one, its page tables would be out of this call's reach, and no frame may be
    /// freed while a page table names it). The kill error if the calling thread is killed
    /// meanwhile (checked every [`KILL_CHECK_PAGES`] pages, as `map_object` does): the pages
    /// given back by then stay given back, the others stay.
    ///
    /// **Order (invariant M4).** Under this address space's lock, held by the caller for the
    /// whole call: (1) the entries are cleared; (2) the cores are shot down, which returns
    /// once each has dropped its translations; (3) the frames are freed. So no core can
    /// reach a frame through a stale translation once it is free. The lock keeps out
    /// everything that could put a page of the object back into a page table or use its
    /// frame meanwhile: a fill (a touch waits for the lock, then finds the page gone and
    /// fills a fresh one), a new mapping of the object, an unmap, and a reader of this
    /// process's memory (`usercopy::read_translated`). The shootdown is skipped only when no
    /// entry was cleared: an entry that is clear under the lock has no translation left on
    /// any core, because every path that clears one shoots it down before it lets go of the
    /// lock (this one, `unmap_object`, a failed `map_object`).
    ///
    /// Waits for the shootdown with interrupts on, as `unmap_object` does.
    pub fn give_back(&mut self, addr: VirtAddr, len: u64) -> Result<u64, Error> {
        let addr = addr.as_u64();
        if !self.is_user()
            || len == 0
            || !addr.is_multiple_of(PAGE_SIZE)
            || !len.is_multiple_of(PAGE_SIZE)
        {
            return Err(Error::Invalid);
        }
        let end = match addr.checked_add(len) {
            Some(end) if end <= USER_TOP => end,
            _ => return Err(Error::Invalid),
        };
        let (object, first) = {
            let Some(mapping) = self.mappings.iter().find(|m| m.range().contains(&addr)) else {
                return Err(Error::Invalid);
            };
            let object = mapping.object.object();
            if !object.is_on_touch() || end > mapping.range().end {
                return Err(Error::Invalid);
            }
            (object.clone(), (addr - mapping.start) / PAGE_SIZE)
        };
        let pages = len / PAGE_SIZE;
        let pml4 = self.pml4.start_address();
        if places(&self.mappings, &object, 0).count() != object.mappings() {
            return Err(Error::Invalid);
        }
        // (1) Out of the page tables, in every mapping of the object.
        let mut killed = false;
        let mut cleared = 0;
        let mut lost = 0;
        let mut done = 0;
        while done < pages {
            if done != 0 && crate::sched::killed() {
                killed = true;
                break;
            }
            let step = (pages - done).min(KILL_CHECK_PAGES);
            for at in places(&self.mappings, &object, first + done) {
                // SAFETY: our own PML4, and the `&mut self` borrow is exclusive access to
                // the tables; `at..at + step` pages lie inside a mapping, below `USER_TOP`.
                let (n, resident) = unsafe { clear_present(pml4, at, step) };
                cleared += n;
                lost += resident;
            }
            done += step;
        }
        self.count_resident(lost, false);
        // (2) Out of every core's TLB, before any frame is freed.
        if cleared != 0 {
            let cores = self.active_cores();
            for at in places(&self.mappings, &object, first) {
                tlb::shootdown(cores, user_range(at, done * PAGE_SIZE));
            }
            // Relaxed: a count; this lock orders it for its reader (see `give_backs`).
            #[cfg(feature = "ktest")]
            GIVE_BACKS.fetch_add(1, Ordering::Relaxed);
        }
        // Nothing of what was walked is left in a page table, by another walk (ktest builds).
        #[cfg(feature = "ktest")]
        for at in places(&self.mappings, &object, first) {
            for i in 0..done {
                assert!(
                    self.translate(VirtAddr::new(at + i * PAGE_SIZE)).is_none(),
                    "vmm: a page given back is still mapped"
                );
            }
        }
        // (3) The frames, and their charge.
        let mut freed = 0;
        let mut given = 0;
        while given < done {
            if given != 0 && crate::sched::killed() {
                killed = true;
                break;
            }
            let step = (done - given).min(KILL_CHECK_PAGES);
            freed += object.give_back(first + given, step);
            given += step;
        }
        if killed {
            return Err(wait::KILLED);
        }
        Ok(freed)
    }

    /// The physical address `virt` maps to, with the flags of the leaf entry.
    pub fn translate(&self, virt: VirtAddr) -> Option<(PhysAddr, PageTableFlags)> {
        let (raw, page_size) = self.leaf(virt)?;
        let base = raw & ENTRY_ADDR_MASK & !(page_size - 1);
        Some((
            PhysAddr::new(base + (virt.as_u64() & (page_size - 1))),
            PageTableFlags::from_bits_truncate(raw),
        ))
    }

    /// The memory type `virt` is mapped with, if it is mapped.
    pub fn cache_type(&self, virt: VirtAddr) -> Option<CacheType> {
        let (raw, size) = self.leaf(virt)?;
        Some(CacheType::of_leaf(raw, size != PAGE_SIZE))
    }

    /// The 4 KiB page entry for `virt` (present or not), if every table above it is present
    /// and none is a huge page: its address through the HHDM. The caller writes it only with
    /// the address space borrowed mutably (the `&mut self` here), and flushes the page after.
    fn entry_4k(&mut self, virt: VirtAddr) -> Option<*mut u64> {
        // SAFETY: our own PML4.
        unsafe { entry_4k_under(self.pml4.start_address(), virt) }
    }

    /// The present leaf entry that maps `virt`, raw, and the size of the page it maps (4 KiB,
    /// 2 MiB or 1 GiB).
    fn leaf(&self, virt: VirtAddr) -> Option<(u64, u64)> {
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
                1 if vm::block(raw) => 1 << 30,
                2 if vm::block(raw) => 1 << 21,
                3 => PAGE_SIZE,
                _ => {
                    table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
                    continue;
                }
            };
            return Some((raw, page_size));
        }
        unreachable!("a level-1 entry always ends the walk")
    }

    /// Switches the CPU to this address space.
    #[cfg(any(target_arch = "x86_64", feature = "ktest"))]
    pub fn activate(&self) {
        // SAFETY: the kernel half of every address space is identical, so the code and data
        // in use stay mapped across the switch.
        unsafe { vm::activate(self.pml4) };
    }

    /// Whether this address space is the one in CR3.
    pub fn is_active(&self) -> bool {
        vm::current() == self.pml4
    }

    #[cfg(all(feature = "ktest", target_arch = "x86_64"))]
    fn table(&self) -> &PageTable {
        // SAFETY: the PML4 is mapped by the HHDM; tests only read it while no mapping changes.
        unsafe { &*table_ptr(self.pml4.start_address()) }
    }
}

impl Drop for AddressSpace {
    /// Takes the memory-object pages out of the page tables without freeing them (each object
    /// loses a mapping, and is freed if that was its last reference), then frees the rest of
    /// the lower half — the address space's own pages and every page table below `USER_TOP` —
    /// and the PML4. The shared kernel half (PML4 entries 256–511) is left alone. The frames'
    /// charge is released right after (when the field is dropped).
    ///
    /// Between taking the pages out and freeing anything (the objects' last references
    /// included), it shoots the lower half down on the cores that still have the address space
    /// loaded. There are normally none (its threads switched out before they were reaped), and
    /// then it waits for nothing. A user address space is dropped with interrupts on, never
    /// under a spinning lock: it goes with its process (`Process::release`, from the reaper or
    /// from `Drop for Process`, which asserts interrupts on), or, made for a spawn that failed,
    /// in the spawning call.
    fn drop(&mut self) {
        assert!(
            self.is_user(),
            "vmm: the kernel address space is never dropped"
        );
        assert!(!self.is_active(), "vmm: dropping the active address space");
        let mappings = core::mem::take(&mut self.mappings);
        for mapping in &mappings {
            self.unmap_pages(mapping);
        }
        let active = self.active_cores();
        if active != 0 {
            tlb::shootdown(active, user_half());
        }
        drop(mappings);
        let pml4 = self.pml4.start_address();
        free_lower_tables(pml4, 4, 0..256);
        pmm::free_frame(pml4);
        // The address space's own pages went with its tables: nothing is resident any more
        // (its process may still read the count).
        if let Some(active) = &self.active {
            active.counts.resident.store(0, Ordering::Relaxed);
        }
    }
}

/// Where each mapping of the fill-on-touch `object` among `mappings` shows the object's page
/// `page`: its address in each (an object may be mapped more than once in one address
/// space). A fill-on-touch object's record is always the whole object (`first_page` 0).
fn places<'a>(
    mappings: &'a LinkedList<Mapping>,
    object: &'a Arc<MemoryObject>,
    page: u64,
) -> impl Iterator<Item = u64> + 'a {
    mappings
        .iter()
        .filter(move |m| Arc::ptr_eq(m.object.object(), object))
        .map(move |m| m.start + (page - m.first_page) * PAGE_SIZE)
}

/// The 4 KiB page entry for `virt` (present or not) in the page tables under `pml4`, if every
/// table above it is present and none is a huge page: its address through the HHDM.
///
/// # Safety
/// `pml4` is the PML4 frame of a live address space.
unsafe fn entry_4k_under(pml4: PhysAddr, virt: VirtAddr) -> Option<*mut u64> {
    let mut table = pml4;
    for index in [virt.p4_index(), virt.p3_index(), virt.p2_index()] {
        let entry = (boot::hhdm_offset() + table.as_u64() + u64::from(index) * 8) as *const u64;
        // SAFETY: as in `leaf`: a page-table frame of the address space (the caller's
        // contract), mapped by the HHDM; a raw read.
        let raw = unsafe { entry.read_volatile() };
        if raw & PageTableFlags::PRESENT.bits() == 0 || vm::block(raw) {
            return None;
        }
        table = PhysAddr::new(raw & ENTRY_ADDR_MASK);
    }
    Some((boot::hhdm_offset() + table.as_u64() + u64::from(virt.p1_index()) * 8) as *mut u64)
}

/// Clears whatever entries are present among the `pages` 4 KiB pages from `start` (page
/// aligned, the range below `USER_TOP`) in the page tables under `pml4`, flushing each from
/// the running core's TLB; returns how many it cleared. A stretch with no page table is
/// skipped 2 MiB at a time. The frames are untouched, and the caller shoots the range down
/// on the other cores. Also returns how many of the cleared entries counted as resident
/// pages ([`counts_resident`]), for the caller to take off its count.
///
/// # Safety
/// `pml4` is the PML4 frame of a live user address space, and the caller has exclusive
/// access to its page tables (it holds the address space mutably).
unsafe fn clear_present(pml4: PhysAddr, start: u64, pages: u64) -> (u64, u64) {
    /// What one page table maps.
    const TABLE_SPAN: u64 = 512 * PAGE_SIZE;
    let end = start + pages * PAGE_SIZE;
    let mut cleared = 0;
    let mut resident = 0;
    let mut at = start;
    while at < end {
        // `at < end <= USER_TOP`: canonical.
        let virt = VirtAddr::new(at);
        // SAFETY: the caller's contract.
        let Some(entry) = (unsafe { entry_4k_under(pml4, virt) }) else {
            at = (at / TABLE_SPAN + 1) * TABLE_SPAN;
            continue;
        };
        // SAFETY: as in `unmap_page`: an entry of the address space's own tables, read and
        // written under the caller's exclusive access; the aligned write is atomic.
        unsafe {
            let raw = entry.read_volatile();
            if raw & PageTableFlags::PRESENT.bits() != 0 {
                entry.write_volatile(0);
                vm::invalidate_page(virt);
                cleared += 1;
                resident += u64::from(counts_resident(raw));
            }
        }
        at += PAGE_SIZE;
    }
    (cleared, resident)
}

/// Calls `f` with the address and the raw entry of every present 4 KiB page under the
/// entries `range` of the level-`level` table at `table`, which maps from `base` (ktest
/// builds, for [`AddressSpace::resident_by_walk`]).
#[cfg(feature = "ktest")]
fn walk_present(
    table: PhysAddr,
    level: u8,
    base: u64,
    range: Range<usize>,
    f: &mut dyn FnMut(u64, u64),
) {
    let span = PAGE_SIZE << (9 * (u32::from(level) - 1));
    for i in range {
        // SAFETY: a page table of a live address space, mapped by the HHDM; tests walk it
        // while no mapping changes. A raw read: no reference is kept.
        let raw = unsafe {
            ((boot::hhdm_offset() + table.as_u64() + i as u64 * 8) as *const u64).read_volatile()
        };
        if raw & PageTableFlags::PRESENT.bits() == 0 {
            continue;
        }
        let at = base + i as u64 * span;
        if level == 1 {
            f(at, raw);
        } else {
            assert!(!vm::block(raw), "vmm: huge page in a user address space");
            walk_present(
                PhysAddr::new(raw & ENTRY_ADDR_MASK),
                level - 1,
                at,
                0..512,
                f,
            );
        }
    }
}

/// The whole lower half, as a range for `tlb::shootdown`. It ends at the half's last byte, as
/// `USER_TOP` itself is not canonical; the shootdown flushes whole pages, the last one included.
fn user_half() -> Range<VirtAddr> {
    VirtAddr::zero()..VirtAddr::new(USER_TOP - 1)
}

/// Frees what the entries `range` of the level-`level` table at `table` point to: for level 1
/// the mapped frames (only the address space's own are left by then), otherwise the
/// lower-level tables and (recursively) everything below them.
fn free_lower_tables(table: PhysAddr, level: u8, range: Range<usize>) {
    for i in range {
        // SAFETY: `table` is a page table owned by an address space being dropped, so nothing
        // else uses it; the HHDM maps it. The entry is copied out, no reference is kept.
        let raw = unsafe {
            ((boot::hhdm_offset() + table.as_u64()) as *const u64)
                .add(i)
                .read()
        };
        let flags = PageTableFlags::from_bits_truncate(raw);
        let next = PhysAddr::new(raw & ENTRY_ADDR_MASK);
        if !flags.contains(PageTableFlags::PRESENT) {
            continue;
        }
        assert!(
            level == 1 || !vm::block(raw),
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
#[cfg(any(feature = "ktest", target_arch = "x86_64"))]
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
        | PageTableFlags::NO_EXECUTE;
    #[cfg(target_arch = "x86_64")]
    let flags = flags | PageTableFlags::WRITE_THROUGH;
    let mut k = kernel().lock();
    for off in (0..size).step_by(PAGE_SIZE as usize) {
        k.map(VirtAddr::new(base + off), start + off, flags)
            .expect("vmm: MMIO mapping failed");
    }
    VirtAddr::new(base + (phys - start))
}

/// Points the kernel page at `virt` (mapped) at the frame `phys` instead, and returns the
/// frame it mapped (ktest builds): unmaps and maps under the kernel lock, releases it, then
/// shoots down every core, so that none still reads the old frame through a stale translation.
#[cfg(feature = "ktest")]
pub fn remap_kernel_page(virt: VirtAddr, phys: PhysAddr) -> PhysAddr {
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    let old = {
        let mut k = kernel().lock();
        let old = k.unmap(virt).expect("vmm: remap of an unmapped page");
        k.map(virt, phys, flags).expect("vmm: remap");
        old
    };
    tlb::shootdown(tlb::all_cores(), virt..virt + PAGE_SIZE);
    old
}

/// The page at which [`AddressSpace::map_object`] or [`AddressSpace::map_range`] kills the
/// calling thread (ktest builds; `u64::MAX` for none): a kill that arrives while it maps.
#[cfg(feature = "ktest")]
pub static KILL_MAP_AT: AtomicU64 = AtomicU64::new(u64::MAX);

/// How many mapping records the range calls may still make before one fails with `NoMemory`
/// (ktest builds; `u64::MAX` for no limit, the rule): a job with room for one record of a
/// call and not for the next.
#[cfg(feature = "ktest")]
static RECORDS_LEFT: AtomicU64 = AtomicU64::new(u64::MAX);

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::job::KERNEL_BYTES_MIN;
    use crate::object::memory::MemoryObject;
    use sumi_abi::{Error, JobLimits};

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
        let required = PageTableFlags::NO_CACHE | PageTableFlags::NO_EXECUTE;
        #[cfg(target_arch = "x86_64")]
        let required = required | PageTableFlags::WRITE_THROUGH;
        assert!(flags.contains(required));
        // The range straddles a page boundary, so the next page is mapped too.
        let (pa2, _) = k.translate(va + 0x1000u64).expect("second page mapped");
        assert_eq!(pa2, PhysAddr::new(0xFED0_1123));
    });

    ktest!(user_space_maps_only_below_user_top, {
        let mut user = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        // USER_TOP itself is not canonical; the kernel half starts at 0xFFFF_8000_0000_0000.
        for va in [0xFFFF_8000_0000_0000, 0xFFFF_C000_0000_0000] {
            assert_eq!(
                user.map_new(VirtAddr::new(va), flags),
                Err(MapError::NotUserAddress)
            );
        }
        // A memory object must end at or below USER_TOP.
        let vmo = MemoryObject::create(&Job::root(), 0x2000).expect("room");
        for va in [
            USER_TOP - 0x1000,
            0xFFFF_8000_0000_0000,
            0xFFFF_FFFF_FFFF_F000,
        ] {
            assert_eq!(
                user.map_object(VirtAddr::new(va), &vmo, Access::Read),
                Err(MapError::NotUserAddress)
            );
        }
        assert_eq!(vmo.mappings(), 0);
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

    ktest!(page_table_frames_come_zeroed, {
        // A new page table is linked into its parent by the mapper before the mapper clears
        // it, and another thread of the process may be running on another core, where the
        // hardware walks whatever the parent points to. So the frame is cleared before the
        // mapper gets it: a walk never reads what the frame held in its last use.
        const N: usize = 8;
        let hhdm = boot::hhdm_offset();
        let mut dirtied = [PhysAddr::zero(); N];
        for d in &mut dirtied {
            let frame = pmm::alloc_frame().expect("a frame");
            // SAFETY: the frame was just allocated: nothing else uses it; the HHDM maps it.
            unsafe { core::ptr::write_bytes((hhdm + frame.as_u64()) as *mut u8, 0xff, 4096) };
            *d = frame;
        }
        for d in dirtied {
            pmm::free_frame(d);
        }
        let mut reused = 0;
        let mut got = [PhysAddr::zero(); N];
        for g in &mut got {
            let frame = PmmFrames(None).allocate_frame().expect("a frame");
            let frame = frame.start_address();
            // SAFETY: as above: just allocated, mapped by the HHDM, and read whole.
            let words =
                unsafe { core::slice::from_raw_parts((hhdm + frame.as_u64()) as *const u64, 512) };
            assert!(
                words.iter().all(|&w| w == 0),
                "frame {frame:?} is not clear"
            );
            reused += usize::from(dirtied.contains(&frame));
            *g = frame;
        }
        // The check meant something: frames that had been filled with ones came back.
        assert!(
            reused > 0,
            "none of the frames just freed was handed out again"
        );
        for g in got {
            pmm::free_frame(g);
        }
    });

    ktest!(user_space_frames_are_charged, {
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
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
        // At the limit, whichever frame (the page or one of its tables) did not fit: the
        // failed map frees its page and releases its charge, but the page tables made on the
        // way stay with the address space, charged, until it is dropped. The page is charged
        // first, then the PDPT, the PD and the PT, so `limit - 1` frames stay (the PML4 and
        // the tables that fitted).
        for limit in 1..5 {
            let tight = Job::new_child(
                &Job::root(),
                JobLimits {
                    frames: limit,
                    ..JobLimits::UNLIMITED
                },
                false,
            )
            .unwrap();
            let mut user = AddressSpace::new_user(&tight).expect("a PML4 frame");
            assert_eq!(
                user.map_new(VirtAddr::new(0x40_0000), flags),
                Err(MapError::OutOfFrames)
            );
            assert_eq!(user.translate(VirtAddr::new(0x40_0000)), None);
            let kept = (limit - 1).max(1);
            assert_eq!(tight.usage().frames, kept, "limit {limit}");
            assert_eq!(pmm::free_frames(), free - kept as usize, "limit {limit}");
            drop(user);
            assert_eq!(tight.usage().frames, 0);
            assert_eq!(pmm::free_frames(), free, "limit {limit}");
        }
    });

    ktest!(map_rejects_unaligned, {
        let mut user = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        assert_eq!(
            user.map_new(VirtAddr::new(0x40_0001), flags),
            Err(MapError::Unaligned)
        );
        let vmo = MemoryObject::create(&Job::root(), 0x1000).expect("room");
        assert_eq!(
            user.map_object(VirtAddr::new(0x40_0800), &vmo, Access::Read),
            Err(MapError::Unaligned)
        );
        // Only a memory-object mapping's start can be unmapped from a user address space:
        // not an empty page, not the kernel half, not a page the address space owns.
        user.map_new(VirtAddr::new(0x40_0000), flags).unwrap();
        for va in [0x40_0000, 0x40_0001, 0x50_0000, 0xFFFF_8000_0000_0000] {
            assert_eq!(
                user.unmap_object(VirtAddr::new(va)).err(),
                Some(UnmapError::NotMapped)
            );
        }
        assert!(user.translate(VirtAddr::new(0x40_0000)).is_some());
        // The kernel address space checks alignment before touching anything.
        let frame = pmm::alloc_frame().expect("a frame");
        let va = VirtAddr::new(0xFFFF_C000_0000_0000);
        let mut k = kernel().lock();
        assert_eq!(k.map(va + 1u64, frame, flags), Err(MapError::Unaligned));
        assert_eq!(k.map(va, frame + 1u64, flags), Err(MapError::Unaligned));
        assert_eq!(k.unmap(va + 1u64), Err(UnmapError::Unaligned));
        assert_eq!(k.translate(va), None);
        drop(k);
        pmm::free_frame(frame);
    });

    /// What `killed_mapper` saw: each map's result, the pages left mapped after it, and the
    /// object's mapping count; then whether the job was clean at the end.
    type MapOutcome = (Result<(), MapError>, usize, usize);
    static KILLED_MAP: IrqSpinLock<Option<[MapOutcome; 2]>> = IrqSpinLock::new(None);
    static KILLED_MAP_CLEAN: AtomicU64 = AtomicU64::new(0);

    fn killed_mapper() {
        const PAGES: u64 = 2048;
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let object = MemoryObject::create_physical(
            &job,
            crate::object::memory::TEST_DEVICE_BASE,
            PAGES * PAGE_SIZE,
        )
        .expect("a free range");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = 0x1000_0000;
        let mut outcome = [(Ok(()), 0, 0); 2];
        // Killed while mapping page 700; then, already killed, before the first page.
        for slot in &mut outcome {
            KILL_MAP_AT.store(700, Ordering::SeqCst);
            let result = space.map_object(VirtAddr::new(at), &object, Access::Read);
            KILL_MAP_AT.store(u64::MAX, Ordering::SeqCst);
            let left = (0..PAGES)
                .filter(|i| space.translate(VirtAddr::new(at + i * PAGE_SIZE)).is_some())
                .count();
            *slot = (result, left, object.mappings());
        }
        *KILLED_MAP.lock() = Some(outcome);
        drop((space, object));
        let clean = job.usage() == JobLimits::default();
        KILLED_MAP_CLEAN.store(u64::from(clean) + 1, Ordering::SeqCst);
    }

    ktest!(map_object_stops_when_killed, {
        // A kill reaches `map_object` within 512 pages (L6.8): the pages mapped so far come out
        // again (and are shot down) as on any other failure, and nothing stays counted.
        let id = crate::sched::spawn_kernel(killed_mapper, "killed-mapper").expect("a thread");
        crate::sched::join_within(id, 60_000_000_000);
        let outcome = KILLED_MAP.lock().take().expect("the mapper reported");
        assert_eq!(
            outcome,
            [(Err(MapError::Killed), 0, 0), (Err(MapError::Killed), 0, 0)]
        );
        assert_eq!(
            KILLED_MAP_CLEAN.load(Ordering::SeqCst),
            2,
            "the job is clean"
        );
    });

    ktest!(mapped_objects_stay_the_objects, {
        let owner = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let mapper = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let free = pmm::free_frames();
        let vmo = MemoryObject::create(&owner, 0x2000).expect("room");
        vmo.write(0, b"shared").unwrap();
        let mut a = AddressSpace::new_user(&mapper).expect("a PML4 frame");
        let mut b = AddressSpace::new_user(&mapper).expect("a PML4 frame");
        let (at_a, at_b) = (VirtAddr::new(0x1000_0000), VirtAddr::new(0x2000_0000));
        a.map_object(at_a, &vmo, Access::ReadWrite).unwrap();
        b.map_object(at_b, &vmo, Access::Read).unwrap();
        assert_eq!(vmo.mappings(), 2);
        // Both map the object's own frames, with the flags asked for.
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let mask = user | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        for i in 0..vmo.page_count() {
            let (frame, off) = (vmo.frame(i), i * 0x1000);
            let (pa, f) = a.translate(at_a + off).expect("mapped");
            assert_eq!((pa, f & mask), (frame, mask));
            let (pa, f) = b.translate(at_b + off).expect("mapped");
            assert_eq!((pa, f & mask), (frame, user | PageTableFlags::NO_EXECUTE));
        }
        // Executable elsewhere while `a` maps it writable: refused (W^X across mappings), and
        // nothing is left of the attempt.
        let mut c = AddressSpace::new_user(&mapper).expect("a PML4 frame");
        assert_eq!(
            c.map_object(at_a, &vmo, Access::ReadExecute),
            Err(MapError::WriteExecute)
        );
        assert_eq!(c.translate(at_a), None);
        assert_eq!(vmo.mappings(), 2);
        drop(c);
        // The object pays for its frames; each mapping space pays for its tables and its
        // records.
        assert_eq!(owner.usage().frames, 2);
        // Its records hold whole heap pages, and it is charged exactly those.
        assert_eq!(
            (mapper.usage().frames, mapper.usage().kernel_bytes),
            (2 * 4, heap::held(&mapper))
        );
        assert!(heap::held(&mapper) > 0);
        // No mapping over another, whoever owns the page.
        let over =
            |s: &mut AddressSpace, va: u64| s.map_object(VirtAddr::new(va), &vmo, Access::Read);
        assert_eq!(over(&mut a, 0x1000_0000), Err(MapError::AlreadyMapped));
        assert_eq!(over(&mut a, 0x1000_1000), Err(MapError::AlreadyMapped));
        assert_eq!(over(&mut a, 0x0fff_f000), Err(MapError::AlreadyMapped));
        let flags = user | PageTableFlags::NO_EXECUTE;
        a.map_new(VirtAddr::new(0x3000_1000), flags).unwrap();
        assert_eq!(over(&mut a, 0x3000_0000), Err(MapError::AlreadyMapped));
        assert_eq!(a.translate(VirtAddr::new(0x3000_0000)), None);
        assert_eq!(
            a.map_new(at_a + 0x1000u64, flags),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!(vmo.mappings(), 2);
        // Unmapping takes the pages out but leaves the object's frames and charges alone.
        let frames_before = pmm::free_frames();
        assert_eq!(
            a.unmap_object(at_a + 0x1000u64).err(),
            Some(UnmapError::NotMapped)
        );
        let back = a.unmap_object(at_a).expect("a mapping starts there");
        assert!(Arc::ptr_eq(&back, &vmo));
        drop(back);
        assert_eq!(a.translate(at_a), None);
        assert_eq!(a.translate(at_a + 0x1000u64), None);
        assert_eq!(pmm::free_frames(), frames_before);
        assert_eq!(owner.usage().frames, 2);
        assert_eq!(mapper.usage().kernel_bytes, heap::held(&mapper));
        assert_eq!(vmo.mappings(), 1);
        // Dropping a space with the object still mapped frees its tables, not the object's
        // frames.
        drop(a);
        drop(b);
        assert_eq!(vmo.mappings(), 0);
        assert_eq!(mapper.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free - 2);
        let mut got = [0u8; 6];
        vmo.read(0, &mut got).unwrap();
        assert_eq!(&got, b"shared");
        drop(vmo);
        assert_eq!(owner.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(object_wx_across_spaces, {
        let owner = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let vmo = MemoryObject::create(&owner, 0x2000).expect("room");
        let mut a = AddressSpace::new_user(&owner).expect("a PML4 frame");
        let mut b = AddressSpace::new_user(&owner).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        // Writable in `a`: not executable in `b`; readable is fine.
        a.map_object(at, &vmo, Access::ReadWrite).unwrap();
        assert_eq!(
            b.map_object(at, &vmo, Access::ReadExecute),
            Err(MapError::WriteExecute)
        );
        assert_eq!(b.translate(at), None);
        b.map_object(at, &vmo, Access::Read).unwrap();
        b.unmap_object(at).unwrap();
        // Once `a` has unmapped it, `b` maps it executable, with the flags for that.
        a.unmap_object(at).unwrap();
        b.map_object(at, &vmo, Access::ReadExecute).unwrap();
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let mask = user | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        assert_eq!(b.translate(at).map(|(_, f)| f & mask), Some(user));
        // Now neither a writable mapping anywhere nor a write from the kernel side.
        assert_eq!(
            a.map_object(at, &vmo, Access::ReadWrite),
            Err(MapError::WriteExecute)
        );
        assert_eq!(a.translate(at), None);
        assert_eq!(vmo.write(0, b"x"), Err(Error::Invalid));
        assert!(vmo.writer().is_err());
        // Executable twice is fine; the object stays executable until the last such
        // mapping goes, with its space.
        a.map_object(at, &vmo, Access::ReadExecute).unwrap();
        b.unmap_object(at).unwrap();
        assert_eq!(vmo.write(0, b"x"), Err(Error::Invalid));
        drop(a);
        assert_eq!(vmo.mappings(), 0);
        assert_eq!(vmo.write(0, b"x"), Ok(()));
        // A write under way counts as writable: no executable mapping meanwhile.
        let writer = vmo.writer().expect("not executable");
        assert_eq!(
            b.map_object(at, &vmo, Access::ReadExecute),
            Err(MapError::WriteExecute)
        );
        writer.write(1, b"y").unwrap();
        drop(writer);
        // A writable mapping that failed (no room for its second page's table) counts for
        // nothing afterwards.
        let tight = Job::new_child(
            &Job::root(),
            JobLimits {
                frames: 4,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let mut c = AddressSpace::new_user(&tight).expect("a PML4 frame");
        assert_eq!(
            c.map_object(VirtAddr::new(0x1F_F000), &vmo, Access::ReadWrite),
            Err(MapError::OutOfFrames)
        );
        b.map_object(at, &vmo, Access::ReadExecute).unwrap();
        drop((b, c));
        assert_eq!(vmo.mappings(), 0);
        let mut got = [0u8; 2];
        vmo.read(0, &mut got).unwrap();
        assert_eq!(&got, b"xy");
        drop(vmo);
        assert_eq!(owner.usage(), JobLimits::default());
        assert_eq!(tight.usage(), JobLimits::default());
    });

    ktest!(object_dies_with_its_last_mapping, {
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let free = pmm::free_frames();
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let vmo = MemoryObject::create(&job, 0x3000).expect("room");
        space
            .map_object(VirtAddr::new(0x1000_0000), &vmo, Access::ReadWrite)
            .unwrap();
        // The mapping is now the only holder.
        drop(vmo);
        assert_eq!(job.usage().frames, 3 + 4);
        drop(space);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(failed_map_object_leaves_nothing_mapped, {
        let owner = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let vmo = MemoryObject::create(&owner, 0x2000).expect("room");
        // No room for the record: the job's cap is filled once the space is made.
        let no_heap = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let mut space = AddressSpace::new_user(&no_heap).expect("a PML4 frame");
        let rest = KERNEL_BYTES_MIN - no_heap.usage().kernel_bytes;
        let fill = Job::charge(&no_heap, ChargeKind::KernelBytes, rest).unwrap();
        let at = VirtAddr::new(0x1000_0000);
        assert_eq!(
            space.map_object(at, &vmo, Access::Read),
            Err(MapError::OutOfMemory)
        );
        assert_eq!(space.translate(at), None);
        drop(fill);
        // Only the space's mask of active cores.
        assert_eq!(no_heap.usage().kernel_bytes, heap::held(&no_heap));
        assert_eq!(heap::held(&no_heap), heap::PAGE_BYTES);
        drop(space);
        // Room for the tables of the first page but not for the second page's table: the
        // object straddles a 2 MiB boundary, so its pages need different PTs. The first page
        // is taken out again; the tables made stay with the space until it is dropped.
        let tight = Job::new_child(
            &Job::root(),
            JobLimits {
                frames: 4,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let mut space = AddressSpace::new_user(&tight).expect("a PML4 frame");
        let at = VirtAddr::new(0x1F_F000);
        assert_eq!(
            space.map_object(at, &vmo, Access::Read),
            Err(MapError::OutOfFrames)
        );
        assert_eq!(space.translate(at), None);
        assert_eq!(space.translate(at + 0x1000u64), None);
        assert_eq!(vmo.mappings(), 0);
        assert_eq!(tight.usage().kernel_bytes, heap::held(&tight));
        assert_eq!(tight.usage().frames, 4);
        drop(space);
        assert_eq!(tight.usage(), JobLimits::default());
        assert_eq!(owner.usage().frames, 2);
    });

    ktest!(fill_maps_one_page, {
        // A fill-on-touch object is mapped without a page; `fill` puts in the page asked
        // for, once, with the mapping's access, and refuses what the mapping does not allow.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let free = pmm::free_frames();
        let vmo = MemoryObject::create_on_touch(&job, 16 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let (rw, ro) = (VirtAddr::new(0x1000_0000), VirtAddr::new(0x2000_0000));
        space.map_object(rw, &vmo, Access::ReadWrite).unwrap();
        space.map_object(ro, &vmo, Access::Read).unwrap();
        assert_eq!(vmo.mappings(), 2);
        // Only the PML4: no page, no page table.
        assert_eq!(job.usage().frames, 1);
        assert_eq!(space.translate(rw), None);
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let mask = user | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        // A write fills the page, anywhere in it.
        assert_eq!(space.fill(rw + 0x3123u64, true), Ok(()));
        let frame = vmo.frame_if_present(3).expect("filled");
        assert_eq!(
            space
                .translate(rw + 0x3000u64)
                .map(|(pa, f)| (pa, f & mask)),
            Some((frame, mask))
        );
        assert_eq!(space.translate(rw + 0x2000u64), None);
        assert_eq!(space.translate(rw + 0x4000u64), None);
        // The page, and three page tables.
        assert_eq!(job.usage().frames, 5);
        // Again (another thread got there first): nothing to do.
        assert_eq!(space.fill(rw + 0x3000u64, true), Ok(()));
        assert_eq!(space.fill(rw + 0x3000u64, false), Ok(()));
        assert_eq!(job.usage().frames, 5);
        // Through the read-only mapping the same frame appears, read-only; a write there is
        // no fill, on a page that is present or not.
        assert_eq!(
            space.fill(ro + 0x3000u64, true),
            Err(FillError::NotFillable)
        );
        assert_eq!(space.fill(ro + 0x3000u64, false), Ok(()));
        assert_eq!(
            space
                .translate(ro + 0x3000u64)
                .map(|(pa, f)| (pa, f & mask)),
            Some((frame, user | PageTableFlags::NO_EXECUTE))
        );
        assert_eq!(
            space.fill(ro + 0x3000u64, true),
            Err(FillError::NotFillable)
        );
        assert_eq!(
            space.fill(ro + 0x5000u64, true),
            Err(FillError::NotFillable)
        );
        assert_eq!(vmo.frame_if_present(5), None);
        // A read fills too.
        assert_eq!(space.fill(ro + 0x5000u64, false), Ok(()));
        assert!(vmo.frame_if_present(5).is_some());
        // Outside every fill-on-touch mapping: no fill. So for an ordinary object's range.
        assert_eq!(
            space.fill(rw + 0x10000u64, true),
            Err(FillError::NotFillable)
        );
        assert_eq!(
            space.fill(VirtAddr::new(0x1000), false),
            Err(FillError::NotFillable)
        );
        let plain = MemoryObject::create(&job, PAGE_SIZE).expect("room");
        let at = VirtAddr::new(0x3000_0000);
        space.map_object(at, &plain, Access::Read).unwrap();
        assert_eq!(space.fill(at, false), Ok(()), "present with the access");
        assert_eq!(space.fill(at, true), Err(FillError::NotFillable));
        assert_eq!(
            space.fill(at + 0x1000u64, false),
            Err(FillError::NotFillable)
        );
        drop(space);
        drop((vmo, plain));
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(fill_over_budget, {
        // No frame left for the page: `NoMemory`, nothing mapped, nothing charged.
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                frames: 5,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let vmo = MemoryObject::create_on_touch(&job, 16 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        space.map_object(at, &vmo, Access::ReadWrite).unwrap();
        // The PML4, three page tables and one page: the cap.
        assert_eq!(space.fill(at, true), Ok(()));
        assert_eq!(job.usage().frames, 5);
        assert_eq!(space.fill(at + 0x1000u64, true), Err(FillError::NoMemory));
        assert_eq!(space.translate(at + 0x1000u64), None);
        assert_eq!(vmo.frame_if_present(1), None);
        assert_eq!(job.usage().frames, 5);
        drop(space);
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(on_touch_unmap_takes_what_is_there, {
        // Unmapping a fill-on-touch mapping goes by the page tables (pre-flight A2): the
        // object has a page the mapping never saw, the mapping has pages, most of the range
        // has none, and part of it has no page table at all.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let free = pmm::free_frames();
        // 4 MiB from just below a 2 MiB boundary: three page tables' worth of range.
        let vmo = MemoryObject::create_on_touch(&job, 4 << 20).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000 - 0x3000);
        space.map_object(at, &vmo, Access::ReadWrite).unwrap();
        vmo.write(7 * PAGE_SIZE, b"object only").unwrap();
        assert_eq!(space.fill(at + 0x1000u64, true), Ok(()));
        assert_eq!(space.fill(at + 0x5000u64, false), Ok(()));
        assert_eq!(space.translate(at + 0x7000u64), None);
        let object = space.unmap_object(at).expect("it starts there");
        assert!(Arc::ptr_eq(&object, &vmo));
        drop(object);
        assert_eq!(vmo.mappings(), 0);
        assert_eq!(space.translate(at + 0x1000u64), None);
        assert_eq!(space.translate(at + 0x5000u64), None);
        // Mapped again, the pages the object has are there at once: all three.
        space.map_object(at, &vmo, Access::Read).unwrap();
        for page in [1u64, 5, 7] {
            assert_eq!(
                space.translate(at + page * PAGE_SIZE).map(|(pa, _)| pa),
                vmo.frame_if_present(page),
                "page {page}"
            );
        }
        assert_eq!(space.translate(at), None);
        // Dropping the space takes them out as an unmap does.
        drop(space);
        assert_eq!(vmo.mappings(), 0);
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(give_back_takes_every_mapping, {
        // `give_back` (invariants M4, M8, J1): the pages of the range leave every mapping
        // of the object here, their frames are freed and their charge released, at once;
        // any range that is not wholly inside one fill-on-touch mapping changes nothing.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let free = pmm::free_frames();
        // 4 MiB from just below a 2 MiB boundary: more than one step of 512 pages, three
        // page tables' worth of range, 16 chunks of the object's table.
        const SIZE: u64 = 4 << 20;
        let vmo = MemoryObject::create_on_touch(&job, SIZE).expect("room");
        let plain = MemoryObject::create(&job, 2 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let a = VirtAddr::new(0x1000_0000 - 0x3000);
        let b = VirtAddr::new(0x4000_0000);
        let p = VirtAddr::new(0x2000_0000);
        space.map_object(a, &vmo, Access::ReadWrite).unwrap();
        space.map_object(b, &vmo, Access::Read).unwrap();
        space.map_object(p, &plain, Access::ReadWrite).unwrap();
        // Page 1 through the first mapping, 5 through the second, 7 in the object alone,
        // 700 through both.
        assert_eq!(space.fill(a + PAGE_SIZE, true), Ok(()));
        assert_eq!(space.fill(b + 5 * PAGE_SIZE, false), Ok(()));
        vmo.write(7 * PAGE_SIZE, b"object only").unwrap();
        assert_eq!(space.fill(a + 700 * PAGE_SIZE, true), Ok(()));
        assert_eq!(space.fill(b + 700 * PAGE_SIZE, false), Ok(()));
        let before = job.usage();
        let mapped = |space: &AddressSpace, at: VirtAddr, page: u64| {
            space.translate(at + page * PAGE_SIZE).map(|(pa, _)| pa)
        };
        // Refused, with nothing changed: unaligned, empty, reaching out of the mapping at
        // either end, an ordinary object's mapping, nothing mapped, past user space.
        for (addr, len) in [
            (a + 1u64, PAGE_SIZE),
            (a, PAGE_SIZE + 1),
            (a, 0),
            (a - PAGE_SIZE, 2 * PAGE_SIZE),
            (a + (SIZE - PAGE_SIZE), 2 * PAGE_SIZE),
            (a, SIZE + PAGE_SIZE),
            (p, PAGE_SIZE),
            (VirtAddr::new(0x3000_0000), PAGE_SIZE),
            (VirtAddr::new(USER_TOP - PAGE_SIZE), 2 * PAGE_SIZE),
        ] {
            assert_eq!(
                space.give_back(addr, len),
                Err(Error::Invalid),
                "{addr:?} + {len:#x}"
            );
        }
        assert_eq!(job.usage(), before);
        assert_eq!(mapped(&space, a, 1), vmo.frame_if_present(1));
        assert!(vmo.frame_if_present(1).is_some() && vmo.frame_if_present(7).is_some());
        // The whole range, through the first mapping: all four frames, out of both mappings.
        assert_eq!(space.give_back(a, SIZE), Ok(4));
        assert_eq!(job.usage().frames, before.frames - 4);
        assert_eq!(job.usage().kernel_bytes, before.kernel_bytes, "chunks stay");
        assert_eq!(pmm::free_frames(), free - job.usage().frames as usize);
        for page in [1, 5, 7, 700] {
            assert_eq!(mapped(&space, a, page), None, "page {page}");
            assert_eq!(mapped(&space, b, page), None, "page {page}");
            assert_eq!(vmo.frame_if_present(page), None, "page {page}");
        }
        let mut bytes = [0xffu8; 11];
        vmo.read(7 * PAGE_SIZE, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 11], "a page given back reads as zeros");
        assert_eq!(vmo.mappings(), 2, "the mappings stay");
        // Again, through the read-only mapping: nothing there, nothing freed.
        assert_eq!(space.give_back(b, SIZE), Ok(0));
        assert_eq!(job.usage().frames, before.frames - 4);
        // A page comes back as one fresh frame for both mappings.
        assert_eq!(space.fill(b + PAGE_SIZE, false), Ok(()));
        assert_eq!(space.fill(a + PAGE_SIZE, true), Ok(()));
        assert_eq!(job.usage().frames, before.frames - 3);
        assert!(mapped(&space, a, 1).is_some());
        assert_eq!(mapped(&space, a, 1), mapped(&space, b, 1));
        assert_eq!(mapped(&space, a, 1), vmo.frame_if_present(1));
        // A range beside it frees nothing and leaves it; the page itself, through the
        // second mapping, is gone from the first too.
        assert_eq!(space.give_back(b + 2 * PAGE_SIZE, 8 * PAGE_SIZE), Ok(0));
        assert!(mapped(&space, a, 1).is_some());
        assert_eq!(space.give_back(b + PAGE_SIZE, PAGE_SIZE), Ok(1));
        assert_eq!(mapped(&space, a, 1), None);
        assert_eq!(mapped(&space, b, 1), None);
        // An object that another address space maps too keeps its pages: no frame is freed
        // while a page table this call cannot reach may name it.
        let mut other = AddressSpace::new_user(&job).expect("a PML4 frame");
        other.map_object(a, &vmo, Access::Read).unwrap();
        assert_eq!(other.fill(a + PAGE_SIZE, false), Ok(()));
        assert_eq!(space.fill(a + PAGE_SIZE, true), Ok(()));
        let shared = job.usage();
        assert_eq!(space.give_back(a, 2 * PAGE_SIZE), Err(Error::Invalid));
        assert_eq!(other.give_back(a, 2 * PAGE_SIZE), Err(Error::Invalid));
        assert_eq!(job.usage(), shared);
        assert_eq!(mapped(&space, a, 1), mapped(&other, a, 1));
        assert!(mapped(&space, a, 1).is_some());
        drop(other.unmap_object(a).expect("it starts there"));
        assert_eq!(space.give_back(a, 2 * PAGE_SIZE), Ok(1));
        drop((space, other, vmo, plain));
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    /// What `killed_giver` saw: the result of its give-back, whether page 10 and page 600
    /// were still mapped after it, and the frames the job was charged less.
    type GiveOutcome = (Result<u64, Error>, bool, bool, u64);
    static KILLED_GIVE: IrqSpinLock<Option<GiveOutcome>> = IrqSpinLock::new(None);

    fn killed_giver() {
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let vmo = MemoryObject::create_on_touch(&job, 2048 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        space.map_object(at, &vmo, Access::ReadWrite).unwrap();
        assert_eq!(space.fill(at + 10 * PAGE_SIZE, true), Ok(()));
        assert_eq!(space.fill(at + 600 * PAGE_SIZE, true), Ok(()));
        let before = job.usage().frames;
        crate::sched::kill(&crate::sched::current());
        let result = space.give_back(at, 2048 * PAGE_SIZE);
        *KILLED_GIVE.lock() = Some((
            result,
            space.translate(at + 10 * PAGE_SIZE).is_some(),
            space.translate(at + 600 * PAGE_SIZE).is_some(),
            before - job.usage().frames,
        ));
    }

    ktest!(give_back_stops_when_killed, {
        // A kill reaches `give_back` within 512 pages (L6.8): the first step's pages are
        // given back, whole (out of the page tables, freed, no longer charged); the rest
        // stay, mapped and charged.
        let id = crate::sched::spawn_kernel(killed_giver, "killed-giver").expect("a thread");
        crate::sched::join_within(id, 60_000_000_000);
        assert_eq!(
            KILLED_GIVE.lock().take(),
            Some((Err(wait::KILLED), false, true, 1))
        );
    });

    ktest!(map_over_on_touch_refused, {
        // A page of a fill-on-touch mapping that was never touched is mapped as far as
        // `map_object` goes (pre-flight A12.1): nothing else maps over any part of the range.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let vmo = MemoryObject::create_on_touch(&job, 16 * PAGE_SIZE).expect("room");
        let plain = MemoryObject::create(&job, 2 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        space.map_object(at, &vmo, Access::ReadWrite).unwrap();
        for offset in [0u64, 0x5000, 0xf000] {
            assert_eq!(
                space.map_object(at + offset, &plain, Access::Read),
                Err(MapError::AlreadyMapped),
                "at {offset:#x}"
            );
        }
        // Reaching into it from below, and the object over itself.
        assert_eq!(
            space.map_object(at - 0x1000u64, &plain, Access::Read),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!(
            space.map_object(at + 0x8000u64, &vmo, Access::Read),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!((vmo.mappings(), plain.mappings()), (1, 0));
        // Next to it is free, on both sides.
        space
            .map_object(at - 0x2000u64, &plain, Access::Read)
            .unwrap();
        space
            .map_object(at + 0x10000u64, &plain, Access::Read)
            .unwrap();
        // And the reverse: a fill-on-touch object over an ordinary mapping.
        let wide = MemoryObject::create_on_touch(&job, 64 * PAGE_SIZE).expect("room");
        assert_eq!(
            space.map_object(at + 0x8000u64, &wide, Access::Read),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!(wide.mappings(), 0);
        drop(space);
        drop((vmo, plain, wide));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Where each page of a range is mapped (its frame, and whether writable), and how some
    /// objects are counted (their mappings, and the writable ones): [`range_state`].
    type RangeState = (
        alloc::vec::Vec<Option<(PhysAddr, bool)>>,
        alloc::vec::Vec<(usize, usize)>,
    );

    /// What a range call must leave alone when it fails: where each of `pages` pages from
    /// `at` is mapped, and how `objects` are counted.
    fn range_state(
        space: &AddressSpace,
        at: u64,
        pages: u64,
        objects: &[&Arc<MemoryObject>],
    ) -> RangeState {
        let mapped = (0..pages)
            .map(|i| {
                space
                    .translate(VirtAddr::new(at + i * PAGE_SIZE))
                    .map(|(frame, flags)| (frame, flags.contains(PageTableFlags::WRITABLE)))
            })
            .collect();
        let counted = objects
            .iter()
            .map(|object| (object.mappings(), object.writable()))
            .collect();
        (mapped, counted)
    }

    ktest!(range_calls_change_nothing_without_room, {
        // A range call the job cannot pay for is `NoMemory` and changes nothing (invariant
        // M13): no page, no record, no count on any object. Every record and every page
        // table is made before the first change.
        let owner = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let x = MemoryObject::create(&owner, 4 * PAGE_SIZE).expect("room");
        let y = MemoryObject::create(&owner, 4 * PAGE_SIZE).expect("room");
        let no_heap = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let mut space = AddressSpace::new_user(&no_heap).expect("a PML4 frame");
        let at = 0x1000_0000u64;
        space
            .map_object(VirtAddr::new(at), &x, Access::ReadWrite)
            .expect("room for one record");
        let state = |space: &AddressSpace| range_state(space, at, 8, &[&x, &y]);
        let before = state(&space);
        assert_eq!(before.1, [(1, 1), (0, 0)]);
        // The job's cap is full: no record more.
        let rest = KERNEL_BYTES_MIN - no_heap.usage().kernel_bytes;
        let fill = Job::charge(&no_heap, ChargeKind::KernelBytes, rest).unwrap();
        let held = heap::held(&no_heap);
        // The middle of the mapping unmapped: the part after it needs a record.
        assert_eq!(
            space.unmap_range(at + PAGE_SIZE, PAGE_SIZE).err(),
            Some(Error::NoMemory)
        );
        // The middle protected: the parts that stay writable need one each.
        assert_eq!(
            space.protect_range(at + PAGE_SIZE, PAGE_SIZE),
            Err(Error::NoMemory)
        );
        // A new mapping needs its own, over the old one or beside it.
        for (to, replace) in [(at + PAGE_SIZE, true), (at + 4 * PAGE_SIZE, false)] {
            assert_eq!(
                space.map_range(to, &y, 0, 1, Access::Read, replace).err(),
                Some(Error::NoMemory),
                "at {to:#x}"
            );
        }
        assert!(state(&space) == before);
        assert_eq!(heap::held(&no_heap), held);
        // What needs no record still works, with the cap full: the end of the mapping
        // unmapped (its record is shortened), the rest protected whole.
        drop(space.unmap_range(at + 3 * PAGE_SIZE, PAGE_SIZE).unwrap());
        assert_eq!(space.protect_range(at, 3 * PAGE_SIZE), Ok(()));
        assert_eq!(state(&space).1, [(1, 0), (0, 0)]);
        drop(fill);

        // With room for the first record a call makes and not for the second (the test hook
        // of `record`): what the first one counted is given up again.
        let at = 0x2000_0000u64;
        space
            .map_object(VirtAddr::new(at), &y, Access::ReadWrite)
            .expect("room");
        let state = |space: &AddressSpace| range_state(space, at, 4, &[&x, &y]);
        let before = state(&space);
        assert_eq!(before.1, [(1, 0), (1, 1)]);
        RECORDS_LEFT.store(1, Ordering::SeqCst);
        let protect = space.protect_range(at + PAGE_SIZE, PAGE_SIZE);
        RECORDS_LEFT.store(1, Ordering::SeqCst);
        let replaced = space
            .map_range(at + PAGE_SIZE, &x, 0, 1, Access::Read, true)
            .err();
        RECORDS_LEFT.store(u64::MAX, Ordering::SeqCst);
        assert_eq!(
            (protect, replaced),
            (Err(Error::NoMemory), Some(Error::NoMemory))
        );
        assert!(state(&space) == before);
        // The records are whole: the same calls go through now, and leave what they should.
        assert_eq!(space.protect_range(at + PAGE_SIZE, PAGE_SIZE), Ok(()));
        assert_eq!(state(&space).1, [(1, 0), (3, 2)]);
        drop(
            space
                .map_range(at + PAGE_SIZE, &x, 0, 1, Access::Read, true)
                .unwrap(),
        );
        assert_eq!(state(&space).1, [(2, 0), (2, 2)]);
        drop(space);
        assert_eq!((x.mappings(), y.mappings()), (0, 0));
        assert_eq!(no_heap.usage(), JobLimits::default());

        // No room for a page table: the range reaches over a 2 MiB boundary, into a stretch
        // with no table yet. The page it would have replaced stays.
        let tight = Job::new_child(
            &Job::root(),
            JobLimits {
                frames: 4,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let mut space = AddressSpace::new_user(&tight).expect("a PML4 frame");
        let at = 0x1F_E000u64;
        let two = x.slice(&owner, 0, 2 * PAGE_SIZE).expect("room");
        space
            .map_object(VirtAddr::new(at), &two, Access::Read)
            .expect("frames for three tables");
        let state = |space: &AddressSpace| range_state(space, at, 4, &[&x, &y]);
        let before = state(&space);
        for replace in [true, false] {
            assert_eq!(
                space
                    .map_range(at + PAGE_SIZE, &y, 0, 2, Access::ReadWrite, replace)
                    .err(),
                Some(if replace {
                    Error::NoMemory
                } else {
                    Error::Invalid
                })
            );
        }
        assert_eq!(
            space
                .map_range(at + 2 * PAGE_SIZE, &y, 0, 1, Access::Read, false)
                .err(),
            Some(Error::NoMemory)
        );
        assert!(state(&space) == before);
        assert_eq!(tight.usage().frames, 4);
        drop(space);
        drop(two);
        assert_eq!(tight.usage(), JobLimits::default());
        assert_eq!(owner.usage().frames, 8);
    });

    ktest!(range_records_count_by_their_own_access, {
        // Each record of a cut mapping is one mapping of its object, counted by its own
        // access (invariants M5, M6, M13), and a new record is checked against the counts as
        // they are before anything is taken out: the object is never writable and executable
        // at once, in any order of calls.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let x = MemoryObject::create(&job, 4 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = 0x1000_0000u64;
        let other = 0x2000_0000u64;
        let counts = |x: &Arc<MemoryObject>| (x.mappings(), x.writable());
        let state = |space: &AddressSpace| range_state(space, at, 4, &[&x]);
        space
            .map_object(VirtAddr::new(at), &x, Access::ReadWrite)
            .expect("room");
        assert_eq!(counts(&x), (1, 1));
        // The second page out: two records, both writable.
        drop(space.unmap_range(at + PAGE_SIZE, PAGE_SIZE).unwrap());
        assert_eq!(counts(&x), (2, 2));
        assert_eq!(
            state(&space).0,
            [
                Some((x.frame(0), true)),
                None,
                Some((x.frame(2), true)),
                Some((x.frame(3), true))
            ]
        );
        // Writable somewhere: not executable anywhere, in the hole or over all of it. The
        // records a replacement would take out still count against it.
        let before = state(&space);
        for (start, first, pages, replace) in [
            (at + PAGE_SIZE, 1, 1, false),
            (other, 0, 4, false),
            (at, 0, 4, true),
        ] {
            assert_eq!(
                space
                    .map_range(start, &x, first, pages, Access::ReadExecute, replace)
                    .err(),
                Some(Error::Invalid),
                "at {start:#x}"
            );
        }
        assert!(state(&space) == before);
        // Protected record by record: the count follows each.
        assert_eq!(space.protect_range(at, PAGE_SIZE), Ok(()));
        assert_eq!(counts(&x), (2, 1));
        assert_eq!(
            space
                .map_range(at + PAGE_SIZE, &x, 1, 1, Access::ReadExecute, false)
                .err(),
            Some(Error::Invalid)
        );
        // Half of the second record: it is cut, and the half that stays writable counts.
        assert_eq!(space.protect_range(at + 2 * PAGE_SIZE, PAGE_SIZE), Ok(()));
        assert_eq!(counts(&x), (3, 1));
        assert_eq!(space.protect_range(at + 3 * PAGE_SIZE, PAGE_SIZE), Ok(()));
        assert_eq!(counts(&x), (3, 0));
        // Written by nobody now: executable, in the hole.
        drop(
            space
                .map_range(at + PAGE_SIZE, &x, 1, 1, Access::ReadExecute, false)
                .unwrap(),
        );
        assert_eq!(counts(&x), (4, 0));
        let (frame, flags) = space.translate(VirtAddr::new(at + PAGE_SIZE)).unwrap();
        assert_eq!(frame, x.frame(1));
        assert!(!flags.intersects(PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE));
        // Executable somewhere: not writable anywhere, not even in place of the executable
        // record itself in one call.
        let before = state(&space);
        for (start, first, replace) in [(other, 0, false), (at, 0, true), (at + PAGE_SIZE, 1, true)]
        {
            assert_eq!(
                space
                    .map_range(start, &x, first, 1, Access::ReadWrite, replace)
                    .err(),
                Some(Error::Invalid),
                "at {start:#x}"
            );
        }
        assert!(state(&space) == before);
        assert_eq!(counts(&x), (4, 0));
        // The executable page unmapped: writable again, as a new mapping.
        drop(space.unmap_range(at + PAGE_SIZE, PAGE_SIZE).unwrap());
        drop(
            space
                .map_range(at + PAGE_SIZE, &x, 1, 1, Access::ReadWrite, false)
                .unwrap(),
        );
        assert_eq!(counts(&x), (4, 1));
        // The old call takes the record that starts at its address, and only that one.
        assert_eq!(
            space
                .unmap_object(VirtAddr::new(at + 3 * PAGE_SIZE))
                .ok()
                .map(|o| Arc::ptr_eq(&o, &x)),
            Some(true)
        );
        assert_eq!(counts(&x), (3, 1));
        assert_eq!(
            state(&space).0,
            [
                Some((x.frame(0), false)),
                Some((x.frame(1), true)),
                Some((x.frame(2), false)),
                None
            ]
        );
        drop(space);
        assert_eq!(counts(&x), (0, 0));
        drop(x);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(range_calls_leave_loaded_pages, {
        // To every range call a page the program was loaded with is out of reach, whether
        // the address space owns it (`map_new`) or the loader mapped it from an object with a
        // record of its own (`map_loaded`, amendment A1): never replaced, never unmapped,
        // never cut; `protect_range` takes write from the first kind and finds none to take
        // from the second. And a fill-on-touch record goes whole or not at all.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let image = MemoryObject::create(&job, 4 * PAGE_SIZE).expect("room");
        let other = MemoryObject::create(&job, 4 * PAGE_SIZE).expect("room");
        let stack = MemoryObject::create_on_touch(&job, 4 * PAGE_SIZE).expect("room");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let user_rw = PageTableFlags::PRESENT
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_EXECUTE;
        // The loader's own page, its record (pages 1 and 2 of the image) right after it, a
        // free page, a mapping of the program's own, and a fill-on-touch mapping.
        let own = 0x1000_0000u64;
        let loaded = own + PAGE_SIZE;
        let mine = own + 4 * PAGE_SIZE;
        let touch = 0x2000_0000u64;
        let own_frame = space.map_new(VirtAddr::new(own), user_rw).expect("room");
        space
            .map_loaded(loaded, &image, 1, 2, Access::ReadExecute)
            .expect("room");
        space
            .map_object(VirtAddr::new(mine), &other, Access::ReadWrite)
            .expect("room");
        space
            .map_object(VirtAddr::new(touch), &stack, Access::ReadWrite)
            .expect("room");
        space.fill(VirtAddr::new(touch + PAGE_SIZE), true).unwrap();
        let state = |space: &AddressSpace| {
            (
                range_state(space, own, 8, &[&image, &other, &stack]),
                range_state(space, touch, 4, &[]).0,
            )
        };
        let before = state(&space);
        assert_eq!(before.0.1, [(1, 0), (1, 1), (1, 1)]);
        assert_eq!(
            before.0.0[..4],
            [
                Some((own_frame, true)),
                Some((image.frame(1), false)),
                Some((image.frame(2), false)),
                None
            ]
        );
        // Every range that holds a page of either kind, alone or with the program's own
        // mapping; and every part of the fill-on-touch mapping.
        let refused = [
            (own, 1),
            (loaded, 1),
            (loaded + PAGE_SIZE, 1),
            (loaded, 2),
            (own, 3),
            (own - PAGE_SIZE, 2),
            (loaded + PAGE_SIZE, 2),
            (loaded + PAGE_SIZE, 4),
            (own, 8),
            (touch, 1),
            (touch + PAGE_SIZE, 1),
            (touch + PAGE_SIZE, 3),
            (touch - PAGE_SIZE, 2),
            (touch + 3 * PAGE_SIZE, 2),
        ];
        for (start, pages) in refused {
            let len = pages * PAGE_SIZE;
            assert_eq!(
                space.unmap_range(start, len).err(),
                Some(Error::Invalid),
                "unmap {start:#x}+{pages}"
            );
            if pages <= 4 {
                for replace in [true, false] {
                    assert_eq!(
                        space
                            .map_range(start, &other, 0, pages, Access::Read, replace)
                            .err(),
                        Some(Error::Invalid),
                        "map {start:#x}+{pages}, replace {replace}"
                    );
                }
            }
        }
        // The old call takes neither: no record of the program's own starts there.
        for start in [own, loaded] {
            assert_eq!(
                space.unmap_object(VirtAddr::new(start)).err(),
                Some(UnmapError::NotMapped)
            );
        }
        // Nor is any part of a fill-on-touch mapping protected, or a page that is not there.
        for (start, pages) in [(touch, 4), (touch + PAGE_SIZE, 1), (own, 4), (loaded, 3)] {
            assert_eq!(
                space.protect_range(start, pages * PAGE_SIZE),
                Err(Error::Invalid),
                "protect {start:#x}+{pages}"
            );
        }
        assert!(state(&space) == before);
        // The loader's record has no write to lose: 0, and it is not cut (still one record).
        assert_eq!(space.protect_range(loaded + PAGE_SIZE, PAGE_SIZE), Ok(()));
        assert_eq!(space.protect_range(loaded, 2 * PAGE_SIZE), Ok(()));
        assert!(state(&space) == before);
        // The address space's own page loses write, with the record after it unchanged.
        assert_eq!(space.protect_range(own, 3 * PAGE_SIZE), Ok(()));
        let after = state(&space);
        assert_eq!(after.0.0[0], Some((own_frame, false)));
        assert_eq!(
            (&after.0.0[1..], &after.0.1, &after.1),
            (&before.0.0[1..], &before.0.1, &before.1)
        );
        // What is the program's own goes: its mapping, and the fill-on-touch one whole,
        // with the free addresses around them.
        drop(space.unmap_range(mine - PAGE_SIZE, 5 * PAGE_SIZE).unwrap());
        drop(space.unmap_range(touch - PAGE_SIZE, 6 * PAGE_SIZE).unwrap());
        assert_eq!(
            range_state(&space, own, 8, &[&image, &other, &stack]).1,
            [(1, 0), (0, 0), (0, 0)]
        );
        assert_eq!(space.translate(VirtAddr::new(touch + PAGE_SIZE)), None);
        drop(space);
        drop((image, other, stack));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// What [`killed_ranger`] saw: the errors of its calls, how many pages of its range
    /// were mapped after each, and how the object was counted.
    type RangeOutcome = (Option<Error>, usize, usize);
    static KILLED_RANGE: IrqSpinLock<Option<[RangeOutcome; 5]>> = IrqSpinLock::new(None);
    static KILLED_RANGE_CLEAN: AtomicU64 = AtomicU64::new(0);

    fn killed_ranger() {
        const PAGES: u64 = 2048;
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let object = MemoryObject::create_physical(
            &job,
            crate::object::memory::TEST_DEVICE_BASE,
            PAGES * PAGE_SIZE,
        )
        .expect("a free range");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = 0x1000_0000u64;
        let left = |space: &AddressSpace| {
            (0..PAGES)
                .filter(|i| space.translate(VirtAddr::new(at + i * PAGE_SIZE)).is_some())
                .count()
        };
        let mut outcome = [(None, 0, 0); 5];
        // Killed while page 700 goes in, with nothing to replace: what went in comes out.
        KILL_MAP_AT.store(700, Ordering::SeqCst);
        let result = space.map_range(at, &object, 0, PAGES, Access::Read, false);
        KILL_MAP_AT.store(u64::MAX, Ordering::SeqCst);
        outcome[0] = (result.err(), left(&space), object.mappings());
        // Already killed: every call stops in its checks, before it changes anything.
        let result = space.map_range(at, &object, 0, PAGES, Access::Read, true);
        outcome[1] = (result.err(), left(&space), object.mappings());
        let result = space.unmap_range(at, PAGES * PAGE_SIZE);
        outcome[2] = (result.err(), left(&space), object.mappings());
        let result = space.protect_range(at, PAGE_SIZE);
        outcome[3] = (result.err(), left(&space), object.mappings());
        let result = space.map_range(at, &object, 0, 1, Access::Read, false);
        outcome[4] = (result.err(), left(&space), object.mappings());
        *KILLED_RANGE.lock() = Some(outcome);
        drop((space, object));
        let clean = job.usage() == JobLimits::default();
        KILLED_RANGE_CLEAN.store(u64::from(clean) + 1, Ordering::SeqCst);
    }

    /// What [`killed_replacer`] saw: its call's result, how many pages of the range were
    /// the new mapping's after it, and how the two objects were counted.
    static KILLED_REPLACE: IrqSpinLock<Option<(bool, usize, [usize; 2])>> = IrqSpinLock::new(None);

    fn killed_replacer() {
        const PAGES: u64 = 2048;
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let old = MemoryObject::create_physical(
            &job,
            crate::object::memory::TEST_DEVICE_BASE,
            PAGES * PAGE_SIZE,
        )
        .expect("a free range");
        let new = MemoryObject::create_physical(
            &job,
            crate::object::memory::TEST_DEVICE_BASE + PAGES * PAGE_SIZE,
            PAGES * PAGE_SIZE,
        )
        .expect("a free range");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = 0x1000_0000u64;
        space
            .map_object(VirtAddr::new(at), &old, Access::Read)
            .expect("room");
        // Killed while page 700 of a replacement goes in: it runs to its end.
        KILL_MAP_AT.store(700, Ordering::SeqCst);
        let result = space.map_range(at, &new, 0, PAGES, Access::Read, true);
        KILL_MAP_AT.store(u64::MAX, Ordering::SeqCst);
        let ok = result.is_ok();
        // With the address-space lock released, in a system call.
        drop(result);
        let replaced = (0..PAGES)
            .filter(|&i| {
                space
                    .translate(VirtAddr::new(at + i * PAGE_SIZE))
                    .is_some_and(|(frame, _)| frame == new.frame(i))
            })
            .count();
        *KILLED_REPLACE.lock() = Some((ok, replaced, [old.mappings(), new.mappings()]));
        drop((space, old, new));
    }

    ktest!(range_calls_stop_when_killed, {
        // A kill reaches a range call in the walks it makes before it changes anything, and,
        // when it replaces nothing, while its pages go in (L6.8): those come out again, are
        // shot down, and nothing stays counted. A killed thread's later calls stop at their
        // first check.
        let id = crate::sched::spawn_kernel(killed_ranger, "killed-ranger").expect("a thread");
        crate::sched::join_within(id, 60_000_000_000);
        let outcome = KILLED_RANGE.lock().take().expect("the thread reported");
        assert_eq!(outcome, [(Some(wait::KILLED), 0, 0); 5]);
        assert_eq!(
            KILLED_RANGE_CLEAN.load(Ordering::SeqCst),
            2,
            "the job is clean"
        );
        // A replacement that has begun is never left half done: every page is the new
        // object's, and the old mapping is gone whole.
        let id = crate::sched::spawn_kernel(killed_replacer, "killed-replacer").expect("a thread");
        crate::sched::join_within(id, 60_000_000_000);
        let outcome = KILLED_REPLACE.lock().take().expect("the thread reported");
        assert_eq!(outcome, (true, 2048, [0, 1]));
    });

    #[cfg(target_arch = "aarch64")]
    ktest!(user_space_shares_kernel_half, {
        let user = AddressSpace::new_user(&Job::root()).expect("TTBR0 root");
        let shared = vm::kernel();
        let before = vm::current();
        crate::arch::interrupts::without_interrupts(|| {
            // SAFETY: user stays alive, IRQs masked until the original root is back.
            unsafe { vm::activate(user.pml4) };
            let roots = (vm::current(), vm::kernel());
            unsafe { vm::activate(before) };
            assert_eq!(roots, (user.pml4, shared));
            assert_ne!(roots.0, roots.1);
        });
    });
    #[cfg(target_arch = "x86_64")]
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
