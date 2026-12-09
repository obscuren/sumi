//! Loads an ELF executable into a fresh user address space (`user::process` starts it).
//!
//! Every segment page gets a freshly allocated, zeroed frame into which the file bytes are
//! copied (so neither alignment of the file offsets nor `memsz > filesz` needs special casing),
//! mapped user-accessible, writable only if the segment is, and no-execute unless it is
//! executable. The stack is [`USER_STACK_SIZE`] bytes ending at [`USER_STACK_TOP`], with an
//! unmapped guard page below; segments must end below that guard page.
//!
//! The image is read from its source ([`ElfSource`]: a byte slice for the boot modules and the
//! kernel tests, the memory object `spawn` names) where it is needed, never copied whole: the
//! ELF header first, then the headers it names (at most `sumi_elf::HEADERS_MAX`, 64 KiB, into
//! a buffer charged to the job the image is loaded for and freed before `load` returns), then
//! each page's file bytes straight into that page's new frame. The headers are parsed against
//! the source's length read once (`sumi_elf::parse_headers`), so every later read lies inside
//! it; a read the source refuses anyway fails the load ([`LoadError::Unreadable`]).

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_elf::{EHDR_SIZE, ElfError, ElfImage, Segment};
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

use crate::boot;
use crate::mm::heap;
use crate::mm::vmm::{AddressSpace, MapError};
use crate::object::job::Job;
use crate::object::memory::MemoryObject;

const PAGE_SIZE: u64 = 4096;

/// The initial user stack pointer (the stack grows down from here).
pub const USER_STACK_TOP: u64 = 0x0000_7FFF_FFFF_F000;
pub const USER_STACK_SIZE: u64 = 64 << 10;
/// Bottom of the unmapped guard page below the stack. Every segment must end at or below it.
const STACK_GUARD: u64 = USER_STACK_TOP - USER_STACK_SIZE - PAGE_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The image is not a valid executable for Sumi. A segment reaching into the stack or its
    /// guard page is reported as `SegmentNotUser`.
    Elf(ElfError),
    /// Physical memory or kernel heap ran out, or the job's limits were reached.
    OutOfMemory,
    /// The source refused a read inside the length it gave ([`ElfSource::read`]): a memory
    /// object the kernel does not copy (a physical one, or the framebuffer's).
    Unreadable,
}

/// Where an image is loaded from: `len` bytes, read a range at a time.
pub trait ElfSource {
    /// The image's length in bytes, read once per load: every read the loader makes lies
    /// inside it.
    fn len(&self) -> u64;

    /// Fills `dst` with the image's bytes from `offset`. `Unreadable` if the source cannot give
    /// them, a range past its end included; it never reads outside itself.
    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError>;
}

/// A boot module or a kernel test's image, in kernel memory.
impl ElfSource for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        let start = usize::try_from(offset).map_err(|_| LoadError::Unreadable)?;
        let src = start
            .checked_add(dst.len())
            .and_then(|end| self.get(start..end))
            .ok_or(LoadError::Unreadable)?;
        dst.copy_from_slice(src);
        Ok(())
    }
}

/// The image `spawn` names. A memory object never changes size, so a range inside the length
/// the loader read once stays inside it; `MemoryObject::read` checks the range anyway
/// (`Invalid` past the end, and for a physical object, which the kernel does not copy).
/// Another holder writing it meanwhile changes only the bytes the child gets.
impl ElfSource for MemoryObject {
    fn len(&self) -> u64 {
        self.size()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        MemoryObject::read(self, offset, dst).map_err(|_| LoadError::Unreadable)
    }
}

/// Builds the address space for the image `elf` holds (segments and stack), charged to `job`,
/// without starting anything. Returns it with the entry point. On error nothing is left
/// allocated or charged.
pub fn load<S: ElfSource + ?Sized>(
    job: &Arc<Job>,
    elf: &S,
) -> Result<(AddressSpace, u64), LoadError> {
    let image = read_headers(job, elf)?;
    // `parse` guarantees vaddr + memsz <= USER_TOP, so the sum cannot overflow.
    if image
        .segments
        .iter()
        .any(|s| s.vaddr + s.memsz > STACK_GUARD)
    {
        return Err(LoadError::Elf(ElfError::SegmentNotUser));
    }
    // Dropping `space` on an early return frees whatever was mapped so far.
    let mut space = AddressSpace::new_user(job).ok_or(LoadError::OutOfMemory)?;
    for seg in &image.segments {
        load_segment(&mut space, elf, seg)?;
    }
    let stack_flags = PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_EXECUTE;
    for page in (USER_STACK_TOP - USER_STACK_SIZE..USER_STACK_TOP).step_by(PAGE_SIZE as usize) {
        map_new(&mut space, page, stack_flags)?;
    }
    Ok((space, image.entry))
}

/// Reads and checks the headers of the image `elf` holds: its ELF header, then as many bytes
/// as that says the headers take (`sumi_elf::headers_len`, at most `HEADERS_MAX`), into a
/// buffer charged to `job` and freed on return.
fn read_headers<S: ElfSource + ?Sized>(job: &Arc<Job>, elf: &S) -> Result<ElfImage, LoadError> {
    let file_len = elf.len();
    let too_short = LoadError::Elf(ElfError::TooShort);
    if file_len < EHDR_SIZE as u64 {
        return Err(too_short);
    }
    let mut ehdr = [0u8; EHDR_SIZE];
    elf.read(0, &mut ehdr)?;
    let need = sumi_elf::headers_len(&ehdr).map_err(LoadError::Elf)?;
    if need as u64 > file_len {
        return Err(too_short);
    }
    let mut head = heap::charging(job, heap::array_headroom::<u8>(need), || {
        let mut head = Vec::new();
        head.try_reserve_exact(need).map(|()| head)
    })
    .map_err(|_| LoadError::OutOfMemory)?
    .map_err(|_| LoadError::OutOfMemory)?;
    // Within the capacity just reserved: allocates nothing.
    head.resize(need, 0);
    elf.read(0, &mut head)?;
    sumi_elf::parse_headers(&head, file_len).map_err(LoadError::Elf)
}

/// Maps every page `seg` touches, reading its file bytes from `elf` into the new frames.
fn load_segment<S: ElfSource + ?Sized>(
    space: &mut AddressSpace,
    elf: &S,
    seg: &Segment,
) -> Result<(), LoadError> {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if seg.writable {
        flags |= PageTableFlags::WRITABLE;
    }
    if !seg.executable {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    // `parse_headers` checked file_offset + filesz <= elf.len(), so no sum below overflows.
    let file_end = seg.vaddr + seg.filesz;
    let start = seg.vaddr & !(PAGE_SIZE - 1);
    let end = (seg.vaddr + seg.memsz).next_multiple_of(PAGE_SIZE);
    for page in (start..end).step_by(PAGE_SIZE as usize) {
        let frame = map_new(space, page, flags)?;
        // The part of the file-backed range [vaddr, file_end) that lies in this page.
        let (lo, hi) = (page.max(seg.vaddr), (page + PAGE_SIZE).min(file_end));
        if lo < hi {
            let at = (boot::hhdm_offset() + frame.as_u64() + (lo - page)) as *mut u8;
            // SAFETY: the frame was just allocated (zeroed) and mapped into `space`, which is
            // not active anywhere (the process has not started), so nothing else accesses it
            // while this borrow lives; the HHDM maps it. `lo - page + (hi - lo) <= PAGE_SIZE`,
            // so the slice stays inside the frame. The source's own memory (a slice, or a
            // memory object's frames) is never this new frame.
            let dst = unsafe { core::slice::from_raw_parts_mut(at, (hi - lo) as usize) };
            // On error `load` drops `space`, which frees every frame mapped so far.
            elf.read(seg.file_offset + (lo - seg.vaddr), dst)?;
        }
    }
    Ok(())
}

/// Maps a new zeroed page (charged to the job of `space`) at `page`; returns its frame.
fn map_new(
    space: &mut AddressSpace,
    page: u64,
    flags: PageTableFlags,
) -> Result<PhysAddr, LoadError> {
    space
        .map_new(VirtAddr::new(page), flags)
        .map_err(|e| match e {
            MapError::OutOfFrames => LoadError::OutOfMemory,
            // `parse` rejects segments sharing a page and segments above USER_TOP, and `load`
            // keeps them off the stack, so anything else is a loader bug.
            e => panic!("loader: mapping {page:#x} failed: {e:?}"),
        })
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::sched::ExitStatus;
    use crate::user::process::{SpawnError, run_program, spawn_with_log};
    use crate::user::{TEST_BAD_PTR_ELF, TEST_EXIT_ZERO_ELF};
    use sumi_abi::JobLimits;

    ktest!(program_runs_and_exits, {
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
    });

    ktest!(user_process_frees_its_memory, {
        // Warm up: the first run may allocate page tables for kernel windows (kernel stacks)
        // that stay.
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        let before = pmm::free_frames();
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        assert_eq!(pmm::free_frames(), before);
    });

    ktest!(load_maps_with_the_right_flags, {
        let present_user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let nx = PageTableFlags::NO_EXECUTE;
        let rw = PageTableFlags::WRITABLE;
        let (user_rx, user_ro, user_rw) = (present_user, present_user | nx, present_user | rw | nx);
        // Between them, the two images have text (R-X), rodata (R--) and data/bss (RW-).
        let mut kinds = (false, false, false);
        for elf in [TEST_EXIT_ZERO_ELF, TEST_BAD_PTR_ELF] {
            let image = sumi_elf::parse(elf).expect("parses");
            // Built but never run, so nothing races the checks below.
            let (space, entry) = load(&Job::root(), elf).expect("loads");
            assert_eq!(entry, image.entry);
            let flags = |va: u64| {
                let mask = present_user | rw | nx;
                space.translate(VirtAddr::new(va)).map(|(_, f)| f & mask)
            };
            for seg in &image.segments {
                let expected = match (seg.executable, seg.writable) {
                    (true, false) => {
                        kinds.0 = true;
                        user_rx
                    }
                    (false, false) => {
                        kinds.1 = true;
                        user_ro
                    }
                    (false, true) => {
                        kinds.2 = true;
                        user_rw
                    }
                    (true, true) => {
                        panic!("segment at {:#x} is writable and executable", seg.vaddr)
                    }
                };
                let end = seg.vaddr + seg.memsz;
                for page in (seg.vaddr & !(PAGE_SIZE - 1)..end).step_by(PAGE_SIZE as usize) {
                    assert_eq!(flags(page), Some(expected), "segment page {page:#x}");
                }
            }
            let stack_bottom = USER_STACK_TOP - USER_STACK_SIZE;
            assert_eq!(USER_STACK_SIZE, 64 << 10);
            for page in (stack_bottom..USER_STACK_TOP).step_by(PAGE_SIZE as usize) {
                assert_eq!(flags(page), Some(user_rw), "stack page {page:#x}");
            }
            assert_eq!(flags(STACK_GUARD), None, "guard page");
            assert_eq!(STACK_GUARD + PAGE_SIZE, stack_bottom);
            assert_eq!(flags(USER_STACK_TOP), None, "above the stack");
        }
        assert_eq!(kinds, (true, true, true));
    });

    /// Takes every free frame, chaining them through their first quadword (no heap needed).
    /// Returns the head of the chain (`u64::MAX` for none).
    fn take_all_frames() -> u64 {
        let mut head = u64::MAX;
        while let Some(frame) = pmm::alloc_frame() {
            // SAFETY: the frame was just allocated (we own it) and the HHDM maps it.
            unsafe { ((boot::hhdm_offset() + frame.as_u64()) as *mut u64).write(head) };
            head = frame.as_u64();
        }
        head
    }

    /// Frees the first frame of the chain from [`take_all_frames`]; returns the new head.
    fn give_back(head: u64) -> u64 {
        assert_ne!(head, u64::MAX, "no frames left to give back");
        // SAFETY: `head` is a frame of the chain, which we own; the HHDM maps it.
        let next = unsafe { ((boot::hhdm_offset() + head) as *const u64).read() };
        pmm::free_frame(PhysAddr::new(head));
        next
    }

    ktest!(out_of_memory_is_reported, {
        let mut head = take_all_frames();
        assert_eq!(pmm::free_frames(), 0);
        // Not even a PML4.
        assert_eq!(
            spawn_with_log(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero").err(),
            Some(SpawnError::OutOfMemory)
        );
        // Each frame more gets the load further; every failed attempt must give back all it
        // took, until there are enough.
        let mut given = 0;
        loop {
            head = give_back(head);
            given += 1;
            match load(&Job::root(), TEST_EXIT_ZERO_ELF) {
                Err(LoadError::OutOfMemory) => assert_eq!(pmm::free_frames(), given),
                Ok(loaded) => {
                    drop(loaded);
                    assert_eq!(pmm::free_frames(), given);
                    break;
                }
                Err(e) => panic!("unexpected {e:?}"),
            }
        }
        // At least the PML4, the 16 stack pages and the two segment pages.
        assert!(given > 19, "loaded with only {given} frames");
        while head != u64::MAX {
            head = give_back(head);
        }
    });

    /// The bytes of the page at `va` in `space` (mapped), through the HHDM.
    fn page_bytes(space: &AddressSpace, va: u64) -> &[u8] {
        let (frame, _) = space.translate(VirtAddr::new(va)).expect("mapped");
        // SAFETY: the frame is mapped in `space`, which never runs, so nothing writes it while
        // `space` (and so this borrow) lives; the HHDM maps it.
        unsafe {
            core::slice::from_raw_parts(
                (boot::hhdm_offset() + frame.as_u64()) as *const u8,
                PAGE_SIZE as usize,
            )
        }
    }

    ktest!(loads_from_a_memory_object_larger_than_the_jobs_heap, {
        // Task 3b: the job may hold the least kernel heap a job can have (64 KiB), and the
        // object holding the image is 1 MiB: nothing copies it whole into the heap. Every
        // page comes out as a load from the same bytes in kernel memory makes it.
        const IMAGE_OBJECT: u64 = 1 << 20;
        let holder = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let vmo = MemoryObject::create(&holder, IMAGE_OBJECT).expect("room for the object");
        vmo.write(0, TEST_EXIT_ZERO_ELF).expect("in range");
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: sumi_abi::JOB_KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("a job");
        assert!(IMAGE_OBJECT >= 4 * job.limits().kernel_bytes);
        let (space, entry) = load(&job, &*vmo).expect("it loads");
        let (from_slice, slice_entry) = load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads");
        assert_eq!(entry, slice_entry);
        let image = sumi_elf::parse(TEST_EXIT_ZERO_ELF).expect("parses");
        for seg in &image.segments {
            let end = seg.vaddr + seg.memsz;
            for page in (seg.vaddr & !(PAGE_SIZE - 1)..end).step_by(PAGE_SIZE as usize) {
                assert!(
                    page_bytes(&space, page) == page_bytes(&from_slice, page),
                    "page {page:#x} differs"
                );
            }
        }
        drop((space, from_slice));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// An image in kernel memory whose reads fail from the `fail_at`-th on.
    struct Failing<'a> {
        bytes: &'a [u8],
        reads: core::cell::Cell<usize>,
        fail_at: usize,
    }

    impl ElfSource for Failing<'_> {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }

        fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
            let n = self.reads.get();
            self.reads.set(n + 1);
            if n >= self.fail_at {
                return Err(LoadError::Unreadable);
            }
            self.bytes.read(offset, dst)
        }
    }

    ktest!(failed_read_leaves_nothing, {
        // Warm up (see `user_process_frees_its_memory`).
        drop(load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads"));
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let frames = pmm::free_frames();
        // A read failing at each step of the load in turn (the ELF header, the headers, each
        // page's bytes): an error, and nothing left allocated or charged.
        let mut fail_at = 0;
        loop {
            let source = Failing {
                bytes: TEST_EXIT_ZERO_ELF,
                reads: core::cell::Cell::new(0),
                fail_at,
            };
            match load(&job, &source) {
                Err(e) => assert_eq!(e, LoadError::Unreadable, "failing at read {fail_at}"),
                Ok(loaded) => {
                    drop(loaded);
                    break;
                }
            }
            assert_eq!(
                job.usage(),
                JobLimits::default(),
                "failing at read {fail_at}"
            );
            assert_eq!(pmm::free_frames(), frames, "failing at read {fail_at}");
            fail_at += 1;
            assert!(fail_at < 1000, "the load never ends");
        }
        // The ELF header, the headers, and one read per page holding file bytes.
        let pages: u64 = sumi_elf::parse(TEST_EXIT_ZERO_ELF)
            .expect("parses")
            .segments
            .iter()
            .filter(|s| s.filesz > 0)
            .map(|s| (s.vaddr + s.filesz - 1) / PAGE_SIZE - s.vaddr / PAGE_SIZE + 1)
            .sum();
        assert!(pages > 0);
        assert_eq!(fail_at as u64, 2 + pages, "reads a load takes");
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(slices_refuse_reads_outside_them, {
        let bytes: &[u8] = &[1, 2, 3, 4];
        let mut two = [0u8; 2];
        assert_eq!(bytes.read(2, &mut two), Ok(()));
        assert_eq!(two, [3, 4]);
        assert_eq!(bytes.read(3, &mut two), Err(LoadError::Unreadable));
        assert_eq!(bytes.read(u64::MAX, &mut two), Err(LoadError::Unreadable));
        assert_eq!(bytes.read(4, &mut []), Ok(()));
        assert_eq!(ElfSource::len(bytes), 4);
    });

    ktest!(rejects_invalid_images, {
        let before = pmm::free_frames();
        assert_eq!(
            spawn_with_log(&Job::root(), b"\x7fELF", "bad").err(),
            Some(SpawnError::Elf(ElfError::TooShort))
        );
        assert_eq!(
            spawn_with_log(&Job::root(), &[0u8; 64], "bad").err(),
            Some(SpawnError::Elf(ElfError::BadMagic))
        );
        assert_eq!(pmm::free_frames(), before);
    });
}
