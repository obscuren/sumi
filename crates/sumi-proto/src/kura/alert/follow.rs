//! Following one storage service's alerts across reconnects and restarts
//! (6I-11c): the client half of `ALERT`, without system calls. The
//! caller's [`Link`] does the I/O (`sumi_rt::kura::Follow` is the real
//! one), so the state kept here is host-tested with a fake link.
//!
//! - The first wait registers (instance zero): nothing is replayed. Its
//!   answer asks for the caller's notices ([`Event::Notices`], the login
//!   delivery) and, when the public state is not Healthy, gives it once
//!   ([`Event::State`], the login catch-up). If the state cannot be read
//!   then, it is asked again after each later answer until it is read.
//! - A transport failure closes the connection and opens a new one after
//!   a pause that doubles from [`FIRST_PAUSE`] to [`LAST_PAUSE`]; an
//!   answer resets it. The next wait sends the last instance seen: a
//!   restarted service answers from its oldest kept alert, and the client
//!   reports [`Event::Restarted`] before it. A changed audience (an
//!   administrator's feed, or no longer) reads the same way: the client
//!   never names its audience, and never assumes Damage alerts arrive.
//! - A wait that times out closes the connection too, as the service
//!   would otherwise keep it parked and answer the next wait `BUSY`.
//! - A refusal of the wait itself (`UNSUPPORTED`, access denied in the
//!   `ALERT` answer) is the caller's to act on: it is returned, not
//!   retried. A failed open is a transport failure whatever its status,
//!   retried with the pause: /home is not the alert service's answer.
use super::{Alert, NOWAIT, Wait, Wake};
use crate::{Status, UNSUPPORTED, from_error, kura::PoolState};
use alloc::{collections::VecDeque, vec::Vec};
use sumi_abi::Error;

/// The pause before the first reconnect.
pub const FIRST_PAUSE: u64 = 100_000_000;
/// The longest pause between reconnects.
pub const LAST_PAUSE: u64 = 10_000_000_000;
/// The most answers one [`Follow::poll_nowait`] asks for: the service
/// keeps 16 alerts and each answer carries at most one, so this drains a
/// full ring (an alert that arrives meanwhile may wait for the next call).
const ROUNDS: usize = 16;

/// What [`Follow::next`] reports, one at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    /// A new alert. A reserved class has no [`Alert::text`]: ignore it.
    Alert(Alert),
    /// Fetch the caller's notices through `NOTICE`: its count moved, or
    /// this is the first answer (login delivery) or a new instance.
    Notices,
    /// Alerts were overwritten before this client saw them.
    Lost,
    /// Another instance answered: the service restarted, or the caller's
    /// audience changed (its cursor read as foreign). What follows comes
    /// from the new feed, starting with its oldest kept alert.
    Restarted,
    /// The public state at the first registration, when not Healthy.
    State(PoolState),
    /// The deadline passed with nothing new.
    Timeout,
}

/// The I/O a [`Follow`] needs, on one connection of its own.
pub trait Link {
    /// Opens a new connection; any old one is already closed.
    fn open(&mut self, until: u64) -> Result<(), Status>;
    fn close(&mut self);
    /// One wait on the open connection, and its answer.
    fn wait(&mut self, wait: &Wait, until: u64) -> Result<Wake, Status>;
    /// The public pool state, on the open connection.
    fn health(&mut self, until: u64) -> Result<PoolState, Status>;
    /// Monotonic nanoseconds.
    fn now(&self) -> u64;
    /// Returns at monotonic time `at`, or soon after.
    fn sleep(&mut self, at: u64);
}

/// A status the service means: retrying will not change it.
pub fn refused(s: Status) -> bool {
    s == UNSUPPORTED || s == from_error(Error::AccessDenied)
}

/// The login catch-up line for a public state; None when Healthy.
pub fn state_text(state: PoolState) -> Option<&'static str> {
    match state {
        PoolState::Healthy => None,
        PoolState::Degraded => Some(super::DEGRADED_TEXT),
        PoolState::ReadOnly => Some(super::READ_ONLY_TEXT),
        PoolState::Stopped => Some(super::STOPPED_TEXT),
        PoolState::Unavailable => Some("Storage unavailable"),
    }
}

pub struct Follow<L: Link> {
    link: L,
    open: bool,
    /// Zero until the first answer.
    instance: u64,
    after: u64,
    notices: u64,
    events: VecDeque<Event>,
    /// No reconnect before this monotonic time.
    paused: u64,
    /// The next pause; zero after an answer.
    pause: u64,
    /// The login catch-up is still owed: its state could not be read.
    catch_up: bool,
}

impl<L: Link> Follow<L> {
    pub fn new(link: L) -> Self {
        Self {
            link,
            open: false,
            instance: 0,
            after: 0,
            notices: 0,
            events: VecDeque::new(),
            paused: 0,
            pause: 0,
            catch_up: false,
        }
    }

    pub fn link(&self) -> &L {
        &self.link
    }

    #[cfg(test)]
    pub(crate) fn link_mut(&mut self) -> &mut L {
        &mut self.link
    }

    /// The next event, waiting until `until` (monotonic) at most.
    /// Transport failures are retried; only a refusal of the wait is an
    /// error.
    pub fn next(&mut self, until: u64) -> Result<Event, Status> {
        loop {
            if let Some(e) = self.events.pop_front() {
                return Ok(e);
            }
            if self.paused > self.link.now() {
                if self.paused >= until {
                    self.link.sleep(until);
                    return Ok(Event::Timeout);
                }
                self.link.sleep(self.paused);
            }
            match self.once(0, until) {
                Ok(_) => {}
                Err(s) if refused(s) => return Err(s),
                Err(s) if s == from_error(Error::TimedOut) && self.link.now() >= until => {
                    return Ok(Event::Timeout);
                }
                Err(_) => self.failed(),
            }
        }
    }

    /// For a console, at each prompt: what is waiting now, without
    /// blocking for anything new (`NOWAIT`). Each answer carries at most
    /// one alert, so it asks again while alerts come, at most [`ROUNDS`]
    /// times. During a reconnect pause it does not try at all and returns
    /// `UNAVAILABLE`, which is not a refusal: ask again at the next prompt.
    pub fn poll_nowait(&mut self, until: u64) -> Result<Vec<Event>, Status> {
        if self.paused > self.link.now() {
            return Err(crate::UNAVAILABLE);
        }
        for _ in 0..ROUNDS {
            match self.once(NOWAIT, until) {
                Ok(true) => {}
                Ok(false) => break,
                Err(s) => {
                    if !refused(s) {
                        self.failed();
                    }
                    return Err(s);
                }
            }
        }
        Ok(self.events.drain(..).collect())
    }

    /// A broken connection: reconnect after the pause, which doubles.
    fn failed(&mut self) {
        self.pause = self.pause.saturating_mul(2).clamp(FIRST_PAUSE, LAST_PAUSE);
        self.paused = self.link.now().saturating_add(self.pause);
    }

    /// One wait and its answer; whether the answer carried an alert.
    fn once(&mut self, flags: u8, until: u64) -> Result<bool, Status> {
        if !self.open {
            // Only the answer to ALERT can refuse (module header).
            self.link
                .open(until)
                .map_err(|s| if refused(s) { crate::UNAVAILABLE } else { s })?;
            self.open = true;
        }
        let wait = Wait {
            instance: self.instance,
            after: if self.instance == 0 { 0 } else { self.after },
            notices: if self.instance == 0 { 0 } else { self.notices },
            flags,
        };
        match self.link.wait(&wait, until) {
            Ok(wake) => {
                self.pause = 0;
                self.catch_up |= self.instance == 0;
                let alert = self.take(wake);
                if self.catch_up
                    && let Ok(state) = self.link.health(until)
                {
                    self.catch_up = false;
                    self.events
                        .extend(state_text(state).map(|_| Event::State(state)));
                }
                Ok(alert)
            }
            Err(s) => {
                self.link.close();
                self.open = false;
                Err(s)
            }
        }
    }

    /// Queues the events `wake` brings; whether it carried an alert.
    fn take(&mut self, wake: Wake) -> bool {
        if self.instance == 0 {
            // Registration: from here on, nothing before it.
            self.instance = wake.instance;
            self.after = wake.latest;
            self.notices = wake.notices;
            self.events.push_back(Event::Notices);
            return false;
        }
        let mut notices = wake.notices > self.notices;
        if wake.instance != self.instance {
            self.events.push_back(Event::Restarted);
            self.instance = wake.instance;
            self.after = 0;
            notices = true;
        } else if wake.latest < self.after {
            // The service went back: take what it has from the start.
            self.after = 0;
        }
        self.notices = wake.notices;
        let mut carried = false;
        if let Some(a) = wake.alert
            && a.seq > self.after
        {
            if wake.lost {
                self.events.push_back(Event::Lost);
            }
            self.events.push_back(Event::Alert(a));
            self.after = a.seq;
            carried = true;
        }
        if notices {
            self.events.push_back(Event::Notices);
        }
        carried
    }
}
