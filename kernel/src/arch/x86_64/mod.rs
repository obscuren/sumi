pub mod apic;
pub mod context;
pub mod gdt;
pub mod idt;
pub mod percpu;
pub mod pit;
pub mod serial;
pub mod syscall;
pub mod trap;

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicBool, Ordering};

use x86_64::registers::control::{Cr4, Cr4Flags};

use crate::klog::{kinfo, kwarn};

/// Whether CR4.SMAP is set (user memory is only reachable between `stac` and `clac`).
static SMAP: AtomicBool = AtomicBool::new(false);

/// Sets CR4.SMEP (the kernel cannot execute user pages) and CR4.SMAP (the kernel cannot touch
/// user pages outside `stac`/`clac`) for each feature CPUID reports. Called by `syscall::init`.
pub fn enable_smep_smap() {
    // CPUID leaf 7, sub-leaf 0, EBX: bit 7 SMEP, bit 20 SMAP (Intel SDM Vol. 2A, CPUID).
    let ebx = if __cpuid(0).eax >= 7 {
        __cpuid_count(7, 0).ebx
    } else {
        0
    };
    let (smep, smap) = (ebx & (1 << 7) != 0, ebx & (1 << 20) != 0);
    let mut flags = Cr4Flags::empty();
    flags.set(Cr4Flags::SUPERVISOR_MODE_EXECUTION_PROTECTION, smep);
    flags.set(Cr4Flags::SUPERVISOR_MODE_ACCESS_PREVENTION, smap);
    // SAFETY: the kernel never executes user pages, and touches user memory only in `usercopy`,
    // which brackets the access with `stac`/`clac` when `smap_enabled()`.
    unsafe { Cr4::update(|f| f.insert(flags)) };
    SMAP.store(smap, Ordering::Relaxed);
    let on = |b: bool| if b { "on" } else { "off (unsupported)" };
    if smep && smap {
        kinfo!(tag: "cpu", "SMEP on, SMAP on");
    } else {
        kwarn!(tag: "cpu", "SMEP {}, SMAP {}", on(smep), on(smap));
    }
}

/// Whether SMAP is on, i.e. user memory accesses must be wrapped in `stac`/`clac`.
pub fn smap_enabled() -> bool {
    SMAP.load(Ordering::Relaxed)
}

#[cfg(feature = "ktest")]
mod tests {
    use x86_64::VirtAddr;
    use x86_64::instructions::interrupts;
    use x86_64::structures::paging::PageTableFlags;

    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::mm::vmm::{self, AddressSpace};

    ktest!(should_panic(expected = "error code 0x11, cr2 0x400000") smep_blocks_kernel_exec_of_user_page, {
        let mut space = AddressSpace::new_user().expect("a PML4 frame");
        let frame = pmm::alloc_frame().expect("a frame");
        // SAFETY: the frame was just allocated; the HHDM maps it.
        unsafe { ((boot::hhdm_offset() + frame.as_u64()) as *mut u8).write_volatile(0xc3) }; // ret
        let va = VirtAddr::new(0x40_0000);
        let user_exec = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        space.map(va, frame, user_exec).expect("map");
        // No preemption while the user address space is active (see the SMAP test in
        // `user::usercopy`).
        interrupts::disable();
        space.activate();
        // SAFETY: `va` is mapped executable and holds a `ret`, a valid function body.
        let f = unsafe { core::mem::transmute::<*const (), extern "C" fn()>(va.as_ptr()) };
        // With SMEP this supervisor instruction fetch from a user page faults: error code 0x11
        // (present, instruction fetch, supervisor).
        f();
        // Without SMEP the call returns; restore the kernel address space and return, so the
        // test fails as "did not panic".
        vmm::kernel().lock().activate();
        interrupts::enable();
    });
}
