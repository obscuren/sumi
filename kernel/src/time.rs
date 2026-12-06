//! Monotonic time since boot, based on the TSC.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const NANOS_PER_SEC: u128 = 1_000_000_000;

static TICKS: AtomicU64 = AtomicU64::new(0);
/// The tick hook as a `fn()` address; 0 = none.
static TICK_HOOK: AtomicUsize = AtomicUsize::new(0);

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

/// Timer interrupts since the APIC timer started.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Installs the (single) hook run on every timer tick, in interrupt context after EOI.
/// Replaces any earlier hook. The hook runs with interrupts disabled and may context-switch.
pub fn on_tick(f: fn()) {
    TICK_HOOK.store(f as usize, Ordering::Release);
}

/// Called by the timer interrupt handler: counts the tick.
pub(crate) fn count_tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Called by the timer interrupt handler after EOI: runs the hook, if any.
pub(crate) fn run_tick_hook() {
    let addr = TICK_HOOK.load(Ordering::Acquire);
    if addr != 0 {
        // SAFETY: the only non-zero values stored are `fn()` pointers (see `on_tick`).
        let f: fn() = unsafe { core::mem::transmute::<usize, fn()>(addr) };
        f();
    }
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

    ktest!(timer_ticks, {
        use x86_64::instructions::interrupts;
        let was_enabled = interrupts::are_enabled();
        interrupts::enable();
        let t0 = ticks();
        let start = nanos_since_boot();
        while nanos_since_boot() - start < 100_000_000 {
            core::hint::spin_loop();
        }
        let n = ticks() - t0;
        if !was_enabled {
            interrupts::disable();
        }
        assert!(n >= 5, "only {n} timer ticks in 100 ms");
    });
}
