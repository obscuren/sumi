//! Memory objects: fixed-size sets of zeroed pages that can be mapped into several address
//! spaces at once. Shared memory is the only exception to process isolation, so everything a
//! holder can do with one is checked against its handle's rights by the system calls, and the
//! object itself only hands out its frames to the address-space code that maps them.
//!
//! An object owns its frames. They and the object's own heap memory are charged to the job of
//! the process that created it, before anything is allocated, and released when the object is
//! destroyed: when its last handle is closed and its last mapping is gone (each mapping holds
//! the object). Unmapping releases nothing of the object's. An object made against a quota
//! (`vmo_create_charged`) is charged to the quota's job instead, and holds its pages of the
//! quota until it is destroyed (see `quota`).
//!
//! # Physical objects
//!
//! A *physical* object ([`MemoryObject::create_physical`], `mmio_create`, spec §6.5) names a
//! fixed range of device memory instead: it owns no frames, and frees none when it dies. Its
//! range lies below the machine's physical address limit ([`physical_end`]: a page-table
//! entry past MAXPHYADDR has reserved bits set), never overlaps memory the kernel owns (RAM as
//! the boot memory map lists it, the local APIC's page, every I/O APIC's page, a rejected one's
//! too: `AccessDenied`), and at most one live physical object holds a page ([`CLAIMED`],
//! `Busy`). It is charged as kernel bytes only (its record). It is mapped uncached (`vmm`),
//! never executable, and cannot be pinned for DMA. The kernel does not copy to or from the
//! object itself: `vmo_read` and `vmo_write` are `Invalid` (device registers are accessed
//! through a mapping, with the widths the device needs), and `process_read_memory`
//! (`usercopy::read_translated`, which reads through the HHDM) refuses its pages. A system
//! call that copies a user buffer the caller mapped from it (`copy_from_user`, as in
//! `channel_write`) goes through the caller's own uncached mapping, as the caller's own
//! access would.
//!
//! # W^X across mappings
//!
//! No object is ever writable and executable at once, in one address space or across several
//! (spec §8.3). Each object counts its mappings, its writable mappings (and writes under way,
//! [`Writer`]), its executable ones and its DMA pins ([`Pinned`]: a device may write it), under
//! a lock of its own ([`Uses`]): a writable mapping or a write is refused while an executable
//! mapping exists, an executable mapping while a writable one, a write or a pin does, and a pin
//! while an executable mapping does. Checking and counting are one step under that lock, so
//! two spaces mapping an object at the same time (or a mapping and a pin) cannot both pass. A
//! mapping leaves the counts only once its pages are out of every TLB (see [`MappedObject`]),
//! so a stale writable translation never meets a new executable one.
//!
//! # The framebuffer
//!
//! The memory object a display manager claims the screen with ([`framebuffer`], spec §6.2,
//! invariant B12) is of a third kind: like a physical object it names fixed pages (the
//! framebuffer's) and owns no frames, is charged as kernel bytes only, is never executable or
//! pinned, and is never copied by the kernel (`vmo_read` and `vmo_write` are `Invalid`; a
//! reader of the process's memory refuses its pages, which are not write-back). It is mapped
//! with the memory type of the kernel's own mapping of the same pages ([`CacheType`], read
//! from that mapping's page-table entry when the framebuffer object is made), so no page is
//! mapped with two memory types. When it dies (its last handle and its last mapping gone), the
//! kernel takes the screen back (`framebuffer::Claim`).
//!
//! The lock is a leaf: nothing is taken under it. It is an `IrqSpinLock`, so it may be taken
//! from under another spinning lock: a DMA object takes it under its own list of pins (`dma`).
//! (An address space, and the mappings with it, is no longer dropped with interrupts off:
//! `Drop for Process` asserts interrupts on.)

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;

use sumi_abi::{Error, rights};
use x86_64::PhysAddr;

use crate::arch::x86_64::{apic, cpu, ioapic};
use crate::boot;
use crate::mm::vmm::{Access, CacheType};
use crate::mm::{heap, pmm};
use crate::object::framebuffer;
use crate::object::job::{Charge, ChargeKind, Job};
use crate::object::quota::{Quota, QuotaPages};
use crate::sync::IrqSpinLock;

const PAGE_SIZE: u64 = 4096;

/// The rights of the handle `vmo_create` returns: never `EXECUTE`.
pub const VMO_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

/// The headroom of an object besides its list of frames: the object in its `Arc`
/// (`mm::heap::charging`).
const VMO_HEADROOM: u64 = heap::arc_headroom::<MemoryObject>();

/// Physical objects lie below this address (spec §6.5): the most a page-table entry can name.
const PHYSICAL_LIMIT: u64 = 1 << 52;

/// The end of the physical addresses a physical object may name: [`PHYSICAL_LIMIT`], or the
/// machine's MAXPHYADDR if lower (`cpu::physical_address_bits`). A page-table entry naming a
/// frame at or above `1 << MAXPHYADDR` has reserved bits set, and the kernel's own accesses
/// through it (a user copy) would take a fault it does not resume from.
fn physical_end() -> u64 {
    PHYSICAL_LIMIT.min(1u64 << cpu::physical_address_bits().min(52))
}

/// The ranges (`start..end`, page aligned) live physical objects hold: at most one holder per
/// page. A leaf lock (L6: only the kernel heap's lock is taken under it, as `claim_physical`
/// reserves room), an `IrqSpinLock` as every leaf is; a physical object is dropped with
/// interrupts on, with the address space that maps it (`Drop for Process` asserts it).
static CLAIMED: IrqSpinLock<Vec<Range<u64>>> = IrqSpinLock::new(Vec::new());

/// A fixed-size set of zeroed pages, or a fixed range of device memory (see the module docs).
pub struct MemoryObject {
    kind: Kind,
    /// Its mappings, writes and pins, for W^X across mappings (see the module docs).
    uses: IrqSpinLock<Uses>,
    /// The frames (`Frames`), for an object with pages of its own.
    _frames_charge: Option<Charge>,
    /// Its pages of the quota it was made against, if any; given back after the charge.
    _quota: Option<QuotaPages>,
}

/// What a memory object's pages are.
enum Kind {
    /// Frames of its own, one per page, in order; freed when it is dropped.
    Paged(Vec<PhysAddr>),
    /// `pages` pages of device memory from `base`, claimed in [`CLAIMED`] while it lives.
    Physical { base: PhysAddr, pages: u64 },
    /// The framebuffer's `pages` pages from `base`, mapped with `cache`, the memory type of the
    /// kernel's own mapping of them; the screen is claimed while it lives (see the module docs).
    Framebuffer {
        base: PhysAddr,
        pages: u64,
        cache: CacheType,
        /// The claim of the screen; dropped with the object, which ends it.
        _claim: framebuffer::Claim,
    },
}

/// What holds a memory object besides its handles, counted under its lock (see the module
/// docs). Each count is bounded by kernel memory: a mapping and a pin have a charged record,
/// and a write runs on a thread.
#[derive(Default)]
struct Uses {
    /// The address-space mappings that hold the object.
    mappings: usize,
    /// Its writable mappings, and the writes under way ([`Writer`]).
    writable: usize,
    /// Its executable mappings.
    executable: usize,
    /// Its DMA pins ([`Pinned`]).
    pinned: usize,
}

impl MemoryObject {
    /// A memory object of `size` bytes rounded up to whole pages, zeroed, charged to `job`
    /// (its frames, then its heap's headroom) before anything is allocated. `Invalid` if `size` is 0 or
    /// rounding it up overflows; `NoMemory` if the job has no room, or memory ran out.
    pub fn create(job: &Arc<Job>, size: u64) -> Result<Arc<MemoryObject>, Error> {
        let pages = pages(size)?;
        let frames_charge = Job::charge(job, ChargeKind::Frames, pages)?;
        heap::charging(job, heap_headroom(pages), || {
            MemoryObject::fill(pages, frames_charge, None)
        })?
    }

    /// A physical object for the device memory `phys .. phys + size`, its record charged to
    /// `job` (see the module docs). `Invalid` unless `phys` and `size` are multiples of 4096,
    /// `size` > 0 and the range ends at or below 2^52 and the machine's physical address limit
    /// (2^MAXPHYADDR, [`physical_end`]); `AccessDenied` if it overlaps memory the
    /// kernel owns; `NoMemory` if `job` has no room; `Busy` if it overlaps a live physical
    /// object's range.
    pub fn create_physical(job: &Arc<Job>, phys: u64, size: u64) -> Result<Arc<Self>, Error> {
        if size == 0 || !phys.is_multiple_of(PAGE_SIZE) || !size.is_multiple_of(PAGE_SIZE) {
            return Err(Error::Invalid);
        }
        let range = match phys.checked_add(size) {
            Some(end) if end <= physical_end() => phys..end,
            _ => return Err(Error::Invalid),
        };
        if kernel_owns(&range) {
            return Err(Error::AccessDenied);
        }
        MemoryObject::claim_physical(job, range)
    }

    /// The object over the framebuffer's `pages` pages from `base` (page aligned), mapped with
    /// `cache`, for a claim of the screen (see the module docs): only `framebuffer::claim`
    /// makes one, once it holds the claim `claim`, which the object keeps and which ends with
    /// it. Its record is charged to `job`; `NoMemory` if `job` has no room, and then `claim` is
    /// dropped here, which ends it too.
    pub(super) fn create_framebuffer(
        job: &Arc<Job>,
        base: PhysAddr,
        pages: u64,
        cache: CacheType,
        claim: framebuffer::Claim,
    ) -> Result<Arc<Self>, Error> {
        heap::charging(job, VMO_HEADROOM, move || {
            Arc::new(MemoryObject {
                kind: Kind::Framebuffer {
                    base,
                    pages,
                    cache,
                    _claim: claim,
                },
                uses: IrqSpinLock::new(Uses::default()),
                _frames_charge: None,
                _quota: None,
            })
        })
    }

    /// The physical object for the checked device range `range`: its record allocated for
    /// `job`, the range claimed in [`CLAIMED`]. `NoMemory` if `job` has no room; `Busy` if a
    /// live physical object holds a page of it.
    fn claim_physical(job: &Arc<Job>, range: Range<u64>) -> Result<Arc<Self>, Error> {
        let (phys, size) = (range.start, range.end - range.start);
        heap::charging(job, VMO_HEADROOM, || {
            {
                let mut claimed = CLAIMED.lock();
                if claimed
                    .iter()
                    .any(|c| c.start < range.end && range.start < c.end)
                {
                    return Err(Error::Busy);
                }
                // Room first, so the push cannot fail. The list is the kernel's, not the
                // job's (it outlives the object): it only ever grows to the most physical
                // objects alive at once.
                heap::for_kernel(|| claimed.try_reserve(1)).map_err(|_| Error::NoMemory)?;
                claimed.push(range);
            }
            // Its `Drop` gives the range back.
            Ok(Arc::new(MemoryObject {
                kind: Kind::Physical {
                    base: PhysAddr::new(phys),
                    pages: size / PAGE_SIZE,
                },
                uses: IrqSpinLock::new(Uses::default()),
                _frames_charge: None,
                _quota: None,
            }))
        })?
    }

    /// A memory object of `size` bytes, as [`MemoryObject::create`] makes, made against
    /// `quota` (spec §7.1): it first reserves its pages in the quota, then charges its frames
    /// and its heap to the quota's job, before anything is allocated. `Invalid` if `size` is 0
    /// or rounding it up overflows, or if the quota's job has been killed; `NoMemory` if the
    /// quota, the job or the machine has no room. Nothing stays reserved or charged on error.
    pub fn create_charged(quota: &Arc<Quota>, size: u64) -> Result<Arc<MemoryObject>, Error> {
        let pages = pages(size)?;
        let job = quota.job();
        // Killed is `Invalid` whatever else is short; checked again once charged (see
        // `Job::charge_live`).
        if job.is_killed() {
            return Err(Error::Invalid);
        }
        // More than the root job could ever hold fails at the charge anyway. Refused before the
        // reservation, so the pages a quota holds for objects still being made stay bounded
        // (`quota_used` reports them: see `syscalls::dispatch`).
        if pages > Job::root().limits().frames {
            return Err(Error::NoMemory);
        }
        let reserved = quota.reserve(pages)?;
        let frames_charge = Job::charge_live(job, ChargeKind::Frames, pages, Error::Invalid)?;
        heap::charging(job, heap_headroom(pages), || {
            MemoryObject::fill(pages, frames_charge, Some(reserved))
        })?
    }

    /// Allocates and zeroes `pages` frames for a new object that `frames_charge` already pays
    /// for, in its job's charging scope. `NoMemory` if memory ran out; the frames taken so far
    /// are freed then.
    fn fill(
        pages: u64,
        frames_charge: Charge,
        quota: Option<QuotaPages>,
    ) -> Result<Arc<MemoryObject>, Error> {
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(pages as usize)
            .map_err(|_| Error::NoMemory)?;
        for _ in 0..pages {
            let Some(frame) = pmm::alloc_frame() else {
                for frame in frames {
                    pmm::free_frame(frame);
                }
                return Err(Error::NoMemory);
            };
            // SAFETY: the frame was just allocated, so nothing else references it; the HHDM
            // maps it.
            unsafe { core::ptr::write_bytes(hhdm(frame), 0, PAGE_SIZE as usize) };
            frames.push(frame);
        }
        Ok(Arc::new(MemoryObject {
            kind: Kind::Paged(frames),
            uses: IrqSpinLock::new(Uses::default()),
            _frames_charge: Some(frames_charge),
            _quota: quota,
        }))
    }

    /// How many pages it has.
    pub fn page_count(&self) -> u64 {
        match &self.kind {
            Kind::Paged(frames) => frames.len() as u64,
            Kind::Physical { pages, .. } | Kind::Framebuffer { pages, .. } => *pages,
        }
    }

    /// The size in bytes, a multiple of 4096 (below 2^52 for a physical object, and within
    /// the machine's memory for any other, so it cannot overflow).
    pub fn size(&self) -> u64 {
        self.page_count() * PAGE_SIZE
    }

    /// The physical address of page `page` (< [`page_count`](Self::page_count)), for an
    /// address space to map. A frame stays the object's: whoever maps it must unmap it before
    /// dropping its reference.
    pub fn frame(&self, page: u64) -> PhysAddr {
        assert!(page < self.page_count(), "memory: page out of range");
        match &self.kind {
            Kind::Paged(frames) => frames[page as usize],
            Kind::Physical { base, .. } | Kind::Framebuffer { base, .. } => {
                *base + page * PAGE_SIZE
            }
        }
    }

    /// Whether it names fixed physical pages instead of frames of its own: a physical object
    /// (device memory) or the framebuffer's (see the module docs). Such an object is never
    /// executable, pinned or copied by the kernel.
    pub fn is_physical(&self) -> bool {
        !matches!(self.kind, Kind::Paged(_))
    }

    /// Whether it is the object of a claim of the screen (see the module docs).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn is_framebuffer(&self) -> bool {
        matches!(self.kind, Kind::Framebuffer { .. })
    }

    /// The memory type its pages are mapped with: write-back for frames of its own, uncached
    /// for device memory, the kernel's own mapping's for the framebuffer.
    pub fn cache_type(&self) -> CacheType {
        match self.kind {
            Kind::Paged(_) => CacheType::WRITE_BACK,
            Kind::Physical { .. } => CacheType::UNCACHED,
            Kind::Framebuffer { cache, .. } => cache,
        }
    }

    /// Its own frames, one per page in order; `None` for a physical or framebuffer object.
    fn own_frames(&self) -> Option<&[PhysAddr]> {
        match &self.kind {
            Kind::Paged(frames) => Some(frames),
            Kind::Physical { .. } | Kind::Framebuffer { .. } => None,
        }
    }

    /// How many mappings hold the object now.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn mappings(&self) -> usize {
        self.uses.lock().mappings
    }

    /// How many DMA pins hold the object now (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn pins(&self) -> usize {
        self.uses.lock().pinned
    }

    /// Records a new mapping of the object that allows `access` (see [`MappedObject`]), unless
    /// it would make the object writable and executable at once (see the module docs):
    /// `Invalid` for `ReadExecute` while the object has a writable mapping anywhere, a write
    /// is under way or a DMA pin holds it, or if it is physical, and for `ReadWrite` while it
    /// has an executable mapping anywhere. The check and the count are one step under the
    /// object's lock.
    pub fn mapped(self: &Arc<Self>, access: Access) -> Result<MappedObject, Error> {
        let mut uses = self.uses.lock();
        match access {
            Access::Read => {}
            Access::ReadWrite if uses.executable > 0 => return Err(Error::Invalid),
            Access::ReadWrite => uses.writable += 1,
            Access::ReadExecute if uses.writable > 0 || uses.pinned > 0 || self.is_physical() => {
                return Err(Error::Invalid);
            }
            Access::ReadExecute => uses.executable += 1,
        }
        uses.mappings += 1;
        drop(uses);
        Ok(MappedObject {
            object: self.clone(),
            access,
        })
    }

    /// Pins the object for a device's DMA (`dma`): `Invalid` if it is physical or has an
    /// executable mapping anywhere. Until the returned [`Pinned`] is dropped the object lives,
    /// with its frames, and cannot be mapped executable (see the module docs). The check and
    /// the count are one step under the object's lock.
    pub fn pin(self: &Arc<Self>) -> Result<Pinned, Error> {
        if self.is_physical() {
            return Err(Error::Invalid);
        }
        let mut uses = self.uses.lock();
        if uses.executable > 0 {
            return Err(Error::Invalid);
        }
        uses.pinned += 1;
        drop(uses);
        Ok(Pinned(self.clone()))
    }

    /// Starts writing to the object from the kernel side: `Invalid` while it has an
    /// executable mapping anywhere, or if it is physical. Until the returned [`Writer`] is
    /// dropped the object counts as writable, so it cannot be mapped executable meanwhile (see
    /// the module docs).
    pub fn writer(&self) -> Result<Writer<'_>, Error> {
        if self.is_physical() {
            return Err(Error::Invalid);
        }
        let mut uses = self.uses.lock();
        if uses.executable > 0 {
            return Err(Error::Invalid);
        }
        uses.writable += 1;
        Ok(Writer(self))
    }

    /// Checks that the kernel may copy `offset..offset + len` of the object: `Invalid` if it
    /// does not lie inside the object, or if the object is physical (device memory is accessed
    /// through mappings only).
    pub fn check_range(&self, offset: u64, len: u64) -> Result<(), Error> {
        if self.is_physical() {
            return Err(Error::Invalid);
        }
        match offset.checked_add(len) {
            Some(end) if end <= self.size() => Ok(()),
            _ => Err(Error::Invalid),
        }
    }

    /// Copies `src` into the object at `offset`: `Invalid` if that passes its size, or while
    /// the object has an executable mapping (see [`writer`](Self::writer)).
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), Error> {
        self.check_range(offset, src.len() as u64)?;
        self.writer()?.write(offset, src)
    }

    /// Copies from the object at `offset` into `dst`; `Invalid` if that passes its size.
    /// Concurrent writers may leave a mix of old and new bytes.
    pub fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), Error> {
        self.check_range(offset, dst.len() as u64)?;
        self.for_each_piece(offset, dst.len(), |at, range| {
            // SAFETY: as in `write`, with the roles swapped.
            unsafe {
                core::ptr::copy_nonoverlapping(at, dst[range.clone()].as_mut_ptr(), range.len())
            }
        });
        Ok(())
    }

    /// Splits `offset..offset + len` (inside the object, which is not physical: see
    /// [`check_range`](Self::check_range)) at page boundaries; calls `f` with each piece's
    /// address through the HHDM and its range within `0..len`.
    fn for_each_piece(&self, offset: u64, len: usize, mut f: impl FnMut(*mut u8, Range<usize>)) {
        let frames = self
            .own_frames()
            .expect("memory: the kernel copies only objects with frames of their own");
        let mut done = 0;
        while done < len {
            let at = offset + done as u64;
            let (page, within) = (at / PAGE_SIZE, at % PAGE_SIZE);
            let n = (len - done).min((PAGE_SIZE - within) as usize);
            // SAFETY: (pointer arithmetic only) `within < PAGE_SIZE`, so the address stays
            // inside the frame.
            let ptr = unsafe { hhdm(frames[page as usize]).add(within as usize) };
            f(ptr, done..done + n);
            done += n;
        }
    }
}

impl core::fmt::Debug for MemoryObject {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("MemoryObject")
            .field("size", &self.size())
            .field("physical", &self.is_physical())
            .finish_non_exhaustive()
    }
}

/// The pages an object of `size` bytes takes, rounded up: `Invalid` if `size` is 0 or rounding
/// it up overflows.
fn pages(size: u64) -> Result<u64, Error> {
    if size == 0 {
        return Err(Error::Invalid);
    }
    Ok(size
        .checked_next_multiple_of(PAGE_SIZE)
        .ok_or(Error::Invalid)?
        / PAGE_SIZE)
}

/// The headroom of an object of `pages` pages: itself and its list of frames. Taken after
/// its `pages` frames are charged, which fit within the machine, so this cannot overflow.
fn heap_headroom(pages: u64) -> u64 {
    VMO_HEADROOM + heap::array_headroom::<PhysAddr>(pages as usize)
}

/// The address of `frame` through the HHDM.
fn hhdm(frame: PhysAddr) -> *mut u8 {
    (boot::hhdm_offset() + frame.as_u64()) as *mut u8
}

/// Whether `range` overlaps memory the kernel owns (spec §6.5): a memory-map entry of a kind
/// that is RAM to the kernel (usable, bootloader-reclaimable, kernel and modules, ACPI
/// reclaimable or NVS, framebuffer), the local APIC's register page or an I/O APIC's (one
/// `ioapic::add` rejected included).
fn kernel_owns(range: &Range<u64>) -> bool {
    use boot::memmap::{
        ACPI_NVS, ACPI_RECLAIMABLE, BOOTLOADER_RECLAIMABLE, EXECUTABLE_AND_MODULES, FRAMEBUFFER,
        USABLE,
    };
    const OWNED: [u64; 6] = [
        USABLE,
        BOOTLOADER_RECLAIMABLE,
        EXECUTABLE_AND_MODULES,
        ACPI_RECLAIMABLE,
        ACPI_NVS,
        FRAMEBUFFER,
    ];
    let overlaps = |start: u64, len: u64| {
        let end = start.saturating_add(len);
        start < range.end && range.start < end
    };
    if boot::memory_map()
        .iter()
        .any(|e| OWNED.contains(&e.kind) && overlaps(e.base, e.length))
    {
        return true;
    }
    let page = |address: u64| address & !(PAGE_SIZE - 1);
    if overlaps(page(apic::registers_phys()), PAGE_SIZE) {
        return true;
    }
    // Every I/O APIC the firmware listed, a rejected one's too.
    let mut ioapic = false;
    ioapic::each_address(|address| ioapic |= overlaps(page(address), PAGE_SIZE));
    ioapic
}

impl Drop for MemoryObject {
    /// Frees the frames or gives a physical object's range back; a framebuffer object's claim
    /// of the screen ends as its field drops, right after (`framebuffer::Claim`). No mapping is
    /// left: each one holds the object; nor a pin, which holds it too.
    fn drop(&mut self) {
        debug_assert_eq!(
            self.uses.get_mut().mappings,
            0,
            "memory: dropped while mapped"
        );
        match &self.kind {
            Kind::Paged(frames) => {
                for &frame in frames {
                    pmm::free_frame(frame);
                }
            }
            Kind::Physical { base, .. } => {
                let mut claimed = CLAIMED.lock();
                let i = claimed
                    .iter()
                    .position(|c| c.start == base.as_u64())
                    .expect("memory: a physical object's range is claimed");
                claimed.swap_remove(i);
            }
            Kind::Framebuffer { .. } => {}
        }
    }
}

/// A DMA pin of a memory object ([`MemoryObject::pin`]): it holds the object, which counts it
/// in its uses while it lives, so the object cannot be mapped executable meanwhile.
pub struct Pinned(Arc<MemoryObject>);

impl Pinned {
    /// The object.
    pub fn object(&self) -> &Arc<MemoryObject> {
        &self.0
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        self.0.uses.lock().pinned -= 1;
    }
}

/// A memory object held by one mapping that allows `access`: counted in the object's uses
/// while it lives ([`MemoryObject::mapped`]). The address space drops it only once the
/// mapping's pages are out of its page tables and shot down on every core (or were never
/// mapped), so the object stops counting as writable or executable only once nothing
/// translates to it so.
pub struct MappedObject {
    object: Arc<MemoryObject>,
    access: Access,
}

impl MappedObject {
    /// The object.
    pub fn object(&self) -> &Arc<MemoryObject> {
        &self.object
    }
}

impl Drop for MappedObject {
    fn drop(&mut self) {
        let mut uses = self.object.uses.lock();
        uses.mappings -= 1;
        match self.access {
            Access::Read => {}
            Access::ReadWrite => uses.writable -= 1,
            Access::ReadExecute => uses.executable -= 1,
        }
    }
}

/// A write to a memory object under way: the object counts as writable while it lives, so it
/// cannot be mapped executable meanwhile ([`MemoryObject::writer`]).
pub struct Writer<'a>(&'a MemoryObject);

impl Writer<'_> {
    /// Copies `src` into the object at `offset`; `Invalid` if that passes its size.
    ///
    /// The pages may be mapped and in use by user threads meanwhile; they see the old bytes or
    /// the new ones (possibly a mix, never a fault).
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), Error> {
        self.0.check_range(offset, src.len() as u64)?;
        self.0.for_each_piece(offset, src.len(), |at, range| {
            // SAFETY: `at` points at `range.len()` bytes inside one of the object's frames
            // (mapped by the HHDM); `src` is kernel memory, distinct from every frame. User
            // threads may access the frame concurrently: those bytes are plain memory that no
            // Rust reference covers.
            unsafe { core::ptr::copy_nonoverlapping(src[range.clone()].as_ptr(), at, range.len()) }
        });
        Ok(())
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.0.uses.lock().writable -= 1;
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::JobLimits;

    use super::*;
    use crate::ktest::ktest;
    use crate::object::job::{ChargeKind, KERNEL_BYTES_MIN};

    fn job(limits: JobLimits) -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), limits, false).expect("room for a job")
    }

    ktest!(vmo_sizes_and_charges, {
        let job = job(JobLimits::UNLIMITED);
        let free = pmm::free_frames();
        assert_eq!(MemoryObject::create(&job, 0).err(), Some(Error::Invalid));
        assert_eq!(
            MemoryObject::create(&job, u64::MAX).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            MemoryObject::create(&job, u64::MAX - PAGE_SIZE + 1).err(),
            Some(Error::NoMemory),
            "the largest size that rounds up fails at the charge"
        );
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);

        let vmo = MemoryObject::create(&job, 5000).expect("two pages");
        assert_eq!(vmo.size(), 8192);
        assert_eq!(job.usage().frames, 2);
        assert!(job.usage().kernel_bytes >= heap::PAGE_BYTES);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        assert_eq!(pmm::free_frames(), free - 2);
        let mut all = [0xffu8; 8192];
        vmo.read(0, &mut all).unwrap();
        assert!(all.iter().all(|&b| b == 0), "zeroed");
        vmo.write(4094, b"spans").unwrap();
        let mut back = [0u8; 5];
        vmo.read(4094, &mut back).unwrap();
        assert_eq!(&back, b"spans");
        assert_eq!(vmo.write(8190, b"xyz"), Err(Error::Invalid));
        assert_eq!(vmo.read(u64::MAX, &mut back), Err(Error::Invalid));
        assert_eq!(vmo.write(8192, b""), Ok(()));
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(charged_vmo_rules, {
        let client = job(JobLimits {
            frames: 4,
            ..JobLimits::UNLIMITED
        });
        let free = pmm::free_frames();
        let quota = Quota::new(&client, 3).expect("room for a quota");
        let start = client.usage();
        assert_eq!(
            MemoryObject::create_charged(&quota, 0).err(),
            Some(Error::Invalid)
        );
        // Charged to the quota's job, and counted in the quota.
        let two = MemoryObject::create_charged(&quota, 2 * PAGE_SIZE).expect("two pages");
        assert_eq!(quota.used(), 2);
        assert_eq!(client.usage().frames, start.frames + 2);
        assert!(heap::held(&client) >= heap::PAGE_BYTES);
        assert!(client.usage().kernel_bytes >= heap::held(&client));
        // Past the quota: nothing reserved or charged.
        let during = client.usage();
        assert_eq!(
            MemoryObject::create_charged(&quota, 2 * PAGE_SIZE).err(),
            Some(Error::NoMemory)
        );
        assert_eq!((quota.used(), client.usage()), (2, during));
        // Within a larger quota but past the job's limit: the reservation is given back.
        let large = Quota::new(&client, 10).expect("room for a quota");
        let during = client.usage();
        assert_eq!(
            MemoryObject::create_charged(&large, 3 * PAGE_SIZE).err(),
            Some(Error::NoMemory)
        );
        assert_eq!((large.used(), client.usage()), (0, during));
        // The object outlives its quota's last reference, still charged.
        let weak = Arc::downgrade(&quota);
        drop(quota);
        assert!(weak.upgrade().is_some(), "the object holds its quota");
        assert_eq!(client.usage(), during);
        drop(two);
        assert!(weak.upgrade().is_none());
        assert_eq!(client.usage().frames, start.frames);
        // A killed job takes no new charges: Invalid, though it has room.
        client.kill();
        assert_eq!(
            MemoryObject::create_charged(&large, PAGE_SIZE).err(),
            Some(Error::Invalid)
        );
        assert_eq!(large.used(), 0);
        // A block a weak reference still names stays charged to its job: let go of them.
        drop((large, weak));
        assert_eq!(client.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(mmio_mapping_uncached, {
        use x86_64::VirtAddr;
        use x86_64::structures::paging::PageTableFlags;

        use crate::arch::x86_64::pci;
        use crate::mm::vmm::{AddressSpace, MapError};
        use crate::object::dma::tests::DISK;
        use crate::user::usercopy::read_translated;

        // The virtio disk's BAR 4: device memory no live object holds.
        let low = pci::config_read(DISK, 0x20, 4).expect("BAR 4");
        let high = pci::config_read(DISK, 0x24, 4).expect("BAR 5");
        let bar = (u64::from(high) << 32) | u64::from(low & !0xF);
        assert!(
            bar != 0 && bar.is_multiple_of(PAGE_SIZE),
            "BAR 4 at {bar:#x}"
        );
        let job = job(JobLimits::UNLIMITED);
        let free = pmm::free_frames();
        let mmio = MemoryObject::create_physical(&job, bar, 2 * PAGE_SIZE).expect("not held");
        assert!(mmio.is_physical());
        assert_eq!(
            (mmio.size(), mmio.frame(1).as_u64()),
            (8192, bar + PAGE_SIZE)
        );
        assert_eq!(
            pmm::free_frames(),
            free,
            "a physical object takes no frames"
        );
        assert_eq!(job.usage().frames, 0);
        assert!(job.usage().kernel_bytes >= heap::PAGE_BYTES);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        // One holder per page; RAM is the kernel's.
        assert_eq!(
            MemoryObject::create_physical(&job, bar + PAGE_SIZE, PAGE_SIZE).err(),
            Some(Error::Busy)
        );
        assert_eq!(
            MemoryObject::create_physical(&job, 0x10_0000, PAGE_SIZE).err(),
            Some(Error::AccessDenied)
        );
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        space
            .map_object(at, &mmio, Access::ReadWrite)
            .expect("mapped");
        // Uncached, and the device's own pages.
        let uncached = PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH;
        for i in 0..2 {
            let (pa, flags) = space.translate(at + i * PAGE_SIZE).expect("mapped");
            assert_eq!(pa.as_u64(), bar + i * PAGE_SIZE);
            assert!(flags.contains(uncached), "page {i}: {flags:?}");
            assert!(flags.contains(PageTableFlags::NO_EXECUTE));
        }
        // Never executable, never copied by the kernel, never pinned; and a reader of the
        // process's memory does not read device registers through it.
        let mut other = AddressSpace::new_user(&job).expect("a PML4 frame");
        assert_eq!(
            other.map_object(at, &mmio, Access::ReadExecute),
            Err(MapError::WriteExecute)
        );
        let mut buf = [0u8; 4];
        assert_eq!(mmio.read(0, &mut buf), Err(Error::Invalid));
        assert_eq!(mmio.write(0, &buf), Err(Error::Invalid));
        assert_eq!(mmio.pin().err(), Some(Error::Invalid));
        assert_eq!(
            read_translated(&space, at.as_u64(), &mut buf),
            Err(Error::Fault)
        );
        // An object with frames of its own is mapped cached, and read through.
        let paged = MemoryObject::create(&job, PAGE_SIZE).expect("room");
        paged.write(0, b"ram!").unwrap();
        let ram = VirtAddr::new(0x2000_0000);
        space.map_object(ram, &paged, Access::Read).expect("mapped");
        let (_, flags) = space.translate(ram).expect("mapped");
        assert!(!flags.intersects(uncached));
        assert_eq!(read_translated(&space, ram.as_u64(), &mut buf), Ok(()));
        assert_eq!(&buf, b"ram!");
        // Unmapped and closed, its pages are free again; none was ever given to the allocator.
        drop((space, other, paged));
        assert_eq!(mmio.mappings(), 0);
        drop(mmio);
        let again = MemoryObject::create_physical(&job, bar, PAGE_SIZE).expect("free again");
        drop(again);
        assert_eq!(pmm::free_frames(), free);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(physical_ranges_checked, {
        let job = job(JobLimits::UNLIMITED);
        let create = |phys: u64, size: u64| MemoryObject::create_physical(&job, phys, size).err();
        // Alignment, size, the 2^52 bound, overflow.
        assert_eq!(create(0x1_0000_0008, PAGE_SIZE), Some(Error::Invalid));
        assert_eq!(create(0x1_0000_0000, 100), Some(Error::Invalid));
        assert_eq!(create(0x1_0000_0000, 0), Some(Error::Invalid));
        assert_eq!(
            create(PHYSICAL_LIMIT - PAGE_SIZE, 2 * PAGE_SIZE),
            Some(Error::Invalid)
        );
        assert_eq!(
            create(u64::MAX - PAGE_SIZE + 1, PAGE_SIZE),
            Some(Error::Invalid)
        );
        // The machine's own bound, MAXPHYADDR: a range that reaches it
        // would map with reserved PTE bits set. Its last page below is fine; at it, or across
        // it, is not.
        let bits = cpu::physical_address_bits();
        assert!((36..=52).contains(&bits), "MAXPHYADDR {bits}");
        let limit = 1u64 << bits;
        assert_eq!(
            create(limit, PAGE_SIZE),
            Some(Error::Invalid),
            "MAXPHYADDR {bits}"
        );
        assert_eq!(
            create(limit - PAGE_SIZE, 2 * PAGE_SIZE),
            Some(Error::Invalid)
        );
        assert_eq!(create(limit - PAGE_SIZE, PAGE_SIZE), None);
        // The local APIC and every I/O APIC, alone or reached into.
        let lapic = apic::registers_phys() & !(PAGE_SIZE - 1);
        assert_eq!(create(lapic, PAGE_SIZE), Some(Error::AccessDenied));
        assert_eq!(
            create(lapic - PAGE_SIZE, 2 * PAGE_SIZE),
            Some(Error::AccessDenied)
        );
        let mut ioapics = Vec::new();
        ioapic::each_address(|address| ioapics.push(address & !(PAGE_SIZE - 1)));
        assert!(!ioapics.is_empty());
        for address in ioapics {
            assert_eq!(create(address, PAGE_SIZE), Some(Error::AccessDenied));
        }
        // Every memory-map entry the kernel owns, at its first and last page.
        for e in boot::memory_map() {
            let owned = [
                boot::memmap::USABLE,
                boot::memmap::BOOTLOADER_RECLAIMABLE,
                boot::memmap::EXECUTABLE_AND_MODULES,
                boot::memmap::ACPI_RECLAIMABLE,
                boot::memmap::ACPI_NVS,
                boot::memmap::FRAMEBUFFER,
            ];
            if !owned.contains(&e.kind) || e.length < PAGE_SIZE {
                continue;
            }
            let first = e.base & !(PAGE_SIZE - 1);
            let last = (e.base + e.length - 1) & !(PAGE_SIZE - 1);
            for page in [first, last] {
                assert_eq!(
                    create(page, PAGE_SIZE),
                    Some(Error::AccessDenied),
                    "kind {} at {page:#x}",
                    e.kind
                );
            }
        }
        // Nothing was charged.
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(rejected_ioapic_page_refused, {
        // An I/O APIC `ioapic::add` rejected (its GSIs pass u32::MAX) stays the kernel's: its
        // register page is refused like a used one's. Far above RAM, below MAXPHYADDR (≥ 36).
        let job = job(JobLimits::UNLIMITED);
        let address = 0xF_0000_0000;
        let create = || MemoryObject::create_physical(&job, address, PAGE_SIZE).err();
        assert_eq!(create(), None, "free before");
        ioapic::reject_for_test(address + 0x20);
        let refused = create();
        ioapic::forget_rejected_for_test(address + 0x20);
        assert_eq!(refused, Some(Error::AccessDenied));
        assert_eq!(create(), None, "free after");
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(vmo_limit_fails_cleanly, {
        let free = pmm::free_frames();
        for frames in [0, 3] {
            let tight = job(JobLimits {
                frames,
                ..JobLimits::UNLIMITED
            });
            assert_eq!(
                MemoryObject::create(&tight, 4 * PAGE_SIZE).err(),
                Some(Error::NoMemory)
            );
            assert_eq!(tight.usage(), JobLimits::default());
        }
        // Room for the object's headroom, not for its list of frames too.
        let tight = job(JobLimits {
            kernel_bytes: KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        });
        let fill = KERNEL_BYTES_MIN - VMO_HEADROOM;
        let filled = Job::charge(&tight, ChargeKind::KernelBytes, fill).unwrap();
        assert_eq!(
            MemoryObject::create(&tight, PAGE_SIZE).err(),
            Some(Error::NoMemory),
            "the list of frames does not fit"
        );
        assert_eq!(tight.usage().kernel_bytes, fill);
        drop(filled);
        assert_eq!(tight.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });
}
