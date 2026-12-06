//! Monotonic time since boot, based on the TSC.

use core::sync::atomic::{AtomicU64, Ordering};

const NANOS_PER_SEC: u128 = 1_000_000_000;

static TSC_HZ: AtomicU64 = AtomicU64::new(0);
static BOOT_TSC: AtomicU64 = AtomicU64::new(0);

pub fn rdtsc() -> u64 {
    // SAFETY: RDTSC has no memory effects and is available on every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Starts the clock. Uses the bootloader's TSC frequency, else calibrates against the PIT.
/// Returns the frequency in Hz and whether it came from the bootloader.
pub fn init() -> (u64, bool) {
    let (hz, from_limine) = match crate::boot::tsc_frequency() {
        Some(hz) if hz > 0 => (hz, true),
        _ => (
            crate::arch::x86_64::pit::calibrate_tsc_hz()
                .expect("no TSC frequency: Limine gave none and PIT calibration timed out"),
            false,
        ),
    };
    TSC_HZ.store(hz, Ordering::Relaxed);
    BOOT_TSC.store(rdtsc(), Ordering::Relaxed);
    (hz, from_limine)
}

/// Nanoseconds since [`init`] (0 before it ran).
pub fn nanos_since_boot() -> u64 {
    let hz = TSC_HZ.load(Ordering::Relaxed);
    if hz == 0 {
        return 0;
    }
    let ticks = rdtsc().wrapping_sub(BOOT_TSC.load(Ordering::Relaxed));
    (ticks as u128 * NANOS_PER_SEC / hz as u128) as u64
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(time_advances, {
        let a = nanos_since_boot();
        crate::arch::x86_64::pit::wait_ticks(1193); // ~1 ms on an independent clock
        let b = nanos_since_boot();
        assert!(b - a >= 500_000, "only {} ns elapsed", b - a);
    });

    ktest!(pit_calibration_close_to_limine, {
        let pit = crate::arch::x86_64::pit::calibrate_tsc_hz().expect("PIT calibration timed out");
        if let Some(l) = crate::boot::tsc_frequency() {
            let diff = pit.abs_diff(l);
            assert!(diff * 10 <= l, "PIT estimate {pit} Hz vs Limine {l} Hz");
        }
        assert!(pit > 0);
    });
}
