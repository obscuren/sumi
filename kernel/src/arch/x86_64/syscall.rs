//! System call entry (`syscall`/`sysretq`) and the first entry into ring 3.
//!
//! `syscall` arrives in [`syscall_entry`] in ring 0 with the user's RSP and GS base, RCX = the
//! user RIP, R11 = the user RFLAGS, and RFLAGS masked by `SFMASK` (IF, DF, TF, AC and NT
//! clear). The entry swaps to the kernel GS base, parks the user RSP in the per-CPU scratch
//! slot, switches to the running thread's kernel stack, pushes a [`SyscallFrame`] (the user
//! RSP first, so the scratch slot is free again) and calls [`syscall_dispatch`].
//!
//! # Interrupts
//!
//! Interrupts stay disabled from `syscall` until the frame is built, so neither the gap before
//! the stack switch (still on the user stack, with the kernel GS base) nor the scratch slot can
//! be disturbed; NMI and #MC have their own IST stacks. [`syscall_dispatch`] then enables
//! interrupts for the system call body, which can be preempted like any kernel code: the timer
//! trap sees a ring-0 CS and does no `swapgs`, and the thread resumes on its own kernel stack.
//! Before returning, `syscall_dispatch` disables them again for the exit path, which runs on
//! the user stack after `pop rsp` and with the user GS base after `swapgs`.
//!
//! Every register but RAX (the result), RCX and R11 is returned to the user unchanged: the
//! callee-saved ones are preserved by the Rust ABI, the rest are reloaded from the frame. The
//! user RFLAGS (R11) come back with IOPL, NT, AC, TF and RF cleared and IF set.

use core::arch::naked_asm;
use core::mem::offset_of;

use sumi_elf::USER_TOP;
use x86_64::VirtAddr;
use x86_64::instructions::interrupts;
use x86_64::registers::model_specific::{Efer, EferFlags, KernelGsBase, LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;

use super::gdt;
use super::percpu::{KERNEL_RSP_OFFSET, USER_RSP_SCRATCH_OFFSET};

/// The user registers saved by [`syscall_entry`] on the kernel stack, lowest address first.
#[repr(C)]
#[derive(Debug)]
pub struct SyscallFrame {
    pub r9: u64,
    pub r8: u64,
    pub r10: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    /// The system call number.
    pub rax: u64,
    /// Where `sysretq` returns to (the instruction after `syscall`).
    pub rip: u64,
    pub rflags: u64,
    pub rsp: u64,
}

// The entry pushes exactly these 10 quadwords; 80 bytes keep the 16-byte-aligned stack top
// aligned at the `call`.
const _: () = assert!(size_of::<SyscallFrame>() == 10 * 8);

/// User RFLAGS when a thread first enters ring 3: IF and the always-one bit 1.
const USER_RFLAGS: u64 = 0x202;

/// RFLAGS bits `sysretq` must not restore from the user's saved value: IOPL, NT, AC, TF and RF.
/// (IF is forced on.) So a system call never returns with single-stepping, alignment checking,
/// a stale nested-task or resume flag, or I/O privilege it did not have.
const SYSRET_RFLAGS_CLEAR: RFlags = RFlags::IOPL_LOW
    .union(RFlags::IOPL_HIGH)
    .union(RFlags::NESTED_TASK)
    .union(RFlags::ALIGNMENT_CHECK)
    .union(RFlags::TRAP_FLAG)
    .union(RFlags::RESUME_FLAG);

/// Enables the `syscall` instruction on the running core (STAR, LSTAR, SFMASK, EFER.SCE) and
/// sets its user GS base to 0. Part of `cpu::init_core`, after the core's GDT is loaded.
pub fn init() {
    Star::write(gdt::USER_CS, gdt::USER_DS, gdt::KERNEL_CS, gdt::KERNEL_DS)
        .expect("syscall: GDT layout does not fit STAR");
    LStar::write(VirtAddr::new(syscall_entry as *const () as u64));
    SFMask::write(
        RFlags::INTERRUPT_FLAG
            | RFlags::DIRECTION_FLAG
            | RFlags::TRAP_FLAG
            | RFlags::ALIGNMENT_CHECK
            | RFlags::NESTED_TASK,
    );
    // The user GS base, swapped in by the first `swapgs` towards ring 3.
    KernelGsBase::write(VirtAddr::zero());
    // SAFETY: STAR, LSTAR and SFMASK are set up above, so `syscall` enters `syscall_entry` on
    // the right segments with interrupts masked.
    unsafe { Efer::update(|f| f.insert(EferFlags::SYSTEM_CALL_EXTENSIONS)) };
}

/// The `LSTAR` target. See the module documentation.
#[unsafe(naked)]
unsafe extern "C" fn syscall_entry() {
    naked_asm!(
        "swapgs",
        "mov gs:[{scratch}], rsp",
        "mov rsp, gs:[{kstack}]",
        "push qword ptr gs:[{scratch}]",
        "push r11",
        "push rcx",
        "push rax",
        "push rdi",
        "push rsi",
        "push rdx",
        "push r10",
        "push r8",
        "push r9",
        "mov rdi, rsp",
        "call {dispatch}",
        // Never `sysretq` to a RIP that is not a canonical user address: Intel CPUs raise the
        // #GP in ring 0, on the user stack. `syscall_dispatch` kills such threads first; this
        // is the backstop (a kernel #UD, which panics).
        "mov rcx, [rsp + {rip}]",
        "shr rcx, 47",
        "jnz 2f",
        "pop r9",
        "pop r8",
        "pop r10",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "add rsp, 8", // the call number; RAX holds the result
        "pop rcx",
        "pop r11",
        "and r11, {rflags_keep}",
        "or r11, {rflags_set}",
        "pop rsp",
        "swapgs",
        "sysretq",
        "2:",
        "ud2",
        scratch = const USER_RSP_SCRATCH_OFFSET,
        kstack = const KERNEL_RSP_OFFSET,
        rip = const offset_of!(SyscallFrame, rip),
        rflags_keep = const !SYSRET_RFLAGS_CLEAR.bits() as i64,
        rflags_set = const RFlags::INTERRUPT_FLAG.bits(),
        dispatch = sym syscall_dispatch,
    )
}

/// Runs one system call with interrupts enabled and returns its result for RAX, with
/// interrupts disabled again (see the module documentation). If the call made a thread that
/// outranks this one ready on this core, this one is preempted first. A thread killed before
/// the call ends here at entry, before the call runs, holding nothing (spec §8.2: it ends at
/// its next kernel entry). If its process was killed during the call, it ends once the call
/// has returned and dropped everything it held.
extern "C" fn syscall_dispatch(frame: &mut SyscallFrame) -> i64 {
    // Killed while in user mode (say on another core, just as it made this call): it ends
    // now, so a killed thread never runs one more call (at the killed level, with its
    // effects) or reports anything but `Killed`. Interrupts are still off, nothing is held.
    // Suspended meanwhile: it stops here, before the call runs, until its job resumes.
    crate::sched::stop_if_suspended();
    crate::sched::exit_if_killed();
    // The frame is on this thread's kernel stack: from here on, an interrupt is an ordinary
    // kernel-mode interrupt.
    interrupts::enable();
    #[cfg(feature = "ktest")]
    crate::sched::set_in_syscall(true);
    let result = run(frame);
    #[cfg(feature = "ktest")]
    crate::sched::set_in_syscall(false);
    interrupts::disable();
    // A thread that outranks this one was queued on this core during the call.
    crate::sched::preempt_if_asked();
    // Its job suspended during the call (or the call's wait ended while it was): it stops
    // here, the call done and everything it held dropped, until the job resumes.
    crate::sched::stop_if_suspended();
    crate::sched::exit_if_killed();
    result
}

fn run(frame: &SyscallFrame) -> i64 {
    if frame.rip >= USER_TOP {
        // `syscall` was the last instruction below USER_TOP: the return address is not
        // canonical, so the thread cannot be resumed. `sysret` would have raised #GP (vector
        // 13) in ring 0 on that address, so the kill is recorded as a #GP.
        super::trap::kill_current_user_thread(13, frame.rip, None);
    }
    let args = [
        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
    ];
    crate::user::syscalls::dispatch(frame.rax, args)
}

/// Enters ring 3 at `rip` with stack pointer `rsp`, the three arguments in `rdi`, `rsi` and
/// `rdx`, interrupts enabled and every other general-purpose register zeroed. Never returns:
/// the thread comes back into the kernel only through `syscall` or a trap, on its kernel
/// stack's top.
///
/// # Safety
/// Interrupts must be disabled and the GS base must be the kernel's. The active address space
/// must be the thread's user address space, `rip` and `rsp` user addresses (below `USER_TOP`:
/// `iretq` to a non-canonical `rip` would fault in ring 0), and
/// `gdt::set_kernel_stack`/`PerCpu::kernel_rsp` must hold the running thread's kernel stack top.
#[unsafe(naked)]
pub unsafe extern "C" fn enter_user(rip: u64, rsp: u64, rdi: u64, rsi: u64, rdx: u64) -> ! {
    naked_asm!(
        // The `iretq` frame: SS, RSP, RFLAGS, CS, RIP.
        "push {ss}",
        "push rsi",
        "push {rflags}",
        "push {cs}",
        "push rdi",
        // The three arguments, from the third, fourth and fifth argument registers (`rdx`,
        // `rcx`, `r8`), each moved once its target has been read.
        "mov rdi, rdx",
        "mov rsi, rcx",
        "mov rdx, r8",
        "xor eax, eax",
        "xor ebx, ebx",
        "xor ecx, ecx",
        "xor ebp, ebp",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r11d, r11d",
        "xor r12d, r12d",
        "xor r13d, r13d",
        "xor r14d, r14d",
        "xor r15d, r15d",
        "swapgs",
        "iretq",
        ss = const gdt::USER_DS.0,
        cs = const gdt::USER_CS.0,
        rflags = const USER_RFLAGS,
    )
}
