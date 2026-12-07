//! Kernel context switch and the initial stack of a new thread.
//!
//! A switched-out thread's stack holds, from its saved stack pointer upwards:
//!
//! ```text
//! saved rsp → r15, r14, r13, r12, rbx, rbp, rflags, return address
//! ```
//!
//! Only callee-saved registers need saving: `switch` is an ordinary `extern "C"` call, so the
//! caller has already spilled everything else. The kernel is built soft-float, so `switch`
//! itself has no FPU/SSE state to save.
//!
//! A user thread has more state that `switch` leaves alone and the kernel never touches: its
//! FPU/SSE/AVX registers, its FS base and its user GS base. That is its [`UserContext`], which
//! the scheduler saves when it switches away from the thread and restores before it switches
//! to it (`sched::switch_to`), with interrupts off, on whichever core.

use core::arch::naked_asm;

use x86_64::VirtAddr;
use x86_64::registers::model_specific::{FsBase, KernelGsBase};

use super::fpu;

/// The registers of a user thread that only ring 3 uses, kept while the thread is switched
/// out: its FPU/SSE/AVX state ([`fpu::Area`]), its FS base (thread-local storage, set by
/// `set_fs_base`) and its user GS base (0: nothing sets it yet).
///
/// While the thread is in the kernel, its FS base is in `IA32_FS_BASE` (the kernel does not use
/// FS) and its user GS base in `IA32_KERNEL_GS_BASE`, where `swapgs` parked it (`IA32_GS_BASE`
/// holds the core's `PerCpu`). Both are read back from the MSRs on a save, so the save holds
/// whatever the thread left there.
pub struct UserContext {
    fpu: fpu::Area,
    fs_base: u64,
    gs_base: u64,
}

impl UserContext {
    /// The context of a new thread: the default FPU state, FS and GS base 0. `None` if the
    /// kernel heap has no room for the FPU area.
    pub fn new() -> Option<UserContext> {
        Some(UserContext {
            fpu: fpu::Area::new()?,
            fs_base: 0,
            gs_base: 0,
        })
    }

    /// Saves the running core's user registers here. With interrupts disabled, in the kernel
    /// (the kernel GS base active), on the core that is running this context's thread.
    pub fn save(&mut self) {
        fpu::save(&mut self.fpu);
        self.fs_base = FsBase::read().as_u64();
        self.gs_base = KernelGsBase::read().as_u64();
    }

    /// Loads this context into the running core's registers. With interrupts disabled, in the
    /// kernel, on the core about to switch to this context's thread.
    pub fn restore(&self) {
        fpu::restore(&self.fpu);
        // Both were read from the MSRs or set by `set_fs_base`, so they are canonical.
        FsBase::write(VirtAddr::new(self.fs_base));
        KernelGsBase::write(VirtAddr::new(self.gs_base));
    }

    /// Sets the FS base to `base`, here and in the running core's `IA32_FS_BASE`. With
    /// interrupts disabled, on the core running this context's thread; `base` is a user
    /// address (below `USER_TOP`, so canonical).
    pub fn set_fs_base(&mut self, base: u64) {
        self.fs_base = base;
        FsBase::write(VirtAddr::new(base));
    }
}

/// Saves the callee-saved registers and rflags on the current stack, stores the stack pointer in
/// `*old_rsp`, loads `new_rsp`, restores that stack's registers and rflags and returns into the
/// thread that owns it.
///
/// "Returns" to whoever last called `switch` on `new_rsp`'s stack — or, for a new thread, into
/// [`thread_trampoline`] (see [`init_stack`]). The scheduler calls this with interrupts disabled,
/// so the saved and restored rflags always have IF clear.
///
/// # Safety
/// `old_rsp` must be valid for a write; `new_rsp` must be a stack pointer saved by `switch` or
/// built by [`init_stack`], on a stack that stays mapped while that thread runs. Interrupts must
/// be disabled.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(old_rsp: *mut u64, new_rsp: u64) {
    naked_asm!(
        "pushfq",
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "popfq",
        "ret",
    )
}

/// First code a new thread runs: `switch` "returns" here with the start function in r13 and its
/// argument in r12 (both restored from the frame `init_stack` built). RSP is 16-byte aligned at
/// this point, so the `call` gives `start` the ABI-mandated alignment. `start` never returns.
#[unsafe(naked)]
unsafe extern "C" fn thread_trampoline() -> ! {
    naked_asm!("mov rdi, r12", "call r13", "ud2")
}

/// rflags for a new thread's first `switch`: only the always-one bit 1 (IF clear, DF clear).
const INITIAL_RFLAGS: u64 = 0x2;

/// Builds the initial frame of a new thread on the empty stack ending at `top` and returns the
/// stack pointer to pass to [`switch`]. The first switch to it pops zeroed registers (r12 = `arg`,
/// r13 = `start`) and rflags with IF clear, then returns into [`thread_trampoline`], which calls
/// `start(arg)`. `start` must enable interrupts itself once it is ready to be preempted.
///
/// # Safety
/// `top` must be the 16-byte-aligned top of a mapped, writable stack that nothing uses.
pub unsafe fn init_stack(top: VirtAddr, start: extern "C" fn(usize) -> !, arg: usize) -> u64 {
    debug_assert!(top.is_aligned(16u64));
    // Lowest address first, matching the pop order in `switch`.
    let frame: [u64; 8] = [
        0,                                     // r15
        0,                                     // r14
        start as usize as u64,                 // r13
        arg as u64,                            // r12
        0,                                     // rbx
        0,                                     // rbp (0 ends frame-pointer walks)
        INITIAL_RFLAGS,                        // rflags
        thread_trampoline as *const () as u64, // return address
    ];
    let rsp = top.as_u64() - size_of_val(&frame) as u64;
    // SAFETY: the caller guarantees the 64 bytes below `top` are mapped, writable and unused;
    // `rsp` is 8-byte aligned.
    unsafe { (rsp as *mut [u64; 8]).write(frame) };
    rsp
}
