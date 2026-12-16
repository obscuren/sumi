//! Raises a floating-point exception in ring 3, for a kernel test of the user-fault path:
//! unmasks divide-by-zero and divides by zero. With `x87` in its bootstrap it does so on the
//! x87 unit (`fdivp`, reported as #MF at the next `fwait`); otherwise with SSE (`divss`, #XM).
//! Either way the kernel kills it.
//!
//! If it survives, it exits with 2 when the divide only set MXCSR's divide-by-zero flag (ZE)
//! without raising #XM: QEMU's TCG emulation never delivers #XM, it only records the flag. Any
//! other survival exits with 1.
#![no_std]
#![no_main]

use core::arch::asm;

#[cfg(target_arch = "aarch64")]
use sumi_rt as _;
#[cfg(target_arch = "x86_64")]
use sumi_rt::bootstrap;

/// MXCSR's divide-by-zero flag (ZE) and mask (ZM).
#[cfg(target_arch = "x86_64")]
const MXCSR_ZE: u32 = 1 << 2;
#[cfg(target_arch = "x86_64")]
const MXCSR_ZM: u32 = 1 << 9;

#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("x87").is_some() {
        // The x87 control word after `FNINIT` with ZM (bit 2) clear.
        let control: u16 = 0x037F & !(1 << 2);
        // SAFETY: changes only x87 state, which this soft-float program never uses otherwise.
        unsafe {
            asm!(
                "fninit",
                "fldcw word ptr [{c}]",
                "fld1",
                "fldz",
                "fdivp st(1), st",
                "fwait",
                c = in(reg) &control,
                options(nostack),
            )
        };
        return 1;
    }
    // MXCSR at reset with ZM clear.
    let control: u32 = 0x1F80 & !MXCSR_ZM;
    let mut after = 0u32;
    // SAFETY: changes only MXCSR, XMM0 and XMM1, which this soft-float program never uses
    // otherwise, and writes `after`.
    unsafe {
        asm!(
            "ldmxcsr dword ptr [{c}]",
            "mov eax, 0x3f800000", // 1.0f32
            "movd xmm0, eax",
            "xorps xmm1, xmm1",
            "divss xmm0, xmm1",
            "stmxcsr dword ptr [{a}]",
            c = in(reg) &control,
            a = in(reg) &mut after,
            out("eax") _,
            options(nostack),
        )
    };
    if after & MXCSR_ZE != 0 { 2 } else { 1 }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
fn main() -> i64 {
    let after: u64;
    // SAFETY: this test process deliberately enables divide-by-zero traps.
    // Implementations without trapping support still set DZC in FPSR.
    unsafe {
        asm!("msr fpsr,xzr","msr fpcr,{enable}","isb","fmov s0,#1.0",
             "fmov s1,wzr","fdiv s0,s0,s1","mrs {after},fpsr",
             enable=in(reg)1u64<<9,after=out(reg)after,out("v0") _,out("v1") _,options(nostack));
    }
    if after & 2 != 0 { 2 } else { 1 }
}
