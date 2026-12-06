//! Kernel context switch and the initial stack of a new thread.
//!
//! A switched-out thread's stack holds, from its saved stack pointer upwards:
//!
//! ```text
//! saved rsp → r15, r14, r13, r12, rbx, rbp, rflags, return address
//! ```
//!
//! Only callee-saved registers need saving: `switch` is an ordinary `extern "C"` call, so the
//! caller has already spilled everything else. The kernel is built soft-float, so there is no
//! FPU/SSE state to save.

use core::arch::naked_asm;

use x86_64::VirtAddr;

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
