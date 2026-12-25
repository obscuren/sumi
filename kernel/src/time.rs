//! Monotonic time since boot, based on the architecture counter, and the timer ticks.

use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use crate::arch::percpu;

/// Scheduler tick rate shared by all timer backends.
pub const TIMER_HZ: u32 = 250;

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// The tick hook, a `fn()` as a pointer; null = none.
static TICK_HOOK: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// The counter frequency; 0 until [`init`] ran. Published after [`BOOT_COUNTER`] (see `init`).
static COUNTER_HZ: AtomicU64 = AtomicU64::new(0);
static BOOT_COUNTER: AtomicU64 = AtomicU64::new(0);

pub use crate::arch::clock::counter as rdtsc;

/// Starts the monotonic clock. Returns its rate in Hz and where that comes from. The rate holds
/// until the machine is switched off, so on x86 no single measurement decides it
/// (`sumi_calibrate`).
pub fn init() -> (u64, crate::arch::clock::Basis) {
    let (hz, basis) = crate::arch::clock::frequency();
    BOOT_COUNTER.store(rdtsc(), Ordering::Relaxed);
    // Release, paired with the Acquire in `nanos_since_boot`: whoever sees the frequency sees
    // the boot TSC too, so no core ever measures from a boot TSC of 0.
    COUNTER_HZ.store(hz, Ordering::Release);
    (hz, basis)
}

/// The rate of the counter in Hz (0 before [`init`] ran).
#[cfg(target_arch = "x86_64")]
pub fn counter_hz() -> u64 {
    COUNTER_HZ.load(Ordering::Acquire)
}

/// A deadline for a loop that spins with interrupts off (the panic path's waits), which ends
/// even if the clock is not running yet (a panic before [`init`]): `ns` after it was made by
/// the clock, or after `ns / min_ns_per_spin` checks, whichever comes first. `min_ns_per_spin`
/// is the least one turn of the caller's loop can take, so with the clock running the count
/// never ends the wait early; without it the wait still ends, only later or sooner.
pub struct SpinDeadline {
    begin: u64,
    ns: u64,
    spins_left: u64,
}

impl SpinDeadline {
    pub fn after(ns: u64, min_ns_per_spin: u64) -> Self {
        SpinDeadline {
            begin: nanos_since_boot(),
            ns,
            spins_left: ns / min_ns_per_spin.max(1),
        }
    }

    /// Whether the deadline has passed; counts one turn of the caller's loop.
    pub fn passed(&mut self) -> bool {
        if self.spins_left == 0 {
            return true;
        }
        self.spins_left -= 1;
        self.elapsed_ns() >= self.ns
    }

    /// Nanoseconds since it was made, by the clock (0 while the clock is not running).
    pub fn elapsed_ns(&self) -> u64 {
        nanos_since_boot().saturating_sub(self.begin)
    }
}

/// Nanoseconds since [`init`] (0 before it ran).
///
/// Every core reads its own counter, which is assumed invariant and synchronised across cores
/// (`smp` warns about a core whose clock reads behind core 0's when it starts). A core whose
/// counter reads slightly below core 0's boot value gets 0, not a wrapped-around huge value, so the
/// clock never jumps far ahead and back.
pub fn nanos_since_boot() -> u64 {
    let hz = COUNTER_HZ.load(Ordering::Acquire);
    if hz == 0 {
        return 0;
    }
    let ticks = rdtsc().saturating_sub(BOOT_COUNTER.load(Ordering::Relaxed));
    (ticks as u128 * NANOS_PER_SEC / hz as u128) as u64
}

/// Timer interrupts core 0 has taken since its local timer started: "250 Hz since boot". Every
/// core counts its own (`PerCpu::ticks`). 0 before core 0's per-CPU data exists.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn ticks() -> u64 {
    percpu::get(0).map_or(0, |core0| core0.ticks())
}

/// Installs the (single) hook run on every timer tick of every core, in interrupt context
/// after EOI. Replaces any earlier hook. The hook runs with interrupts disabled and may
/// context-switch.
pub fn on_tick(f: fn()) {
    TICK_HOOK.store(f as *mut (), Ordering::Release);
}

/// The cores whose tick hook is paused ([`pause_tick_hook_here`], ktest builds), by bit.
#[cfg(feature = "ktest")]
static PAUSED: AtomicU64 = AtomicU64::new(0);

/// Pauses the tick hook on the running core until dropped (ktest builds): its ticks are still
/// counted, but run neither the scheduler's preemption nor its timer queue. Every other core
/// keeps its hook. Restores the core it paused even if the thread has moved meanwhile.
#[cfg(feature = "ktest")]
pub struct TickHookPaused {
    core: u32,
}

/// Pauses the running core's tick hook (see [`TickHookPaused`]).
#[cfg(feature = "ktest")]
pub fn pause_tick_hook_here() -> TickHookPaused {
    use crate::arch::interrupts;
    let core = interrupts::without_interrupts(percpu::index);
    let was = PAUSED.fetch_or(1 << core, Ordering::SeqCst);
    assert_eq!(
        was & 1 << core,
        0,
        "time: core {core}'s tick hook paused twice"
    );
    TickHookPaused { core }
}

#[cfg(feature = "ktest")]
impl TickHookPaused {
    /// The core whose hook is paused.
    pub fn core(&self) -> u32 {
        self.core
    }
}

#[cfg(feature = "ktest")]
impl Drop for TickHookPaused {
    fn drop(&mut self) {
        PAUSED.fetch_and(!(1 << self.core), Ordering::SeqCst);
    }
}

/// Called by the timer interrupt handler: counts the tick on the running core.
pub(crate) fn count_tick() {
    percpu::current().count_tick();
}

/// Called by the timer interrupt handler after EOI: runs the hook, if any.
pub(crate) fn run_tick_hook() {
    #[cfg(feature = "ktest")]
    if PAUSED.load(Ordering::SeqCst) & 1 << percpu::index() != 0 {
        return;
    }
    let hook = TICK_HOOK.load(Ordering::Acquire);
    if !hook.is_null() {
        // SAFETY: the only non-null values stored are `fn()` pointers (see `on_tick`), and a
        // `fn()` has the size and representation of a pointer.
        let f = unsafe { core::mem::transmute::<*mut (), fn()>(hook) };
        f();
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(time_advances, {
        let a = nanos_since_boot();
        #[cfg(target_arch = "aarch64")]
        {
            let start = crate::arch::clock::counter();
            let ticks = crate::arch::clock::frequency().0 / 1000;
            while crate::arch::clock::counter().wrapping_sub(start) < ticks {
                core::hint::spin_loop()
            }
        }
        #[cfg(target_arch = "x86_64")]
        crate::arch::pit::wait_ticks(1193); // ~1 ms on an independent clock
        let elapsed = nanos_since_boot().saturating_sub(a);
        assert!(elapsed >= 500_000, "only {elapsed} ns elapsed");
    });

    #[cfg(target_arch = "aarch64")]
    ktest!(arm_timer_frequency, {
        let hz = crate::arch::clock::frequency().0;
        assert!(hz >= 1_000_000);
        assert!(hz / TIMER_HZ as u64 > 0);
    });
    #[cfg(target_arch = "x86_64")]
    ktest!(the_clock_runs_at_the_rate_of_the_pit, {
        use sumi_calibrate::Measured;
        // On a busy host the rounds may need another try. A rate that they agree on must be right.
        let agreed = (0..3).find_map(|_| match crate::arch::pit::measure_tsc() {
            Measured::Agreed(rate) => Some(rate),
            _ => None,
        });
        let Some(rate) = agreed else {
            panic!("the rounds do not agree");
        };
        let (pit, hz) = (rate.tsc_hz(crate::arch::pit::PIT_HZ), counter_hz());
        assert!(
            pit.abs_diff(hz) <= hz / 50,
            "PIT {pit} Hz, the clock {hz} Hz"
        );
    });

    ktest!(timer_ticks, {
        use crate::arch::interrupts;
        let was_enabled = interrupts::are_enabled();
        interrupts::enable();
        let t0 = ticks();
        let start = nanos_since_boot();
        while nanos_since_boot().saturating_sub(start) < 100_000_000 {
            core::hint::spin_loop();
        }
        let n = ticks().saturating_sub(t0);
        if !was_enabled {
            interrupts::disable();
        }
        assert!(n >= 5, "only {n} timer ticks in 100 ms");
        // 25 expected at 250 Hz; anything far above means the timer runs too fast.
        assert!(n <= 5 * 25 + 5, "{n} timer ticks in 100 ms");
    });

    ktest!(ticks_are_per_core, {
        use crate::arch::interrupts;
        use crate::arch::percpu;
        // Counts the ticks of the core the test starts on. (It reads that core's counter even
        // if the thread moves meanwhile: a fixed core, not "the current one".)
        let core = interrupts::without_interrupts(percpu::index);
        let ticks = || percpu::get(core).expect("the core is up").ticks();
        let t0 = ticks();
        let start = nanos_since_boot();
        while nanos_since_boot().saturating_sub(start) < 100_000_000 {
            core::hint::spin_loop();
        }
        let n = ticks().saturating_sub(t0);
        assert!(n >= 5, "core {core}: only {n} timer ticks in 100 ms");
        // `time::ticks()` is core 0's count.
        let core0 = percpu::get(0).expect("core 0 is up");
        let before = core0.ticks();
        let t = super::ticks();
        let after = core0.ticks();
        assert!(before <= t && t <= after, "{before} <= {t} <= {after}");
    });
}
