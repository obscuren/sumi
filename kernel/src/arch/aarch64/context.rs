//! EL1 context switch for the soft-float kernel. EL0's full vector state is
//! owned separately by UserContext, never by the kernel's call frames.
use core::arch::{asm, naked_asm};

/// # Safety
/// IRQs are masked. Both stacks remain mapped. old_sp is writable and new_sp
/// was produced by switch or init_stack. The caller serializes stack ownership.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(old_sp: *mut u64, new_sp: u64) {
    naked_asm!(
        "sub sp, sp, #112",
        "stp x19,x20,[sp,#0]",
        "stp x21,x22,[sp,#16]",
        "stp x23,x24,[sp,#32]",
        "stp x25,x26,[sp,#48]",
        "stp x27,x28,[sp,#64]",
        "stp x29,x30,[sp,#80]",
        "mrs x9,daif",
        "stp x18,x9,[sp,#96]",
        "mov x9,sp",
        "str x9,[x0]",
        "mov sp,x1",
        "ldp x19,x20,[sp,#0]",
        "ldp x21,x22,[sp,#16]",
        "ldp x23,x24,[sp,#32]",
        "ldp x25,x26,[sp,#48]",
        "ldp x27,x28,[sp,#64]",
        "ldp x29,x30,[sp,#80]",
        "ldp x18,x9,[sp,#96]",
        "add sp,sp,#112",
        "msr daif,x9",
        "ret"
    )
}

#[unsafe(naked)]
unsafe extern "C" fn trampoline() -> ! {
    naked_asm!("mov x0,x19", "blr x20", "brk #0")
}

/// # Safety
/// The caller owns an unused, writable kernel stack ending at top.
pub unsafe fn init_stack(
    top: super::stack_pages::VirtAddr,
    start: extern "C" fn(usize) -> !,
    arg: usize,
) -> u64 {
    let top = top.as_u64();
    assert_eq!(top & 15, 0);
    let mut frame = [0u64; 14];
    frame[0] = arg as u64;
    frame[1] = start as *const () as u64;
    frame[11] = trampoline as *const () as u64;
    frame[13] = 0x3c0;
    let sp = top - size_of_val(&frame) as u64;
    unsafe {
        (sp as *mut [u64; 14]).write(frame);
    }
    sp
}

#[repr(C, align(16))]
#[derive(Default, PartialEq, Eq)]
pub struct UserContext {
    vectors: [u128; 32],
    fpcr: u64,
    fpsr: u64,
    tp: u64,
    tp_ro: u64,
}

impl UserContext {
    pub fn new() -> Option<Self> {
        Some(Self::default())
    }
    /// Sumi's thread-pointer operation uses TPIDR_EL0 on AArch64.
    pub fn set_fs_base(&mut self, base: u64) {
        self.tp = base;
        unsafe { asm!("msr tpidr_el0,{}",in(reg)base,options(nostack)) };
    }

    pub fn save(&mut self) {
        // SAFETY: the aligned region spans 32 Q registers. Kernel code uses
        // soft-float. No Rust instruction may use SIMD between save and restore.
        unsafe {
            asm!(
                ".arch_extension fp",
                "stp q0,q1, [{base},#0]",
                "stp q2,q3, [{base},#32]",
                "stp q4,q5, [{base},#64]",
                "stp q6,q7, [{base},#96]",
                "stp q8,q9, [{base},#128]",
                "stp q10,q11, [{base},#160]",
                "stp q12,q13, [{base},#192]",
                "stp q14,q15, [{base},#224]",
                "stp q16,q17, [{base},#256]",
                "stp q18,q19, [{base},#288]",
                "stp q20,q21, [{base},#320]",
                "stp q22,q23, [{base},#352]",
                "stp q24,q25, [{base},#384]",
                "stp q26,q27, [{base},#416]",
                "stp q28,q29, [{base},#448]",
                "stp q30,q31, [{base},#480]",
                "mrs {fpcr},fpcr","mrs {fpsr},fpsr",
                "mrs {tp},tpidr_el0","mrs {ro},tpidrro_el0",
                ".arch_extension nofp",
                base=in(reg)self.vectors.as_mut_ptr(),fpcr=out(reg)self.fpcr,
                fpsr=out(reg)self.fpsr,tp=out(reg)self.tp,ro=out(reg)self.tp_ro,
                options(nostack)
            );
        }
    }

    pub fn restore(&self) {
        // SAFETY: as for save. TPIDR_EL1 is core-local and remains untouched.
        unsafe {
            asm!(
                ".arch_extension fp",
                "ldp q0,q1, [{base},#0]",
                "ldp q2,q3, [{base},#32]",
                "ldp q4,q5, [{base},#64]",
                "ldp q6,q7, [{base},#96]",
                "ldp q8,q9, [{base},#128]",
                "ldp q10,q11, [{base},#160]",
                "ldp q12,q13, [{base},#192]",
                "ldp q14,q15, [{base},#224]",
                "ldp q16,q17, [{base},#256]",
                "ldp q18,q19, [{base},#288]",
                "ldp q20,q21, [{base},#320]",
                "ldp q22,q23, [{base},#352]",
                "ldp q24,q25, [{base},#384]",
                "ldp q26,q27, [{base},#416]",
                "ldp q28,q29, [{base},#448]",
                "ldp q30,q31, [{base},#480]",
                "msr fpcr,{fpcr}","msr fpsr,{fpsr}",
                "msr tpidr_el0,{tp}","msr tpidrro_el0,{ro}",
                ".arch_extension nofp",
                base=in(reg)self.vectors.as_ptr(),fpcr=in(reg)self.fpcr,
                fpsr=in(reg)self.fpsr,tp=in(reg)self.tp,ro=in(reg)self.tp_ro,
                options(nostack,readonly)
            );
        }
    }
}

#[cfg(arm_boot_check)]
static mut PRIMARY_SP: u64 = 0;
#[cfg(arm_boot_check)]
static mut SECOND_SP: u64 = 0;
#[cfg(arm_boot_check)]
const ROUNDS: usize = 64;

#[cfg(arm_boot_check)]
extern "C" fn worker(cookie: usize) -> ! {
    assert_eq!(cookie, 0xaced);
    let mut expected = UserContext {
        tp: 0x10000,
        fpcr: 1 << 22,
        fpsr: 2,
        ..Default::default()
    };
    for (i, q) in expected.vectors.iter_mut().enumerate() {
        *q = ((i as u128 + 1) << 96) | (i as u128 + 1);
    }
    for _ in 0..ROUNDS {
        expected.restore();
        let mut observed = UserContext::default();
        observed.save();
        assert!(observed == expected);
        // SAFETY: only the bootstrap core accesses these contexts.
        unsafe {
            switch(&raw mut SECOND_SP, PRIMARY_SP);
        }
    }
    panic!("worker resumed after final round")
}

/// # Safety
/// Run once on the BSP after installing SP_EL1, with interrupts disabled.
#[cfg(arm_boot_check)]
pub unsafe fn check() {
    // SAFETY: enable scalar FP and SIMD access for EL1 and EL0. Reset the
    // complete state before the first user instruction to avoid firmware leaks.
    unsafe {
        asm!("msr cpacr_el1,{}","isb",in(reg)0x300000u64);
        let stack = crate::mm::kstack::alloc().expect("context stack");
        let top = stack.top().as_u64();
        super::stack_pages::check(top, true);
        SECOND_SP = init_stack(stack.top(), worker, 0xaced);
        let clean = UserContext::default();
        for _ in 0..ROUNDS {
            clean.restore();
            switch(&raw mut PRIMARY_SP, SECOND_SP);
            assert!(!super::interrupts::are_enabled());
            let mut observed = UserContext::default();
            observed.save();
            assert_eq!(observed.tp, 0x10000);
            assert_eq!(observed.vectors[31], (32u128 << 96) | 32);
        }
        clean.restore();
        crate::mm::kstack::free(stack);
        super::stack_pages::check(top, false);
    }
}

/// ARM permits implementations to make the FPCR trap enables read-only zero.
/// Probe the actual bit without exposing a modified FPCR to another thread.
#[cfg(feature = "ktest")]
pub fn traps_divide_by_zero() -> bool {
    let _irq = crate::sync::IrqOff::new();
    let enabled: u64;
    // SAFETY: restore the original state before leaving this assembly block.
    unsafe {
        core::arch::asm!(".arch_extension fp","mrs {old},fpcr","msr fpcr,{mask}","isb","mrs {value},fpcr","msr fpcr,{old}","isb",".arch_extension nofp",
        old=out(reg)_,mask=in(reg)1u64<<9,value=out(reg)enabled,options(nostack));
    }
    enabled & (1 << 9) != 0
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(new_area_holds_the_default_state, {
        super::super::interrupts::without_interrupts(|| {
            let mut original = UserContext::default();
            original.save();
            UserContext::new().unwrap().restore();
            let mut observed = UserContext::default();
            observed.save();
            original.restore();
            assert!(observed == UserContext::default());
        });
    });
}
