//! Start an EL0 thread with a clean AAPCS64 register file.
use core::arch::asm;
/// # Safety
/// Caller installed the thread's address space, stack and user context.
pub unsafe fn enter_user(pc: u64, sp: u64, a: u64, b: u64, c: u64) -> ! {
    unsafe {
        asm!(
        "msr sp_el0, {sp}","msr elr_el1, {pc}",
        "msr spsr_el1, {state}","msr cpacr_el1, {fp}","isb",
        ".irp n,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30",
        "mov x\\n, xzr",".endr","eret",
        sp=in(reg)sp,pc=in(reg)pc,state=in(reg)0x340u64,fp=in(reg)0x300000u64,
        in("x0")a,in("x1")b,in("x2")c,options(noreturn))
    }
}
