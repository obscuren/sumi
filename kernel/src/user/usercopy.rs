//! Copies between user and kernel memory for system calls, and the early checks of user
//! ranges.
//!
//! [`copy_from_user`] and [`copy_to_user`] copy through the running thread's own address space,
//! which is the active one whenever it runs (the scheduler switches to it before the thread
//! runs, on whichever core). They check only that the range lies below `USER_TOP` and leave the
//! rest to the hardware: the copy itself (`uaccess`) is fault-tolerant, so a page that is not
//! mapped, not user-accessible or (to be written) not writable makes it return `Fault`, part
//! of it possibly done. That holds even if another thread of the process unmaps the page during
//! the copy, on another core: the copy then completes into the old frame (frames are freed only
//! after the unmap's TLB shootdown) or faults. So they take no lock and allocate nothing, and
//! may run with interrupts off and under spinning locks, which the commit point of
//! `channel_read` and `spawn` needs (spec §8.7). Copying zero bytes always succeeds and touches
//! no page, whatever the address.
//!
//! **The commit-point rule.** A system call that changes state and then reports to user
//! memory copies everything large *before* its commit point, while nothing has changed yet.
//! After the commit it writes only small results, under the lock that made the commit; if that
//! write faults, it undoes the commit under the same lock and returns `Fault`. `channel_read`
//! and `spawn` follow it; other calls whose only change is the report itself (writing a status,
//! a wait result) just return `Fault`.
//!
//! [`check_user_readable`] and [`check_user_writable`] walk the page tables of an address space
//! (under its lock, never with interrupts off) so a system call can report `Fault` before it
//! does anything at all. Correctness never depends on them: another thread may unmap the range
//! right after the check, and the copy is what copes with that.
//!
//! Another process's memory is read differently ([`read_translated`], for
//! `process_read_memory`): through that address space's page tables and the HHDM, under its
//! lock, never through the active address space. So it refuses device memory, which the HHDM
//! need not map.

use sumi_abi::Error;
use sumi_elf::USER_TOP;
use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use crate::arch::x86_64::uaccess;
use crate::boot;
use crate::mm::vmm::{AddressSpace, CacheType};
use crate::sched;

const PAGE_SIZE: u64 = 4096;

/// Copies `dst.len()` bytes from user address `src` of the running thread's process into
/// `dst`. `Fault` if the range does not lie in user space, a page of it is not readable user
/// memory (part of `dst` may have been written then), or the running thread is a kernel
/// thread. Takes no lock: fine with interrupts off.
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), Error> {
    if dst.is_empty() {
        return Ok(());
    }
    if !own_space_active() {
        return Err(Error::Fault);
    }
    // SAFETY: `dst` is a kernel buffer, valid for writes of its length.
    unsafe { uaccess::copy_in(dst.as_mut_ptr(), src, dst.len()) }?;
    Ok(())
}

/// Copies `src` to user address `dst` of the running thread's process. `Fault` if the range
/// does not lie in user space, a page of it is not writable user memory (part of it may have
/// been written then), or the running thread is a kernel thread. Takes no lock: fine with
/// interrupts off and under spinning locks.
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), Error> {
    if src.is_empty() {
        return Ok(());
    }
    if !own_space_active() {
        return Err(Error::Fault);
    }
    // SAFETY: `src` is a kernel buffer, valid for reads of its length.
    unsafe { uaccess::copy_out(dst, src.as_ptr(), src.len()) }?;
    Ok(())
}

/// Reads the 32-bit word at user address `addr` of the running thread's process with one
/// load. `Fault` if `addr` is not 4-byte aligned, does not lie in user space or is not
/// readable user memory, or the running thread is a kernel thread. Takes no lock, maps
/// nothing and never sleeps (a fault on the load resumes at its fixup): fine with interrupts
/// off and under spinning locks, where the futex calls read their word.
pub fn read_u32(addr: u64) -> Result<u32, Error> {
    if !own_space_active() {
        return Err(Error::Fault);
    }
    Ok(uaccess::read_u32(addr)?)
}

/// Whether the running thread is a user thread, whose copies go through the active address
/// space: asserted to be its own process's (the scheduler activates it before the thread runs,
/// on whichever core; a copy through another would read or write the wrong process). `false`
/// for a kernel thread. Takes no lock: fine with interrupts off and under spinning locks.
fn own_space_active() -> bool {
    let Some(root) = sched::current_root() else {
        return false;
    };
    // A switch between the two reads is harmless: whichever core the thread then runs on has
    // its address space active.
    assert!(
        root.is_active(),
        "usercopy: a user thread's copy with another address space active"
    );
    true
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
/// succeed if nothing changed meanwhile. Lets a caller report `Fault` before it does anything
/// (see the module docs). An empty range always passes.
pub fn check_user_readable(space: &AddressSpace, src: u64, len: u64) -> Result<(), Error> {
    #[cfg(feature = "ktest")]
    if PAGE_CHECKS_OFF.load(core::sync::atomic::Ordering::SeqCst) {
        return check_user_bounds(src, len);
    }
    check_pages(space, src, len, PageTableFlags::empty())
}

/// Like the check before a read, plus every page writable: `Fault` unless [`copy_to_user`]
/// into `dst..dst + len` of `space` would succeed if nothing changed meanwhile. Lets a caller
/// report `Fault` before it does anything (see the module docs). Takes no lock of its own
/// (the caller holds `space`'s) and reads only page tables.
pub fn check_user_writable(space: &AddressSpace, dst: u64, len: u64) -> Result<(), Error> {
    #[cfg(feature = "ktest")]
    if PAGE_CHECKS_OFF.load(core::sync::atomic::Ordering::SeqCst) {
        return check_user_bounds(dst, len);
    }
    check_pages(space, dst, len, PageTableFlags::WRITABLE)
}

/// Whether [`check_user_readable`] and [`check_user_writable`] check only the bounds (ktest
/// builds; see [`PageChecksOff`]).
#[cfg(feature = "ktest")]
static PAGE_CHECKS_OFF: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// While it lives, the early page checks ([`check_user_readable`], [`check_user_writable`])
/// check only that a range lies in user space (ktest builds): a system call then meets an
/// unmapped or read-only page only in its copy, as it would if another thread unmapped the
/// page after the check. Tests use it to show that the copies, not the checks, keep the
/// kernel correct. One at a time.
#[cfg(feature = "ktest")]
pub struct PageChecksOff(());

#[cfg(feature = "ktest")]
impl PageChecksOff {
    pub fn new() -> PageChecksOff {
        let was = PAGE_CHECKS_OFF.swap(true, core::sync::atomic::Ordering::SeqCst);
        assert!(!was, "usercopy: page checks already off");
        PageChecksOff(())
    }
}

#[cfg(feature = "ktest")]
impl Drop for PageChecksOff {
    fn drop(&mut self) {
        PAGE_CHECKS_OFF.store(false, core::sync::atomic::Ordering::SeqCst);
    }
}

/// Copies `dst.len()` bytes of user memory of `space` from `src` into `dst`, through the page
/// tables of `space` (which need not be active) and the HHDM. `Fault` unless every page of the
/// range is mapped present and user-accessible in `space`, and every one is mapped write-back:
/// none is device memory (a physical memory object's page, mapped uncached: the HHDM may not
/// map it, and reading a device register can change the device) or the framebuffer (a claimed
/// screen's, which the kernel never copies); nothing is copied then.
///
/// The caller holds the lock of `space` (it has `&AddressSpace` from it), so no page of the
/// range is unmapped, nor its frame freed, during the copy. The process may still write those
/// bytes meanwhile (it may run when this thread is preempted); the copy then sees a mix of old
/// and new bytes.
pub fn read_translated(space: &AddressSpace, src: u64, dst: &mut [u8]) -> Result<(), Error> {
    check_pages(space, src, dst.len() as u64, PageTableFlags::empty())?;
    if !pages_write_back(space, src, dst.len() as u64) {
        return Err(Error::Fault);
    }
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

/// Whether every page of `start..start + len` (below `USER_TOP`, every page mapped: see
/// [`check_pages`]) is mapped write-back in `space` (`vmm::CacheType`).
fn pages_write_back(space: &AddressSpace, start: u64, len: u64) -> bool {
    let end = start + len;
    let mut page = start & !(PAGE_SIZE - 1);
    while page < end {
        // `page < USER_TOP`, so it is canonical.
        if space.cache_type(VirtAddr::new(page)) != Some(CacheType::WRITE_BACK) {
            return false;
        }
        page += PAGE_SIZE;
    }
    true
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
        // A kernel thread has no user memory at all (the copies themselves are tested in
        // `uaccess`).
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
