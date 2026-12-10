//! Trap entry: the `TrapFrame` layout, the per-vector entry stubs and the Rust dispatcher.
//!
//! Every vector 0–255 has a stub (generated below with `.rept`) that makes the stack uniform —
//! it pushes a dummy error code where the CPU pushes none, then the vector number — and jumps to
//! `sumi_trap_common` (`sumi_trap_paranoid` for NMI and #MC), which saves the 15
//! general-purpose registers so that the stack holds a [`TrapFrame`], switches the GS base if
//! needed, calls [`trap_dispatch`], restores the registers and returns with `iretq`.
//!
//! # GS base
//!
//! In the kernel, `IA32_GS_BASE` points at the core's `PerCpu`; in ring 3 it holds the user
//! value and the `PerCpu` pointer waits in `IA32_KERNEL_GS_BASE`. So a trap from ring 3 (saved
//! `CS & 3 != 0`) runs `swapgs` on entry and again just before its `iretq`; a trap from ring 0
//! does neither.
//!
//! An NMI is also how a panic stops the other cores (`smp::stop_other_cores`): once that has
//! begun, the NMI handler halts the core before anything else.
//!
//! NMI and #MC can also land in the few kernel instructions between a `swapgs` and the ring
//! change (the syscall entry and exit, the trap exit, `enter_user`), where the saved CS is ring
//! 0 but the user GS base is active. Their entry is therefore paranoid: it reads
//! `IA32_GS_BASE` and swaps if it is not a kernel-half address (the user GS base never is: the
//! kernel does not enable `wrgsbase`, and sets only lower-half values), and swaps back before
//! `iretq` exactly when it swapped on entry. Every other vector is either masked in those
//! windows (interrupts are off) or cannot occur there (no faulting instruction).
//!
//! That includes #DB, which therefore has no IST stack and takes the common entry: the kernel
//! never programs the debug registers (DR0–DR7), so no breakpoint can hit kernel code, and
//! single-stepping never reaches it. `syscall` clears TF through SFMASK, interrupt and
//! exception delivery clear it, and the `sysretq` path clears it from the user's RFLAGS (a
//! user TF can only trap after the return, in ring 3). Using debug registers in the kernel
//! would need an IST stack and the paranoid entry for #DB too.
//!
//! Every trap also clears `RFLAGS.AC` before running Rust: ring 3 can set AC, and a kernel
//! running with AC set would have SMAP switched off. `iretq` restores the interrupted value.
//!
//! # Exceptions
//!
//! An exception raised in ring 3 (other than NMI, #DF and #MC, which are not caused by the
//! code they interrupt) ends the faulting thread's process, and only that process (spec
//! §8.2): it is logged as `<process>: killed by <exception> at <rip>` (plus CR2 for #PF), the
//! thread ends with `ExitStatus::Killed { vector }`, and so does its process, unless it was
//! ending already; its other threads are killed (`sched::exit_killed`, and `process`'s "Life
//! and death"). That includes #MF (16) and #XM (19), a floating-point exception the thread
//! unmasked: its FPU/SSE state is its own (`fpu`), so the exception is its alone.
//!
//! One exception from ring 3 is not the thread's fault: a #PF on a page that is not present,
//! by an ordinary read or write, may be the first touch of a page of a fill-on-touch memory
//! object (invariant M8). The handler asks `user::fault::user_page_fault`, with interrupts
//! on (it takes the address-space lock, which sleeps, and may allocate): if the page was
//! filled the thread returns to ring 3 and runs the access again; if the job has no room for
//! the page the thread's process is killed as above, logged as `<process>: killed: page at
//! <cr2> over its job's memory budget` (`stack page at` for a page of its main stack,
//! invariant M10); anything else is the fault it looks like.
//!
//! Every other
//! exception but #BP is a kernel bug and panics (#MF and #XM included: the kernel is
//! soft-float and runs no instruction that raises them), with one exception: a kernel page
//! fault at a fault site of `uaccess` on a user address (below `USER_TOP`), with an error code
//! of an ordinary data access, resumes at that site's fixup, which returns `Fault` (see
//! `uaccess`). A kernel #BP is reported on serial (never through the log lock) and execution
//! continues.

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::registers::control::Cr2;

use super::percpu;
use super::serial::serial_println;
use crate::klog::kwarn;
use crate::sched;

/// The stack contents of an interrupted context, lowest address first.
///
/// `r15..rax` are pushed by the common entry, `vector` and `error_code` by the per-vector stub
/// (or `error_code` by the CPU), and `rip..ss` by the CPU. Handlers may modify it; the modified
/// values are restored on return.
#[repr(C)]
#[derive(Debug)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// The assembly below depends on this exact size (22 quadwords): 15 GPRs, vector, error code
// and the 5-quadword hardware frame.
const _: () = assert!(size_of::<TrapFrame>() == 22 * 8);
const _: () = assert!(core::mem::offset_of!(TrapFrame, cs) == 144);

// Vectors for which the CPU pushes an error code: #DF 8, #TS 10, #NP 11, #SS 12, #GP 13,
// #PF 14, #AC 17, #CP 21, #VC 29, #SX 30.
//
// Stack alignment: in 64-bit mode the CPU aligns RSP to 16 bytes before pushing its frame, and
// the frame is 22 * 8 = 176 bytes (a multiple of 16), so RSP is already 16-byte aligned at the
// `call`. The `and` makes that independent of how the frame was entered; RBX (callee-saved, and
// already saved in the frame) keeps the unaligned value across the call.
//
// The saved CS is at 144(%rsp) once the registers are pushed: 15 registers, vector, error code
// and RIP below it (the `offset_of!` assert below pins it).
core::arch::global_asm!(
    ".pushsection .rodata.sumi_trap_stubs, \"a\"",
    ".p2align 3",
    ".global sumi_trap_stubs",
    "sumi_trap_stubs:",
    ".popsection",
    "",
    ".pushsection .text.sumi_trap, \"ax\"",
    ".set sumi_vec, 0",
    ".rept 256",
    "1:",
    ".if (sumi_vec == 8) || (sumi_vec == 10) || (sumi_vec == 11) || (sumi_vec == 12) || (sumi_vec == 13) || (sumi_vec == 14) || (sumi_vec == 17) || (sumi_vec == 21) || (sumi_vec == 29) || (sumi_vec == 30)",
    ".else",
    "    pushq $0",
    ".endif",
    "    pushq $sumi_vec",
    ".if (sumi_vec == 2) || (sumi_vec == 18)", // NMI, #MC
    "    jmp sumi_trap_paranoid",
    ".else",
    "    jmp sumi_trap_common",
    ".endif",
    "    .pushsection .rodata.sumi_trap_stubs, \"a\"",
    "    .quad 1b",
    "    .popsection",
    "    .set sumi_vec, sumi_vec + 1",
    ".endr",
    "",
    // Saves the 15 general-purpose registers, completing the `TrapFrame`.
    ".macro sumi_save_gprs",
    "    pushq %rax",
    "    pushq %rbx",
    "    pushq %rcx",
    "    pushq %rdx",
    "    pushq %rsi",
    "    pushq %rdi",
    "    pushq %rbp",
    "    pushq %r8",
    "    pushq %r9",
    "    pushq %r10",
    "    pushq %r11",
    "    pushq %r12",
    "    pushq %r13",
    "    pushq %r14",
    "    pushq %r15",
    ".endm",
    "",
    // NMI and #MC: swap to the kernel GS base unless it is already active (IA32_GS_BASE's
    // high half, EDX after `rdmsr`, is negative for a kernel-half address).
    "sumi_trap_paranoid:",
    "    sumi_save_gprs",
    "    movl $0xc0000101, %ecx", // IA32_GS_BASE
    "    rdmsr",
    "    xorl %r12d, %r12d",
    "    testl %edx, %edx",
    "    js sumi_trap_run",
    "    swapgs",
    "    movl $1, %r12d",
    "    jmp sumi_trap_run",
    "",
    // Every other vector: from ring 3 (saved CS above the 15 registers, vector, error code
    // and RIP)? Switch to the kernel GS base.
    "sumi_trap_common:",
    "    sumi_save_gprs",
    "    xorl %r12d, %r12d",
    "    testb $3, 144(%rsp)",
    "    jz sumi_trap_run",
    "    swapgs",
    "    movl $1, %r12d",
    "",
    // R12 (callee-saved, and already saved in the frame) is 1 if the entry swapped GS.
    "sumi_trap_run:",
    "    cld",
    "    pushfq",
    "    andq $-0x40001, (%rsp)", // clear RFLAGS.AC (bit 18)
    "    popfq",
    "    movq %rsp, %rdi",
    "    movq %rsp, %rbx",
    "    andq $-16, %rsp",
    "    call {dispatch}",
    "    movq %rbx, %rsp",
    // Swapped on entry? Swap back (to the user GS base).
    "    testl %r12d, %r12d",
    "    jz 3f",
    "    swapgs",
    "3:",
    "    popq %r15",
    "    popq %r14",
    "    popq %r13",
    "    popq %r12",
    "    popq %r11",
    "    popq %r10",
    "    popq %r9",
    "    popq %r8",
    "    popq %rbp",
    "    popq %rdi",
    "    popq %rsi",
    "    popq %rdx",
    "    popq %rcx",
    "    popq %rbx",
    "    popq %rax",
    "    addq $16, %rsp", // drop vector and error code
    "    iretq",
    ".popsection",
    dispatch = sym trap_dispatch,
    options(att_syntax),
);

unsafe extern "C" {
    /// Entry address of the stub for each vector, in vector order (emitted by the `.rept` above).
    #[link_name = "sumi_trap_stubs"]
    static TRAP_STUBS: [u64; 256];
}

/// The entry address the IDT gate for `vector` must point to.
pub fn stub_address(vector: u8) -> u64 {
    // SAFETY: `sumi_trap_stubs` is an immutable, fully initialised table of 256 addresses.
    unsafe { TRAP_STUBS[usize::from(vector)] }
}

pub const NMI: u64 = 2;
pub const BREAKPOINT: u64 = 3;
pub const DOUBLE_FAULT: u64 = 8;
pub const PAGE_FAULT: u64 = 14;
pub const MACHINE_CHECK: u64 = 18;

/// Mnemonic and name of each architecturally defined exception (Intel SDM Vol. 3A, Table 6-1;
/// 28–30 are AMD-defined).
const EXCEPTIONS: [(&str, &str); 32] = [
    ("#DE", "divide error"),
    ("#DB", "debug"),
    ("NMI", "non-maskable interrupt"),
    ("#BP", "breakpoint"),
    ("#OF", "overflow"),
    ("#BR", "bound range exceeded"),
    ("#UD", "invalid opcode"),
    ("#NM", "device not available"),
    ("#DF", "double fault"),
    ("-", "coprocessor segment overrun"),
    ("#TS", "invalid TSS"),
    ("#NP", "segment not present"),
    ("#SS", "stack-segment fault"),
    ("#GP", "general protection"),
    ("#PF", "page fault"),
    ("-", "reserved"),
    ("#MF", "x87 floating-point error"),
    ("#AC", "alignment check"),
    ("#MC", "machine check"),
    ("#XM", "SIMD floating-point exception"),
    ("#VE", "virtualization exception"),
    ("#CP", "control protection exception"),
    ("-", "reserved"),
    ("-", "reserved"),
    ("-", "reserved"),
    ("-", "reserved"),
    ("-", "reserved"),
    ("-", "reserved"),
    ("#HV", "hypervisor injection exception"),
    ("#VC", "VMM communication exception"),
    ("#SX", "security exception"),
    ("-", "reserved"),
];

/// Number of #BP (`int3`) traps handled so far.
static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);

/// Called by the trap entry with interrupts disabled (all gates are interrupt gates).
///
/// After an interrupt's handler, the interrupted thread is preempted if this core queued a
/// thread that outranks it meanwhile (`sched::preempt_if_asked`).
///
/// An interrupt that came from ring 3 is a kernel entry of a user thread: if the thread's process
/// was killed meanwhile, the thread ends here instead of returning to ring 3 (in the state
/// [`kill_user_thread`] describes); if its job was suspended, it stops here first
/// (`sched::stop_if_suspended`), until the job resumes or the thread is killed. A kill from another
/// core sends a reschedule IPI to the thread's core, and the timer interrupts a spinning thread
/// every tick anyway, so a kill reaches even a thread that never makes a system call.
extern "C" fn trap_dispatch(frame: &mut TrapFrame) {
    if frame.vector < 32 {
        exception(frame);
    } else {
        super::idt::dispatch(frame);
        // A thread that outranks the interrupted one was queued here meanwhile.
        sched::preempt_if_asked();
        if frame.cs & 3 == 3 {
            // Its job suspended (a suspend sends the same IPI a kill does): it stops here,
            // before it returns to ring 3, until the job resumes.
            sched::stop_if_suspended();
            sched::exit_if_killed();
        }
    }
}

fn exception(frame: &mut TrapFrame) {
    // A panic on another core stops this one with an NMI: it halts here for good.
    if frame.vector == NMI {
        super::smp::halt_if_stopping();
    }
    // Read CR2 first: a fault taken while reporting would overwrite it.
    let cr2 = (frame.vector == PAGE_FAULT).then(Cr2::read_raw);
    let (mnemonic, name) = EXCEPTIONS[frame.vector as usize];
    // NMI and #MC report the hardware, not the interrupted code; #DF is an abort whose saved
    // context is undefined. Every other exception from ring 3 is the user thread's fault.
    let from_user = frame.cs & 3 == 3;
    if from_user
        && let Some(cr2) = cr2
        && frame.error_code & !(PF_WRITE | PF_USER) == 0
        && frame.error_code & PF_USER != 0
    {
        // A page that is not present, touched by an ordinary read or write of the program:
        // the first touch of a fill-on-touch page, perhaps (see "Exceptions").
        if touch(cr2, frame.error_code) {
            return;
        }
    }
    if from_user && !matches!(frame.vector, NMI | DOUBLE_FAULT | MACHINE_CHECK) {
        kill_user_thread(frame, cr2);
    }
    // A kernel access to user memory through `uaccess` that faulted (another thread unmapped
    // the page, say): resume at its fixup, which returns `Fault`. Nothing else is resumed.
    if let Some(cr2) = cr2
        && !from_user
        && let Some(fixup) = super::uaccess::fixup(frame.rip, cr2, frame.error_code)
    {
        frame.rip = fixup;
        return;
    }
    if frame.vector == BREAKPOINT {
        BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
        // Serial only, without the log lock: an `int3` in code that holds it (the console,
        // say) would otherwise deadlock.
        serial_println!("trap: {mnemonic} {name} at rip {:#x}", frame.rip);
        return;
    }
    // Fatal exceptions are reported through the panic message alone: the panic handler writes to
    // serial without a lock and to the screen with `try_lock`, so the report cannot deadlock even
    // if the fault happened while the log lock was held.
    let core = OnCore(percpu::try_current().map(|cpu| cpu.index()));
    match cr2 {
        Some(cr2) => panic!(
            "{mnemonic} {name}{core} at rip {:#x}, error code {:#x}, cr2 {cr2:#x}\n{frame}",
            frame.rip, frame.error_code
        ),
        None => panic!(
            "{mnemonic} {name}{core} at rip {:#x}, error code {:#x}\n{frame}",
            frame.rip, frame.error_code
        ),
    }
}

/// Page-fault error code: the access was a write. The one definition: `user::fault` reads
/// the same bit of the error code this handler passes on.
pub(crate) const PF_WRITE: u64 = 1 << 1;
/// Page-fault error code: the access was made in user mode. With every bit but these two
/// clear, the page was not present (bit 0) and the access was a plain data read or write: no
/// reserved bit in the page tables, no instruction fetch, no protection key, no shadow stack.
const PF_USER: u64 = 1 << 2;

/// Answers a ring-3 page fault on a page that is not present (`error_code` has at most the
/// write and user bits) at `cr2`: `true` if the page is there now and the thread should run
/// the access again; `false` if this is a fault like any other. If the page could be filled
/// but its job has no room for it, the thread's process is killed here (see "Exceptions"),
/// and this does not return.
///
/// It runs as a system call does (`syscall_dispatch`): on the thread's own kernel stack (#PF
/// has no IST stack), with interrupts on for the fill, since that takes the address-space
/// lock, which sleeps; then, with interrupts off again, what any return to ring 3 does first
/// (preempt, stop if suspended, end if killed). The thread may have moved to another core
/// meanwhile, as after any preemption in a trap.
fn touch(cr2: u64, error_code: u64) -> bool {
    use crate::user::fault::{FaultKill, user_page_fault};
    x86_64::instructions::interrupts::enable();
    let result = user_page_fault(cr2, error_code);
    x86_64::instructions::interrupts::disable();
    match result {
        Ok(()) => {
            sched::preempt_if_asked();
            sched::stop_if_suspended();
            sched::exit_if_killed();
            true
        }
        Err(FaultKill::NotFillable) => false,
        Err(FaultKill::OverBudget { stack }) => {
            {
                // `exit_killed` never returns, so no `Arc<Process>` may be live across it:
                // the reference is dropped at the end of this block.
                let process = sched::current_process().expect("ring-3 fault in a kernel thread");
                let process = &process.name;
                // The main stack's pages are named as such: the usual way to get here is a
                // recursion too deep for the job.
                let what = if stack { "stack page" } else { "page" };
                kwarn!(
                    tag: "user",
                    "{process}: killed: {what} at {cr2:#x} over its job's memory budget"
                );
            }
            sched::exit_killed(PAGE_FAULT as u32)
        }
    }
}

/// ` on core <n>` in a fatal exception report; nothing before the core's per-CPU data exists.
struct OnCore(Option<u32>);

impl fmt::Display for OnCore {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            Some(index) => write!(f, " on core {index}"),
            None => Ok(()),
        }
    }
}

/// Ends the running user thread, which raised the exception in `frame` in ring 3, and its
/// process.
///
/// This exits from trap context in the same state as the `exit` system call does from
/// `syscall_entry`: the kernel GS base is active (the trap entry ran `swapgs`), interrupts are
/// disabled, and we are on the thread's own kernel stack, whose top the TSS and the per-CPU
/// data point at. The trap frame left on that stack is never returned through; the stack is
/// freed when the thread is reaped. Ring 3 holds no kernel locks, so logging is safe here.
fn kill_user_thread(frame: &TrapFrame, cr2: Option<u64>) -> ! {
    kill_current_user_thread(frame.vector as u32, frame.rip, cr2)
}

/// Logs `<process>: killed by <exception> at <rip>` (plus CR2 for #PF) and ends the running user
/// thread with `Killed { vector }`, and with it its process (see "Exceptions"). The state
/// requirements are those of [`kill_user_thread`].
pub(super) fn kill_current_user_thread(vector: u32, rip: u64, cr2: Option<u64>) -> ! {
    let (mnemonic, name) = EXCEPTIONS[vector as usize];
    {
        // `exit` never returns, so no `Arc<Process>` may be live across it (it would never be
        // dropped, leaking the process): the reference is dropped at the end of this block.
        let process = sched::current_process().expect("ring-3 exception in a kernel thread");
        let process = &process.name;
        match cr2 {
            Some(cr2) => kwarn!(
                tag: "user",
                "{process}: killed by {mnemonic} {name} at {rip:#x}, cr2 {cr2:#x}"
            ),
            None => kwarn!(tag: "user", "{process}: killed by {mnemonic} {name} at {rip:#x}"),
        }
    }
    sched::exit_killed(vector)
}

impl fmt::Display for TrapFrame {
    /// Register dump, four registers per line.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let regs = [
            ("rax", self.rax),
            ("rbx", self.rbx),
            ("rcx", self.rcx),
            ("rdx", self.rdx),
            ("rsi", self.rsi),
            ("rdi", self.rdi),
            ("rbp", self.rbp),
            ("rsp", self.rsp),
            ("r8", self.r8),
            ("r9", self.r9),
            ("r10", self.r10),
            ("r11", self.r11),
            ("r12", self.r12),
            ("r13", self.r13),
            ("r14", self.r14),
            ("r15", self.r15),
            ("rip", self.rip),
            ("rflags", self.rflags),
            ("cs", self.cs),
            ("ss", self.ss),
        ];
        for (i, (name, value)) in regs.iter().enumerate() {
            let sep = if i % 4 == 3 || i == regs.len() - 1 {
                "\n"
            } else {
                "  "
            };
            write!(f, "{name:>6}={value:016x}{sep}")?;
        }
        Ok(())
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(breakpoint_returns, {
        let before = BREAKPOINTS.load(Ordering::SeqCst);
        // Not `nomem`: the handler changes BREAKPOINTS, which must be re-read afterwards.
        // SAFETY: the #BP handler counts the trap and returns to the next instruction.
        unsafe {
            core::arch::asm!("int3");
            core::arch::asm!("int3");
        }
        assert_eq!(BREAKPOINTS.load(Ordering::SeqCst) - before, 2);
    });

    ktest!(stubs_are_distinct, {
        for v in 1..=255u8 {
            assert_ne!(stub_address(v), stub_address(v - 1));
        }
    });

    ktest!(should_panic(expected = "#DF double fault") double_fault_on_ist, {
        // With RSP pointing at unmapped memory, the push faults (#PF) and delivering that #PF
        // faults again on the same stack: #DF. Its gate switches to IST1, so the handler runs
        // and panics ("double fault") instead of the CPU triple-faulting.
        // SAFETY: deliberately faults; the #DF handler panics and never returns here.
        unsafe { core::arch::asm!("mov rsp, 0x10000", "push rax", options(noreturn)) };
    });

    // An NMI in the few kernel instructions after a `swapgs` towards ring 3 (here: an `int 2`
    // right after one) finds the user GS base with a ring-0 CS. The NMI entry must switch to
    // the kernel GS base anyway: the panic message names the core, read from per-CPU data
    // (whichever core the test runs on; without per-CPU data it would name none).
    ktest!(should_panic(expected = "NMI non-maskable interrupt on core ") nmi_in_swapgs_window_finds_percpu, {
        x86_64::instructions::interrupts::disable();
        // SAFETY: deliberately enters the NMI gate with the user GS base (0) active; the
        // handler panics and never returns here.
        unsafe { core::arch::asm!("swapgs", "int 2", options(noreturn)) };
    });

    ktest!(should_panic(expected = "error code 0x0, cr2 0xdead0000") page_fault_panics, {
        // The lower half is unmapped (Limine maps only the HHDM and the kernel in the upper half).
        // SAFETY: deliberately faults; the #PF handler panics and never returns here.
        unsafe { core::ptr::read_volatile(0xdead_0000 as *const u64) };
    });
}
