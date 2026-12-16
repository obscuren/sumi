//! Requesting service startup and authorising a foreground switch are
//! distinct. A late registration must never steal a console.
use super::*;

const START_NS: u64 = 10_000_000_000;

// init can spend up to SYSTEM_WAIT_NS opening /sys before it can process
// the queued start request. Bound the wait for the trusted greeter separately.
const LOGIN_WAIT_NS: u64 = 30_000_000_000;

#[derive(Clone, Copy)]
enum Deadline {
    Seat(u64),
    Login(u64),
    SeatAfterLogin(u64),
}

#[derive(Default)]
pub(super) struct Startup {
    available: bool,
    requested: bool,
    deadline: Option<Deadline>,
}

impl State {
    pub fn supervise_desktop(&mut self, boot: bool, now: u64) {
        self.startup.available = true;
        if boot {
            self.want_desktop(now);
        }
    }

    /// Only the graphical boot splash waits for logind. Send the one-shot
    /// request immediately, just as on a boot without the protected form.
    pub fn supervise_login_boot(&mut self, now: u64) {
        self.startup.requested = true;
        self.startup.deadline = Some(Deadline::Login(now.saturating_add(LOGIN_WAIT_NS)));
    }

    /// The first accepted Ready on the private login link starts the seat
    /// clock. A late or repeated signal cannot revive or extend the request.
    pub fn login_service_ready(&mut self, now: u64) {
        if let Some(Deadline::Login(until)) = self.startup.deadline
            && now < until
        {
            self.startup.deadline = Some(Deadline::SeatAfterLogin(now.saturating_add(START_NS)));
        }
    }

    pub fn login_service_gone(&mut self) {
        if matches!(
            self.startup.deadline,
            Some(Deadline::Login(_) | Deadline::SeatAfterLogin(_))
        ) {
            self.cancel_start();
        }
    }

    pub(super) fn want_desktop(&mut self, now: u64) {
        if self.has_desktop() {
            self.cancel_start();
            self.switch(DESKTOP, now);
        } else if self.startup.available && self.startup.deadline.is_none() {
            self.startup.deadline = Some(Deadline::Seat(now.saturating_add(START_NS)));
            self.startup.requested = true;
        }
    }

    pub fn start_deadline(&self) -> Option<u64> {
        self.startup.deadline.map(|d| match d {
            Deadline::Seat(t) | Deadline::Login(t) | Deadline::SeatAfterLogin(t) => t,
        })
    }

    pub fn take_start(&mut self) -> bool {
        if core::mem::take(&mut self.startup.requested) {
            self.startup.available = false;
            true
        } else {
            false
        }
    }

    pub fn cancel_start(&mut self) {
        self.startup.requested = false;
        self.startup.deadline = None;
    }

    /// Run after draining input so a queued console switch wins even
    /// if registration happened earlier in the same drain.
    pub fn poll_start(&mut self, now: u64) -> Result<bool, sumi_proto::Status> {
        let Some(deadline) = self.start_deadline() else {
            return Ok(false);
        };
        if now >= deadline {
            self.cancel_start();
            return Err(sumi_proto::UNAVAILABLE);
        }
        // The admin box owns keyboard input. Registration can finish
        // in the same drain as the prompt, before its first draw.
        if matches!(self.startup.deadline, Some(Deadline::Login(_)))
            || !self.has_desktop()
            || self.boxed(self.front)
        {
            return Ok(false);
        }
        self.cancel_start();
        self.switch(DESKTOP, now);
        Ok(true)
    }
}
