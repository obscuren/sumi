//! 8254 PIT channel 2 in one-shot mode, used as a reference clock for TSC calibration.

use x86_64::instructions::port::Port;

/// PIT input clock in Hz.
const PIT_HZ: u64 = 1_193_182;
const CHANNEL2_DATA: u16 = 0x42;
const COMMAND: u16 = 0x43;
const GATE_PORT: u16 = 0x61;
/// Counter ticks in 10 ms (11931.82 rounded).
const TICKS_10MS: u16 = 11_932;
/// Upper bound on status polls so a missing PIT cannot hang the boot (each poll is a port read,
/// far below 1 us, so this is well under a second even on slow emulation).
const MAX_POLLS: u64 = 1 << 20;

/// Busy-waits `ticks` PIT ticks (1/1193182 s each) using channel 2, mode 0.
/// Interrupts must be off or irrelevant to the caller's timing. Returns `false` on timeout.
pub fn wait_ticks(ticks: u16) -> bool {
    // SAFETY: ports 0x42/0x43/0x61 are the legacy PIT channel 2 and its gate/status register;
    // only the speaker-gate bits of 0x61 are modified (speaker output stays disabled).
    unsafe {
        let mut gate = Port::<u8>::new(GATE_PORT);
        let mut cmd = Port::<u8>::new(COMMAND);
        let mut data = Port::<u8>::new(CHANNEL2_DATA);
        let g = gate.read() & !0x03; // gate low, speaker off
        gate.write(g);
        cmd.write(0b1011_0000); // channel 2, lobyte/hibyte, mode 0, binary
        data.write(ticks as u8);
        data.write((ticks >> 8) as u8);
        gate.write(g | 0x01); // gate high: start counting
        let mut done = false;
        for _ in 0..MAX_POLLS {
            if gate.read() & 0x20 != 0 {
                done = true; // OUT went high: terminal count reached
                break;
            }
            core::hint::spin_loop();
        }
        gate.write(g);
        done
    }
}

/// Measures the TSC frequency in Hz against PIT channel 2 over 10 ms, with interrupts off.
/// Returns `None` if the PIT did not finish counting in time.
pub fn calibrate_tsc_hz() -> Option<u64> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let start = crate::time::rdtsc();
        let finished = wait_ticks(TICKS_10MS);
        let end = crate::time::rdtsc();
        if !finished {
            return None;
        }
        let hz = end.wrapping_sub(start) as u128 * PIT_HZ as u128 / TICKS_10MS as u128;
        u64::try_from(hz).ok().filter(|&h| h > 0)
    })
}
