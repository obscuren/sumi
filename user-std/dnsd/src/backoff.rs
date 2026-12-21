//! The wait before each reopen of `/svc/net` (phase 11 spec §5.5; milestone 3 plan, decision
//! 9): [`REOPEN_FIRST_NS`] first, doubled after each reopen that fails, up to
//! [`REOPEN_MAX_NS`]: 1 s, 2 s, 4 s, ... 32 s. `netd` gone, or a reopen that succeeds, starts
//! again at 1 s ([`Backoff::reset`]).

/// The wait before the first reopen.
pub const REOPEN_FIRST_NS: u64 = 1_000_000_000;
/// The longest wait.
pub const REOPEN_MAX_NS: u64 = 32_000_000_000;

/// The waits before the reopens of `/svc/net`.
#[derive(Debug)]
pub struct Backoff {
    /// The wait [`Backoff::next_wait`] gives next.
    next: u64,
}

impl Default for Backoff {
    fn default() -> Backoff {
        Backoff::new()
    }
}

impl Backoff {
    /// Waits that start at [`REOPEN_FIRST_NS`].
    pub fn new() -> Backoff {
        Backoff {
            next: REOPEN_FIRST_NS,
        }
    }

    /// The wait before the next reopen; the one after is twice as long, up to
    /// [`REOPEN_MAX_NS`].
    pub fn next_wait(&mut self) -> u64 {
        let wait = self.next;
        self.next = wait.saturating_mul(2).min(REOPEN_MAX_NS);
        wait
    }

    /// The next wait is [`REOPEN_FIRST_NS`] again.
    pub fn reset(&mut self) {
        self.next = REOPEN_FIRST_NS;
    }
}
