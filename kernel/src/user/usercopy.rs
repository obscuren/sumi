//! Checked copies from user memory: the only kernel code that touches user pages.
//!
//! A user range is accepted only if it lies entirely below `USER_TOP` (without overflowing) and
//! every page in it is mapped present and user-accessible in the current process's address
//! space. The copy then runs between `stac` and `clac`, the only window in which SMAP lets the
//! kernel read user pages. Copying zero bytes always succeeds and touches no page, whatever the
//! address.
//!
//! The check and the copy cannot race with an unmap: nothing unmaps user pages yet. A system
//! call may be preempted between them, but its process has only this one thread, and the
//! scheduler reactivates the process's address space before resuming it. (Unmapping, and SMP
//! in phase 5, will need a fault-tolerant copy instead.)

use core::arch::asm;

use sumi_abi::Error;
use sumi_elf::USER_TOP;
use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use crate::arch::x86_64::smap_enabled;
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
    copy_from(&process.space, dst, src)
}

/// [`copy_from_user`] from `space`, which must be the active address space, of at least one
/// byte (the caller handles empty copies).
fn copy_from(space: &AddressSpace, dst: &mut [u8], src: u64) -> Result<(), Error> {
    debug_assert!(!dst.is_empty(), "usercopy: empty copies return early");
    check_user_range(space, src, dst.len() as u64)?;
    assert!(space.is_active(), "usercopy: address space is not active");
    let smap = smap_enabled();
    // SAFETY: every page of `src..src + len` is mapped present and user-accessible in the
    // active address space (checked above, and nothing can unmap it meanwhile — see the module
    // docs), so the reads are valid; `dst` is kernel memory, so the ranges do not overlap.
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
    Ok(())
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
/// present and user-accessible in `space`. An empty range always passes.
fn check_user_range(space: &AddressSpace, src: u64, len: u64) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    check_user_bounds(src, len)?;
    let end = src + len;
    let required = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    let mut page = src & !(PAGE_SIZE - 1);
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

    const USER_RO: PageTableFlags = PageTableFlags::PRESENT
        .union(PageTableFlags::USER_ACCESSIBLE)
        .union(PageTableFlags::NO_EXECUTE);

    /// A user address space with user pages at 0x400000 and 0x401000 (filled with 0x11 and
    /// 0x22), a kernel-only page at 0x403000 and nothing at 0x402000.
    fn test_space() -> AddressSpace {
        let mut space = AddressSpace::new_user().expect("a PML4 frame");
        let pages = [(0x40_0000, 0x11, USER_RO), (0x40_1000, 0x22, USER_RO)];
        let kernel_only = (0x40_3000, 0x33, PageTableFlags::PRESENT);
        for (va, fill, flags) in pages.into_iter().chain([kernel_only]) {
            let frame = pmm::alloc_frame().expect("a frame");
            let p = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
            // SAFETY: the frame was just allocated; the HHDM maps it.
            unsafe { core::ptr::write_bytes(p, fill, PAGE_SIZE as usize) };
            space.map(VirtAddr::new(va), frame, flags).expect("map");
        }
        space
    }

    ktest!(usercopy_rejects_bad_ranges, {
        let space = test_space();
        let ok = |src: u64, len: u64| check_user_range(&space, src, len);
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
            assert_eq!(check_user_range(&space, src, 0), Ok(()), "src {src:#x}");
            assert_eq!(check_user_bounds(src, 0), Ok(()), "src {src:#x}");
            // Not even from a kernel thread, which has no user memory at all.
            assert_eq!(copy_from_user(&mut [], src), Ok(()), "src {src:#x}");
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
        vmm::switch_to(None);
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
        let mut space = AddressSpace::new_user().expect("a PML4 frame");
        let frame = pmm::alloc_frame().expect("a frame");
        let va = VirtAddr::new(0x40_0000);
        space.map(va, frame, USER_RO).expect("map");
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
