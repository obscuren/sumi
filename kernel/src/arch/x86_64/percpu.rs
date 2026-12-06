//! Per-CPU data, reached through the GS segment base.
//!
//! Each CPU owns one heap-allocated, never-freed [`PerCpu`]; `IA32_GS_BASE` points at it and its
//! first field points at itself, so `mov reg, gs:[0]` yields its address. Only the bootstrap CPU
//! exists in this plan (SMP is phase 5).
//!
//! The syscall entry runs `swapgs` and addresses fields by fixed offset (`gs:[8]`, `gs:[16]`);
//! the `const` asserts below pin them. The trap path and the first entry into ring 3 swap the
//! GS base too (see `trap.rs`). The kernel never reloads the GS selector (that would reset the
//! base).

use alloc::boxed::Box;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::VirtAddr;
use x86_64::registers::model_specific::GsBase;

use crate::sched::{RunQueue, ThreadId};
use crate::sync::IrqSpinLock;

#[repr(C)]
pub struct PerCpu {
    /// This structure's own address (`gs:[0]`).
    self_ptr: *const PerCpu,
    /// Top of the running thread's kernel stack (`gs:[8]`): the syscall entry switches to it.
    kernel_rsp: AtomicU64,
    /// The syscall entry parks the user stack pointer here (`gs:[16]`).
    #[allow(dead_code)] // only touched by the syscall entry's assembly
    user_rsp_scratch: AtomicU64,
    #[allow(dead_code)] // read by SMP code (phase 5)
    cpu_id: u32,
    /// The thread running on this CPU.
    pub current: AtomicU64,
    /// This CPU's ready threads and scheduling state.
    pub run_queue: IrqSpinLock<RunQueue>,
}

/// `gs:` offset of the running thread's kernel stack top (used by the syscall entry).
pub const KERNEL_RSP_OFFSET: usize = 8;
/// `gs:` offset of the syscall entry's user stack pointer scratch slot.
pub const USER_RSP_SCRATCH_OFFSET: usize = 16;

// Fixed by the syscall entry's `gs:[..]` operands. The atomics have the in-memory
// representation of `u64`.
const _: () = assert!(offset_of!(PerCpu, self_ptr) == 0);
const _: () = assert!(offset_of!(PerCpu, kernel_rsp) == KERNEL_RSP_OFFSET);
const _: () = assert!(offset_of!(PerCpu, user_rsp_scratch) == USER_RSP_SCRATCH_OFFSET);

impl PerCpu {
    /// Records the top of the running thread's kernel stack (the scheduler, on every switch).
    pub fn set_kernel_rsp(&self, top: u64) {
        self.kernel_rsp.store(top, Ordering::Relaxed);
    }

    pub fn current_thread(&self) -> ThreadId {
        self.current.load(Ordering::Relaxed)
    }
}

/// Allocates the bootstrap CPU's [`PerCpu`] and points `IA32_GS_BASE` at it. Call once, after
/// the heap is initialised and before anything calls [`current`].
pub fn init_bsp() {
    assert!(
        GsBase::read().is_null(),
        "percpu::init_bsp called twice (GS base already set)"
    );
    let cpu: &'static mut PerCpu = Box::leak(Box::new(PerCpu {
        self_ptr: core::ptr::null(),
        kernel_rsp: AtomicU64::new(0),
        user_rsp_scratch: AtomicU64::new(0),
        cpu_id: 0,
        current: AtomicU64::new(0),
        run_queue: IrqSpinLock::new(RunQueue::new()),
    }));
    cpu.self_ptr = cpu;
    GsBase::write(VirtAddr::from_ptr(cpu.self_ptr));
}

/// This CPU's [`PerCpu`]. Must not be called before [`init_bsp`] (GS base 0 → page fault).
pub fn current() -> &'static PerCpu {
    let p: *const PerCpu;
    // SAFETY: after `init_bsp`, GS base points at a live `PerCpu` whose first field holds its own
    // address; the load has no other effects.
    unsafe {
        core::arch::asm!("mov {}, gs:[0]", out(reg) p, options(nostack, preserves_flags, readonly))
    };
    // SAFETY: `p` came from `Box::leak` in `init_bsp`: valid and never freed. Fields that other
    // code (the syscall entry) writes are atomics, so a shared reference is sound.
    let cpu = unsafe { &*p };
    debug_assert!(core::ptr::eq(cpu.self_ptr, p));
    cpu
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(gs_base_points_at_percpu, {
        let cpu = current();
        assert_eq!(GsBase::read().as_ptr::<PerCpu>(), cpu as *const PerCpu);
        assert!(core::ptr::eq(cpu.self_ptr, cpu));
    });
}
