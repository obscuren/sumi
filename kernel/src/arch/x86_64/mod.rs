//! Everything that is x86_64-specific: descriptor tables, interrupts and the APICs, cores,
//! paging support, the FPU, serial, and the platform's ACPI, I/O APIC and PCI access.

pub(crate) use ::x86_64::{PhysAddr, instructions::interrupts};

pub mod acpi;
pub mod apic;
pub mod clock;
pub mod context;
pub mod cpu;
pub mod entropy {
    pub use super::cpu::{rdrand64 as random_word, rdseed64 as seed_word};
    pub const SEED_NAME: &str = "RDSEED";
    pub const RANDOM_NAME: &str = "RDRAND";
}
pub mod fpu;
pub mod gdt;
pub mod idt;
pub mod ioapic;
pub mod pci;
pub mod percpu;
pub mod pit;
pub mod reset;
pub mod serial;
pub mod smp;
pub mod stack_pages;
pub mod syscall;
pub mod tlb;
pub mod trap;
pub mod uaccess;
#[path = "../vectors.rs"]
pub mod vectors;

use core::arch::x86_64::{__cpuid, __cpuid_count};

use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};

/// Sets CR4.SMEP (the kernel cannot execute user pages) and CR4.SMAP (the kernel cannot touch
/// user pages outside `stac`/`clac`) on the running core, for each feature CPUID reports.
/// Returns which were set, `(smep, smap)`. Part of `cpu::init_core`.
fn enable_smep_smap() -> (bool, bool) {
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
    // SAFETY: the kernel never executes user pages, and touches user memory only in `uaccess`,
    // which brackets the access with `stac`/`clac` when `smap_enabled()`.
    unsafe { Cr4::update(|f| f.insert(flags)) };
    (smep, smap)
}

/// Sets CR0.WP on the running core, so that a kernel write to a read-only page faults as a
/// user write would. `uaccess` relies on it: a copy to a read-only user page must fault (and
/// return `Fault`), never write through. Limine already sets it; this makes it a rule of the
/// kernel's own. Part of `cpu::init_core`.
fn enable_write_protect() {
    // SAFETY: the kernel never writes to its own read-only pages (its code and read-only data),
    // so faulting on such a write changes nothing for correct code.
    unsafe { Cr0::update(|f| f.insert(Cr0Flags::WRITE_PROTECT)) };
}

/// Whether SMAP is on for the running core, i.e. user memory accesses must be wrapped in
/// `stac`/`clac`. Every core that runs threads agrees with core 0 (`cpu::init_core` leaves out
/// a core that does not), so the answer holds even if the thread moves to another core right
/// after reading it.
pub fn smap_enabled() -> bool {
    percpu::current().smap()
}

#[cfg(feature = "ktest")]
mod tests {
    use x86_64::VirtAddr;
    use x86_64::instructions::interrupts;
    use x86_64::structures::paging::PageTableFlags;

    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::vmm::{self, AddressSpace};
    use crate::object::job::Job;

    ktest!(should_panic(expected = "error code 0x11, cr2 0x400000") smep_blocks_kernel_exec_of_user_page, {
        let mut space = AddressSpace::new_user(&Job::root()).expect("a PML4 frame");
        let va = VirtAddr::new(0x40_0000);
        let user_exec = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let frame = space.map_new(va, user_exec).expect("map");
        // SAFETY: the frame was just mapped into an inactive address space; the HHDM maps it.
        unsafe { ((boot::hhdm_offset() + frame.as_u64()) as *mut u8).write_volatile(0xc3) }; // ret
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
pub mod vm;
