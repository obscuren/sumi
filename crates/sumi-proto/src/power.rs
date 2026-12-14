//! The power protocol (shutdown spec §5.3, §6.1): how `shutdown` asks `init` to power the
//! system off or restart it, at once or after a delay, through the node `/admin/power`
//! (`sumi_config::POWER_NODE`), which only `privd`'s view keeps. Holding the node is the
//! authority: `init` never asks who sent a request beyond logging it.
//!
//! - [`Schedule`] `{ action, delay_s, message }` schedules the action ([`ACTION_POWER_OFF`] or
//!   [`ACTION_REBOOT`]) `delay_s` seconds from now (0: at once; at most [`DELAY_MAX_S`]) and
//!   replaces a pending one. `message` is at most [`MESSAGE_MAX`] bytes of UTF-8; the receiver
//!   cleans it before it shows it anywhere.
//! - [`Cancel`] `{ message }` cancels the pending one.
//!
//! Replies are bare statuses: [`OK`](crate::OK); [`BUSY`](crate::BUSY) (the system is already
//! going down); [`NOT_FOUND`](crate::NOT_FOUND) (a cancel with nothing pending);
//! [`INVALID`](crate::INVALID-less: see below) for a message or delay out of range.
//!
//! `INVALID` is the kernel's `Error::Invalid` status (`from_error`), as for every protocol
//! whose request was well formed but refused.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status};

/// [`Schedule`] (a bare status).
pub const SCHEDULE: u32 = 0x1200;
/// [`Cancel`] (a bare status).
pub const CANCEL: u32 = 0x1201;

/// Power the system off.
pub const ACTION_POWER_OFF: u8 = 1;
/// Restart the system.
pub const ACTION_REBOOT: u8 = 2;

/// The longest message, in bytes.
pub const MESSAGE_MAX: usize = 200;
/// The longest delay: one week, in seconds.
pub const DELAY_MAX_S: u32 = 604_800;

/// [`BAD_MESSAGE`] unless `action` is one of the two.
pub(crate) fn check_action(action: u8) -> Result<(), Status> {
    match action {
        ACTION_POWER_OFF | ACTION_REBOOT => Ok(()),
        _ => Err(BAD_MESSAGE),
    }
}

/// Schedules `action` in `delay_s` seconds (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule<'a> {
    pub action: u8,
    pub delay_s: u32,
    pub message: &'a str,
}

impl<'a> Body<'a> for Schedule<'a> {
    const ORDINAL: u32 = SCHEDULE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_action(self.action)?;
        if self.delay_s > DELAY_MAX_S {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.action)?;
        w.u32(self.delay_s)?;
        w.str8(self.message, MESSAGE_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let action = r.u8()?;
        check_action(action)?;
        let delay_s = r.u32()?;
        if delay_s > DELAY_MAX_S {
            return Err(BAD_MESSAGE);
        }
        let message = r.str8(MESSAGE_MAX)?;
        Ok(Schedule {
            action,
            delay_s,
            message,
        })
    }
}

codec!(Schedule<'a>);

/// Cancels the pending action; `message` is shown to the screens as the reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancel<'a> {
    pub message: &'a str,
}

impl<'a> Body<'a> for Cancel<'a> {
    const ORDINAL: u32 = CANCEL;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.message, MESSAGE_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Cancel {
            message: r.str8(MESSAGE_MAX)?,
        })
    }
}

codec!(Cancel<'a>);
