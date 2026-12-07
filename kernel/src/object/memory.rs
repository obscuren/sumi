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
//! # W^X across mappings
//!
//! No object is ever writable and executable at once, in one address space or across several
//! (spec §8.3). Each object counts its mappings, its writable mappings (and writes under way,
//! [`Writer`]) and its executable ones, under a lock of its own ([`Uses`]): a writable mapping
//! or a write is refused while an executable mapping exists, and an executable mapping while
//! a writable one or a write does. Checking and counting are one step under that lock, so two
//! spaces mapping an object at the same time cannot both pass. A mapping leaves the counts only
//! once its pages are out of every TLB (see [`MappedObject`]), so a stale writable translation
//! never meets a new executable one.
//!
//! The lock is a leaf: nothing is taken under it. It is an `IrqSpinLock` because an address
//! space can be dropped, its mappings with it, with interrupts off.

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{Error, rights};
use x86_64::PhysAddr;

use crate::boot;
use crate::mm::pmm;
use crate::mm::vmm::Access;
use crate::object::job::{Charge, ChargeKind, Job};
use crate::object::quota::{Quota, QuotaPages};
use crate::sync::IrqSpinLock;

const PAGE_SIZE: u64 = 4096;

/// The rights of the handle `vmo_create` returns: never `EXECUTE`.
pub const VMO_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

/// The heap an object takes besides its list of frames: the object in its `Arc`.
const VMO_BYTES: u64 = (size_of::<MemoryObject>() + 2 * size_of::<usize>()) as u64;

/// A fixed-size set of zeroed pages.
pub struct MemoryObject {
    /// One frame per page, in order; owned by the object and freed when it is dropped.
    frames: Vec<PhysAddr>,
    /// Its mappings and writes, for W^X across mappings (see the module docs).
    uses: IrqSpinLock<Uses>,
    /// The frames (`Frames`) and the heap the object takes (`KernelBytes`).
    _charges: [Charge; 2],
    /// Its pages of the quota it was made against, if any; given back after the charges.
    _quota: Option<QuotaPages>,
}

/// What holds a memory object besides its handles, counted under its lock (see the module
/// docs). Each count is bounded by kernel memory: a mapping has a charged record, and a
/// write runs on a thread.
#[derive(Default)]
struct Uses {
    /// The address-space mappings that hold the object.
    mappings: usize,
    /// Its writable mappings, and the writes under way ([`Writer`]).
    writable: usize,
    /// Its executable mappings.
    executable: usize,
}

impl MemoryObject {
    /// A memory object of `size` bytes rounded up to whole pages, zeroed, charged to `job`
    /// (its frames, then its heap) before anything is allocated. `Invalid` if `size` is 0 or
    /// rounding it up overflows; `NoMemory` if the job has no room, or memory ran out.
    pub fn create(job: &Arc<Job>, size: u64) -> Result<Arc<MemoryObject>, Error> {
        let pages = pages(size)?;
        let frames_charge = Job::charge(job, ChargeKind::Frames, pages)?;
        let heap_charge = Job::charge(job, ChargeKind::KernelBytes, heap_bytes(pages))?;
        MemoryObject::fill(pages, [frames_charge, heap_charge], None)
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
        let heap_charge = Job::charge(job, ChargeKind::KernelBytes, heap_bytes(pages))?;
        MemoryObject::fill(pages, [frames_charge, heap_charge], Some(reserved))
    }

    /// Allocates and zeroes `pages` frames for a new object that `charges` already pay for.
    /// `NoMemory` if memory ran out; the frames taken so far are freed then.
    fn fill(
        pages: u64,
        charges: [Charge; 2],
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
            frames,
            uses: IrqSpinLock::new(Uses::default()),
            _charges: charges,
            _quota: quota,
        }))
    }

    /// The size in bytes, a multiple of 4096.
    pub fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE_SIZE
    }

    /// The frames, one per page in order, for an address space to map. They stay the
    /// object's: whoever maps them must unmap them before dropping its reference.
    pub fn frames(&self) -> &[PhysAddr] {
        &self.frames
    }

    /// How many mappings hold the object now.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn mappings(&self) -> usize {
        self.uses.lock().mappings
    }

    /// Records a new mapping of the object that allows `access` (see [`MappedObject`]), unless
    /// it would make the object writable and executable at once (see the module docs):
    /// `Invalid` for `ReadExecute` while the object has a writable mapping anywhere or a write
    /// is under way, and for `ReadWrite` while it has an executable mapping anywhere. The
    /// check and the count are one step under the object's lock.
    pub fn mapped(self: &Arc<Self>, access: Access) -> Result<MappedObject, Error> {
        let mut uses = self.uses.lock();
        match access {
            Access::Read => {}
            Access::ReadWrite if uses.executable > 0 => return Err(Error::Invalid),
            Access::ReadWrite => uses.writable += 1,
            Access::ReadExecute if uses.writable > 0 => return Err(Error::Invalid),
            Access::ReadExecute => uses.executable += 1,
        }
        uses.mappings += 1;
        drop(uses);
        Ok(MappedObject {
            object: self.clone(),
            access,
        })
    }

    /// Starts writing to the object from the kernel side: `Invalid` while it has an
    /// executable mapping anywhere. Until the returned [`Writer`] is dropped the object counts
    /// as writable, so it cannot be mapped executable meanwhile (see the module docs).
    pub fn writer(&self) -> Result<Writer<'_>, Error> {
        let mut uses = self.uses.lock();
        if uses.executable > 0 {
            return Err(Error::Invalid);
        }
        uses.writable += 1;
        Ok(Writer(self))
    }

    /// Checks that `offset..offset + len` lies inside the object: `Invalid` if not.
    pub fn check_range(&self, offset: u64, len: u64) -> Result<(), Error> {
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

    /// Splits `offset..offset + len` (inside the object) at page boundaries; calls `f` with
    /// each piece's address through the HHDM and its range within `0..len`.
    fn for_each_piece(
        &self,
        offset: u64,
        len: usize,
        mut f: impl FnMut(*mut u8, core::ops::Range<usize>),
    ) {
        let mut done = 0;
        while done < len {
            let at = offset + done as u64;
            let (page, within) = (at / PAGE_SIZE, at % PAGE_SIZE);
            let n = (len - done).min((PAGE_SIZE - within) as usize);
            // SAFETY: (pointer arithmetic only) `within < PAGE_SIZE`, so the address stays
            // inside the frame.
            let ptr = unsafe { hhdm(self.frames[page as usize]).add(within as usize) };
            f(ptr, done..done + n);
            done += n;
        }
    }
}

impl core::fmt::Debug for MemoryObject {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("MemoryObject")
            .field("size", &self.size())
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

/// The heap an object of `pages` pages takes: itself and its list of frames. Charged after
/// its `pages` frames, which fit within the machine, so this cannot overflow.
fn heap_bytes(pages: u64) -> u64 {
    VMO_BYTES + pages * size_of::<PhysAddr>() as u64
}

/// The address of `frame` through the HHDM.
fn hhdm(frame: PhysAddr) -> *mut u8 {
    (boot::hhdm_offset() + frame.as_u64()) as *mut u8
}

impl Drop for MemoryObject {
    /// Frees the frames. No mapping is left: each one holds the object.
    fn drop(&mut self) {
        debug_assert_eq!(
            self.uses.get_mut().mappings,
            0,
            "memory: dropped while mapped"
        );
        for &frame in &self.frames {
            pmm::free_frame(frame);
        }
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

    fn job(limits: JobLimits) -> Arc<Job> {
        Job::new_child(&Job::root(), limits).expect("room for a job")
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
        assert!(job.usage().kernel_bytes >= VMO_BYTES);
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
        assert!(client.usage().kernel_bytes >= start.kernel_bytes + VMO_BYTES);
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
        drop(large);
        assert_eq!(client.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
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
        let tight = job(JobLimits {
            kernel_bytes: VMO_BYTES,
            ..JobLimits::UNLIMITED
        });
        assert_eq!(
            MemoryObject::create(&tight, PAGE_SIZE).err(),
            Some(Error::NoMemory),
            "the list of frames does not fit"
        );
        assert_eq!(tight.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), free);
    });
}
