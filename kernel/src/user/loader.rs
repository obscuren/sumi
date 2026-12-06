//! Loads an ELF executable into a fresh user address space and starts it.
//!
//! Every segment page gets a freshly allocated, zeroed frame into which the file bytes are
//! copied (so neither alignment of the file offsets nor `memsz > filesz` needs special casing),
//! mapped user-accessible, writable only if the segment is, and no-execute unless it is
//! executable. The stack is [`USER_STACK_SIZE`] bytes ending at [`USER_STACK_TOP`], with an
//! unmapped guard page below; segments must end below that guard page.

use alloc::sync::Arc;

use sumi_elf::{ElfError, Segment};
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

use super::Process;
use super::identity::Identity;
use crate::boot;
use crate::mm::vmm::{AddressSpace, MapError};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::job::Job;
use crate::sched::{self, ThreadId};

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
}

/// Loads `elf` into a new process called `name` in `job` and starts its first thread, which
/// enters ring 3 at the ELF entry point. Returns the thread's id (to `sched::join`).
///
/// Everything the process uses is charged to `job` (and its ancestors) before it is allocated:
/// the process itself, its page tables and pages, its handle table and its thread's kernel
/// stack. If memory or the job's room runs out, the result is `OutOfMemory`, and nothing is
/// left allocated or charged.
///
/// The process acts as `identity`, and starts with the `initial` handles, in order: the first
/// is `Handle(1)`, the second `Handle(2)`, and so on.
pub fn spawn_user(
    job: &Arc<Job>,
    elf: &[u8],
    name: &'static str,
    identity: Identity,
    initial: &[(Object, u32)],
) -> Result<ThreadId, LoadError> {
    let (space, entry) = load(job, elf)?;
    let handles = HandleTable::with_initial(job, initial).map_err(|_| LoadError::OutOfMemory)?;
    let process =
        Process::new(job, name, identity, space, handles).map_err(|_| LoadError::OutOfMemory)?;
    sched::spawn_user(process, entry, USER_STACK_TOP).ok_or(LoadError::OutOfMemory)
}

/// Builds the address space for `elf` (segments and stack), charged to `job`, without
/// starting anything. Returns it with the entry point. On error nothing is left allocated or
/// charged.
fn load(job: &Arc<Job>, elf: &[u8]) -> Result<(AddressSpace, u64), LoadError> {
    let image = sumi_elf::parse(elf).map_err(LoadError::Elf)?;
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

/// Maps every page `seg` touches, copying in its file bytes.
fn load_segment(space: &mut AddressSpace, elf: &[u8], seg: &Segment) -> Result<(), LoadError> {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if seg.writable {
        flags |= PageTableFlags::WRITABLE;
    }
    if !seg.executable {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    // `parse` checked file_offset + filesz <= elf.len().
    let file = &elf[seg.file_offset as usize..][..seg.filesz as usize];
    let file_end = seg.vaddr + seg.filesz;
    let start = seg.vaddr & !(PAGE_SIZE - 1);
    let end = (seg.vaddr + seg.memsz).next_multiple_of(PAGE_SIZE);
    for page in (start..end).step_by(PAGE_SIZE as usize) {
        let frame = map_new(space, page, flags)?;
        // The part of the file-backed range [vaddr, file_end) that lies in this page.
        let (lo, hi) = (page.max(seg.vaddr), (page + PAGE_SIZE).min(file_end));
        if lo < hi {
            let src = &file[(lo - seg.vaddr) as usize..(hi - seg.vaddr) as usize];
            let dst = (boot::hhdm_offset() + frame.as_u64() + (lo - page)) as *mut u8;
            // SAFETY: the frame was just mapped into `space`, which is not active anywhere (the
            // process has not started), so nothing else accesses it; the HHDM maps it.
            // `lo - page + src.len() <= PAGE_SIZE`, and `src` is kernel memory distinct from
            // the frame.
            unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()) };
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
    use crate::klog;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::debug_log_initial;
    use crate::sched::{self, ExitStatus};
    use crate::user::{INIT_ELF, TEST_BAD_PTR_ELF};

    ktest!(init_runs_and_exits, {
        let mut code = None;
        let log = klog::capture(|| {
            let id = spawn_user(
                &Job::root(),
                INIT_ELF,
                "init",
                Identity::ROOT,
                &debug_log_initial(),
            )
            .expect("init loads");
            code = Some(sched::join(id));
        });
        assert_eq!(code, Some(ExitStatus::Exited(0)));
        assert!(
            log.contains("init hello from userspace\n"),
            "captured log:\n{log}"
        );
    });

    ktest!(user_process_frees_its_memory, {
        // Warm up: the first run may allocate page tables for kernel windows (kernel stacks)
        // that stay.
        assert_eq!(
            sched::join(
                spawn_user(
                    &Job::root(),
                    INIT_ELF,
                    "init",
                    Identity::ROOT,
                    &debug_log_initial()
                )
                .expect("loads")
            ),
            ExitStatus::Exited(0)
        );
        let before = pmm::free_frames();
        assert_eq!(
            sched::join(
                spawn_user(
                    &Job::root(),
                    INIT_ELF,
                    "init",
                    Identity::ROOT,
                    &debug_log_initial()
                )
                .expect("loads")
            ),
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
        for elf in [INIT_ELF, TEST_BAD_PTR_ELF] {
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
            spawn_user(
                &Job::root(),
                INIT_ELF,
                "init",
                Identity::ROOT,
                &debug_log_initial()
            )
            .err(),
            Some(LoadError::OutOfMemory)
        );
        // Each frame more gets the load further; every failed attempt must give back all it
        // took, until there are enough.
        let mut given = 0;
        loop {
            head = give_back(head);
            given += 1;
            match load(&Job::root(), INIT_ELF) {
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

    ktest!(rejects_invalid_images, {
        let before = pmm::free_frames();
        assert_eq!(
            spawn_user(
                &Job::root(),
                b"\x7fELF",
                "bad",
                Identity::ROOT,
                &debug_log_initial()
            )
            .err(),
            Some(LoadError::Elf(ElfError::TooShort))
        );
        assert_eq!(
            spawn_user(
                &Job::root(),
                &[0u8; 64],
                "bad",
                Identity::ROOT,
                &debug_log_initial()
            )
            .err(),
            Some(LoadError::Elf(ElfError::BadMagic))
        );
        assert_eq!(pmm::free_frames(), before);
    });
}
