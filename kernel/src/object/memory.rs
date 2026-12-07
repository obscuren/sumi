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

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use sumi_abi::{Error, rights};
use x86_64::PhysAddr;

use crate::boot;
use crate::mm::pmm;
use crate::object::job::{Charge, ChargeKind, Job};
use crate::object::quota::{Quota, QuotaPages};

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
    /// How many address-space mappings hold the object.
    mappings: AtomicUsize,
    /// The frames (`Frames`) and the heap the object takes (`KernelBytes`).
    _charges: [Charge; 2],
    /// Its pages of the quota it was made against, if any; given back after the charges.
    _quota: Option<QuotaPages>,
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
            mappings: AtomicUsize::new(0),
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
    pub fn mappings(&self) -> usize {
        self.mappings.load(Ordering::Acquire)
    }

    /// Records a new mapping of the object (see [`MappedObject`]).
    pub fn mapped(self: &Arc<Self>) -> MappedObject {
        self.mappings.fetch_add(1, Ordering::AcqRel);
        MappedObject(self.clone())
    }

    /// Checks that `offset..offset + len` lies inside the object: `Invalid` if not.
    pub fn check_range(&self, offset: u64, len: u64) -> Result<(), Error> {
        match offset.checked_add(len) {
            Some(end) if end <= self.size() => Ok(()),
            _ => Err(Error::Invalid),
        }
    }

    /// Copies `src` into the object at `offset`; `Invalid` if that passes its size.
    ///
    /// The pages may be mapped and in use by user threads meanwhile; they see the old bytes or
    /// the new ones (possibly a mix, never a fault).
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), Error> {
        self.check_range(offset, src.len() as u64)?;
        self.for_each_piece(offset, src.len(), |at, range| {
            // SAFETY: `at` points at `range.len()` bytes inside one of the object's frames
            // (mapped by the HHDM); `src` is kernel memory, distinct from every frame. User
            // threads may access the frame concurrently: those bytes are plain memory that no
            // Rust reference covers.
            unsafe { core::ptr::copy_nonoverlapping(src[range.clone()].as_ptr(), at, range.len()) }
        });
        Ok(())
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
        debug_assert_eq!(self.mappings(), 0, "memory: dropped while mapped");
        for &frame in &self.frames {
            pmm::free_frame(frame);
        }
    }
}

/// A memory object held by one mapping: counted in [`MemoryObject::mappings`] while it lives.
pub struct MappedObject(Arc<MemoryObject>);

impl MappedObject {
    /// The object.
    pub fn object(&self) -> &Arc<MemoryObject> {
        &self.0
    }
}

impl Drop for MappedObject {
    fn drop(&mut self) {
        self.0.mappings.fetch_sub(1, Ordering::AcqRel);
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
