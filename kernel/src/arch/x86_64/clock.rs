pub use sumi_calibrate::Basis;

pub fn counter() -> u64 {
    // SAFETY: RDTSC has no memory effects and is available on every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// The TSC, read after everything before it has ended and before anything after it begins.
pub fn fenced_tsc() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: LFENCE (SSE2, on every x86_64 CPU) and RDTSC change nothing but the two registers.
    unsafe {
        core::arch::asm!(
            "lfence",
            "rdtsc",
            "lfence",
            out("eax") low,
            out("edx") high,
            options(nostack, preserves_flags),
        );
    }
    (u64::from(high) << 32) | u64::from(low)
}

/// The rate of the TSC in Hz and where it comes from. The bootloader reads it from the processor
/// (CPUID leaf 0x15) if it can and measures it otherwise, in a way we do not know, so it is always
/// measured here as well. Never fails: a machine without a usable PIT goes on with what there is.
pub fn frequency() -> (u64, Basis) {
    sumi_calibrate::choose(
        crate::boot::tsc_frequency(),
        super::pit::measure_tsc(),
        super::pit::PIT_HZ,
    )
}
