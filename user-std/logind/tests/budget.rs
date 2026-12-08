//! `logind`'s job holds its own process and one session a console (ruling T4-I3): in the
//! shipped and the login boot's configurations, the five sessions' caps and `logind`'s own
//! share sum to at most `logind`'s cap, in frames and in kernel bytes; its own share is at
//! least twice what it was measured to need, and its job reserves it at `init`; and each
//! session can still start its shell and run programs.

use logind::budget::{
    CONSOLES, MEASURED_KERNEL_BYTES, OWN_FRAMES, OWN_KERNEL_BYTES, own_frames_needed,
    session_limits,
};
use sumi_abi::JobLimits;
use sumi_config::Amount;

/// The least a session's job must be able to hold: its shell's leaf reserve (512 frames,
/// 256 KiB) and room to run programs beside it (16 MiB, 1 MiB of kernel heap).
const SESSION_FRAMES_MIN: u64 = 512 + 4096;
const SESSION_KERNEL_BYTES_MIN: u64 = (256 << 10) + (1 << 20);

fn exact(a: Option<Amount>, what: &str) -> u64 {
    match a {
        Some(Amount::Exact(n)) => n,
        other => panic!("logind's {what} is {other:?}, not exact"),
    }
}

// Its own share is at least twice what it was measured to need; the kernel heap's moment past
// the measured peak (a spawn's objects) is a few pages.
const _: () = assert!(OWN_FRAMES >= 2 * own_frames_needed());
const _: () = assert!(OWN_KERNEL_BYTES >= 4 * MEASURED_KERNEL_BYTES + (1 << 20));

#[test]
fn sessions_and_logind_fit_its_cap() {
    for (name, text) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
    ] {
        let config = sumi_config::parse(text).unwrap();
        let node = config
            .nodes
            .iter()
            .find(|n| n.name == "logind")
            .unwrap_or_else(|| panic!("{name}: no logind"));
        let l = &node.limits;
        let cap = JobLimits {
            frames: exact(l.frames, "frames"),
            kernel_bytes: exact(l.kernel_bytes, "kernel_bytes"),
            ..JobLimits::UNLIMITED
        };
        // Its own share is reserved at `init`.
        assert_eq!(
            exact(l.reserve_frames, "reserve_frames"),
            OWN_FRAMES,
            "{name}"
        );
        assert_eq!(
            exact(l.reserve_kernel_bytes, "reserve_kernel_bytes"),
            OWN_KERNEL_BYTES,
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
        assert_eq!((s.reserve_frames, s.reserve_kernel_bytes), (0, 0));
    }
}
