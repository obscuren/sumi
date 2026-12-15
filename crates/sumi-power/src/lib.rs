//! The pending shutdown's schedule (shutdown spec §5.3): one action at a deadline, reminders
//! on the way, and the cleaning of the message that goes to every screen.
//!
//! A state machine with no clock and no system calls: times are `u64` nanoseconds of the
//! monotonic clock, passed in. `init` calls [`Schedule::schedule`] and [`Schedule::cancel`]
//! for requests and [`Schedule::tick`] when [`Schedule::next_deadline`] has come, and applies
//! the [`Due`] each returns. Once a [`Due::Stop`] was given the schedule is *stopping* and
//! refuses everything with [`Refused::Busy`]: a cancel that arrives after the deadline fired
//! never undoes a stop half done.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;

use sumi_proto::header::Header;
use sumi_proto::power::{CANCEL, Cancel, DELAY_MAX_S, MESSAGE_MAX, SCHEDULE};
use sumi_proto::screen::{NOTICE_CANCELLED, NOTICE_REMINDER, NOTICE_SCHEDULED};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status, UNSUPPORTED, from_error};

#[cfg(test)]
mod tests;

/// What to do when the deadline comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    PowerOff,
    Reboot,
}

impl Action {
    /// The action of a wire value (`power::ACTION_*`); `None` for any other byte, which the
    /// caller refuses as [`Refused::Invalid`].
    pub fn from_wire(v: u8) -> Option<Action> {
        match v {
            sumi_proto::power::ACTION_POWER_OFF => Some(Action::PowerOff),
            sumi_proto::power::ACTION_REBOOT => Some(Action::Reboot),
            _ => None,
        }
    }
}

/// The pending shutdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub action: Action,
    /// The monotonic time it happens at.
    pub deadline_ns: u64,
    /// The cleaned message.
    pub message: String,
}

/// What `init` must do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Due {
    /// Show a `screen::Notice` of this `kind` (`NOTICE_SCHEDULED`, `NOTICE_REMINDER` or
    /// `NOTICE_CANCELLED`).
    Notice {
        kind: u8,
        action: Action,
        deadline_ns: u64,
        message: String,
    },
    /// Stop the system now.
    Stop(Action),
}

/// Why a request is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The system is already going down.
    Busy,
    /// A cancel with nothing pending.
    NothingPending,
    /// A message that cannot be cleaned (too long), or a delay over `DELAY_MAX_S`.
    Invalid,
}

/// The reminders, in seconds left before the deadline.
pub const REMINDERS_S: [u64; 3] = [600, 300, 60];

const NS: u64 = 1_000_000_000;

/// The schedule (see the crate docs).
#[derive(Debug, Default)]
pub struct Schedule {
    pending: Option<Pending>,
    /// The times (ns) of the reminders still to give, soonest first.
    reminders: Vec<u64>,
    stopping: bool,
}

impl Schedule {
    pub fn new() -> Schedule {
        Schedule::default()
    }

    /// Schedules `action` in `delay_s` seconds from `now`, replacing a pending one. `message`
    /// is cleaned ([`clean_message`]) here. Gives the `NOTICE_SCHEDULED` notice. A reminder is
    /// given only if its time is after `now` and before the deadline.
    pub fn schedule(
        &mut self,
        action: Action,
        delay_s: u32,
        message: &str,
        now: u64,
    ) -> Result<Due, Refused> {
        if self.stopping {
            return Err(Refused::Busy);
        }
        if delay_s > DELAY_MAX_S {
            return Err(Refused::Invalid);
        }
        let message = clean_message(message)?;
        let deadline_ns = now.saturating_add(u64::from(delay_s) * NS);
        self.reminders = REMINDERS_S
            .iter()
            .filter(|&&r| r < u64::from(delay_s))
            .map(|&r| deadline_ns - r * NS)
            .collect();
        self.pending = Some(Pending {
            action,
            deadline_ns,
            message: message.clone(),
        });
        Ok(Due::Notice {
            kind: NOTICE_SCHEDULED,
            action,
            deadline_ns,
            message,
        })
    }

    /// Cancels the pending shutdown; gives the `NOTICE_CANCELLED` notice, carrying the cancel's
    /// own cleaned `message` and the cancelled deadline.
    pub fn cancel(&mut self, message: &str) -> Result<Due, Refused> {
        if self.stopping {
            return Err(Refused::Busy);
        }
        if self.pending.is_none() {
            return Err(Refused::NothingPending);
        }
        let message = clean_message(message)?;
        let pending = self.pending.take().ok_or(Refused::NothingPending)?;
        self.reminders.clear();
        Ok(Due::Notice {
            kind: NOTICE_CANCELLED,
            action: pending.action,
            deadline_ns: pending.deadline_ns,
            message,
        })
    }

    /// What is due at `now`: the stop (from then on [`Schedule::stopping`]), else a reminder
    /// (one, for however many have come), else nothing.
    pub fn tick(&mut self, now: u64) -> Option<Due> {
        if self.stopping {
            return None;
        }
        let pending = self.pending.as_ref()?;
        if now >= pending.deadline_ns {
            let action = pending.action;
            self.pending = None;
            self.reminders.clear();
            self.stopping = true;
            return Some(Due::Stop(action));
        }
        let due = self.reminders.iter().take_while(|&&t| t <= now).count();
        if due == 0 {
            return None;
        }
        self.reminders.drain(..due);
        Some(Due::Notice {
            kind: NOTICE_REMINDER,
            action: pending.action,
            deadline_ns: pending.deadline_ns,
            message: pending.message.clone(),
        })
    }

    /// When [`Schedule::tick`] next has something: the next reminder or the deadline.
    pub fn next_deadline(&self) -> Option<u64> {
        let pending = self.pending.as_ref()?;
        Some(
            self.reminders
                .first()
                .copied()
                .map_or(pending.deadline_ns, |r| r.min(pending.deadline_ns)),
        )
    }

    /// The pending shutdown, if any (none once stopping).
    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// Whether the stop was given: the system is going down and nothing can change that.
    pub fn stopping(&self) -> bool {
        self.stopping
    }
}

/// What `init` answers a request on `/admin/power` with, and what follows (shutdown spec §5.3,
/// §6.1): [`answer`]'s result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Refused with this status; nothing changed.
    Refused(Status),
    /// `action` scheduled `delay_s` seconds from now: answer `OK`, log it, show `notice`.
    Scheduled {
        action: Action,
        delay_s: u32,
        notice: Due,
    },
    /// The pending `action` cancelled: answer `OK`, log it, show `notice`.
    Cancelled { action: Action, notice: Due },
}

impl Answer {
    /// The reply's status.
    pub fn status(&self) -> Status {
        match self {
            Answer::Refused(status) => *status,
            Answer::Scheduled { .. } | Answer::Cancelled { .. } => OK,
        }
    }
}

/// The status of a refusal: `BUSY`, `NOT_FOUND`, or `INVALID` (`Error::Invalid`'s).
fn refused(why: Refused) -> Status {
    match why {
        Refused::Busy => BUSY,
        Refused::NothingPending => NOT_FOUND,
        Refused::Invalid => from_error(sumi_abi::Error::Invalid),
    }
}

/// Decides the request `msg` (a whole message, header first) on a connection to
/// `/admin/power` at `now`, applying it to `schedule`:
/// - once the schedule is stopping, `SCHEDULE` and `CANCEL` are `BUSY`, whatever they hold
///   (a stop half done is never undone);
/// - a `SCHEDULE` or `CANCEL` that does not decode (a message over `MESSAGE_MAX` bytes, or not
///   UTF-8), an unknown action ([`Action::from_wire`]), or a delay over `DELAY_MAX_S` is
///   `INVALID`;
/// - a `CANCEL` with nothing pending is `NOT_FOUND`;
/// - another ordinal is `UNSUPPORTED`, and a message shorter than a header `BAD_MESSAGE` (with
///   no header there is nothing to answer).
pub fn answer(schedule: &mut Schedule, msg: &[u8], now: u64) -> Answer {
    let invalid = || Answer::Refused(refused(Refused::Invalid));
    let ordinal = match Header::decode(msg) {
        Ok(header) => header.ordinal,
        Err(status) => return Answer::Refused(status),
    };
    if ordinal != SCHEDULE && ordinal != CANCEL {
        return Answer::Refused(UNSUPPORTED);
    }
    if schedule.stopping() {
        return Answer::Refused(BUSY);
    }
    if ordinal == SCHEDULE {
        let Ok(asked) = sumi_proto::power::Schedule::decode(msg) else {
            return invalid();
        };
        let Some(action) = Action::from_wire(asked.action) else {
            return invalid();
        };
        match schedule.schedule(action, asked.delay_s, asked.message, now) {
            Ok(notice) => Answer::Scheduled {
                action,
                delay_s: asked.delay_s,
                notice,
            },
            Err(why) => Answer::Refused(refused(why)),
        }
    } else {
        let Ok(asked) = Cancel::decode(msg) else {
            return invalid();
        };
        let action = schedule.pending().map(|p| p.action);
        match (schedule.cancel(asked.message), action) {
            (Ok(notice), Some(action)) => Answer::Cancelled { action, notice },
            (Ok(_), None) => Answer::Refused(NOT_FOUND),
            (Err(why), _) => Answer::Refused(refused(why)),
        }
    }
}

/// Cleans a message for the screens: control characters (U+0000–U+001F, U+007F, U+0080–U+009F)
/// become `?`, except whitespace among them, which counts as whitespace; runs of whitespace
/// become one space; leading and trailing whitespace goes. More than `MESSAGE_MAX` bytes of
/// input is [`Refused::Invalid`]. The result is never split inside a character.
pub fn clean_message(raw: &str) -> Result<String, Refused> {
    if raw.len() > MESSAGE_MAX {
        return Err(Refused::Invalid);
    }
    let mut out = String::with_capacity(raw.len());
    let mut space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(if c.is_control() { '?' } else { c });
    }
    Ok(out)
}
