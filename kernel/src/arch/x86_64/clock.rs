pub fn counter() -> u64 {
    // SAFETY: RDTSC has no memory effects and is available on every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn frequency() -> (u64, bool) {
    match crate::boot::tsc_frequency() {
        Some(hz) if hz > 0 => (hz, true),
        _ => (
            super::pit::calibrate_tsc_hz()
                .expect("no TSC frequency: Limine gave none and PIT calibration timed out"),
            false,
        ),
    }
}
