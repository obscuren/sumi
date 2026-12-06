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
