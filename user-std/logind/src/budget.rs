//! What `logind`'s job holds (ruling T4-I3; final review I1): its own process, and one session
//! a console.
//!
//! Sessions are one per console and there are [`CONSOLES`] consoles, so each session's job is
//! capped at an equal part of what `logind`'s job has left past `logind`'s own share:
//! `(cap in force − graphical cap − OWN) / CONSOLES`, in frames and in kernel bytes. Against `logind`'s cap,
//! then, the sessions together can never take `logind`'s own share, nor one console's session
//! another's.
//!
//! Against the machine's pool (caps may sum past it, J9), what holds is what is reserved. A
//! job's reserve covers its whole subtree: the claims of everything in it draw on it first, so
//! a reserve on `logind`'s job alone would be spent by the first session that grows. So
//! `logind` makes one *slot* job a console at its start ([`slot_limits`]: a session's caps,
//! and [`START_FRAMES`] and [`START_KERNEL_BYTES`] reserved), and each session's job is made
//! inside a free slot. A slot's reserve is claimed when it is made and stays its own: another
//! session's growth cannot spend it, so a free console can always start its session's probe
//! and its shell's leaf (whose reserve it holds), however full the pool is, while `logind`
//! runs (a restart of `logind` makes its slots, and claims their reserves, again from the
//! pool). `logind`'s job reserves its own share and the five starts at its parent
//! ([`RESERVE_FRAMES`], [`RESERVE_KERNEL_BYTES`], pinned to its config by `tests/budget.rs`),
//! so the slots are made within it. What a session runs past its start draws on the pool like
//! any app.
//!
//! `OWN` is sized from a measurement of the `std` binary under load: in the login boot (five
//! consoles handed over, two sessions, a `dispd` restart and its reattachments), `logind`'s
//! own use (its job's `job_usage` less its sessions' jobs') peaked at [`MEASURED_FRAMES`]
//! frames and [`MEASURED_KERNEL_BYTES`] of kernel heap between packets. A session's start
//! takes more for a moment, which that measurement does not see: the probe's and the shell's
//! programs as memory objects of its quota (each under [`PROGRAM_PAGES_MAX`]; since plan 7e
//! Task 3b `process_spawn` reads each from its object as it loads it, charging only a buffer
//! for its headers, at most 64 KiB, to the new process's job: invariant J13), and the views'
//! deposits ([`VIEW_PAGES`] each, one a session). `OWN` is at least twice the sum.

use sumi_abi::JobLimits;

/// The consoles a session can run on: one session each.
pub const CONSOLES: u64 = 5;
/// A session's priority ceiling (ruling K18).
pub const SESSION_PRIORITY: u64 = 16;
/// The most processes a session's job may hold (phase 7.6 Task 7): a runaway meets
/// `NoMemory` ("not enough memory") here instead of filling the session's kernel heap. At least
/// four times the highest count the fude boots reach (report of Task 7).
pub const SESSION_PROCESSES: u64 = 128;
/// The most threads a session's job may hold (every process has at least one).
pub const SESSION_THREADS: u64 = 512;
/// `logind`'s own use, measured between packets in the login boot (fix round 1).
pub const MEASURED_FRAMES: u64 = 165;
pub const MEASURED_KERNEL_BYTES: u64 = 48 << 10;
/// The most pages a program it spawns takes as a memory object (the probe, `logind` itself,
/// is 95 pages; `sessiontest` about the same; Fude, the largest shell, 796 at plan 7e Task 2,
/// with room to grow): 4 MiB.
pub const PROGRAM_PAGES_MAX: u64 = 1024;
/// The deposit of a session's view (`nsd` refuses a view larger than 16 pages).
pub const VIEW_PAGES: u64 = 16;
/// `logind`'s own share of its job: frames.
pub const OWN_FRAMES: u64 = 4608;
/// `logind`'s own share of its job: kernel bytes (4.5 MiB). Raised in plan 7e Task 2 to leave
/// room for `process_spawn`'s copy of Fude's image into this heap, a copy Task 3b removed
/// (J13); kept until it is measured again (a follow-up), as are the configs'
/// `reserve_kernel_bytes` and the sessions' share of what is left (about 3.9 MiB each).
pub const OWN_KERNEL_BYTES: u64 = 4608 << 10;
/// The shell's leaf job's reserves: Fude's start (plan 7e ruling L29), measured in the fude
/// boot as its session's use at the first prompt (1181 frames: its 796 pages of program, its
/// interpreter's 1 MiB stack, its heap; 41 248 kernel bytes), plus 25 %; the kernel bytes stay
/// a supervisor's own leaf's (decided), above what Fude takes. It covers Fude's start only:
/// what it starts later (a program, a task thread's 1 MiB stack; the background runtime's
/// thread, held once the first `&` runs, takes 257 of the 299 frames above the start) draws on
/// the session's cap and the pool, and a start that finds no room fails cleanly.
pub const SHELL_RESERVE_FRAMES: u64 = 1480;
pub const SHELL_RESERVE_KERNEL_BYTES: u64 = 256 << 10;
/// What a session's probe may hold while it runs beside the shell's leaf (a process of
/// `logind`'s program, whose image is `logind`'s memory object: its stack, page tables, data
/// and a small heap; its kernel stack and objects).
pub const PROBE_FRAMES: u64 = 128;
pub const PROBE_KERNEL_BYTES: u64 = 256 << 10;
/// A session's start, which its console's slot reserves: its shell's leaf and its probe.
pub const START_FRAMES: u64 = SHELL_RESERVE_FRAMES + PROBE_FRAMES;
pub const START_KERNEL_BYTES: u64 = SHELL_RESERVE_KERNEL_BYTES + PROBE_KERNEL_BYTES;
/// `logind`'s job's reserve at its parent: its own share and every console's start.
pub const RESERVE_FRAMES: u64 = OWN_FRAMES + CONSOLES * START_FRAMES;
pub const RESERVE_KERNEL_BYTES: u64 = OWN_KERNEL_BYTES + CONSOLES * START_KERNEL_BYTES;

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
        processes: SESSION_PROCESSES,
        threads: SESSION_THREADS,
        ..JobLimits::UNLIMITED
    }
}

/// The limits of a console's slot below `logind`'s job, whose caps in force are `in_force`: a
/// session's caps, and its start reserved.
pub fn slot_limits(in_force: &JobLimits) -> JobLimits {
    JobLimits {
        reserve_frames: START_FRAMES,
        reserve_kernel_bytes: START_KERNEL_BYTES,
        ..session_limits(in_force)
    }
}

/// Keep the desktop's cap separate from the five console slots.
/// It has no reservation and may never eat a console's startup reserve.
pub const GRAPHICAL: JobLimits = JobLimits {
    frames: 10056,
    kernel_bytes: 28 << 20,
    processes: 32,
    threads: 64,
    max_priority: SESSION_PRIORITY,
    ..JobLimits::UNLIMITED
};

/// Five application jobs (including terminal subtrees), four shell roles
/// and the broker. Keep the kernel heap cap shared: the root's kernel
/// heap does not grow with guest RAM. These are caps, not reservations.
pub const DESKTOP: JobLimits = JobLimits {
    frames: 5 * 5632 + 4 * 1024 + 4096,
    processes: 5 * 7 + 4 + 9,
    threads: 5 * 18 + 4 * 2 + 14,
    ..GRAPHICAL
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Fixture,
    Desktop,
}

impl Profile {
    pub fn limits(self) -> JobLimits {
        match self {
            Self::Fixture => GRAPHICAL,
            Self::Desktop => DESKTOP,
        }
    }
}

pub fn console_pool(mut cap: JobLimits, desktop: Option<Profile>) -> JobLimits {
    if let Some(profile) = desktop {
        let limits = profile.limits();
        cap.frames = cap.frames.saturating_sub(limits.frames);
        cap.kernel_bytes = cap.kernel_bytes.saturating_sub(limits.kernel_bytes);
    }
    cap
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn five_application_jobs_keep_the_same_five_console_slots() {
        let cap = JobLimits {
            frames: 101888,
            kernel_bytes: 52 << 20,
            ..JobLimits::UNLIMITED
        };
        let pool = console_pool(cap, Some(Profile::Desktop));
        assert_eq!((pool.frames, pool.kernel_bytes), (65536, 24 << 20));
        let slot = slot_limits(&pool);
        assert!(OWN_FRAMES + CONSOLES * slot.frames + DESKTOP.frames <= cap.frames);
        assert!(
            OWN_KERNEL_BYTES + CONSOLES * slot.kernel_bytes + DESKTOP.kernel_bytes
                <= cap.kernel_bytes
        );
        assert_eq!(slot.reserve_frames, START_FRAMES);
        assert_eq!(slot.reserve_kernel_bytes, START_KERNEL_BYTES);
        assert_eq!(DESKTOP.reserve_frames, 0);
        assert_eq!(DESKTOP.reserve_kernel_bytes, 0);
        assert_eq!((DESKTOP.processes, DESKTOP.threads), (48, 112));
    }

    #[test]
    fn desktop_and_all_five_slots_fit_without_spending_each_others_caps() {
        let cap = JobLimits {
            frames: 75592,
            kernel_bytes: 52 << 20,
            ..JobLimits::UNLIMITED
        };
        let pool = console_pool(cap, Some(Profile::Fixture));
        assert_eq!((pool.frames, pool.kernel_bytes), (65536, 24 << 20));
        let s = slot_limits(&pool);
        assert!(OWN_FRAMES + CONSOLES * s.frames + GRAPHICAL.frames <= cap.frames);
        assert!(
            OWN_KERNEL_BYTES + CONSOLES * s.kernel_bytes + GRAPHICAL.kernel_bytes
                <= cap.kernel_bytes
        );
        assert_eq!(console_pool(cap, None).frames, cap.frames);
        assert_eq!(s.reserve_frames, START_FRAMES);
        assert_eq!(s.reserve_kernel_bytes, START_KERNEL_BYTES);
    }
}
