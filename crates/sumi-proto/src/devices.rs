//! The device manager's protocol (spec §13.1, hardening spec §5): [`List`] the drivers on a
//! connection to `/svc/devices`; on the control connection (`/admin/devices`) also [`Restart`]
//! one, or [`Grant`] a channel that may restart one driver once.

use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, NAME_MAX, Status};

/// [`List`] and its reply [`ListReply`].
pub const LIST: u32 = 0x500;
/// [`Restart`] (answered by a bare status header).
pub const RESTART: u32 = 0x501;
/// [`Grant`] (answered by a status header, with one handle on `OK`).
pub const GRANT: u32 = 0x502;

/// A [`Grant`]'s action: one [`Restart`] of its driver.
pub const ACTION_RESTART: u32 = 1;

/// A driver's state: running.
pub const RUNNING: u32 = 1;
/// Waiting to be restarted.
pub const RESTARTING: u32 = 2;
/// Given up on (it crashed too often).
pub const GAVE_UP: u32 = 3;

empty_message!(
    /// Asks for every driver's state. Answered by [`ListReply`].
    List = LIST
);

/// One driver, as [`ListReply`] shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverEntry<'a> {
    /// Its config node's name (at most [`NAME_MAX`] bytes).
    pub name: &'a str,
    /// The device it drives, for people (`pci 00:03.0 1af4:1042`, `isa i8042`; at most
    /// [`NAME_MAX`] bytes).
    pub device: &'a str,
    /// [`RUNNING`], [`RESTARTING`] or [`GAVE_UP`].
    pub state: u32,
    pub restarts: u32,
    /// The running instance's pid (0 if none runs).
    pub pid: u64,
}

/// The reply to [`List`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListReply<'a> {
    pub entries: Vec<DriverEntry<'a>>,
}

fn check_state(state: u32) -> Result<(), Status> {
    if matches!(state, RUNNING | RESTARTING | GAVE_UP) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

impl<'a> Body<'a> for ListReply<'a> {
    const ORDINAL: u32 = LIST;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let count = u16::try_from(self.entries.len()).map_err(|_| BAD_MESSAGE)?;
        w.u16(count)?;
        for e in &self.entries {
            check_state(e.state)?;
            w.str8(e.name, NAME_MAX)?;
            w.str8(e.device, NAME_MAX)?;
            // A valid state is at most 3.
            w.u8(e.state as u8)?;
            w.u32(e.restarts)?;
            w.u64(e.pid)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let count = r.u16()?;
        let mut entries = Vec::new();
        // At most 65 535 steps, each consuming at least 15 bytes or failing.
        for _ in 0..count {
            let e = DriverEntry {
                name: r.str8(NAME_MAX)?,
                device: r.str8(NAME_MAX)?,
                state: u32::from(r.u8()?),
                restarts: r.u32()?,
                pid: r.u64()?,
            };
            check_state(e.state)?;
            entries.push(e);
        }
        Ok(ListReply { entries })
    }
}

codec!(ListReply<'a>);

/// Kills the driver `name`; its restart policy brings it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Restart<'a> {
    /// At most [`NAME_MAX`] bytes.
    pub name: &'a str,
}

impl<'a> Body<'a> for Restart<'a> {
    const ORDINAL: u32 = RESTART;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Restart {
            name: r.str8(NAME_MAX)?,
        })
    }
}

codec!(Restart<'a>);

/// Asks for a new channel that may do `action` to the driver `name`, once (hardening spec
/// §5.2). Answered by a status header carrying, on `OK`, the client end of that channel and
/// nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant<'a> {
    /// At most [`NAME_MAX`] bytes.
    pub name: &'a str,
    /// [`ACTION_RESTART`]; any value decodes (the device manager answers one it does not
    /// support `UNSUPPORTED`).
    pub action: u32,
    /// The app the grant counts for at the device manager (plan 7d Task 1, ruling K4; hardening
    /// spec §5 counts a grant for the app that will hold it): the control connection's holder
    /// names the requester's app (`privd`), or its own. Trusted only because only the control
    /// connection may ask for a grant.
    pub app: u64,
}

impl<'a> Body<'a> for Grant<'a> {
    const ORDINAL: u32 = GRANT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_MAX)?;
        w.u32(self.action)?;
        w.u64(self.app)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Grant {
            name: r.str8(NAME_MAX)?,
            action: r.u32()?,
            app: r.u64()?,
        })
    }
}

codec!(Grant<'a>);
