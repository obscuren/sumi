//! Memory objects: fixed-size sets of zeroed pages that can be mapped into several address
//! spaces at once. Shared memory is the only exception to process isolation, so everything a
//! holder can do with one is checked against its handle's rights by the system calls, and the
//! object itself only hands out its frames to the address-space code that maps them.
//!
//! An object owns its frames (but for a boot module's, below). They and the object's own heap
//! memory are charged to the job of the process that created it, before anything is
//! allocated, and released when the object is destroyed: when its last handle is closed and
//! its last mapping is gone (each mapping holds the object). Unmapping releases nothing of the
//! object's. An object made against a quota (`vmo_create_charged`) is charged to the quota's
//! job instead, and holds its pages of the quota until it is destroyed (see `quota`).
//!
//! # Fill-on-touch objects
//!
//! A *fill-on-touch* object ([`MemoryObject::create_on_touch`], `vmo_create_on_touch`,
//! invariant M8) has no pages when it is made: a page appears, zeroed, the first time it is
//! touched, and is charged to the job that made the object then, one frame at a time, before
//! the frame is taken (J1). A touch is a fill ([`MemoryObject::fill_page`]) by the address
//! space that maps the object, for a page fault of the program or for a system call that
//! copies there (`AddressSpace::fill`), or by a write to the object ([`Writer`]). A page stays
//! until the object is destroyed or the program gives it back
//! ([`MemoryObject::give_back`], `vm_give_back`): then its frame is freed, the job is
//! charged one frame less, and the page is as if it had never been touched. A page that is
//! not there reads as zeros and costs nothing. Only the record and the table of its pages'
//! slots are charged at creation.
//!
//! The pages are named by a table of two levels: an array of one slot per 64 pages, made with
//! the object, and for each slot a 512-byte chunk of 64 entries, allocated (and charged, as
//! kernel bytes) when the first page of its range is filled. So an 8 MiB stack that uses
//! 64 KiB costs its record, 256 bytes of slots, one chunk and 16 frames. The table and the
//! charge for the frames in it are under a lock of the object's own, a leaf: a fill charges
//! its frame, allocates its chunk and takes and zeroes its frame with no lock held, then
//! installs them under the lock, where the fresh one-frame charge is merged into the
//! object's (`Charge::absorb`); a fill that finds the page there by then (another thread
//! filled it meanwhile) gives its own back after unlocking. A give-back takes the entries of
//! one chunk out under the lock, with their part of the charge (`Charge::split`), and frees
//! the frames and releases the charge after unlocking (the frames first: J1). Nothing is
//! allocated or freed under that lock, and no usage changes there. What is done under it is
//! bounded by one chunk (64 entries) or one page: the kernel's own copies to and from the
//! object ([`MemoryObject::read`], [`Writer::write`]) look a page up and copy its piece (at
//! most 4096 bytes, between the frame and kernel memory, so nothing can fault) in one hold,
//! so that a frame is never read or written after a give-back has freed it. A chunk, once
//! allocated, stays until the object is dropped.
//!
//! Its handle never has `TRANSFER`, so the object never leaves the process that made it, and
//! never `EXECUTE`; the object itself refuses an executable mapping and a DMA pin (a device
//! must not be given pages that are not there yet).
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
//! # Boot modules, and frozen objects
//!
//! The ramdisk's and the system image's objects ([`MemoryObject::over_module`], invariant
//! B2; phase 7.8) are the boot modules' own frames, in place, not copies: RAM that is there
//! for the kernel's whole life and that the frame allocator never had (executable-and-modules
//! memory). No job is charged for them (nobody pays for boot memory: J13), only the record,
//! as kernel bytes, to the root job; dropping one frees no frame, and several objects may be
//! made over the same module (the tests do). Everything that asks for pages of its own, all
//! there (`has_all_frames`, `frame`, the kernel's reads, the loader's sharing, a slice's
//! parent) treats one as an object with frames of its own.
//!
//! Such an object is *frozen* from birth ([`MemoryObject::is_frozen`]): it refuses a write
//! from the kernel side ([`MemoryObject::writer`], and so `vmo_write`), a writable mapping and
//! a DMA pin, `Invalid` whatever rights a handle to it has, so the modules' bytes never change
//! and no frame of theirs is ever writable in any address space or by a device. The flag is
//! in [`Uses`], checked in the same step as the counts under the object's lock, and never
//! cleared. Reading it, mapping it read-only or executable, and slicing it work as on any
//! object; a slice answers for its parent.
//!
//! An object with frames of its own reaches the same state at run time
//! ([`MemoryObject::freeze`], `vmo_freeze`, invariant M15): only while nothing can write it,
//! no writable mapping in any address space, no write under way and no pin, checked and
//! frozen in one step under the same lock, so a writable mapping, a write or a pin is either
//! counted before the freeze (which is then `Busy`) or refused after it. A writable mapping
//! leaves the counts only once its pages are out of every TLB, so when a freeze succeeds no
//! core still holds a writable translation of its pages. From then on nothing writes it, and
//! the handle `vmo_freeze` returns, with `EXECUTE`, may map it executable: the frozen flag is
//! what lets an object that was once writable become code (M6, M14).
//!
//! # Slices
//!
//! A *slice* ([`MemoryObject::slice`], `vmo_slice`, invariant M12) is a range of whole pages
//! of another object, its *parent*: it has no frames of its own, its pages are the parent's
//! frames, and it holds the parent, so the parent lives, with every one of its frames, for
//! as long as the slice does (its handles and its mappings). The parent has frames of its
//! own or a boot module's, all there (never fill-on-touch, device memory or the framebuffer:
//! those are not sliced), and is never itself a slice: a slice of a slice is made as a slice
//! of the first object (*flat*), so nothing ever walks a chain of slices, and a slice holds
//! one object and no other slice. Only the slice's record is charged, as kernel bytes, to the
//! job that asks for it; the frames stay charged to whoever made the parent.
//!
//! A slice is never written: [`MemoryObject::writer`] (and so `vmo_write`), a writable
//! mapping and a DMA pin are `Invalid`, whatever rights a handle to it has, and `vmo_slice`
//! gives its handle no `WRITE`. What its holder reads is what the parent holds, and a holder
//! of the parent with `WRITE` still writes it, unless the parent is frozen (the system
//! image is). For W^X across mappings a slice and its parent are one object: a slice's
//! mappings are counted in the parent's [`Uses`], never in its own, so an executable mapping
//! of a slice refuses a writable mapping, a write and a pin of the parent, and the other way
//! round. This is how a program's text is mapped executable from the system image or a
//! frozen object (the only objects whose handles have `EXECUTE`: M6).
//!
//! The lock is a leaf: nothing is taken under it. It is an `IrqSpinLock`, so it may be taken
//! from under another spinning lock: a DMA object takes it under its own list of pins (`dma`).
//! (An address space, and the mappings with it, is no longer dropped with interrupts off:
//! `Drop for Process` asserts interrupts on.)

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;

use crate::arch::PhysAddr;
use sumi_abi::{Error, rights};

#[cfg(target_arch = "x86_64")]
use crate::arch::{apic, cpu, ioapic};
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

/// The rights of the handle `vmo_create_on_touch` returns: never `TRANSFER` (a fill-on-touch
/// object never leaves its process), never `EXECUTE`.
pub const VMO_ON_TOUCH_RIGHTS: u32 = sumi_abi::VMO_ON_TOUCH_RIGHTS;

/// The headroom of an object besides its list of frames: the object in its `Arc`
/// (`mm::heap::charging`).
const VMO_HEADROOM: u64 = heap::arc_headroom::<MemoryObject>();

/// The pages one chunk of a fill-on-touch object's table names.
pub const CHUNK_PAGES: u64 = 64;

/// One chunk of a fill-on-touch object's table: an entry per page, 0 while the page was never
/// touched, otherwise its frame's address with [`ENTRY_PRESENT`] set (a frame's address is
/// page aligned, and frame 0 is a frame like any other). 512 bytes.
type Chunk = [u64; CHUNK_PAGES as usize];

/// Fills that lost a race for their page to another fill, and gave back what they took
/// (ktest builds): see [`fills_lost`].
#[cfg(feature = "ktest")]
static FILLS_LOST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How many fills since boot lost a race for their page to another fill of the same page
/// (ktest builds): what the race tests report, to show that they do race.
#[cfg(feature = "ktest")]
pub fn fills_lost() -> u64 {
    FILLS_LOST.load(core::sync::atomic::Ordering::Relaxed)
}

/// Set in a [`Chunk`] entry whose page is there.
const ENTRY_PRESENT: u64 = 1;

/// The headroom of one chunk, allocated when the first page of its range is filled.
const CHUNK_HEADROOM: u64 = heap::box_headroom::<Chunk>();

/// Physical objects lie below this address (spec §6.5): the most a page-table entry can name.
const PHYSICAL_LIMIT: u64 = 1 << 52;

/// The end of the physical addresses a physical object may name: [`PHYSICAL_LIMIT`], or the
/// machine's MAXPHYADDR if lower (`cpu::physical_address_bits`). A page-table entry naming a
/// frame at or above `1 << MAXPHYADDR` has reserved bits set, and the kernel's own accesses
/// through it (a user copy) would take a fault it does not resume from.
fn physical_end() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        PHYSICAL_LIMIT.min(1 << 48)
    }
    #[cfg(target_arch = "x86_64")]
    PHYSICAL_LIMIT.min(1u64 << cpu::physical_address_bits().min(52))
}

/// Unclaimed device range for mapping tests. No test accesses the device bytes.
/// On virt, stay inside the PCI aperture and away from the display BARs.
#[cfg(feature = "ktest")]
pub(crate) const TEST_DEVICE_BASE: u64 = if cfg!(target_arch = "aarch64") {
    0x3000_0000
} else {
    0xE_0000_0000
};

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
    /// Frames of its own that appear as its pages are touched (see the module docs); freed
    /// when it is dropped.
    OnTouch(OnTouch),
    /// `pages` pages of device memory from `base`, claimed in [`CLAIMED`] while it lives.
    Physical { base: PhysAddr, pages: u64 },
    /// A boot module's `pages` frames from `base`, in place (see the module docs): RAM, all
    /// there for the kernel's whole life, that the object does not own. Everything that asks
    /// for pages of its own, all there, treats it as [`Kind::Paged`]; it frees nothing when it
    /// is dropped, and it is frozen from birth.
    Module { base: PhysAddr, pages: u64 },
    /// The framebuffer's `pages` pages from `base`, mapped with `cache`, the memory type of the
    /// kernel's own mapping of them; the screen is claimed while it lives (see the module docs).
    Framebuffer {
        base: PhysAddr,
        pages: u64,
        cache: CacheType,
        /// The claim of the screen; dropped with the object, which ends it.
        _claim: framebuffer::Claim,
    },
    /// The pages `first_page..first_page + pages` of `parent`, which is always
    /// [`Kind::Paged`] or [`Kind::Module`] (never a slice: see the module docs) and lives
    /// while this does. It frees nothing when it is dropped but its hold of `parent`.
    Slice {
        parent: Arc<MemoryObject>,
        first_page: usize,
        pages: usize,
    },
}

/// The pages of a fill-on-touch object (see the module docs).
struct OnTouch {
    /// How many pages it has.
    pages: u64,
    /// The job that made it: each page is charged to it when it is first touched.
    job: Arc<Job>,
    /// Its pages so far and their charge. A leaf lock: nothing is taken under it, and
    /// nothing is allocated or freed there; a hold is bounded by one chunk's entries or one
    /// page's copy (see the module docs).
    table: IrqSpinLock<Table>,
}

/// The table of a fill-on-touch object's pages.
struct Table {
    /// One slot per [`CHUNK_PAGES`] pages, in order: `None` until a page of its range is
    /// filled. A chunk, once there, stays until the object is dropped (a give-back empties
    /// entries, never a slot).
    chunks: Vec<Option<Box<Chunk>>>,
    /// The frames charged for the pages in the table, one per page: `None` until the first
    /// (after a give-back of every page, a charge of nothing).
    charge: Option<Charge>,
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
    /// Whether it is frozen (see the module docs): it refuses every write, writable mapping
    /// and pin from then on. Never cleared.
    frozen: bool,
    image_tag: u64,
}

impl MemoryObject {
    /// A memory object of `size` bytes rounded up to whole pages, zeroed, charged to `job`
    /// (its frames, then its heap's headroom) before anything is allocated. `Invalid` if `size` is
    /// 0 or rounding it up overflows; `NoMemory` if the job has no room, or memory ran out.
    pub fn create(job: &Arc<Job>, size: u64) -> Result<Arc<MemoryObject>, Error> {
        let pages = pages(size)?;
        let frames_charge = Job::charge(job, ChargeKind::Frames, pages)?;
        heap::charging(job, heap_headroom(pages), || {
            MemoryObject::fill(pages, frames_charge, None)
        })?
    }

    /// A fill-on-touch object of `size` bytes rounded up to whole pages (see the module docs):
    /// no page yet, each charged to `job` when it is first touched. Only its record and its
    /// table of chunk slots are charged here (kernel bytes), before anything is allocated.
    /// `Invalid` if `size` is 0 or more than `sumi_abi::layout::ON_TOUCH_MAX`; `NoMemory` if
    /// `job` has no room for the record, or memory ran out.
    pub fn create_on_touch(job: &Arc<Job>, size: u64) -> Result<Arc<MemoryObject>, Error> {
        if size > sumi_abi::layout::ON_TOUCH_MAX {
            return Err(Error::Invalid);
        }
        let pages = pages(size)?;
        let slots = pages.div_ceil(CHUNK_PAGES) as usize;
        let headroom = VMO_HEADROOM + heap::array_headroom::<Option<Box<Chunk>>>(slots);
        heap::charging(job, headroom, || {
            let mut chunks = Vec::new();
            chunks
                .try_reserve_exact(slots)
                .map_err(|_| Error::NoMemory)?;
            chunks.resize_with(slots, || None);
            Ok(Arc::new(MemoryObject {
                kind: Kind::OnTouch(OnTouch {
                    pages,
                    job: job.clone(),
                    table: IrqSpinLock::new(Table {
                        chunks,
                        charge: None,
                    }),
                }),
                uses: IrqSpinLock::new(Uses::default()),
                _frames_charge: None,
                _quota: None,
            }))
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

    /// The object of a boot module (see the module docs): its pages are the frames `bytes`
    /// lies in, `bytes.len()` rounded up to whole pages, in place, and it is frozen from
    /// birth. If the length is not a multiple of 4096 the rest of the last page is zeroed
    /// first. No job is charged a frame and dropping it frees none; its record is charged to
    /// the root job as kernel bytes. Panics if `bytes` is empty, does not start on a page
    /// boundary, or the root job has no room for the record: a boot failure, as a missing
    /// module is.
    ///
    /// `bytes` lies in memory the HHDM maps that the frame allocator never hands out (a
    /// module's: executable-and-modules), whose pages hold nothing else and which nothing
    /// writes, but for the zeroed tail (`boot::Module`); a ktest passes frames it took from
    /// the allocator and keeps until the object is gone.
    pub fn over_module(bytes: &'static [u8]) -> Arc<MemoryObject> {
        let address = bytes.as_ptr() as u64;
        assert!(
            address.is_multiple_of(PAGE_SIZE),
            "module memory does not start on a page boundary"
        );
        let pages = pages(bytes.len() as u64).expect("module memory is empty");
        let tail = pages * PAGE_SIZE - bytes.len() as u64;
        if tail > 0 {
            // SAFETY: the tail lies in the module's last page, after its bytes and outside
            // `bytes`: memory the HHDM maps that no one else uses (see above), so writing it
            // aliases nothing.
            unsafe {
                core::ptr::write_bytes((address + bytes.len() as u64) as *mut u8, 0, tail as usize)
            };
        }
        let base = PhysAddr::new(address - boot::hhdm_offset());
        heap::charging(&Job::root(), VMO_HEADROOM, || {
            Arc::new(MemoryObject {
                kind: Kind::Module { base, pages },
                uses: IrqSpinLock::new(Uses {
                    frozen: true,
                    ..Uses::default()
                }),
                _frames_charge: None,
                _quota: None,
            })
        })
        .unwrap_or_else(|e| panic!("memory: no room for a boot module's object: {e:?}"))
    }

    /// A slice of the object (see the module docs): a new object that is its pages
    /// `offset..offset + len`, shares their frames and holds the object. Of a slice, it is a
    /// slice of that slice's parent (flat). Only its record is charged, to `job`. `Invalid`
    /// if `offset` or `len` is not a multiple of 4096, `len` is 0 or the range does not lie
    /// inside the object, or if the object is fill-on-touch, physical or the framebuffer's
    /// (it has no frames of its own that are all there); `NoMemory` if `job` has no room for
    /// the record, and then nothing holds the object.
    pub fn slice(
        self: &Arc<Self>,
        job: &Arc<Job>,
        offset: u64,
        len: u64,
    ) -> Result<Arc<MemoryObject>, Error> {
        if len == 0 || !offset.is_multiple_of(PAGE_SIZE) || !len.is_multiple_of(PAGE_SIZE) {
            return Err(Error::Invalid);
        }
        match offset.checked_add(len) {
            Some(end) if end <= self.size() => {}
            _ => return Err(Error::Invalid),
        }
        // The object with the frames, and where this one's first page is in it.
        let (parent, base) = match &self.kind {
            Kind::Paged(_) | Kind::Module { .. } => (self, 0),
            Kind::Slice {
                parent, first_page, ..
            } => (parent, *first_page),
            Kind::OnTouch(_) | Kind::Physical { .. } | Kind::Framebuffer { .. } => {
                return Err(Error::Invalid);
            }
        };
        // Inside an object of RAM (in a `Vec`, or a module's): both fit a `usize`.
        let first_page = base + (offset / PAGE_SIZE) as usize;
        let pages = (len / PAGE_SIZE) as usize;
        heap::charging(job, VMO_HEADROOM, || {
            Arc::new(MemoryObject {
                kind: Kind::Slice {
                    parent: parent.clone(),
                    first_page,
                    pages,
                },
                uses: IrqSpinLock::new(Uses::default()),
                _frames_charge: None,
                _quota: None,
            })
        })
    }

    /// Whether every page of it is a frame of RAM that is there for the object's whole
    /// life: an object with frames of its own, a boot module's, or a slice of one. Not a
    /// fill-on-touch object (its pages come and go), not device memory. Only such an object's
    /// pages does the loader map into a program in place of a copy of them (`user::loader`).
    pub fn has_all_frames(&self) -> bool {
        // A slice's parent is always one of the first two ([`slice`](Self::slice)).
        matches!(
            self.kind,
            Kind::Paged(_) | Kind::Module { .. } | Kind::Slice { .. }
        )
    }

    /// Whether it is frozen (see the module docs): it refuses every write, writable mapping
    /// and pin, whatever a handle to it says. A slice answers for its parent.
    pub fn is_frozen(&self) -> bool {
        self.root().uses.lock().frozen
    }

    /// Whether it can be frozen at all ([`freeze`](Self::freeze)): `Invalid` for a slice, a
    /// fill-on-touch object, device memory, the framebuffer's and an object that is frozen
    /// already; otherwise nothing (it has frames of its own, all there). A first look, for
    /// `vmo_freeze`'s order of checks: [`freeze`](Self::freeze) decides again, in its one step
    /// under the lock.
    pub fn can_freeze(&self) -> Result<(), Error> {
        match self.kind {
            Kind::Paged(_) if !self.uses.lock().frozen => Ok(()),
            _ => Err(Error::Invalid),
        }
    }

    /// Freezes it for good (see the module docs, and invariant M15): from now on it refuses
    /// every write from the kernel side, writable mapping and DMA pin, whatever a handle to it
    /// says, exactly as a boot module's object does. `Invalid` (and nothing changed) unless it
    /// has frames of its own, all there, and is not frozen yet
    /// ([`can_freeze`](Self::can_freeze)); `Busy` (and nothing changed) while it has a
    /// writable mapping anywhere, a write under way ([`Writer`]) or a DMA pin ([`Pinned`]).
    /// The check of the counts and the setting of the flag are one step under the object's
    /// lock, the lock [`mapped`](Self::mapped), [`writer`](Self::writer) and
    /// [`pin`](Self::pin) count under, so a writable mapping, a write or a pin either is
    /// counted first (and the freeze is `Busy`) or is refused after it. A writable mapping
    /// leaves the counts only once its pages are out of every TLB ([`MappedObject`]), so once
    /// this succeeds no core can write the pages. The frames stay charged to whoever made it.
    pub fn freeze(&self) -> Result<(), Error> {
        self.freeze_image(0)
    }

    pub fn image_tag(&self) -> u64 {
        self.uses.lock().image_tag
    }

    pub fn freeze_image(&self, tag: u64) -> Result<(), Error> {
        // Its kind never changes: a slice, a fill-on-touch object or device memory is never
        // frozen, nor counted here (a slice's mappings are its parent's).
        if !matches!(self.kind, Kind::Paged(_)) {
            return Err(Error::Invalid);
        }
        let mut uses = self.uses.lock();
        if uses.frozen {
            return Err(Error::Invalid);
        }
        if uses.writable > 0 || uses.pinned > 0 {
            return Err(Error::Busy);
        }
        uses.image_tag = tag;
        uses.frozen = true;
        Ok(())
    }

    /// Whether it is a slice of another object (see the module docs).
    pub fn is_slice(&self) -> bool {
        matches!(self.kind, Kind::Slice { .. })
    }

    /// The object a slice is a range of, with the slice's first page in it and how many
    /// pages it has; `None` for an object that is no slice (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn slice_of(&self) -> Option<(&Arc<MemoryObject>, usize, usize)> {
        match &self.kind {
            Kind::Slice {
                parent,
                first_page,
                pages,
            } => Some((parent, *first_page, *pages)),
            _ => None,
        }
    }

    /// The object whose [`Uses`] count this one's mappings: a slice's parent, otherwise
    /// itself (W^X sees a slice and its parent as one object: see the module docs).
    fn root(&self) -> &MemoryObject {
        match &self.kind {
            Kind::Slice { parent, .. } => parent,
            _ => self,
        }
    }

    /// How many pages it has.
    pub fn page_count(&self) -> u64 {
        match &self.kind {
            Kind::Paged(frames) => frames.len() as u64,
            Kind::OnTouch(on_touch) => on_touch.pages,
            Kind::Physical { pages, .. }
            | Kind::Framebuffer { pages, .. }
            | Kind::Module { pages, .. } => *pages,
            Kind::Slice { pages, .. } => *pages as u64,
        }
    }

    /// The size in bytes, a multiple of 4096 (below 2^52 for a physical object, and within
    /// the machine's memory for any other, so it cannot overflow).
    pub fn size(&self) -> u64 {
        self.page_count() * PAGE_SIZE
    }

    /// The physical address of page `page` (< [`page_count`](Self::page_count)), for an
    /// address space to map. A frame stays the object's: whoever maps it must unmap it before
    /// dropping its reference. Not for a fill-on-touch object, whose pages may not be there
    /// ([`frame_if_present`](Self::frame_if_present), [`fill_page`](Self::fill_page)): it
    /// panics.
    pub fn frame(&self, page: u64) -> PhysAddr {
        assert!(page < self.page_count(), "memory: page out of range");
        match &self.kind {
            Kind::Paged(frames) => frames[page as usize],
            Kind::OnTouch(_) => panic!("memory: frame() of a fill-on-touch object"),
            Kind::Physical { base, .. }
            | Kind::Framebuffer { base, .. }
            | Kind::Module { base, .. } => *base + page * PAGE_SIZE,
            Kind::Slice {
                parent, first_page, ..
            } => parent.frame(*first_page as u64 + page),
        }
    }

    /// Whether it is a fill-on-touch object (see the module docs).
    pub fn is_on_touch(&self) -> bool {
        matches!(self.kind, Kind::OnTouch(_))
    }

    /// The frame of page `page` (< [`page_count`](Self::page_count)) of a fill-on-touch
    /// object if the page is there, `None` if it is not (never touched, or given back): it
    /// reads as zeros then. As for [`frame`](Self::frame), the frame stays the object's. It
    /// stays there until the object is dropped or the page is given back
    /// ([`give_back`](Self::give_back)): a caller that uses the frame holds the lock of the
    /// address space that maps the object, which a give-back holds from before it takes the
    /// page out until after it has freed the frame. Panics for any other object.
    pub fn frame_if_present(&self, page: u64) -> Option<PhysAddr> {
        let on_touch = self.on_touch();
        assert!(page < on_touch.pages, "memory: page out of range");
        let (chunk, slot) = chunk_slot(page);
        let table = on_touch.table.lock();
        let entry = table.chunks[chunk].as_ref()?[slot];
        present(entry)
    }

    /// The entries of chunk `chunk` (pages `chunk * 64 ..`) of a fill-on-touch object's
    /// table, as [`present_frames`] reads them, or `None` if no page of that range was ever
    /// touched: for an address space that maps what is there, 64 pages a step. A copy, taken
    /// in one hold of the table's lock; pages filled later are not in it. Panics for any
    /// other object, or a chunk past its last.
    pub fn chunk(&self, chunk: u64) -> Option<PresentFrames> {
        let table = self.on_touch().table.lock();
        table.chunks[chunk as usize]
            .as_deref()
            .map(|entries| PresentFrames(*entries))
    }

    /// The frame of page `page` (< [`page_count`](Self::page_count)) of a fill-on-touch
    /// object, filling the page if it was never touched: one frame is charged to the job that
    /// made the object, before it is taken (J1), then zeroed. `NoMemory` (and nothing
    /// changed) if that job has no room for the frame or for the chunk of the table that
    /// names it, or memory ran out. Two fills of one page that race give the same frame,
    /// charged once (see the module docs). Thread context, and no spinning lock held: it
    /// allocates, and zeroes a page. Panics for any other object.
    pub fn fill_page(&self, page: u64) -> Result<PhysAddr, Error> {
        let on_touch = self.on_touch();
        assert!(page < on_touch.pages, "memory: page out of range");
        let (chunk, slot) = chunk_slot(page);
        // The page of a second touch (through another mapping, or by a thread that lost a
        // race) is there already: no charge, no allocation.
        let chunk_missing = {
            let table = on_touch.table.lock();
            match &table.chunks[chunk] {
                Some(entries) => match present(entries[slot]) {
                    Some(frame) => return Ok(frame),
                    None => false,
                },
                None => true,
            }
        };
        // Everything that can fail or take time happens with no lock held: the charge (before
        // the frame is taken), the chunk, the frame and its zeroing. An error drops what was
        // taken before it.
        let mut charge = Some(Job::charge(&on_touch.job, ChargeKind::Frames, 1)?);
        let mut spare: Option<Box<Chunk>> = if chunk_missing {
            Some(heap::charging(&on_touch.job, CHUNK_HEADROOM, || {
                Box::new([0; CHUNK_PAGES as usize])
            })?)
        } else {
            None
        };
        let frame = pmm::alloc_frame().ok_or(Error::NoMemory)?;
        // SAFETY: the frame was just allocated, so nothing else references it; the HHDM maps
        // it.
        unsafe { core::ptr::write_bytes(hhdm(frame), 0, PAGE_SIZE as usize) };
        // The page goes into the object's table next and from there into page tables, where
        // another thread reads it the moment its entry is written (M2, M11).
        crate::mm::vmm::zeroed_before_linked();
        let winner = {
            let mut table = on_touch.table.lock();
            let Table {
                chunks,
                charge: held,
            } = &mut *table;
            let entries = match &mut chunks[chunk] {
                Some(entries) => entries,
                // A chunk, once there, stays: so one seen above is the first arm's, and an
                // empty slot means this fill allocated one.
                empty => empty.insert(
                    spare
                        .take()
                        .expect("memory: a chunk was made for an empty slot"),
                ),
            };
            match present(entries[slot]) {
                // Another fill of this page got here first: its frame is the page.
                Some(theirs) => Some(theirs),
                None => {
                    entries[slot] = frame.as_u64() | ENTRY_PRESENT;
                    let fresh = charge.take().expect("memory: the charge of this fill");
                    // Constant time, no usage changes (`Charge::absorb`): fine under the lock.
                    match held {
                        Some(held) => held.absorb(fresh),
                        None => *held = Some(fresh),
                    }
                    None
                }
            }
        };
        // What a fill that lost a race took goes back here, with the lock released: its
        // frame first and then its charge (dropped: the job's usage falls), so that no frame
        // is ever held without its charge (J1: charged before taken, released after freed),
        // and a chunk another fill installed first.
        let page = match winner {
            Some(theirs) => {
                pmm::free_frame(frame);
                // Relaxed: a count for the tests, ordered by nothing.
                #[cfg(feature = "ktest")]
                FILLS_LOST.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                theirs
            }
            None => frame,
        };
        drop(charge);
        drop(spare);
        Ok(page)
    }

    /// Its pages, for a fill-on-touch object; panics for any other.
    fn on_touch(&self) -> &OnTouch {
        match &self.kind {
            Kind::OnTouch(on_touch) => on_touch,
            _ => panic!("memory: not a fill-on-touch object"),
        }
    }

    /// Whether it names fixed physical pages instead of frames of its own: a physical object
    /// (device memory) or the framebuffer's (see the module docs). Such an object is never
    /// executable, pinned or copied by the kernel.
    pub fn is_physical(&self) -> bool {
        matches!(self.kind, Kind::Physical { .. } | Kind::Framebuffer { .. })
    }

    /// Whether it is the object of a claim of the screen (see the module docs).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn is_framebuffer(&self) -> bool {
        matches!(self.kind, Kind::Framebuffer { .. })
    }

    /// The memory type its pages are mapped with: write-back for frames of its own (a
    /// slice's are its parent's own), uncached for device memory, the kernel's own mapping's
    /// for the framebuffer.
    pub fn cache_type(&self) -> CacheType {
        match self.kind {
            Kind::Paged(_) | Kind::Module { .. } | Kind::OnTouch(_) | Kind::Slice { .. } => {
                CacheType::WRITE_BACK
            }
            Kind::Physical { .. } => CacheType::UNCACHED,
            Kind::Framebuffer { cache, .. } => cache,
        }
    }

    /// How many mappings hold the object now; for a slice, its parent, which counts the
    /// mappings of all its slices with its own.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn mappings(&self) -> usize {
        self.root().uses.lock().mappings
    }

    /// How many writable mappings hold the object now, plus the writes under way; for a
    /// slice, its parent (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn writable(&self) -> usize {
        self.root().uses.lock().writable
    }

    /// How many DMA pins hold the object now; for a slice, its parent (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn pins(&self) -> usize {
        self.root().uses.lock().pinned
    }

    /// Records a new mapping of the object that allows `access` (see [`MappedObject`]), unless
    /// it would make the object writable and executable at once (see the module docs):
    /// `Invalid` for `ReadExecute` while the object has a writable mapping anywhere, a write
    /// is under way or a DMA pin holds it, or if it is physical or fill-on-touch (never
    /// executable), and for `ReadWrite` while it has an executable mapping anywhere, or if
    /// it is a slice or frozen (never writable). The check and the count are one step under
    /// the object's lock; a slice's mapping is checked and counted under its parent's, with
    /// the parent's own mappings and those of its other slices.
    pub fn mapped(self: &Arc<Self>, access: Access) -> Result<MappedObject, Error> {
        let never_executable = self.is_physical() || self.is_on_touch();
        if access == Access::ReadWrite && self.is_slice() {
            return Err(Error::Invalid);
        }
        let mut uses = self.root().uses.lock();
        match access {
            Access::Read => {}
            Access::ReadWrite if uses.executable > 0 || uses.frozen => return Err(Error::Invalid),
            Access::ReadWrite => uses.writable += 1,
            Access::ReadExecute if uses.writable > 0 || uses.pinned > 0 || never_executable => {
                return Err(Error::Invalid);
            }
            Access::ReadExecute => uses.executable += 1,
        }
        uses.mappings += 1;
        drop(uses);
        Ok(MappedObject {
            object: self.clone(),
            access,
            counted: true,
        })
    }

    /// Pins the object for a device's DMA (`dma`): `Invalid` if it is physical, if it is
    /// fill-on-touch (a device is never given pages that may not be there), if it is a slice
    /// or frozen (a device may write what it is given) or has an executable mapping anywhere.
    /// Until the returned [`Pinned`] is dropped the object lives, with its frames, and cannot
    /// be mapped executable (see the module docs). The check and the count are one step under
    /// the object's lock.
    pub fn pin(self: &Arc<Self>) -> Result<Pinned, Error> {
        if self.is_physical() || self.is_on_touch() || self.is_slice() {
            return Err(Error::Invalid);
        }
        let mut uses = self.uses.lock();
        if uses.executable > 0 || uses.frozen {
            return Err(Error::Invalid);
        }
        uses.pinned += 1;
        drop(uses);
        Ok(Pinned(self.clone()))
    }

    /// Starts writing to the object from the kernel side: `Invalid` while it has an
    /// executable mapping anywhere, or if it is physical, a slice or frozen (never written).
    /// Until the returned [`Writer`] is dropped the object counts as writable, so it cannot be
    /// mapped executable meanwhile (see the module docs).
    pub fn writer(&self) -> Result<Writer<'_>, Error> {
        if self.is_physical() || self.is_slice() {
            return Err(Error::Invalid);
        }
        let mut uses = self.uses.lock();
        if uses.executable > 0 || uses.frozen {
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

    /// Copies `src` into the object at `offset`: `Invalid` if that passes its size, while
    /// the object has an executable mapping or if it is a slice or frozen (see
    /// [`writer`](Self::writer)); for a fill-on-touch object `NoMemory`, with nothing
    /// written, if a page the bytes reach cannot be filled (see [`Writer::write`]).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), Error> {
        self.check_range(offset, src.len() as u64)?;
        self.writer()?.write(offset, src)
    }

    /// Copies from the object at `offset` into `dst`; `Invalid` if that passes its size.
    /// Concurrent writers may leave a mix of old and new bytes. A page of a fill-on-touch
    /// object that is not there (never touched, or given back) reads as zeros, and is not
    /// filled. A slice reads its own range of its parent's pages, and nothing past its end.
    pub fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), Error> {
        self.check_range(offset, dst.len() as u64)?;
        self.for_each_piece(offset, dst.len(), |at, range| match at {
            // SAFETY: as in `Writer::write`, with the roles swapped.
            Some(at) => unsafe {
                core::ptr::copy_nonoverlapping(at, dst[range.clone()].as_mut_ptr(), range.len())
            },
            None => dst[range].fill(0),
        });
        Ok(())
    }

    /// Splits `offset..offset + len` (inside the object, which is not physical: see
    /// [`check_range`](Self::check_range)) at page boundaries; calls `f` with each piece's
    /// address through the HHDM (`None` for a page of a fill-on-touch object that is not
    /// there) and its range within `0..len`. The address is good for the call of `f` only.
    ///
    /// For a fill-on-touch object `f` runs under the table's lock, a spinning lock with
    /// interrupts off: a give-back ([`give_back`](Self::give_back)) takes a page out of the
    /// table under that lock before it frees the frame, so the frame is the object's for as
    /// long as `f` runs. `f` copies at most one page between the frame and kernel memory and
    /// does nothing else: it cannot fault, allocate or take a lock.
    fn for_each_piece(
        &self,
        offset: u64,
        len: usize,
        mut f: impl FnMut(Option<*mut u8>, Range<usize>),
    ) {
        // A slice's pages are its parent's, from its first page on; the parent is no slice,
        // so this goes one level down and no further.
        if let Kind::Slice {
            parent, first_page, ..
        } = &self.kind
        {
            return parent.for_each_piece(*first_page as u64 * PAGE_SIZE + offset, len, f);
        }
        let mut done = 0;
        while done < len {
            let at = offset + done as u64;
            let (page, within) = (at / PAGE_SIZE, at % PAGE_SIZE);
            let n = (len - done).min((PAGE_SIZE - within) as usize);
            // SAFETY: (pointer arithmetic only) `within < PAGE_SIZE`, so the address stays
            // inside the frame.
            let piece = |frame: PhysAddr| unsafe { hhdm(frame).add(within as usize) };
            match &self.kind {
                Kind::Paged(frames) => f(Some(piece(frames[page as usize])), done..done + n),
                Kind::Module { base, .. } => {
                    f(Some(piece(*base + page * PAGE_SIZE)), done..done + n)
                }
                Kind::OnTouch(on_touch) => {
                    let (chunk, slot) = chunk_slot(page);
                    let table = on_touch.table.lock();
                    let frame = table.chunks[chunk]
                        .as_ref()
                        .and_then(|entries| present(entries[slot]));
                    f(frame.map(piece), done..done + n);
                    drop(table);
                }
                Kind::Physical { .. } | Kind::Framebuffer { .. } => {
                    panic!("memory: the kernel copies only objects with frames of their own")
                }
                Kind::Slice { .. } => unreachable!("memory: a slice's parent is no slice"),
            }
            done += n;
        }
    }

    /// Gives back the pages `first_page..first_page + pages` (inside the object) of a
    /// fill-on-touch object: each one that is there leaves the table, its frame is freed,
    /// and the object's charge shrinks by it, so the job that made the object is charged one
    /// frame less. Returns how many frames were freed. The pages read as zeros from then on,
    /// and the next fill of one takes (and charges) a fresh frame. The chunks of the table
    /// stay. Panics for any other object, or a range outside it.
    ///
    /// **The caller has made sure nothing reaches the frames any more** before it calls
    /// this: no page table maps them and no core holds a translation to them
    /// (`AddressSpace::give_back`, which calls it under the lock of the one address space
    /// that maps the object, after the shootdown; invariant M4). The kernel's own copies are
    /// kept out by the table's lock (see [`for_each_piece`](Self::for_each_piece)).
    ///
    /// Thread context, no spinning lock held: it frees frames and releases a charge. Each
    /// hold of the table's lock covers one chunk (64 entries); the frames are freed before
    /// their charge is released (J1), both with the lock let go.
    pub fn give_back(&self, first_page: u64, pages: u64) -> u64 {
        let on_touch = self.on_touch();
        let end = first_page
            .checked_add(pages)
            .filter(|&end| end <= on_touch.pages)
            .expect("memory: giving back pages outside the object");
        let mut freed = 0;
        let mut page = first_page;
        while page < end {
            let (chunk, slot) = chunk_slot(page);
            let stop = end.min((page / CHUNK_PAGES + 1) * CHUNK_PAGES);
            let slots = slot..slot + (stop - page) as usize;
            // The entries of this chunk that leave, and their part of the charge.
            let mut taken: Chunk = [0; CHUNK_PAGES as usize];
            let released = {
                let mut table = on_touch.table.lock();
                let Table { chunks, charge } = &mut *table;
                let mut count = 0;
                if let Some(entries) = &mut chunks[chunk] {
                    for entry in &mut entries[slots] {
                        if *entry & ENTRY_PRESENT != 0 {
                            taken[count] = core::mem::take(entry);
                            count += 1;
                        }
                    }
                }
                // Constant time, no usage changes (`Charge::split`): fine under the lock.
                // Each page in the table has its frame in the charge, so it holds enough.
                (count > 0).then(|| {
                    charge
                        .as_mut()
                        .expect("memory: pages in the table are charged")
                        .split(count as u64)
                })
            };
            for frame in taken.iter().filter_map(|&entry| present(entry)) {
                pmm::free_frame(frame);
                freed += 1;
            }
            // After the frames are free: the job is never charged less than it holds (J1).
            drop(released);
            page = stop;
        }
        freed
    }
}

/// The chunk slot and the entry in it of page `page` of a fill-on-touch object.
fn chunk_slot(page: u64) -> (usize, usize) {
    ((page / CHUNK_PAGES) as usize, (page % CHUNK_PAGES) as usize)
}

/// The frame a [`Chunk`] entry names, if its page is there.
fn present(entry: u64) -> Option<PhysAddr> {
    (entry & ENTRY_PRESENT != 0).then(|| PhysAddr::new(entry & !ENTRY_PRESENT))
}

/// A copy of one chunk of a fill-on-touch object's table ([`MemoryObject::chunk`]).
pub struct PresentFrames(Chunk);

impl PresentFrames {
    /// The pages of the chunk that were there when the copy was taken: each one's index in
    /// the chunk (0..64) and its frame, in order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, PhysAddr)> + '_ {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, &entry)| present(entry).map(|frame| (i as u64, frame)))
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
    #[cfg(target_arch = "aarch64")]
    {
        if crate::arch::clock::rtc_page(range.start, range.end - range.start) {
            return false;
        }
        range.start < 0x1000_0000
            || range.end > 0x3ee0_0000
            || crate::arch::display::reserved(range)
    }
    #[cfg(target_arch = "x86_64")]
    {
        let page = |address: u64| address & !(PAGE_SIZE - 1);
        if overlaps(page(apic::registers_phys()), PAGE_SIZE) {
            return true;
        }
        // Every I/O APIC the firmware listed, a rejected one's too.
        let mut ioapic = false;
        ioapic::each_address(|address| ioapic |= overlaps(page(address), PAGE_SIZE));
        ioapic
    }
}

impl Drop for MemoryObject {
    /// Frees the frames of its own (never a boot module's) or gives a physical object's range
    /// back; a framebuffer object's claim of the screen ends as its field drops, right after
    /// (`framebuffer::Claim`). No mapping is left: each one holds the object; nor a pin, which
    /// holds it too.
    fn drop(&mut self) {
        debug_assert_eq!(
            self.uses.get_mut().mappings,
            0,
            "memory: dropped while mapped"
        );
        match &mut self.kind {
            Kind::Paged(frames) => {
                for &frame in frames.iter() {
                    pmm::free_frame(frame);
                }
            }
            // The pages that were touched; their charge goes with the table, right after.
            Kind::OnTouch(on_touch) => {
                for entries in on_touch.table.get_mut().chunks.iter().flatten() {
                    for frame in entries.iter().filter_map(|&entry| present(entry)) {
                        pmm::free_frame(frame);
                    }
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
            // Nothing of its own (a module's frames are boot memory, never the allocator's):
            // a slice's hold of the parent goes with the field, right after.
            Kind::Framebuffer { .. } | Kind::Module { .. } | Kind::Slice { .. } => {}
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

/// A memory object held by one mapping record that allows `access`: counted in the object's
/// uses while it lives ([`MemoryObject::mapped`]). The address space takes it out of the
/// counts ([`uncount`](Self::uncount), or by dropping it) only once the record's pages are
/// out of its page tables and shot down on every core (or were never mapped), so the object
/// stops counting as writable or executable only once nothing translates to it so. The same
/// holds for a record that loses write ([`lower`](Self::lower)).
pub struct MappedObject {
    object: Arc<MemoryObject>,
    access: Access,
    /// Whether the object's uses still count this record: false once
    /// [`uncount`](Self::uncount) took it out, ahead of the drop.
    counted: bool,
}

impl MappedObject {
    /// The object.
    pub fn object(&self) -> &Arc<MemoryObject> {
        &self.object
    }

    /// What the mapping allows.
    pub fn access(&self) -> Access {
        self.access
    }

    /// A second record of the same mapping, for an address space that cuts a record in two
    /// (`vmm`, invariant M13): it holds the object and is counted again, with the same
    /// access. It needs no check: the object is already mapped so, by this record.
    pub fn split(&self) -> MappedObject {
        assert!(
            self.counted,
            "memory: split of a record that is not counted"
        );
        // Where `mapped` counted it: a slice's mapping in its parent's uses.
        let mut uses = self.object.root().uses.lock();
        uses.mappings += 1;
        match self.access {
            Access::Read => {}
            Access::ReadWrite => uses.writable += 1,
            Access::ReadExecute => uses.executable += 1,
        }
        drop(uses);
        MappedObject {
            object: self.object.clone(),
            access: self.access,
            counted: true,
        }
    }

    /// Makes a writable record read-only (`vm_protect`, invariant M14): the object counts
    /// one writable mapping less, and the record stays a mapping of it. The caller has
    /// cleared write in the page tables and shot the pages down on every core first, as
    /// before a drop. A record that is not writable is left as it is.
    pub fn lower(&mut self) {
        if self.access != Access::ReadWrite {
            return;
        }
        if self.counted {
            self.object.root().uses.lock().writable -= 1;
        }
        self.access = Access::Read;
    }

    /// Takes the record out of the object's counts now, while it still holds the object:
    /// for a record removed under the address-space lock (its pages out of the page tables
    /// and shot down), which is dropped, with what may be the object's last reference, only
    /// after that lock is released. Dropping it later counts nothing twice.
    pub fn uncount(&mut self) {
        if !core::mem::replace(&mut self.counted, false) {
            return;
        }
        // Where `mapped` counted it: a slice's mapping in its parent's uses.
        let mut uses = self.object.root().uses.lock();
        uses.mappings -= 1;
        match self.access {
            Access::Read => {}
            Access::ReadWrite => uses.writable -= 1,
            Access::ReadExecute => uses.executable -= 1,
        }
    }
}

impl Drop for MappedObject {
    fn drop(&mut self) {
        self.uncount();
    }
}

/// A write to a memory object under way: the object counts as writable while it lives, so it
/// cannot be mapped executable meanwhile ([`MemoryObject::writer`]).
pub struct Writer<'a>(&'a MemoryObject);

impl Writer<'_> {
    /// Makes sure every page of `offset..offset + len` is there, for a fill-on-touch object
    /// (nothing to do for any other): each page not touched yet is filled
    /// ([`MemoryObject::fill_page`]). `Invalid` if the range passes the object's size;
    /// `NoMemory` if a page cannot be filled (the pages filled before it stay, zeroed and
    /// charged). A caller that copies in steps (`vmo_write`) fills the whole range first, so
    /// that it fails before it writes anything; one with a range of a size user code chose
    /// calls it for at most `vmm::FILL_PAGES_MAX` pages at a time, with a kill check between.
    pub fn fill(&self, offset: u64, len: u64) -> Result<(), Error> {
        self.0.check_range(offset, len)?;
        if !self.0.is_on_touch() || len == 0 {
            return Ok(());
        }
        for page in offset / PAGE_SIZE..=(offset + len - 1) / PAGE_SIZE {
            self.0.fill_page(page)?;
        }
        Ok(())
    }

    /// Copies `src` into the object at `offset`; `Invalid` if that passes its size. For a
    /// fill-on-touch object the pages the bytes reach are filled first ([`fill`](Self::fill)):
    /// `NoMemory`, and nothing written, if one cannot be.
    ///
    /// The pages may be mapped and in use by user threads meanwhile; they see the old bytes or
    /// the new ones (possibly a mix, never a fault). A page of a fill-on-touch object that
    /// another thread gives back between the fill and the copy
    /// ([`MemoryObject::give_back`]) stays gone, and the bytes for it are dropped: the same
    /// as if the give-back had come right after the write, which nothing could tell apart.
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), Error> {
        self.fill(offset, src.len() as u64)?;
        self.0.for_each_piece(offset, src.len(), |at, range| {
            // An ordinary object's page is always there; a fill-on-touch object's since the
            // fill above, unless it was given back since (see above).
            let Some(at) = at else {
                return;
            };
            // SAFETY: `at` points at `range.len()` bytes inside one of the object's frames
            // (mapped by the HHDM), which stays the object's for this call
            // (`for_each_piece`); `src` is kernel memory, distinct from every frame. User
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

    ktest!(on_touch_sizes, {
        // 0 and more than the limit are `Invalid`; the limit itself charges its record and
        // its table of chunk slots, and no frame.
        let job = job(JobLimits::UNLIMITED);
        let free = pmm::free_frames();
        let limit = sumi_abi::layout::ON_TOUCH_MAX;
        assert_eq!(
            MemoryObject::create_on_touch(&job, 0).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            MemoryObject::create_on_touch(&job, limit + 1).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            MemoryObject::create_on_touch(&job, u64::MAX).err(),
            Some(Error::Invalid)
        );
        assert_eq!(job.usage(), JobLimits::default());
        let big = MemoryObject::create_on_touch(&job, limit).expect("the limit fits");
        assert!(big.is_on_touch() && !big.is_physical());
        assert_eq!(big.size(), limit);
        assert_eq!(job.usage().frames, 0);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        assert_eq!(pmm::free_frames(), free);
        drop(big);
        // A size rounds up to whole pages.
        let two = MemoryObject::create_on_touch(&job, 5000).expect("two pages");
        assert_eq!((two.size(), two.page_count()), (8192, 2));
        drop(two);
        assert_eq!(job.usage(), JobLimits::default());
        // No room for the record: `NoMemory`.
        let tight = self::job(JobLimits {
            kernel_bytes: KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        });
        let fill = Job::charge(&tight, ChargeKind::KernelBytes, KERNEL_BYTES_MIN).unwrap();
        assert_eq!(
            MemoryObject::create_on_touch(&tight, PAGE_SIZE).err(),
            Some(Error::NoMemory)
        );
        drop(fill);
        assert_eq!(tight.usage(), JobLimits::default());
    });

    ktest!(on_touch_charges_by_page, {
        // A page is charged, taken and zeroed when it is first filled, and never again; pages
        // never filled read as zeros and cost nothing; everything goes when the object does.
        let job = job(JobLimits::UNLIMITED);
        let free = pmm::free_frames();
        let vmo = MemoryObject::create_on_touch(&job, 1 << 20).expect("room for the record");
        assert_eq!(vmo.frame_if_present(3), None);
        let frame = vmo.fill_page(3).expect("room for a page");
        assert_eq!(job.usage().frames, 1);
        assert_eq!(pmm::free_frames(), free - 1);
        assert_eq!(vmo.frame_if_present(3), Some(frame));
        assert_eq!(
            vmo.fill_page(3),
            Ok(frame),
            "the same page, not a second one"
        );
        assert_eq!(job.usage().frames, 1);
        // Another chunk of the table (pages 192..256): one more frame, and the chunk.
        let other = vmo.fill_page(200).expect("room for a page");
        assert_ne!(other, frame);
        assert_eq!(job.usage().frames, 2);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        // Reads: zeros where nothing was touched, without a charge.
        let mut bytes = [0xffu8; 8192];
        vmo.read(9 * PAGE_SIZE + 100, &mut bytes).unwrap();
        assert!(bytes.iter().all(|&b| b == 0));
        vmo.read(3 * PAGE_SIZE - 4096, &mut bytes).unwrap();
        assert!(bytes.iter().all(|&b| b == 0), "a filled page is zeroed");
        assert_eq!(job.usage().frames, 2);
        // Writes fill the pages they reach.
        vmo.write(10 * PAGE_SIZE - 2, b"spans").unwrap();
        assert_eq!(job.usage().frames, 4);
        let mut back = [0u8; 5];
        vmo.read(10 * PAGE_SIZE - 2, &mut back).unwrap();
        assert_eq!(&back, b"spans");
        assert_eq!(vmo.write((1 << 20) - 1, b"xy"), Err(Error::Invalid));
        assert_eq!(pmm::free_frames(), free - 4);
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(on_touch_give_back, {
        // `give_back` (invariant J1): each page of the range that is there leaves the
        // table, its frame is freed and the charge shrinks by it; pages that are not there
        // cost nothing; the chunks stay; a page filled again is a fresh frame, zeroed.
        let job = job(JobLimits::UNLIMITED);
        let free = pmm::free_frames();
        let vmo = MemoryObject::create_on_touch(&job, 1 << 20).expect("room for the record");
        // Pages in three chunks, and both ends of one.
        for page in [3, 63, 64, 100, 127, 200] {
            vmo.write(page * PAGE_SIZE + 7, &[0xd0 + (page % 16) as u8])
                .unwrap();
        }
        assert_eq!(job.usage().frames, 6);
        let bytes = job.usage().kernel_bytes;
        // Nothing there: nothing freed.
        assert_eq!(vmo.give_back(0, 3), 0);
        assert_eq!(vmo.give_back(128, 64), 0);
        assert_eq!(vmo.give_back(5, 0), 0);
        assert_eq!(job.usage().frames, 6);
        // Across a chunk boundary: pages 63 and 64, not 3 or 100.
        assert_eq!(vmo.give_back(60, 10), 2);
        assert_eq!(job.usage().frames, 4);
        assert_eq!(pmm::free_frames(), free - 4);
        assert_eq!(vmo.frame_if_present(63), None);
        assert_eq!(vmo.frame_if_present(64), None);
        assert!(vmo.frame_if_present(3).is_some() && vmo.frame_if_present(100).is_some());
        let mut one = [0xffu8; 1];
        vmo.read(63 * PAGE_SIZE + 7, &mut one).unwrap();
        assert_eq!(one, [0], "given back: zeros");
        vmo.read(100 * PAGE_SIZE + 7, &mut one).unwrap();
        assert_eq!(one, [0xd4], "its neighbour keeps its bytes");
        // Twice is nothing more.
        assert_eq!(vmo.give_back(60, 10), 0);
        // A page comes back fresh: one frame, zeroed, and what is written stays.
        vmo.write(64 * PAGE_SIZE + 9, b"again").unwrap();
        assert_eq!(job.usage().frames, 5);
        vmo.read(64 * PAGE_SIZE + 7, &mut one).unwrap();
        assert_eq!(one, [0], "the old byte is gone");
        // Everything: the whole object, every chunk; the table's chunks stay charged.
        assert_eq!(vmo.give_back(0, 256), 5);
        assert_eq!(job.usage().frames, 0);
        assert_eq!(job.usage().kernel_bytes, bytes);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        assert_eq!(pmm::free_frames(), free);
        assert_eq!(vmo.give_back(0, 256), 0);
        // And it fills again as it did when it was new.
        let frame = vmo.fill_page(3).expect("room for a page");
        assert_eq!(vmo.frame_if_present(3), Some(frame));
        assert_eq!(job.usage().frames, 1);
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(on_touch_over_budget, {
        // With no frame left in the job a fill is `NoMemory` and changes nothing; a write
        // that would need such a page writes nothing.
        let job = job(JobLimits {
            frames: 2,
            ..JobLimits::UNLIMITED
        });
        let free = pmm::free_frames();
        let vmo = MemoryObject::create_on_touch(&job, 16 * PAGE_SIZE).expect("room");
        vmo.fill_page(0).expect("the first frame");
        vmo.fill_page(15).expect("the second frame");
        let usage = job.usage();
        assert_eq!(vmo.fill_page(7), Err(Error::NoMemory));
        assert_eq!(vmo.frame_if_present(7), None);
        // Bytes for page 0 (there) and page 1 (not there): none is written.
        assert_eq!(vmo.write(PAGE_SIZE - 2, b"spans"), Err(Error::NoMemory));
        let mut back = [0xffu8; 5];
        vmo.read(PAGE_SIZE - 2, &mut back).unwrap();
        assert_eq!(back, [0; 5]);
        assert_eq!(job.usage(), usage);
        assert_eq!(pmm::free_frames(), free - 2);
        // A page that is there is still handed out.
        assert!(vmo.fill_page(15).is_ok());
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });

    ktest!(on_touch_never_pinned_or_executable, {
        // Never pinned for DMA and never executable (invariant M8), whatever else holds it.
        let job = job(JobLimits::UNLIMITED);
        let vmo = MemoryObject::create_on_touch(&job, 4 * PAGE_SIZE).expect("room");
        assert_eq!(vmo.pin().err(), Some(Error::Invalid));
        assert_eq!(vmo.mapped(Access::ReadExecute).err(), Some(Error::Invalid));
        vmo.fill_page(0).expect("room for a page");
        assert_eq!(vmo.pin().err(), Some(Error::Invalid));
        assert_eq!(vmo.mapped(Access::ReadExecute).err(), Some(Error::Invalid));
        assert_eq!(vmo.pins(), 0);
        let writable = vmo.mapped(Access::ReadWrite).expect("writable is fine");
        let readable = vmo.mapped(Access::Read).expect("readable is fine");
        assert_eq!(vmo.mappings(), 2);
        drop((writable, readable));
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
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
        use crate::arch::vm::PageTableFlags;
        use crate::arch::vm::VirtAddr;

        use crate::arch::pci;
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
        let uncached = PageTableFlags::NO_CACHE;
        #[cfg(target_arch = "x86_64")]
        let uncached = uncached | PageTableFlags::WRITE_THROUGH;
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
        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(create(physical_end(), PAGE_SIZE), Some(Error::Invalid));
            assert_eq!(
                create(physical_end() - PAGE_SIZE, 2 * PAGE_SIZE),
                Some(Error::Invalid)
            );
            for addr in [0x0800_0000, 0x0900_0000, 0x4000_0000, 0x3f00_0000] {
                assert_eq!(create(addr, PAGE_SIZE), Some(Error::AccessDenied));
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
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
        // Bootloader-reclaimable memory the frame allocator manages since boot was done
        // (`mm::boot_memory`) is refused too, every returned page of it: RAM the kernel hands out.
        let returned = crate::mm::boot_memory::outcome()
            .is_some_and(|o| matches!(o, crate::mm::boot_memory::Outcome::Released { .. }));
        assert!(returned, "QEMU's boots return the boot memory");
        let mut checked = 0;
        for e in boot::memory_map() {
            if e.kind != boot::memmap::BOOTLOADER_RECLAIMABLE {
                continue;
            }
            let first = e.base.next_multiple_of(PAGE_SIZE).max(PAGE_SIZE);
            let end = (e.base + e.length) & !(PAGE_SIZE - 1);
            for page in (first..end).step_by(PAGE_SIZE as usize) {
                if pmm::is_managed(page) {
                    assert_eq!(
                        create(page, PAGE_SIZE),
                        Some(Error::AccessDenied),
                        "returned boot page {page:#x}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no boot page was returned");
        // Nothing was charged.
        assert_eq!(job.usage(), JobLimits::default());
    });

    #[cfg(target_arch = "aarch64")]
    ktest!(display_bar_refused, {
        let job = job(JobLimits::UNLIMITED);
        let (base, len) = crate::arch::display::linear_region();
        assert_ne!(base, 0);
        assert_eq!(
            MemoryObject::create_physical(&job, base, len).err(),
            Some(Error::AccessDenied)
        );
    });

    #[cfg(target_arch = "x86_64")]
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
