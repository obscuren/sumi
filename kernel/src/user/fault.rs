//! Page faults of user programs that a fill-on-touch memory object answers (invariant M8).
//!
//! A program maps a fill-on-touch object (`object::memory`) without a page; the first touch
//! of each page faults. The trap handler (`arch::x86_64::trap`) hands a ring-3 #PF on a page
//! that is not present, by a plain read or write, to [`user_page_fault`], which asks the
//! thread's address space to fill the page (`AddressSpace::fill`): the object's page is
//! charged to the job that made the object, zeroed and mapped, and the thread runs the access
//! again. A fault the address space does not answer (no fill-on-touch mapping there, or a
//! write through a read-only one) is a fault like any other and kills the program as before;
//! one it would answer but for the job's budget kills it too, with a log line of its own,
//! which says `stack page` when the page is one of the program's main stack (invariant M10:
//! every main stack is such a mapping, made by the loader).
//!
//! A system call that copies to or from such a page does not come through here: its copy
//! runs in ring 0, and fills through `usercopy::fill_user` (which fails with `NoMemory`, and
//! kills nothing).

use crate::arch::vm::VirtAddr;
use sumi_elf::USER_TOP;

#[cfg(target_arch = "x86_64")]
use crate::arch::trap::PF_WRITE;
#[cfg(target_arch = "aarch64")]
const PF_WRITE: u64 = 1 << 6;
use crate::mm::vmm::FillError;
use crate::sched;

/// Why a page fault of a user program ends the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKill {
    /// Nothing fills the page: the fault is the program's own (killed as any fault is).
    NotFillable,
    /// The page is a fill-on-touch page, but the job has no room for it. `stack`: the page
    /// is one of the program's main stack (the mapping the loader made), which the log line
    /// says.
    OverBudget { stack: bool },
}

/// Answers a page fault of the running user thread at `cr2` with the hardware's
/// `error_code`, on a page that was not present (the caller checked: the error code has at
/// most its write and user bits set): `Ok` once the page is there (filled now, or by another
/// thread meanwhile), and the thread should run its access again.
///
/// Called by the #PF handler with interrupts on, on the thread's own kernel stack: it takes
/// the address-space lock (a sleeping lock, L6) and holds it for one fill, which charges,
/// takes and zeroes at most one frame and maps one page.
pub fn user_page_fault(cr2: u64, error_code: u64) -> Result<(), FaultKill> {
    // Not below `USER_TOP` (the kernel half, or not canonical): never user memory.
    if cr2 >= USER_TOP {
        return Err(FaultKill::NotFillable);
    }
    let process = sched::current_process().ok_or(FaultKill::NotFillable)?;
    // `cr2 < USER_TOP`, so it is canonical. The lock is held until the function returns: the
    // mapping asked about after a failed fill is the one the fill found.
    let write = error_code & PF_WRITE != 0;
    let mut space = process.space();
    match space.fill(VirtAddr::new(cr2), write) {
        Ok(()) => Ok(()),
        Err(FillError::NotFillable) => Err(FaultKill::NotFillable),
        Err(FillError::NoMemory) => Err(FaultKill::OverBudget {
            stack: space
                .on_touch_mapping(cr2)
                .is_some_and(|mapping| mapping.is_main_stack()),
        }),
    }
}

/// Release the process reference before the non-returning exit path.
pub fn exit_over_budget(address: u64, stack: bool, vector: u32) -> ! {
    {
        let process = sched::current_process().expect("user fault in a kernel thread");
        let what = if stack { "stack page" } else { "page" };
        crate::klog::kwarn!(tag:"user","{}: killed: {what} at {address:#x} over its job's memory budget",process.name);
    }
    sched::exit_killed(vector)
}
