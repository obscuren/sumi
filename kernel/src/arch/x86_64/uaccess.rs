//! Fault-tolerant access to user memory: the only kernel code that touches user pages through
//! the active address space.
//!
//! [`copy_in`], [`copy_out`] and [`read_u32`] each run one instruction that touches user memory
//! (a `rep movsb`, or a 32-bit load), between `stac` and `clac` when SMAP is on. Another thread
//! of the process may unmap that memory at any moment, on another core, so the access may
//! fault. Each such instruction is a **fault site**, recorded with its **fixup** in the
//! `.uaccess_fixup` section (`kernel/linker.ld` collects it between `__uaccess_fixup_start`
//! and `__uaccess_fixup_end`): an entry is a pair of addresses, `(fault site, fixup)`.
//!
//! The kernel's page-fault handler (`trap`) asks [`fixup`] about every page fault in ring 0.
//! If the faulting RIP is a fault site, the faulting address (CR2) lies below `USER_TOP` and
//! the error code is that of an ordinary data access to a page that is not present or does not
//! allow it ([`resumable`]), it resumes at the fixup, which clears AC (`clac`, when SMAP is on)
//! and returns `Fault`. Every other kernel page fault still panics: a fault at a fault site on
//! an address at or above `USER_TOP` (the range check below should have refused that range, so
//! it is a kernel bug), and one whose error code says a page table holds a reserved bit (they
//! are corrupt) or that it was an instruction fetch.
//!
//! The table has two entries, so it is searched linearly; it need not be sorted.
//!
//! A copy that races with an unmap either completes into the old frames, which are freed only
//! once every core has flushed them from its TLB (`tlb`), or faults. It never reaches freed
//! memory. A supervisor page below `USER_TOP` would not fault, but no user address space has
//! one (everything mapped below `USER_TOP` is user-accessible; see `vmm`), and a read-only user
//! page faults on a write because every core runs with `CR0.WP` set (`cpu::init_core`).
//!
//! The routines take no lock and allocate nothing, so they may run with interrupts off and
//! under spinning locks (`channel_read` copies a message's handle values out under the channel
//! and handle-table locks): the fault handler takes no lock on this path either. They use the
//! active address space, which for a user thread is always its own process's (the scheduler
//! switches to it before the thread runs), so the caller must be a user thread in a system call
//! (`usercopy` checks that).

use core::arch::naked_asm;
#[cfg(feature = "ktest")]
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::Error;
use sumi_elf::USER_TOP;

use super::smap_enabled;

/// A user access faulted, or its range does not lie in user space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault;

impl From<Fault> for Error {
    fn from(_: Fault) -> Error {
        Error::Fault
    }
}

/// An entry of the `.uaccess_fixup` section, as the routines below emit it.
#[repr(C)]
struct Entry {
    /// The address of the instruction that may fault.
    fault: u64,
    /// Where to resume if it does.
    fixup: u64,
}

unsafe extern "C" {
    /// The first entry of the `.uaccess_fixup` section (`kernel/linker.ld`).
    static __uaccess_fixup_start: Entry;
    /// Just past its last entry.
    static __uaccess_fixup_end: Entry;
}

/// How many faults resumed at a fixup (ktest builds).
#[cfg(feature = "ktest")]
static FIXUPS: AtomicU64 = AtomicU64::new(0);

/// How many faults resumed at a fixup so far (ktest builds).
#[cfg(feature = "ktest")]
pub fn fixups() -> u64 {
    FIXUPS.load(Ordering::SeqCst)
}

/// The recorded fault sites, with their fixups.
fn entries() -> &'static [Entry] {
    let start = &raw const __uaccess_fixup_start;
    let end = &raw const __uaccess_fixup_end;
    // SAFETY: the linker script puts the `.uaccess_fixup` input sections, made only of
    // 8-byte-aligned `Entry` images (the `.balign 8` and `.quad` pairs below), between the two
    // symbols, in a read-only output section that lives as long as the kernel.
    unsafe {
        let len = end.offset_from(start);
        core::slice::from_raw_parts(start, usize::try_from(len).unwrap_or(0))
    }
}

/// Page-fault error code bits (Intel SDM Vol. 3A, 4.7): a reserved bit was set in a
/// paging-structure entry, and the access was an instruction fetch.
const PF_RESERVED: u64 = 1 << 3;
const PF_INSTRUCTION: u64 = 1 << 4;

/// Whether a page fault with `error_code` on `cr2` may be a user access gone wrong, to resume
/// at a fixup: an address below `USER_TOP`, and an ordinary data access that found the page
/// not present or not allowing it. Not one that found a reserved bit set in a page table
/// (corrupt tables are a kernel bug, never the user's doing), nor an instruction fetch.
fn resumable(cr2: u64, error_code: u64) -> bool {
    // An address at or above USER_TOP: the range check refused that range before the access,
    // so reaching it is a kernel bug.
    cr2 < USER_TOP && error_code & (PF_RESERVED | PF_INSTRUCTION) == 0
}

/// Where a page fault in ring 0 at `rip` on address `cr2` with `error_code` resumes, if it is a
/// fault of a user access this module recorded: the fixup of that fault site, provided the
/// fault is [`resumable`]. `None` for any other fault, which the caller treats as a kernel bug.
/// Called by the page-fault handler with interrupts off; takes no lock.
pub fn fixup(rip: u64, cr2: u64, error_code: u64) -> Option<u64> {
    let entry = entries().iter().find(|e| e.fault == rip)?;
    if !resumable(cr2, error_code) {
        return None;
    }
    #[cfg(feature = "ktest")]
    FIXUPS.fetch_add(1, Ordering::SeqCst);
    Some(entry.fixup)
}

/// Checks that `addr..addr + len` (`len` > 0) lies in user space: it does not wrap around and
/// ends at or below `USER_TOP`.
fn user_range(addr: u64, len: usize) -> Result<(), Fault> {
    match addr.checked_add(len as u64) {
        Some(end) if end <= USER_TOP => Ok(()),
        _ => Err(Fault),
    }
}

/// Copies `len` bytes from user address `src` to `dst`. `Fault` if the range does not lie in
/// user space or a page of it is not readable user memory; part of `dst` may have been
/// written then. Copying nothing always succeeds and touches no page.
///
/// # Safety
/// `dst` is valid kernel memory for writes of `len` bytes.
pub unsafe fn copy_in(dst: *mut u8, src: u64, len: usize) -> Result<(), Fault> {
    if len == 0 {
        return Ok(());
    }
    user_range(src, len)?;
    // SAFETY: `dst` is valid for `len` bytes (the caller's contract) and kernel memory, so it
    // cannot overlap the user range; a fault on the user range resumes at the fixup.
    let failed = unsafe { copy_bytes(dst, src as *const u8, len, smap_enabled().into()) };
    if failed == 0 { Ok(()) } else { Err(Fault) }
}

/// Copies `len` bytes from `src` to user address `dst`. `Fault` if the range does not lie in
/// user space or a page of it is not writable user memory; part of the range may have been
/// written then. Copying nothing always succeeds and touches no page.
///
/// # Safety
/// `src` is valid kernel memory for reads of `len` bytes.
pub unsafe fn copy_out(dst: u64, src: *const u8, len: usize) -> Result<(), Fault> {
    if len == 0 {
        return Ok(());
    }
    user_range(dst, len)?;
    // SAFETY: as in `copy_in`, the other way round.
    let failed = unsafe { copy_bytes(dst as *mut u8, src, len, smap_enabled().into()) };
    if failed == 0 { Ok(()) } else { Err(Fault) }
}

/// Reads the 32-bit word at user address `addr`, which must be 4-byte aligned (so the word
/// lies in one page). `Fault` if it is not aligned, does not lie in user space, or is not
/// readable user memory.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // the futex calls use it (Task 11)
pub fn read_u32(addr: u64) -> Result<u32, Fault> {
    if !addr.is_multiple_of(4) {
        return Err(Fault);
    }
    user_range(addr, 4)?;
    // SAFETY: a load from a user address, which resumes at the fixup if it faults; the routine
    // touches no other memory.
    let value = unsafe { load_u32(addr as *const u32, smap_enabled().into()) };
    u32::try_from(value).map_err(|_| Fault)
}

/// `rep movsb` of `len` bytes from `src` to `dst`, between `stac` and `clac` if `smap` is not
/// 0. Returns 0, or 1 if the copy faulted (the fault handler resumed at the fixup).
///
/// Labels: numeric only, and none made of the digits 0 and 1 alone (in Intel syntax `1b`
/// would read as a binary number).
///
/// # Safety
/// `dst` and `src` are valid for `len` bytes, except that the user one of them may fault on a
/// user address; they do not overlap. Clobbers only what the C ABI lets a callee clobber.
#[unsafe(naked)]
unsafe extern "C" fn copy_bytes(dst: *mut u8, src: *const u8, len: usize, smap: u32) -> u64 {
    naked_asm!(
        // R8 keeps the SMAP flag: RCX becomes the count.
        "mov r8d, ecx",
        "test r8d, r8d",
        "jz 2f",
        "stac",
        "2:",
        "mov rcx, rdx",
        // The fault site: the fault handler resumes at 4 (RIP still points at the `rep movsb`
        // when it faults, whatever it had copied).
        "3:",
        "rep movsb",
        "xor eax, eax",
        "jmp 5f",
        // The fixup.
        "4:",
        "mov eax, 1",
        "5:",
        "test r8d, r8d",
        "jz 6f",
        "clac",
        "6:",
        "ret",
        ".pushsection .uaccess_fixup, \"a\"",
        ".balign 8",
        ".quad 3b, 4b",
        ".popsection",
    )
}

/// A 32-bit load from `addr`, between `stac` and `clac` if `smap` is not 0. Returns the word
/// (zero-extended), or `u64::MAX` if the load faulted (the fault handler resumed at the
/// fixup).
///
/// # Safety
/// `addr` is valid for a 4-byte read, except that it may fault on a user address.
#[unsafe(naked)]
unsafe extern "C" fn load_u32(addr: *const u32, smap: u32) -> u64 {
    naked_asm!(
        "test esi, esi",
        "jz 2f",
        "stac",
        "2:",
        // The fault site; the fault handler resumes at 4. A 32-bit load zero-extends into RAX.
        "3:",
        "mov eax, dword ptr [rdi]",
        "jmp 5f",
        // The fixup.
        "4:",
        "mov rax, -1",
        "5:",
        "test esi, esi",
        "jz 6f",
        "clac",
        "6:",
        "ret",
        ".pushsection .uaccess_fixup, \"a\"",
        ".balign 8",
        ".quad 3b, 4b",
        ".popsection",
    )
}

#[cfg(feature = "ktest")]
mod tests {
    use x86_64::VirtAddr;
    use x86_64::instructions::interrupts;
    use x86_64::structures::paging::PageTableFlags;

    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::vmm::{self, AddressSpace};
    use crate::object::job::Job;

    const USER_RW: PageTableFlags = PageTableFlags::PRESENT
        .union(PageTableFlags::USER_ACCESSIBLE)
        .union(PageTableFlags::WRITABLE)
        .union(PageTableFlags::NO_EXECUTE);

    /// A user address space with writable user pages at 0x400000 and 0x401000, the first
    /// filled with 0x11 and the second with 0x22 (its first word is 0x2222_2222), a read-only
    /// one at 0x403000, and nothing at 0x402000.
    fn test_space() -> AddressSpace {
        let mut space = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let read_only = USER_RW.difference(PageTableFlags::WRITABLE);
        let pages = [
            (0x40_0000, 0x11, USER_RW),
            (0x40_1000, 0x22, USER_RW),
            (0x40_3000, 0x33, read_only),
        ];
        for (va, fill, flags) in pages {
            let frame = space.map_new(VirtAddr::new(va), flags).expect("map");
            let p = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
            // SAFETY: the frame was just mapped into an inactive address space; the HHDM
            // maps it.
            unsafe { core::ptr::write_bytes(p, fill, 4096) };
        }
        space
    }

    /// Runs `f` with `space` active and interrupts off (the copies must work so, and a switch
    /// back to this kernel thread would reactivate the kernel's address space).
    fn in_space<R>(space: &AddressSpace, f: impl FnOnce() -> R) -> R {
        interrupts::disable();
        space.activate();
        let r = f();
        // SAFETY: interrupts are off; the test space was loaded by `activate` (it never joined
        // its set of active cores), so there is nothing to leave: back to the kernel's.
        unsafe { vmm::switch_to(None, None) };
        interrupts::enable();
        r
    }

    ktest!(uaccess_copies_and_faults, {
        let space = test_space();
        let before = fixups();
        let mut buf = [0u8; 8];
        let mut tail = [0u8; 8];
        let (read, wrote, back, unmapped_in, unmapped_out, read_only, word, no_word) =
            in_space(&space, || {
                // SAFETY (all four copies): the kernel buffers are valid for their lengths.
                unsafe {
                    (
                        copy_in(buf.as_mut_ptr(), 0x40_0ffc, 8),
                        copy_out(0x40_1ffc, [1u8, 2, 3, 4].as_ptr(), 4),
                        copy_in(tail.as_mut_ptr(), 0x40_1ffc, 4),
                        // Runs from a mapped page into the hole: faults part way.
                        copy_in(tail.as_mut_ptr(), 0x40_1ffc, 8),
                        copy_out(0x40_2000, [9u8].as_ptr(), 1),
                        copy_out(0x40_3000, [9u8].as_ptr(), 1),
                        read_u32(0x40_1000),
                        read_u32(0x40_2000),
                    )
                }
            });
        assert_eq!(read, Ok(()));
        assert_eq!(buf, [0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x22, 0x22]);
        assert_eq!((wrote, back), (Ok(()), Ok(())));
        assert_eq!(tail[..4], [1, 2, 3, 4]);
        assert_eq!(
            (unmapped_in, unmapped_out, read_only),
            (Err(Fault), Err(Fault), Err(Fault))
        );
        assert_eq!((word, no_word), (Ok(0x2222_2222), Err(Fault)));
        assert_eq!(
            fixups() - before,
            4,
            "each faulting access resumed at its fixup"
        );
    });

    ktest!(uaccess_refuses_ranges_outside_user_space, {
        let mut buf = [0u8; 8];
        let before = fixups();
        // Refused before any access, whatever is mapped: nothing faults.
        // SAFETY: `buf` is valid for 8 bytes.
        unsafe {
            assert_eq!(copy_in(buf.as_mut_ptr(), USER_TOP - 4, 8), Err(Fault));
            assert_eq!(copy_in(buf.as_mut_ptr(), u64::MAX - 3, 8), Err(Fault));
            assert_eq!(copy_out(0xffff_8000_0000_0000, buf.as_ptr(), 8), Err(Fault));
            // Nothing to copy: no address is looked at.
            assert_eq!(copy_in(buf.as_mut_ptr(), u64::MAX, 0), Ok(()));
            assert_eq!(copy_out(0xffff_8000_0000_0000, buf.as_ptr(), 0), Ok(()));
        }
        assert_eq!(read_u32(USER_TOP), Err(Fault));
        assert_eq!(read_u32(0x40_0002), Err(Fault), "not aligned");
        assert_eq!(fixups(), before);
        assert_eq!(entries().len(), 2, "one fault site per routine");
    });

    ktest!(fixup_only_for_ordinary_user_faults, {
        let site = &entries()[0];
        // Not present (read, write), protection (write to read-only): resumed.
        for error_code in [0b000, 0b010, 0b011, 0b001] {
            assert!(
                resumable(0x40_0000, error_code),
                "error code {error_code:#x}"
            );
        }
        // A reserved bit in a page table, or an instruction fetch: a kernel bug.
        assert!(!resumable(0x40_0000, PF_RESERVED | 0b001));
        assert!(!resumable(0x40_0000, PF_RESERVED | 0b011));
        assert!(!resumable(0x40_0000, PF_INSTRUCTION));
        // At or above USER_TOP: a kernel bug, whatever the error code.
        assert!(!resumable(USER_TOP, 0));
        // Through `fixup`: only at a fault site.
        assert_eq!(fixup(site.fault, 0x40_0000, PF_RESERVED | 0b001), None);
        assert_eq!(fixup(site.fault + 1, 0x40_0000, 0), None);
    });

    ktest!(should_panic(expected = "cr2 0x10000000") kernel_fault_outside_uaccess_still_panics, {
        // A user address with nothing mapped, read by ordinary kernel code (no fault site):
        // the fixup table does not apply, so the fault panics as before.
        // SAFETY: deliberately faults; the #PF handler panics and never returns here.
        unsafe { core::ptr::read_volatile(0x1000_0000 as *const u64) };
    });

    ktest!(should_panic(expected = "#PF page fault") uaccess_fault_above_user_top_panics, {
        // The routine itself, past the range check, on an unmapped kernel address: a fault
        // site, but CR2 is not below USER_TOP, so the handler panics instead of resuming.
        let hole = 0xffff_dfff_ffff_f000_u64;
        assert!(vmm::kernel().lock().translate(VirtAddr::new(hole)).is_none());
        let mut buf = [0u8; 8];
        // SAFETY: deliberately faults on an unmapped kernel address; the #PF handler panics
        // and never returns here.
        unsafe { copy_bytes(buf.as_mut_ptr(), hole as *const u8, 8, smap_enabled().into()) };
    });
}
