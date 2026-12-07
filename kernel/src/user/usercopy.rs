//! Checked copies between user and kernel memory: the only kernel code that touches user pages.
//!
//! A user range is accepted only if it lies entirely below `USER_TOP` (without overflowing) and
//! every page in it is mapped present and user-accessible (and, to be written, writable) in the
//! current process's address space. The copy then runs between `stac` and `clac`, the only
//! window in which SMAP lets the kernel touch user pages. Copying zero bytes always succeeds and
//! touches no page, whatever the address.
//!
//! The check and the copy cannot race with an unmap: only a process's own threads change its
//! address space (`vmo_unmap`), and until `thread_create` exists a process has one thread,
//! the one busy with the copy. Other processes, on other cores, only read the address space
//! (`process_read_memory`, through its lock), and the thread itself may move between cores:
//! it may be preempted between the check and the copy and resumed on another core, but the
//! scheduler activates the process's address space before resuming it there. The
//! address-space lock is held for the check only, not for the copy, and is never taken with
//! interrupts off, so never under an `IrqSpinLock` (see the `space` field of `Process`): call
//! these functions with no such lock held. Once a process has several threads, an unmap on
//! another core can race with a copy, so that needs a fault-tolerant copy (the next step of
//! phase 5) instead of this check.
//!
//! Another process's memory is read differently ([`read_translated`]): through that address
//! space's page tables and the HHDM, under its lock, never through the active address space.

use core::arch::asm;

use sumi_abi::Error;
use sumi_elf::USER_TOP;
use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use crate::arch::x86_64::smap_enabled;
use crate::boot;
use crate::mm::vmm::AddressSpace;
use crate::sched;

const PAGE_SIZE: u64 = 4096;

/// Copies `dst.len()` bytes from user address `src` of the running thread's process into
/// `dst`. Fails with `Error::Fault` if the range is not readable user memory or the running
/// thread is a kernel thread.
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), Error> {
    if dst.is_empty() {
        return Ok(());
    }
    let process = sched::current_process().ok_or(Error::Fault)?;
    ready_to_read(&process.space(), src, dst.len() as u64)?;
    // SAFETY: just checked in the running process's active address space, which only this
    // thread changes (see the module docs).
    unsafe { read_user(dst, src) };
    Ok(())
}

/// Copies `src` to user address `dst` of the running thread's process. Fails with
/// `Error::Fault` if the range is not writable user memory or the running thread is a kernel
/// thread.
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), Error> {
    if src.is_empty() {
        return Ok(());
    }
    let process = sched::current_process().ok_or(Error::Fault)?;
    ready_to_write(&process.space(), dst, src.len() as u64)?;
    // SAFETY: just checked in the running process's active address space, which only this
    // thread changes (see the module docs).
    unsafe { write_user(dst, src) };
    Ok(())
}

/// Checks that `src..src + len` is readable user memory of `space`, the active address space.
fn ready_to_read(space: &AddressSpace, src: u64, len: u64) -> Result<(), Error> {
    check_user_readable(space, src, len)?;
    assert!(space.is_active(), "usercopy: address space is not active");
    Ok(())
}

/// Checks that `dst..dst + len` is writable user memory of `space`, the active address space.
fn ready_to_write(space: &AddressSpace, dst: u64, len: u64) -> Result<(), Error> {
    check_user_writable(space, dst, len)?;
    assert!(space.is_active(), "usercopy: address space is not active");
    Ok(())
}

/// [`copy_to_user`] into `space`, which must be the active address space, of at least one byte
/// (the caller handles empty copies).
#[cfg(feature = "ktest")]
fn copy_to(space: &AddressSpace, dst: u64, src: &[u8]) -> Result<(), Error> {
    debug_assert!(!src.is_empty(), "usercopy: empty copies return early");
    ready_to_write(space, dst, src.len() as u64)?;
    // SAFETY: just checked; nothing changes `space` meanwhile (tests run it on this thread).
    unsafe { write_user(dst, src) };
    Ok(())
}

/// Copies `src` to user address `dst`.
///
/// # Safety
/// `dst..dst + src.len()` has passed [`ready_to_write`] in the active address space, and
/// nothing unmapped any of it since.
unsafe fn write_user(dst: u64, src: &[u8]) {
    let smap = smap_enabled();
    // SAFETY: every page of `dst..dst + len` is mapped present, user-accessible and writable in
    // the active address space (the caller's contract), so the writes are valid; `src` is
    // kernel memory, so the ranges do not overlap. `stac`/`clac` as in `read_user`.
    unsafe {
        if smap {
            asm!("stac", options(nostack));
        }
        core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len());
        if smap {
            asm!("clac", options(nostack));
        }
    }
}

/// [`copy_from_user`] from `space`, which must be the active address space, of at least one
/// byte (the caller handles empty copies).
#[cfg(feature = "ktest")]
fn copy_from(space: &AddressSpace, dst: &mut [u8], src: u64) -> Result<(), Error> {
    debug_assert!(!dst.is_empty(), "usercopy: empty copies return early");
    ready_to_read(space, src, dst.len() as u64)?;
    // SAFETY: just checked; nothing changes `space` meanwhile (tests run it on this thread).
    unsafe { read_user(dst, src) };
    Ok(())
}

/// Copies from user address `src` into `dst`.
///
/// # Safety
/// `src..src + dst.len()` has passed [`ready_to_read`] in the active address space, and
/// nothing unmapped any of it since.
unsafe fn read_user(dst: &mut [u8], src: u64) {
    let smap = smap_enabled();
    // SAFETY: every page of `src..src + len` is mapped present and user-accessible in the
    // active address space (the caller's contract), so the reads are valid; `dst` is kernel
    // memory, so the ranges do not overlap.
    // `stac`/`clac` only toggle RFLAGS.AC and are used only when SMAP (and so the instructions)
    // exist. Neither asm block is `nomem`, so the compiler cannot move the copy out of the
    // window.
    unsafe {
        if smap {
            asm!("stac", options(nostack));
        }
        core::ptr::copy_nonoverlapping(src as *const u8, dst.as_mut_ptr(), dst.len());
        if smap {
            asm!("clac", options(nostack));
        }
    }
}

/// Checks that `src..src + len` lies in user space: it does not wrap around and ends at or
/// below `USER_TOP`. An empty range always passes. Says nothing about what is mapped there.
pub fn check_user_bounds(src: u64, len: u64) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    match src.checked_add(len) {
        Some(end) if end <= USER_TOP => Ok(()),
        _ => Err(Error::Fault),
    }
}

/// Checks that `src..src + len` lies below `USER_TOP` and that each of its pages is mapped
/// present and user-accessible in `space`: `Fault` unless [`copy_from_user`] from it would
/// succeed. Lets a caller check a range before it commits to anything (see the module docs).
/// An empty range always passes.
pub fn check_user_readable(space: &AddressSpace, src: u64, len: u64) -> Result<(), Error> {
    check_pages(space, src, len, PageTableFlags::empty())
}

/// Like the check before a read, plus every page writable: `Fault` unless [`copy_to_user`]
/// into `dst..dst + len` of `space` would succeed. Lets a caller check a range before it
/// commits to anything (only the caller's own thread unmaps its pages; see the module docs).
/// Takes no lock and reads only page tables.
pub fn check_user_writable(space: &AddressSpace, dst: u64, len: u64) -> Result<(), Error> {
    check_pages(space, dst, len, PageTableFlags::WRITABLE)
}

/// Copies `dst.len()` bytes of user memory of `space` from `src` into `dst`, through the page
/// tables of `space` (which need not be active) and the HHDM. `Fault` unless every page of the
/// range is mapped present and user-accessible in `space`; nothing is copied then.
///
/// The caller holds the lock of `space` (it has `&AddressSpace` from it), so no page of the
/// range is unmapped, nor its frame freed, during the copy. The process may still write those
/// bytes meanwhile (it may run when this thread is preempted); the copy then sees a mix of old
/// and new bytes.
pub fn read_translated(space: &AddressSpace, src: u64, dst: &mut [u8]) -> Result<(), Error> {
    check_user_readable(space, src, dst.len() as u64)?;
    let mut done = 0;
    while done < dst.len() {
        let at = src + done as u64;
        let n = (dst.len() - done).min((PAGE_SIZE - at % PAGE_SIZE) as usize);
        // `at < USER_TOP` (checked above), so it is canonical.
        let (phys, _) = space.translate(VirtAddr::new(at)).ok_or(Error::Fault)?;
        let from = (boot::hhdm_offset() + phys.as_u64()) as *const u8;
        // SAFETY: `phys..phys + n` lies in one frame mapped as user memory of `space`, which
        // stays mapped while the caller holds its lock; the HHDM maps all of RAM, so `from` is
        // valid for `n` bytes. The process's bytes are plain memory no Rust reference covers,
        // so a concurrent write by it races only on their values; `dst` is kernel memory, so
        // the ranges do not overlap.
        unsafe { core::ptr::copy_nonoverlapping(from, dst[done..].as_mut_ptr(), n) };
        done += n;
    }
    Ok(())
}

/// Checks that `start..start + len` lies below `USER_TOP` and that each of its pages is mapped
/// present, user-accessible and with `extra`, in `space`. An empty range always passes.
fn check_pages(
    space: &AddressSpace,
    start: u64,
    len: u64,
    extra: PageTableFlags,
) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    check_user_bounds(start, len)?;
    let end = start + len;
    let required = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | extra;
    let mut page = start & !(PAGE_SIZE - 1);
    while page < end {
        // `page < USER_TOP`, so it is canonical.
        match space.translate(VirtAddr::new(page)) {
            Some((_, flags)) if flags.contains(required) => page += PAGE_SIZE,
            _ => return Err(Error::Fault),
        }
    }
    Ok(())
}

#[cfg(feature = "ktest")]
mod tests {
    use x86_64::instructions::interrupts;

    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::mm::vmm;
    use crate::object::job::Job;

    const USER_RO: PageTableFlags = PageTableFlags::PRESENT
        .union(PageTableFlags::USER_ACCESSIBLE)
        .union(PageTableFlags::NO_EXECUTE);

    /// A user address space with user pages at 0x400000 and 0x401000 (filled with 0x11 and
    /// 0x22), a kernel-only page at 0x403000 and nothing at 0x402000.
    fn test_space() -> AddressSpace {
        let mut space = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let pages = [(0x40_0000, 0x11, USER_RO), (0x40_1000, 0x22, USER_RO)];
        let kernel_only = (0x40_3000, 0x33, PageTableFlags::PRESENT);
        for (va, fill, flags) in pages.into_iter().chain([kernel_only]) {
            let frame = space.map_new(VirtAddr::new(va), flags).expect("map");
            let p = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
            // SAFETY: the frame was just mapped into an inactive address space; the HHDM
            // maps it.
            unsafe { core::ptr::write_bytes(p, fill, PAGE_SIZE as usize) };
        }
        space
    }

    ktest!(usercopy_rejects_bad_ranges, {
        let space = test_space();
        let ok = |src: u64, len: u64| check_user_readable(&space, src, len);
        assert_eq!(ok(0x40_0000, 0x2000), Ok(()));
        assert_eq!(ok(0x40_0ff0, 0x20), Ok(()), "two mapped pages");
        assert_eq!(
            ok(0x40_1ff0, 0x20),
            Err(Error::Fault),
            "runs into an unmapped page"
        );
        assert_eq!(ok(0x40_2000, 1), Err(Error::Fault), "unmapped");
        assert_eq!(ok(0x40_3000, 1), Err(Error::Fault), "not user accessible");
        assert_eq!(ok(USER_TOP - 1, 2), Err(Error::Fault), "crosses USER_TOP");
        assert_eq!(
            ok(0xffff_8000_0000_0000, 8),
            Err(Error::Fault),
            "kernel address"
        );
        assert_eq!(ok(u64::MAX - 3, 8), Err(Error::Fault), "wraps around");
        let mut buf = [0u8; 4];
        assert_eq!(copy_from(&space, &mut buf, 0x40_2000), Err(Error::Fault));
        // A kernel thread has no user memory at all.
        assert_eq!(copy_from_user(&mut buf, 0x40_0000), Err(Error::Fault));
        assert_eq!(copy_to_user(0x40_0000, &buf), Err(Error::Fault));
    });

    ktest!(usercopy_writes_only_writable_pages, {
        let mut space = test_space();
        let rw = USER_RO | PageTableFlags::WRITABLE;
        space.map_new(VirtAddr::new(0x40_4000), rw).expect("map");
        space.map_new(VirtAddr::new(0x40_5000), rw).expect("map");
        let ok = |dst: u64, len: u64| check_user_writable(&space, dst, len);
        assert_eq!(ok(0x40_4000, 0x2000), Ok(()));
        assert_eq!(ok(0x40_0000, 1), Err(Error::Fault), "read-only");
        assert_eq!(
            ok(0x40_3fff, 2),
            Err(Error::Fault),
            "starts on a kernel page"
        );
        assert_eq!(ok(0x40_5fff, 2), Err(Error::Fault), "runs past the mapping");
        assert_eq!(ok(0x40_3000, 0), Ok(()), "empty");
        assert_eq!(ok(USER_TOP - 1, 2), Err(Error::Fault), "crosses USER_TOP");
        // Copies there land, across the page boundary.
        interrupts::disable();
        space.activate();
        let res = copy_to(&space, 0x40_4ffc, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut back = [0u8; 8];
        let read = copy_from(&space, &mut back, 0x40_4ffc);
        let denied = copy_to(&space, 0x40_0000, &[9]);
        // SAFETY: interrupts are off; the test space was loaded by `activate` (it never joined
        // its set of active cores), so there is nothing to leave: back to the kernel's.
        unsafe { vmm::switch_to(None, None) };
        interrupts::enable();
        assert_eq!((res, read, denied), (Ok(()), Ok(()), Err(Error::Fault)));
        assert_eq!(back, [1, 2, 3, 4, 5, 6, 7, 8]);
    });

    ktest!(usercopy_of_nothing_touches_no_page, {
        let space = test_space();
        // The space is not even active: an empty range must not look at any address.
        for src in [
            0x40_2000,
            0x40_2ffc,
            0x40_3000,
            USER_TOP,
            0xffff_8000_0000_0000,
            u64::MAX,
        ] {
            assert_eq!(check_user_readable(&space, src, 0), Ok(()), "src {src:#x}");
            assert_eq!(check_user_bounds(src, 0), Ok(()), "src {src:#x}");
            // Not even from a kernel thread, which has no user memory at all.
            assert_eq!(copy_from_user(&mut [], src), Ok(()), "src {src:#x}");
            assert_eq!(copy_to_user(src, &[]), Ok(()), "src {src:#x}");
            assert_eq!(check_user_writable(&space, src, 0), Ok(()), "src {src:#x}");
        }
    });

    ktest!(user_bounds, {
        assert_eq!(check_user_bounds(0x40_0000, 0x1000), Ok(()));
        assert_eq!(
            check_user_bounds(USER_TOP - 1, 1),
            Ok(()),
            "ends at USER_TOP"
        );
        assert_eq!(check_user_bounds(USER_TOP - 1, 2), Err(Error::Fault));
        assert_eq!(check_user_bounds(USER_TOP, 1), Err(Error::Fault));
        assert_eq!(check_user_bounds(u64::MAX - 8, 16), Err(Error::Fault));
    });

    ktest!(usercopy_copies_across_pages, {
        let space = test_space();
        let mut buf = [0u8; 8];
        // Not preemptible while the user address space is active (see the SMAP test).
        interrupts::disable();
        space.activate();
        let res = copy_from(&space, &mut buf, 0x40_0ffc);
        // SAFETY: interrupts are off; the test space was loaded by `activate` (it never joined
        // its set of active cores), so there is nothing to leave: back to the kernel's.
        unsafe { vmm::switch_to(None, None) };
        interrupts::enable();
        assert_eq!(res, Ok(()));
        assert_eq!(buf, [0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x22, 0x22]);
    });

    ktest!(dropping_user_space_frees_its_frames, {
        let before = pmm::free_frames();
        let space = test_space();
        assert!(pmm::free_frames() < before);
        drop(space);
        assert_eq!(pmm::free_frames(), before);
    });

    ktest!(should_panic(expected = "error code 0x1, cr2 0x400000") smap_blocks_kernel_access_to_user_memory, {
        let mut space = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let va = VirtAddr::new(0x40_0000);
        space.map_new(va, USER_RO).expect("map");
        // No preemption: a switch back to this (kernel) thread would reactivate the kernel
        // address space, and the read would then fault as not-present instead.
        interrupts::disable();
        space.activate();
        // With SMAP this supervisor read of a present user page faults: error code 0x1
        // (present, read, supervisor).
        // SAFETY: `va` is mapped to a frame we own in the active address space.
        unsafe { core::ptr::read_volatile(va.as_ptr::<u64>()) };
        // Without SMAP the read succeeds; restore the kernel address space and return, so the
        // test fails as "did not panic".
        vmm::kernel().lock().activate();
        interrupts::enable();
    });
}
