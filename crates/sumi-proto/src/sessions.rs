//! The sessions protocol (consoles spec §16.5; plan 7d Task 4): `/admin/sessions`, served by
//! `logind` and kept only in `privd`'s view. [`SessionOf`] asks which login session an app is
//! (privd takes the app from a requester's stamp, never from what it sent: Review Focus 4)
//! and is answered by [`SessionReply`], or a bare `NOT_FOUND` for an app that is no session.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::screen::Ticket;
use crate::term::valid_console;
use crate::{BAD_MESSAGE, Status};

/// [`SessionOf`] and its reply [`SessionReply`].
pub const SESSION_OF: u32 = 0xD00;

/// Which session is the app `app`?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionOf {
    pub app: u64,
}

impl<'a> Body<'a> for SessionOf {
    const ORDINAL: u32 = SESSION_OF;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.app)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SessionOf { app: r.u64()? })
    }
}

codec!(SessionOf);

/// The reply to [`SessionOf`]: the session's console (1–5), its screen's ticket as the console
/// last handed it over (for `dispd`'s marks and prompt), its user and its number (from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionReply {
    pub console: u8,
    pub ticket: Ticket,
    pub uid: u32,
    pub session: u32,
}

impl<'a> Body<'a> for SessionReply {
    const ORDINAL: u32 = SESSION_OF;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !valid_console(self.console) || self.session == 0 {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.console)?;
        w.bytes(&self.ticket)?;
        w.u32(self.uid)?;
        w.u32(self.session)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let console = r.u8()?;
        let ticket = Ticket::try_from(r.take(16)?).map_err(|_| BAD_MESSAGE)?;
        let uid = r.u32()?;
        let session = r.u32()?;
        if !valid_console(console) || session == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(SessionReply {
            console,
            ticket,
            uid,
            session,
        })
    }
}

codec!(SessionReply);
