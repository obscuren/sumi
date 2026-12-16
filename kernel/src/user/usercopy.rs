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
//! # Pages that are filled when touched
//!
//! A page of a fill-on-touch mapping (`object::memory`, invariant M8) is not there until it
//! is first touched, and a system call's copy is a touch like the program's own: the call
//! succeeds as if the page had been there, or fails with `NoMemory`, having changed nothing,
//! if the job has no room for the page. Filling takes the address-space lock (a sleeping
//! lock), so where it happens depends on where the copy runs:
//!
//! - **A copy with interrupts on and no sleeping lock held** (most of them) fills by itself:
//!   [`copy_from_user`] and [`copy_to_user`], when the copy faults, fill the pages of their
//!   range ([`fill_user`]'s work) and copy once more. A range that cannot be filled is
//!   `Fault`, as before; one the job has no room for is `NoMemory`.
//! - **A copy under a spinning lock, with interrupts off, or under a sleeping lock** (a
//!   stream's turn) cannot: its caller calls [`fill_user`] on the range *before* it takes
//!   the lock, and the copy then finds the pages there. If another thread unmaps them in
//!   between, or gives them back (`vm_give_back`), the copy faults and the call returns
//!   `Fault`, as it always did.
//!
//! A page given back by another thread while a call copies is the same case as a page
//! unmapped then, for every copy here: the copy completes into the old frame (a give-back
//! frees a frame only after its TLB shootdown, which a copy made with interrupts off holds up
//! until it is done) or faults, and a fault is the path above: fill and copy once more, or
//! `Fault`. No copy here reaches a frame any other way.
//!
//! Every fill for a system call is bounded: at most `vmm::FILL_PAGES_MAX` pages in one hold
//! of the address-space lock, with a check for a kill of the calling thread between holds.
//! The early checks never fill: to them a page of a fill-on-touch mapping that allows the
//! access passes, there or not. [`read_u32`] never fills either (its one caller, the futex
//! wait, fills first).
//!
//! In ktest builds a copy that faults where it may not fill notes its address, and the
//! system-call dispatcher then asks whether a fill-on-touch page was missing there
//! ([`settle_miss`]): a call site that forgot its [`fill_user`], unless a give-back took
//! pages out while the call ran. The test harness fails any test that leaves
//! [`locked_misses`] above zero.
//!
//! Another process's memory is read differently ([`read_translated`], for
//! `process_read_memory`): through that address space's page tables and the HHDM, under its
//! lock, never through the active address space. So it refuses device memory, which the HHDM
//! need not map.

use crate::arch::vm::{VirtAddr,PageTableFlags};
use sumi_abi::Error;
use sumi_elf::USER_TOP;

use crate::arch::uaccess;
use crate::boot;
use crate::mm::vmm::{AddressSpace, CacheType, FILL_PAGES_MAX, FillError};
use crate::object::wait;
use crate::sched;

const PAGE_SIZE: u64 = 4096;

/// Copies `dst.len()` bytes from user address `src` of the running thread's process into
/// `dst`. `Fault` if the range does not lie in user space, a page of it is not readable user
/// memory (part of `dst` may have been written then), or the running thread is a kernel
/// thread; `NoMemory` if a page of it is a fill-on-touch page the job has no room for.
///
/// The copy itself takes no lock: fine with interrupts off. If it faults where the thread
/// may take the address-space lock (interrupts on, no sleeping lock held), the pages of the
/// range are filled and the copy made once more (see the module docs); elsewhere a fault is
/// `Fault`, and the caller has filled the range before ([`fill_user`]).
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), Error> {
    if dst.is_empty() {
        return Ok(());
    }
    if !own_space_active() {
        return Err(Error::Fault);
    }
    // SAFETY: `dst` is a kernel buffer, valid for writes of its length.
    if unsafe { uaccess::copy_in(dst.as_mut_ptr(), src, dst.len()) }.is_ok() {
        return Ok(());
    }
    fill_after_fault(src, dst.len() as u64, false)?;
    // SAFETY: as above.
    unsafe { uaccess::copy_in(dst.as_mut_ptr(), src, dst.len()) }?;
    Ok(())
}

/// Copies `src` to user address `dst` of the running thread's process. `Fault` if the range
/// does not lie in user space, a page of it is not writable user memory (part of it may have
/// been written then), or the running thread is a kernel thread; `NoMemory` if a page of it
/// is a fill-on-touch page the job has no room for (nothing of that page on is written).
///
/// The copy itself takes no lock: fine with interrupts off and under spinning locks. If it
/// faults where the thread may take the address-space lock, the pages of the range are
/// filled and the copy made once more, as for [`copy_from_user`]; elsewhere a fault is
/// `Fault`, and the caller has filled the range before ([`fill_user`]).
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), Error> {
    if src.is_empty() {
        return Ok(());
    }
    if !own_space_active() {
        return Err(Error::Fault);
    }
    // SAFETY: `src` is a kernel buffer, valid for reads of its length.
    if unsafe { uaccess::copy_out(dst, src.as_ptr(), src.len()) }.is_ok() {
        return Ok(());
    }
    fill_after_fault(dst, src.len() as u64, true)?;
    // SAFETY: as above.
    unsafe { uaccess::copy_out(dst, src.as_ptr(), src.len()) }?;
    Ok(())
}

/// Reads the 32-bit word at user address `addr` of the running thread's process with one
/// load. `Fault` if `addr` is not 4-byte aligned, does not lie in user space or is not
/// readable user memory, or the running thread is a kernel thread. Takes no lock, maps
/// nothing and never sleeps (a fault on the load resumes at its fixup): fine with interrupts
/// off and under spinning locks, where the futex calls read their word. It never fills a
/// fill-on-touch page: the futex wait fills the word's page first ([`fill_user`]).
pub fn read_u32(addr: u64) -> Result<u32, Error> {
    if !own_space_active() {
        return Err(Error::Fault);
    }
    uaccess::read_u32(addr).map_err(|fault| {
        #[cfg(feature = "ktest")]
        note_miss(addr);
        fault.into()
    })
}

/// Whether the running thread may take the address-space lock here, to fill a page:
/// interrupts are on (so no spinning lock is held: L2) and it holds no sleeping lock (L6:
/// the address-space lock is not taken under a stream's turn, and not twice).
fn may_fill() -> bool {
    crate::arch::interrupts::are_enabled() && !sched::current_holds_mutex()
}

/// After a copy of `addr..addr + len` faulted: fills the pages of the range, if the running
/// thread may here ([`may_fill`]), so that the copy can be made once more. `Fault` if it may
/// not (the caller's [`fill_user`] came before; ktest builds note the miss), or if a page
/// cannot be filled; `NoMemory` if the job has no room for one; the kill error if the thread
/// was killed between two holds of the lock.
fn fill_after_fault(addr: u64, len: u64, write: bool) -> Result<(), Error> {
    if !may_fill() {
        #[cfg(feature = "ktest")]
        note_miss(addr);
        return Err(Error::Fault);
    }
    check_user_bounds(addr, len)?;
    fill_range(addr, len, write)
}

/// Makes every page of `addr..addr + len` of the running thread's process present for a read
/// (or for a write, if `write`), before a copy that cannot fill by itself: one made under a
/// spinning lock, with interrupts off, or under a sleeping lock (see the module docs). A page
/// that is there with the access is left alone; one of a fill-on-touch mapping that allows
/// the access is filled, charged to the job that made its object.
///
/// `Fault` if the range does not lie in user space, a page of it is neither there with the
/// access nor fillable, or the running thread is a kernel thread; `NoMemory` if the job has
/// no room for a page (the pages before it stay filled); the kill error if the thread was
/// killed between two holds of the address-space lock. An empty range always passes.
///
/// When every page is there already, the usual case, it takes no lock (a walk of the
/// thread's own page tables: `vmm::Root::present`). Otherwise it takes the address-space
/// lock, for at most `vmm::FILL_PAGES_MAX` pages a hold: so it is called with interrupts on
/// and no sleeping lock held (asserted). Correctness never depends on it, as for the early
/// checks: another thread may unmap the range right after, and the copy then returns `Fault`.
pub fn fill_user(addr: u64, len: u64, write: bool) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    check_user_bounds(addr, len)?;
    let Some(root) = sched::current_root() else {
        return Err(Error::Fault);
    };
    assert!(
        may_fill(),
        "usercopy: fill_user where the address-space lock may not be taken"
    );
    let end = addr + len;
    let first = addr & !(PAGE_SIZE - 1);
    // `page < USER_TOP`, so it is canonical.
    if (end - first).div_ceil(PAGE_SIZE) <= FILL_PAGES_MAX
        && (first..end)
            .step_by(PAGE_SIZE as usize)
            .all(|page| root.present(VirtAddr::new(page), write))
    {
        return Ok(());
    }
    let filled = fill_range(addr, len, write);
    // With the early page checks off, a range that is not user memory goes on to its copy,
    // which is what the tests that turn them off are about.
    #[cfg(feature = "ktest")]
    if filled == Err(Error::Fault) && PAGE_CHECKS_OFF.load(core::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    filled
}

/// [`fill_user`] before a copy whose own fault is the call's `Fault` (one made under a lock
/// that undoes its commit, or one that only happens if there is something to copy): a range
/// that is not user memory with the access is no error here, and the pages before its first
/// such page are filled (the copy goes up the range, and faults there). So a call's errors
/// for a bad pointer stay what its copy makes them, and when. `NoMemory` and the kill error
/// are returned as by [`fill_user`], and a range outside user space is `Fault`.
pub fn fill_user_before_copy(addr: u64, len: u64, write: bool) -> Result<(), Error> {
    check_user_bounds(addr, len)?;
    match fill_user(addr, len, write) {
        Err(Error::Fault) => Ok(()),
        filled => filled,
    }
}

/// Fills the pages of `addr..addr + len` (not empty, inside user space) of the running
/// thread's process, under its address-space lock: at most `FILL_PAGES_MAX` pages a hold,
/// with a check for a kill of the thread between holds (a range of a size user code chose is
/// never walked in one go). Errors as [`fill_user`].
fn fill_range(addr: u64, len: u64, write: bool) -> Result<(), Error> {
    let Some(process) = sched::current_process() else {
        return Err(Error::Fault);
    };
    let end = addr + len;
    let mut page = addr & !(PAGE_SIZE - 1);
    let mut first = true;
    while page < end {
        if !core::mem::take(&mut first) && sched::killed() {
            return Err(wait::KILLED);
        }
        let stop = end.min(page + FILL_PAGES_MAX * PAGE_SIZE);
        let mut space = process.space();
        while page < stop {
            // `page < USER_TOP`, so it is canonical.
            space
                .fill(VirtAddr::new(page), write)
                .map_err(|e| match e {
                    FillError::NotFillable => Error::Fault,
                    FillError::NoMemory => Error::NoMemory,
                })?;
            page += PAGE_SIZE;
        }
    }
    Ok(())
}

/// Copies that faulted where they could not fill, on a fill-on-touch page that was not there
/// (ktest builds): see [`settle_miss`].
#[cfg(feature = "ktest")]
static LOCKED_MISSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How many copies since boot faulted where they could not fill (under a spinning or a
/// sleeping lock, or with interrupts off) on a page of a fill-on-touch mapping that was not
/// there (ktest builds), in a system call during which no give-back took pages out: each a
/// call site whose [`fill_user`] is missing or covers too little, 0 in a correct kernel. The
/// test harness fails a test that leaves it above zero. (A test that has another thread
/// unmap and map again a fill-on-touch range between a call's fill and its copy would count
/// one for a correct kernel; none does. One that has another thread give the range back
/// does not count: see [`settle_miss`].)
#[cfg(feature = "ktest")]
pub fn locked_misses() -> u64 {
    LOCKED_MISSES.load(core::sync::atomic::Ordering::Relaxed)
}

/// Notes that a copy at `addr` faulted where it could not fill (ktest builds). It cannot ask
/// the address space why here (that takes its lock), so the running thread keeps the
/// address until [`settle_miss`].
#[cfg(feature = "ktest")]
fn note_miss(addr: u64) {
    sched::note_missed_fill(addr);
}

/// At the end of a system call (ktest builds; interrupts on, no lock held): if a copy of the
/// call faulted where it could not fill, counts it in [`locked_misses`] when the page it
/// faulted on is a fill-on-touch page that is still not there. A fault on anything else is
/// what the copy's caller reported it as: `Fault`.
///
/// `give_backs` is `vmm::give_backs()` as the call began. If it has moved, a give-back
/// (`vm_give_back`, by another thread) took pages out of some page tables while the call
/// ran, and may be why the page the call had filled was gone at its copy: a correct call
/// returns `Fault` then, and nothing is counted. The count is compared under the address
/// space's lock, where a give-back adds to it right after it has cleared its entries: one
/// that cleared the page before this point has counted, and one that had counted before
/// the call began cleared its entries before the call's fill looked at them. (Any
/// give-back in the system excuses the miss, not only one of this range: the guard may
/// miss a missing fill in a test that races give-backs, never count a correct call.)
#[cfg(feature = "ktest")]
pub fn settle_miss(call: u64, give_backs: u64) {
    let Some(addr) = sched::take_missed_fill() else {
        return;
    };
    let Some(process) = sched::current_process() else {
        return;
    };
    if addr >= USER_TOP {
        return;
    }
    let missing = {
        let space = process.space();
        space.on_touch_mapping(addr).is_some()
            && space.translate(VirtAddr::new(addr)).is_none()
            && crate::mm::vmm::give_backs() == give_backs
    };
    if missing {
        LOCKED_MISSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        crate::klog::kwarn!(
            tag: "user",
            "{}: system call {call} copied at {addr:#x}, a fill-on-touch page it did not fill first",
            process.name
        );
    }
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
/// present and user-accessible in `space`, or is a page of a fill-on-touch mapping that is
/// not there yet (the copy fills it; this never does): `Fault` unless [`copy_from_user`] from
/// it would succeed if nothing changed meanwhile and the job had room. Lets a caller report
/// `Fault` before it does anything (see the module docs). An empty range always passes.
pub fn check_user_readable(space: &AddressSpace, src: u64, len: u64) -> Result<(), Error> {
    #[cfg(feature = "ktest")]
    if PAGE_CHECKS_OFF.load(core::sync::atomic::Ordering::SeqCst) {
        return check_user_bounds(src, len);
    }
    check_pages(space, src, len, PageTableFlags::empty())
}

/// Like the check before a read, plus every page writable (one of a fill-on-touch mapping
/// that is not there yet: the mapping writable): `Fault` unless [`copy_to_user`] into
/// `dst..dst + len` of `space` would succeed if nothing changed meanwhile and the job had
/// room. Lets a caller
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
/// A page of a fill-on-touch mapping that is not in the page tables is read as the process
/// would find it, without touching it: from the object's frame if the object has the page
/// (filled through another mapping, or by a write to the object), as zeros if it does not.
/// Reading never fills a page of the process read, and charges it nothing.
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
        let phys = match space.translate(VirtAddr::new(at)) {
            Some((phys, _)) => Some(phys),
            // Not in the page tables, and it passed the check: a fill-on-touch page. The
            // object's frame for it, if it has one, at the same offset in the page.
            None => space
                .on_touch_mapping(at)
                .ok_or(Error::Fault)?
                .frame_if_present(at)
                .map(|frame| frame + at % PAGE_SIZE),
        };
        match phys {
            Some(phys) => {
                let from = (boot::hhdm_offset() + phys.as_u64()) as *const u8;
                // SAFETY: `phys..phys + n` lies in one frame mapped as user memory of `space`,
                // which stays mapped while the caller holds its lock, or in a frame of an
                // object a mapping of `space` holds (a frame of a fill-on-touch object stays
                // until the object is dropped or the page is given back, and a give-back
                // holds this lock from before it takes the page out of the object until
                // the frame is free: `AddressSpace::give_back`); the HHDM maps all of RAM, so
                // `from` is valid for `n` bytes. The process's bytes are plain memory no Rust
                // reference covers, so a concurrent write by it races only on their values;
                // `dst` is kernel memory, so the ranges do not overlap.
                unsafe { core::ptr::copy_nonoverlapping(from, dst[done..].as_mut_ptr(), n) };
            }
            None => dst[done..done + n].fill(0),
        }
        done += n;
    }
    Ok(())
}

/// Whether every page of `start..start + len` (below `USER_TOP`, every page mapped: see
/// [`check_pages`]) is mapped write-back in `space` (`vmm::CacheType`), or is a page of a
/// fill-on-touch mapping that is not in the page tables (ordinary memory, always write-back).
fn pages_write_back(space: &AddressSpace, start: u64, len: u64) -> bool {
    let end = start + len;
    let mut page = start & !(PAGE_SIZE - 1);
    while page < end {
        // `page < USER_TOP`, so it is canonical.
        match space.cache_type(VirtAddr::new(page)) {
            Some(CacheType::WRITE_BACK) => {}
            None if space.on_touch_mapping(page).is_some() => {}
            _ => return false,
        }
        page += PAGE_SIZE;
    }
    true
}

/// Checks that `start..start + len` lies below `USER_TOP` and that each of its pages is mapped
/// present, user-accessible and with `extra` (nothing, or `WRITABLE`) in `space`, or is not
/// in the page tables but in a fill-on-touch mapping that allows the access (a touch fills
/// it). An empty range always passes. It fills nothing, and walks the list of mappings once
/// per fill-on-touch mapping the range crosses, not once per page.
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
    let write = extra.contains(PageTableFlags::WRITABLE);
    // The fill-on-touch mapping found last: its range, and whether it allows the access.
    let mut fillable: Option<(core::ops::Range<u64>, bool)> = None;
    let mut page = start & !(PAGE_SIZE - 1);
    while page < end {
        // `page < USER_TOP`, so it is canonical.
        match space.translate(VirtAddr::new(page)) {
            Some((_, flags)) if flags.contains(required) => {}
            // There, without the access: a touch would fault.
            Some(_) => return Err(Error::Fault),
            None => {
                if !fillable
                    .as_ref()
                    .is_some_and(|(range, _)| range.contains(&page))
                {
                    fillable = space
                        .on_touch_mapping(page)
                        .map(|mapping| (mapping.range(), !write || mapping.writable()));
                }
                match &fillable {
                    Some((_, true)) => {}
                    _ => return Err(Error::Fault),
                }
            }
        }
        page += PAGE_SIZE;
    }
    Ok(())
}

#[cfg(feature = "ktest")]
mod tests {
    #[cfg(target_arch = "x86_64")]
    use crate::arch::interrupts;

    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    #[cfg(target_arch = "x86_64")]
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

    #[cfg(target_arch = "aarch64")]
    ktest!(user_access_respects_el0_permissions, {
        // LDTR/STTR must reject a present kernel page even when EL1 can read it.
        let word = 42u32;
        let address = core::ptr::addr_of!(word) as u64;
        assert!(crate::arch::uaccess::read_u32(address).is_err());
    });

    #[cfg(target_arch = "x86_64")]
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
