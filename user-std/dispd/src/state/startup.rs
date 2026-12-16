//! Requesting service startup and authorising a foreground switch are
//! distinct. A late registration must never steal a console.
use super::*;

const START_NS: u64 = 10_000_000_000;

#[derive(Default)]
pub(super) struct Startup {
    available: bool,
    requested: bool,
    deadline: Option<u64>,
}

impl State {
    pub fn supervise_desktop(&mut self, boot: bool, now: u64) {
        self.startup.available = true;
        if boot {
            self.want_desktop(now);
        }
    }

    pub(super) fn want_desktop(&mut self, now: u64) {
        if self.has_desktop() {
            self.cancel_start();
            self.switch(DESKTOP, now);
        } else if self.startup.available && self.startup.deadline.is_none() {
            self.startup.deadline = Some(now.saturating_add(START_NS));
            self.startup.requested = true;
        }
    }

    pub fn start_deadline(&self) -> Option<u64> {
        self.startup.deadline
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
        if !self.has_desktop() || self.boxed(self.front) {
            return Ok(false);
        }
        self.cancel_start();
        self.switch(DESKTOP, now);
        Ok(true)
    }
}
