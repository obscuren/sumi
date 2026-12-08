//! The rate limit of password checks (consoles spec §16.2; plan 7d Task 2, decided in spec
//! §23; Review Focus 1, invariant A2), **per user name, whatever the connection**:
//!
//! - the first [`FREE_FAILURES`] failures cost nothing extra; then each failure puts a delay
//!   before the next check of that name: 1, 2, 4, 8, 16, then 30 s ([`delay_after`]); a
//!   success resets it;
//! - one check of a name at a time; at most [`WAITING_MAX`] more wait for it, and beyond that
//!   a request is refused at once (`BUSY`).
//!
//! [`Limiter`] keeps the counts; [`Gate`] keeps the waiting requests themselves (whatever the
//! caller needs to answer them: `accountd`'s connection and request), in arrival order per
//! name, and hands each out when its turn comes. Times are nanoseconds on the caller's clock.
//! The caller bounds the names (`accountd` passes a user's name, or one shared key for every
//! name with no account), so the tables stay small.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Failures that cost no delay.
pub const FREE_FAILURES: u32 = 3;
/// The delays after the free failures, in seconds; the last repeats.
pub const DELAYS_S: [u64; 6] = [1, 2, 4, 8, 16, 30];
/// The most requests that wait for one name.
pub const WAITING_MAX: u32 = 16;

const SECOND: u64 = 1_000_000_000;

/// The delay (ns) before the next check of a name after its `failures`-th failure in a row.
pub fn delay_after(failures: u32) -> u64 {
    match failures.checked_sub(FREE_FAILURES + 1) {
        None => 0,
        Some(n) => {
            let i = (n as usize).min(DELAYS_S.len() - 1);
            DELAYS_S[i] * SECOND
        }
    }
}

/// What to do with a request for a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Check it now (the name is now being checked; [`Limiter::done`] when finished).
    Go,
    /// It waits: not before this time, nor while another check of the name runs.
    WaitUntil(u64),
    /// Too many wait for the name already: refuse it.
    Busy,
}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    /// Failures in a row.
    failures: u32,
    /// No check of the name starts before this.
    not_before: u64,
    /// A check of the name runs.
    running: bool,
    /// Requests waiting for the name.
    waiting: u32,
}

impl State {
    fn idle(&self) -> bool {
        self.failures == 0 && !self.running && self.waiting == 0
    }
}

/// The counts per name (see the module docs).
#[derive(Debug, Default)]
pub struct Limiter {
    names: BTreeMap<String, State>,
}

impl Limiter {
    pub fn new() -> Limiter {
        Limiter::default()
    }

    /// A new request for `name` at `now`: [`Decision::Go`] if no check of the name runs, none
    /// waits and its delay is over; [`Decision::Busy`] if [`WAITING_MAX`] wait already; else
    /// it is counted as waiting ([`Limiter::ready`] asks again).
    pub fn check(&mut self, name: &str, now: u64) -> Decision {
        let state = self.names.entry(name.to_string()).or_default();
        if !state.running && state.waiting == 0 && now >= state.not_before {
            state.running = true;
            return Decision::Go;
        }
        if state.waiting >= WAITING_MAX {
            return Decision::Busy;
        }
        state.waiting += 1;
        Decision::WaitUntil(state.not_before.max(now))
    }

    /// A waiting request for `name` asks again at `now`: [`Decision::Go`] (it no longer waits)
    /// if no check of the name runs and its delay is over, else [`Decision::WaitUntil`].
    pub fn ready(&mut self, name: &str, now: u64) -> Decision {
        let Some(state) = self.names.get_mut(name) else {
            return Decision::Go;
        };
        if !state.running && now >= state.not_before {
            state.running = true;
            state.waiting = state.waiting.saturating_sub(1);
            Decision::Go
        } else {
            Decision::WaitUntil(state.not_before.max(now))
        }
    }

    /// The check of `name` finished at `now`: a success resets its count and delay, a failure
    /// counts and sets the delay before the next ([`delay_after`]).
    pub fn done(&mut self, name: &str, ok: bool, now: u64) {
        let Some(state) = self.names.get_mut(name) else {
            return;
        };
        state.running = false;
        if ok {
            state.failures = 0;
            state.not_before = 0;
        } else {
            state.failures = state.failures.saturating_add(1);
            state.not_before = now.saturating_add(delay_after(state.failures));
        }
        self.tidy(name);
    }

    /// The check of `name` that [`Decision::Go`] started never ran (its requester went away
    /// first): nothing is counted.
    pub fn abandon(&mut self, name: &str) {
        if let Some(state) = self.names.get_mut(name) {
            state.running = false;
        }
        self.tidy(name);
    }

    /// A request waiting for `name` went away.
    pub fn gave_up(&mut self, name: &str) {
        if let Some(state) = self.names.get_mut(name) {
            state.waiting = state.waiting.saturating_sub(1);
        }
        self.tidy(name);
    }

    /// `name`'s failures in a row.
    pub fn failures(&self, name: &str) -> u32 {
        self.names.get(name).map_or(0, |s| s.failures)
    }

    /// How many names the limiter holds (an idle name is forgotten).
    pub fn names(&self) -> usize {
        self.names.len()
    }

    /// When the next check of `name` may start, if it is not running.
    fn next_start(&self, name: &str) -> Option<u64> {
        self.names
            .get(name)
            .filter(|s| !s.running)
            .map(|s| s.not_before)
    }

    fn tidy(&mut self, name: &str) {
        if self.names.get(name).is_some_and(State::idle) {
            self.names.remove(name);
        }
    }
}

/// What [`Gate::submit`] did with a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Submitted<T> {
    /// Check it now.
    Go(T),
    /// It waits ([`Gate::due`] hands it out when its turn comes).
    Queued,
    /// Refused: too many wait for its name.
    Busy(T),
}

/// The waiting requests, per name, on a [`Limiter`] (see the module docs).
#[derive(Debug)]
pub struct Gate<T> {
    limiter: Limiter,
    waiting: BTreeMap<String, VecDeque<T>>,
}

impl<T> Default for Gate<T> {
    fn default() -> Self {
        Gate {
            limiter: Limiter::new(),
            waiting: BTreeMap::new(),
        }
    }
}

impl<T> Gate<T> {
    pub fn new() -> Gate<T> {
        Gate::default()
    }

    /// A request `item` for `name` at `now` ([`Limiter::check`]).
    pub fn submit(&mut self, name: &str, item: T, now: u64) -> Submitted<T> {
        match self.limiter.check(name, now) {
            Decision::Go => Submitted::Go(item),
            Decision::Busy => Submitted::Busy(item),
            Decision::WaitUntil(_) => {
                self.waiting
                    .entry(name.to_string())
                    .or_default()
                    .push_back(item);
                Submitted::Queued
            }
        }
    }

    /// The waiting requests whose turn has come at `now`: for each name at most one, the
    /// oldest, now being checked.
    pub fn due(&mut self, now: u64) -> Vec<(String, T)> {
        let mut out = Vec::new();
        let names: Vec<String> = self.waiting.keys().cloned().collect();
        for name in names {
            if self.limiter.ready(&name, now) != Decision::Go {
                continue;
            }
            let queue = self.waiting.get_mut(&name);
            match queue.and_then(VecDeque::pop_front) {
                Some(item) => out.push((name.clone(), item)),
                // Counted as waiting with nothing queued cannot happen; undo the start.
                None => self.limiter.abandon(&name),
            }
            if self.waiting.get(&name).is_some_and(VecDeque::is_empty) {
                self.waiting.remove(&name);
            }
        }
        out
    }

    /// When the next waiting request's turn comes, if one waits on a delay alone (one that
    /// waits for a running check is handed out after [`Gate::done`]).
    pub fn next_wake(&self) -> Option<u64> {
        self.waiting
            .keys()
            .filter_map(|name| self.limiter.next_start(name))
            .min()
    }

    /// The check of `name` finished ([`Limiter::done`]).
    pub fn done(&mut self, name: &str, ok: bool, now: u64) {
        self.limiter.done(name, ok, now);
    }

    /// The check of `name` handed out never ran ([`Limiter::abandon`]).
    pub fn abandon(&mut self, name: &str) {
        self.limiter.abandon(name);
    }

    /// Removes every waiting request for which `gone` says so (its requester went away), and
    /// returns them.
    pub fn remove_where(&mut self, mut gone: impl FnMut(&T) -> bool) -> Vec<T> {
        let mut out = Vec::new();
        for (name, queue) in &mut self.waiting {
            let mut kept = VecDeque::new();
            for item in queue.drain(..) {
                if gone(&item) {
                    self.limiter.gave_up(name);
                    out.push(item);
                } else {
                    kept.push_back(item);
                }
            }
            *queue = kept;
        }
        self.waiting.retain(|_, q| !q.is_empty());
        out
    }

    /// The counts.
    pub fn limiter(&self) -> &Limiter {
        &self.limiter
    }

    /// How many requests wait, for all names.
    pub fn waiting(&self) -> usize {
        self.waiting.values().map(VecDeque::len).sum()
    }
}
