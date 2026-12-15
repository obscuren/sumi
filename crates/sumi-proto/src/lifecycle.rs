//! The lifecycle protocol (shutdown spec §6.1): the event a supervisor sends a service on its
//! lifecycle channel to say the system is going down and it should finish and exit.
//!
//! - [`Stop`] `{ reason }`: `reason` is the action's value ([`ACTION_POWER_OFF`] or
//!   [`ACTION_REBOOT`]). An event (`txid` 0); the service answers by exiting.

use crate::Status;
use crate::header::{Body, Header, Reader, Writer, codec};
use crate::power::{ACTION_POWER_OFF, ACTION_REBOOT, check_action};

/// [`Stop`].
pub const STOP: u32 = 0x1910;

/// Asks the receiver to finish and exit (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub reason: u8,
}

impl<'a> Body<'a> for Stop {
    const ORDINAL: u32 = STOP;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_action(self.reason)?;
        w.u8(self.reason)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let reason = r.u8()?;
        check_action(reason)?;
        Ok(Stop { reason })
    }
}

codec!(Stop);

const _: () = assert!(ACTION_POWER_OFF != ACTION_REBOOT);
