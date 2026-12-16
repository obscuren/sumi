//! Kernel stacks occupy a dedicated TTBR1 window. Keep intermediate tables
//! for reuse, just as on x86. Only the stack allocator supplies leaf addresses.
#[cfg(arm_boot_check)]
use crate::{arch::PhysAddr, mm::pmm};
use core::arch::asm;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VirtAddr(u64);

impl VirtAddr {
    pub fn try_new(addr: u64) -> Result<Self, ()> {
        if matches!(addr >> 48, 0 | 0xffff) {
            Ok(Self(addr))
        } else {
            Err(())
        }
    }
    pub fn new(addr: u64) -> Self {
        assert!(matches!(addr >> 48, 0 | 0xffff));
        Self(addr)
    }
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

// VAAE1 and VAAE1IS take VA[55:12]. A physical-address mask here
// discards the upper eight bits of a kernel VA and leaves stale entries.
const fn tlbi_va(va: u64) -> u64 {
    (va >> 12) & ((1 << 44) - 1)
}
const _: () = assert!(tlbi_va(0xffff_e800_0000_1000) == 0xffe_8000_0001);

pub fn invalidate(bottom: u64, top: u64) {
    // SAFETY: all leaves were cleared under the lock. Complete the broadcast
    // invalidation before any frame can be returned to the PMM.
    unsafe {
        asm!("dsb ishst");
        for addr in (bottom..top).step_by(4096) {
            asm!("tlbi vaae1is, {}",in(reg)tlbi_va(addr));
        }
        asm!("dsb ish", "isb");
    }
}

#[cfg(arm_boot_check)]
pub(super) fn check(top: u64, live: bool) {
    let writable = |va: u64| {
        let par: u64;
        // SAFETY: privileged translation query, no load or store.
        unsafe { asm!("at s1e1w, {}","isb","mrs {},par_el1",in(reg)va,out(reg)par) };
        par & 1 == 0
    };
    let bottom = top - crate::mm::kstack::STACK_SIZE;
    assert!(!writable(bottom - 1));
    assert_eq!(writable(bottom), live);
    assert_eq!(writable(top - 8), live);
}

/// Replace a previously touched stack at the same virtual address. Reserve
/// the old backing frame so a missed invalidation cannot pass by coincidence.
#[cfg(arm_boot_check)]
pub(super) fn check_reuse() {
    use crate::mm::kstack;
    let before = pmm::free_frames();
    for round in 1..=16u64 {
        let stack = kstack::alloc().unwrap();
        let top = stack.top();
        let slot = (top.as_u64() - 8) as *mut u64;
        // SAFETY: this test is the sole owner of the idle stack.
        unsafe { slot.write_volatile(0) };
        kstack::free(stack);
        // Keep another stack's worth of frames out of the allocator until
        // after the new mapping has been used.
        let reserved: [PhysAddr; 16] = core::array::from_fn(|_| pmm::alloc_frame().unwrap());
        let next = kstack::alloc().unwrap();
        assert_eq!(next.top(), top);
        // SAFETY: only the new stack is live. Compare a real store with
        // the value seen after discarding all cached translations.
        unsafe {
            slot.write_volatile(round);
            asm!("dsb ish", "tlbi vmalle1is", "dsb ish", "isb");
            assert_eq!(slot.read_volatile(), round);
        }
        kstack::free(next);
        for page in reserved {
            pmm::free_frame(page);
        }
    }
    assert_eq!(before, pmm::free_frames());
}
