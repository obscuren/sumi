//! 8254 PIT channel 2 in one-shot mode, the reference that the TSC is measured against.

use sumi_calibrate::{Counter, Measured, Sample};
use x86_64::instructions::port::Port;

use super::clock::fenced_tsc;

/// PIT input clock in Hz.
pub const PIT_HZ: u64 = 1_193_182;
const CHANNEL2_DATA: u16 = 0x42;
const COMMAND: u16 = 0x43;
const GATE_PORT: u16 = 0x61;
/// Ticks a round of a measurement takes: 5 ms.
const ROUND_TICKS: u64 = PIT_HZ / 200;
/// Channel 2 counts down once from what is written next, low byte first (mode 0, binary).
const ONE_SHOT: u8 = 0b1011_0000;
/// Channel 2 keeps its present count for the next two reads.
const LATCH: u8 = 0b1000_0000;
/// The gate and the speaker in [`GATE_PORT`].
const GATE: u8 = 0x01;
const SPEAKER: u8 = 0x02;
/// The output of channel 2 in [`GATE_PORT`]: high once the count got to 0.
const OUT: u8 = 0x20;
/// How often [`Channel2::tells_its_end`] looks at [`OUT`]: about 1 ms on a machine.
const END_POLLS: usize = 1000;
/// Upper bound on status polls so a missing PIT cannot hang a test (each poll is a port read,
/// far below 1 us, so this is well under a second even on slow emulation).
#[cfg(feature = "ktest")]
const MAX_POLLS: u64 = 1 << 20;

/// Busy-waits `ticks` PIT ticks (1/1193182 s each) using channel 2, mode 0.
/// Interrupts must be off or irrelevant to the caller's timing. Returns `false` on timeout.
/// (ktest builds: anything that holds the core up makes it longer, so it is no measure.)
#[cfg(feature = "ktest")]
pub fn wait_ticks(ticks: u16) -> bool {
    // SAFETY: ports 0x42/0x43/0x61 are the legacy PIT channel 2 and its gate/status register;
    // only the speaker-gate bits of 0x61 are modified (speaker output stays disabled).
    unsafe {
        let mut gate = Port::<u8>::new(GATE_PORT);
        let mut cmd = Port::<u8>::new(COMMAND);
        let mut data = Port::<u8>::new(CHANNEL2_DATA);
        let g = gate.read() & !(GATE | SPEAKER);
        gate.write(g);
        cmd.write(ONE_SHOT);
        data.write(ticks as u8);
        data.write((ticks >> 8) as u8);
        gate.write(g | GATE); // start counting
        let mut done = false;
        for _ in 0..MAX_POLLS {
            if gate.read() & OUT != 0 {
                done = true; // OUT went high: terminal count reached
                break;
            }
            core::hint::spin_loop();
        }
        gate.write(g);
        done
    }
}

/// Channel 2 as the counter of a measurement. It counts down from 0xFFFF once, which takes 55 ms.
///
/// The count is read while it runs, and not only its end noticed: when it began does not matter
/// then (QEMU starts it with the count, a real chip with the gate), nor what happens between two
/// readings.
struct Channel2 {
    /// Holds the core up on purpose: called before each step of a reading.
    #[cfg(feature = "ktest")]
    stall: fn(Step),
}

/// A step of [`Channel2`] that a test can hold up.
#[cfg(feature = "ktest")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The start of a round.
    Restart,
    /// Before a reading, after the one before.
    Between,
    /// Within a reading, between the TSC before it and the TSC after it.
    Within,
}

impl Channel2 {
    const fn new() -> Self {
        Channel2 {
            #[cfg(feature = "ktest")]
            stall: |_| {},
        }
    }

    /// The gate low and the speaker off.
    fn stop(&mut self) {
        let mut gate = Port::<u8>::new(GATE_PORT);
        // SAFETY: port 0x61 is the gate and status register of channel 2; only its gate and speaker
        // bits change (the speaker stays off).
        unsafe {
            let g = gate.read() & !(GATE | SPEAKER);
            gate.write(g);
        }
    }

    /// Starts to count down from `count`.
    fn start(&mut self, count: u16) {
        self.stop();
        let [low, high] = count.to_le_bytes();
        // SAFETY: ports 0x42 and 0x43 are channel 2 and its command register, which nothing else
        // uses; 0x61 as in `stop`.
        unsafe {
            let mut gate = Port::<u8>::new(GATE_PORT);
            Port::<u8>::new(COMMAND).write(ONE_SHOT);
            let mut data = Port::<u8>::new(CHANNEL2_DATA);
            data.write(low);
            data.write(high);
            let g = gate.read();
            gate.write(g | GATE);
            // The chip takes the count over with its next tick, 0.84 us at most.
            for _ in 0..4 {
                gate.read();
            }
        }
    }
}

impl Counter for Channel2 {
    /// Lets a short count run out: [`OUT`] must rise, and then stays high.
    fn tells_its_end(&mut self) -> bool {
        self.start(2);
        let mut gate = Port::<u8>::new(GATE_PORT);
        // SAFETY: reading port 0x61 changes nothing.
        (0..END_POLLS).any(|_| unsafe { gate.read() } & OUT != 0)
    }

    fn restart(&mut self) {
        self.start(0xFFFF);
        #[cfg(feature = "ktest")]
        (self.stall)(Step::Restart);
    }

    fn sample(&mut self) -> Option<Sample> {
        #[cfg(feature = "ktest")]
        (self.stall)(Step::Between);
        // SAFETY: as in `restart`.
        unsafe {
            let mut command = Port::<u8>::new(COMMAND);
            let mut data = Port::<u8>::new(CHANNEL2_DATA);
            let before = fenced_tsc();
            #[cfg(feature = "ktest")]
            (self.stall)(Step::Within);
            command.write(LATCH);
            let after = fenced_tsc();
            let left = u16::from_le_bytes([data.read(), data.read()]);
            // Past 0 it goes on from 0xFFFF, and the count would lie. A missing chip reads as ones,
            // this bit too.
            if Port::<u8>::new(GATE_PORT).read() & OUT != 0 {
                return None;
            }
            Some(Sample {
                before,
                after,
                count: u64::from(0xFFFF - left),
            })
        }
    }

    fn enough(&self, _tsc: u64, count: u64) -> bool {
        count >= ROUND_TICKS
    }
}

/// Measures the TSC against channel 2. A quiet machine takes 15 ms; it always ends (see
/// [`sumi_calibrate::measure`]).
pub fn measure_tsc() -> Measured {
    let mut channel = Channel2::new();
    let measured = sumi_calibrate::measure(&mut channel);
    channel.stop();
    measured
}

#[cfg(feature = "ktest")]
mod tests {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use super::*;
    use crate::ktest::ktest;
    use crate::time;

    /// The rounds begun, and the readings begun in the present one.
    static ROUND: AtomicU32 = AtomicU32::new(0);
    static READING: AtomicU32 = AtomicU32::new(0);
    /// Where the core is held up: in this round (0: every one), at this reading, and how long.
    static IN_ROUND: AtomicU32 = AtomicU32::new(0);
    static AT_READING: AtomicU32 = AtomicU32::new(0);
    static WITHIN: AtomicU32 = AtomicU32::new(0);
    static STALL_NS: AtomicU64 = AtomicU64::new(0);

    /// Holds the core up as a hypervisor or the firmware would: the TSC and the PIT run on.
    fn hold(step: Step) {
        match step {
            Step::Restart => {
                ROUND.fetch_add(1, Ordering::SeqCst);
                READING.store(0, Ordering::SeqCst);
                return;
            }
            Step::Between => {
                READING.fetch_add(1, Ordering::SeqCst);
            }
            Step::Within => {}
        }
        let round = IN_ROUND.load(Ordering::SeqCst);
        if (round == 0 || round == ROUND.load(Ordering::SeqCst))
            && READING.load(Ordering::SeqCst) == AT_READING.load(Ordering::SeqCst)
            && (step == Step::Within) == (WITHIN.load(Ordering::SeqCst) == 1)
        {
            let start = time::nanos_since_boot();
            while time::nanos_since_boot().saturating_sub(start) < STALL_NS.load(Ordering::SeqCst) {
                core::hint::spin_loop();
            }
        }
    }

    // The core is held up for 1 ms and for 76 ms (which made the clock of a boot 8.6 times too
    // slow), at the start, in the middle and late in the first, the last and every round. The
    // rate stays that of the running clock, which was measured without any of this.
    ktest!(a_stall_does_not_change_the_measured_rate, {
        let hz = time::counter_hz();
        let mut agreed = 0;
        for ns in [1_000_000, 76_000_000] {
            for round in [1, sumi_calibrate::AGREE as u32, 0] {
                for (reading, within) in [(1, 1), (5, 0), (5, 1), (200, 0), (200, 1)] {
                    // Before its first readings in every round, a stall longer than the 55 ms
                    // that the count takes leaves nothing to measure.
                    if round == 0 && reading < 200 && ns > 50_000_000 {
                        continue;
                    }
                    IN_ROUND.store(round, Ordering::SeqCst);
                    AT_READING.store(reading, Ordering::SeqCst);
                    WITHIN.store(within, Ordering::SeqCst);
                    STALL_NS.store(ns, Ordering::SeqCst);
                    // A busy host holds the core up as well. So rounds that do not agree may try
                    // again, with the same stall. A rate that they agree on must be right at once.
                    let mut tries = 0;
                    loop {
                        tries += 1;
                        ROUND.store(0, Ordering::SeqCst);
                        let mut channel = Channel2 { stall: hold };
                        let measured = sumi_calibrate::measure(&mut channel);
                        channel.stop();
                        let (sure, got) = match measured {
                            Measured::Agreed(rate) => (true, rate.tsc_hz(PIT_HZ)),
                            Measured::Unsure(rate) => (false, rate.tsc_hz(PIT_HZ)),
                            Measured::Nothing => (false, 0),
                        };
                        if got.abs_diff(hz) <= hz / 50 {
                            agreed += u32::from(sure);
                            break;
                        }
                        assert!(
                            !sure && tries < 3,
                            "{ns} ns in round {round} at reading {reading} ({within}): \
                             {got} Hz, not {hz} (sure: {sure})"
                        );
                    }
                }
            }
        }
        assert!(agreed >= 15, "only {agreed} of 27 agree");
    });
}
