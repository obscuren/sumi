//! `logind`'s job holds its own process and one session a console (ruling T4-I3): in the
//! shipped and the login boot's configurations, the five sessions' caps and `logind`'s own
//! share sum to at most `logind`'s cap, in frames and in kernel bytes; its own share is at
//! least twice what it was measured to need; its job reserves its own share and every
//! console's session start at `init` (final review I1), each start held by a console's slot;
//! and each session can still start its shell and run programs.

use logind::budget::{
    CONSOLES, MEASURED_KERNEL_BYTES, OWN_FRAMES, OWN_KERNEL_BYTES, PROGRAM_PAGES_MAX,
    RESERVE_FRAMES, RESERVE_KERNEL_BYTES, SHELL_RESERVE_FRAMES, SHELL_RESERVE_KERNEL_BYTES,
    START_FRAMES, START_KERNEL_BYTES, own_frames_needed, session_limits, slot_limits,
};
use sumi_abi::JobLimits;
use sumi_config::Amount;

/// The least a session's job must be able to hold: its start (the shell's leaf reserve and
/// its probe) and room to run programs beside it (16 MiB, 1 MiB of kernel heap).
const SESSION_FRAMES_MIN: u64 = START_FRAMES + 4096;
const SESSION_KERNEL_BYTES_MIN: u64 = START_KERNEL_BYTES + (1 << 20);

fn exact(a: Option<Amount>, what: &str) -> u64 {
    match a {
        Some(Amount::Exact(n)) => n,
        other => panic!("logind's {what} is {other:?}, not exact"),
    }
}

// Its own share is at least twice what it was measured to need. Its kernel heap's moment past
// the measured peak is a spawn: `process_spawn` copies the whole program into the caller's
// kernel heap (task 4 re-review N3), at most `PROGRAM_PAGES_MAX` pages, with room besides.
const _: () = assert!(OWN_FRAMES >= 2 * own_frames_needed());
const _: () =
    assert!(OWN_KERNEL_BYTES >= 4 * MEASURED_KERNEL_BYTES + PROGRAM_PAGES_MAX * 4096 + (256 << 10));
// A console's start is its shell's leaf reserve and its probe's room; the reserve is
// `logind`'s own share and every console's start.
const _: () = assert!(START_FRAMES > SHELL_RESERVE_FRAMES);
const _: () = assert!(START_KERNEL_BYTES > SHELL_RESERVE_KERNEL_BYTES);
const _: () = assert!(RESERVE_FRAMES == OWN_FRAMES + CONSOLES * START_FRAMES);
const _: () = assert!(RESERVE_KERNEL_BYTES == OWN_KERNEL_BYTES + CONSOLES * START_KERNEL_BYTES);

#[test]
fn sessions_and_logind_fit_its_cap() {
    // Both stages of each (phase 10 stage 4): `logind` is a service of the second, on `/sys`.
    for (name, first, second) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
            include_str!("../../../user/conf/services-system.conf"),
        ),
        (
            "desktop.conf",
            include_str!("../../../user/testconf/desktop.conf"),
            include_str!("../../../user/testconf/desktop-system.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
            include_str!("../../../user/testconf/login-system.conf"),
        ),
    ] {
        let (first, second) = sumi_config::two_stage(first, second).unwrap();
        let node = first
            .nodes
            .iter()
            .chain(&second.nodes)
            .find(|n| n.name == "logind")
            .unwrap_or_else(|| panic!("{name}: no logind"));
        let l = &node.limits;
        let cap = JobLimits {
            frames: exact(l.frames, "frames"),
            kernel_bytes: exact(l.kernel_bytes, "kernel_bytes"),
            ..JobLimits::UNLIMITED
        };
        // Its own share and every console's start are reserved at `init` (final review I1).
        assert_eq!(
            exact(l.reserve_frames, "reserve_frames"),
            RESERVE_FRAMES,
            "{name}"
        );
        assert_eq!(
            exact(l.reserve_kernel_bytes, "reserve_kernel_bytes"),
            RESERVE_KERNEL_BYTES,
            "{name}"
        );
        let s = session_limits(&cap);
        assert!(CONSOLES * s.frames + OWN_FRAMES <= cap.frames, "{name}");
        assert!(
            CONSOLES * s.kernel_bytes + OWN_KERNEL_BYTES <= cap.kernel_bytes,
            "{name}"
        );
        assert!(s.frames >= SESSION_FRAMES_MIN, "{name}: {}", s.frames);
        assert!(s.kernel_bytes >= SESSION_KERNEL_BYTES_MIN, "{name}");
        assert_eq!(s.max_priority, 16);
        assert_eq!((s.processes, s.threads), (128, 512), "{name}");
        assert_eq!((s.reserve_frames, s.reserve_kernel_bytes), (0, 0));
        // A console's slot: a session's caps, and its start reserved; the five slots' reserves
        // and `logind`'s own share fit its reserve, which fits its cap.
        let slot = slot_limits(&cap);
        assert_eq!((slot.frames, slot.kernel_bytes), (s.frames, s.kernel_bytes));
        assert_eq!(slot.max_priority, s.max_priority);
        assert_eq!(
            (slot.reserve_frames, slot.reserve_kernel_bytes),
            (START_FRAMES, START_KERNEL_BYTES)
        );
        assert!(
            slot.reserve_frames <= slot.frames && slot.reserve_kernel_bytes <= slot.kernel_bytes
        );
        assert!(RESERVE_FRAMES <= cap.frames && RESERVE_KERNEL_BYTES <= cap.kernel_bytes);
    }
}

/// Phase 7.6 Task 7: a session's job holds at most 128 processes and 512 threads, whatever
/// `logind`'s own caps are; a console's slot has the same caps (the session's job is made in it
/// and cannot hold more), and nothing else about them is limited.
#[test]
fn session_caps_processes_and_threads() {
    for cap in [
        JobLimits::UNLIMITED,
        JobLimits {
            frames: 65536,
            kernel_bytes: 24 << 20,
            ..JobLimits::UNLIMITED
        },
    ] {
        let s = session_limits(&cap);
        assert_eq!((s.processes, s.threads), (128, 512));
        let slot = slot_limits(&cap);
        assert_eq!((slot.processes, slot.threads), (128, 512));
        assert_eq!(s.max_priority, 16);
    }
}
