//! What `logind`'s job holds (ruling T4-I3): its own process, and one session a console.
//!
//! Sessions are one per console and there are [`CONSOLES`] consoles, so each session's job is
//! capped at an equal part of what `logind`'s job has left past `logind`'s own share:
//! `(cap in force − OWN) / CONSOLES`, in frames and in kernel bytes. The sessions together
//! can never take `logind`'s own share, nor one console's session another's: every free
//! console can always start a login, and `logind` cannot run out because sessions are full.
//! `logind`'s job reserves its own share at its parent (`reserve_frames`,
//! `reserve_kernel_bytes` in its config, pinned to [`OWN_FRAMES`] and [`OWN_KERNEL_BYTES`] by
//! `tests/budget.rs`).
//!
//! `OWN` is sized from a measurement of the `std` binary under load: in the login boot (five
//! consoles handed over, two sessions, a `dispd` restart and its reattachments), `logind`'s
//! own use (its job's `job_usage` less its sessions' jobs') peaked at [`MEASURED_FRAMES`]
//! frames and [`MEASURED_KERNEL_BYTES`] of kernel heap between packets. A session's start
//! takes more for a moment, which that measurement does not see: the probe's and the shell's
//! programs as memory objects of its quota (each under [`PROGRAM_PAGES_MAX`]), and the views'
//! deposits ([`VIEW_PAGES`] each, one a session). `OWN` is at least twice the sum.

use sumi_abi::JobLimits;

/// The consoles a session can run on: one session each.
pub const CONSOLES: u64 = 5;
/// A session's priority ceiling (ruling K18).
pub const SESSION_PRIORITY: u64 = 16;
/// `logind`'s own use, measured between packets in the login boot (fix round 1).
pub const MEASURED_FRAMES: u64 = 165;
pub const MEASURED_KERNEL_BYTES: u64 = 48 << 10;
/// The most pages a program it spawns takes as a memory object (the probe, `logind` itself,
/// is 95 pages; the test shell about the same): 1 MiB.
pub const PROGRAM_PAGES_MAX: u64 = 256;
/// The deposit of a session's view (`nsd` refuses a view larger than 16 pages).
pub const VIEW_PAGES: u64 = 16;
/// `logind`'s own share of its job: frames.
pub const OWN_FRAMES: u64 = 2048;
/// `logind`'s own share of its job: kernel bytes.
pub const OWN_KERNEL_BYTES: u64 = 2 << 20;

/// The most frames `logind` itself may use at once: the measured peak, two programs being
/// spawned and every session's view.
pub const fn own_frames_needed() -> u64 {
    MEASURED_FRAMES + 2 * PROGRAM_PAGES_MAX + CONSOLES * VIEW_PAGES
}

/// The limits of a session's job below `logind`'s job, whose caps in force are `in_force`.
pub fn session_limits(in_force: &JobLimits) -> JobLimits {
    JobLimits {
        kernel_bytes: in_force.kernel_bytes.saturating_sub(OWN_KERNEL_BYTES) / CONSOLES,
        frames: in_force.frames.saturating_sub(OWN_FRAMES) / CONSOLES,
        max_priority: SESSION_PRIORITY,
        ..JobLimits::UNLIMITED
    }
}
