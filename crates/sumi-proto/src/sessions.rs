//! The sessions protocol (consoles spec §16.5; plan 7d Task 4): `/admin/sessions`, served by
//! `logind` and kept only in `privd`'s view. [`SessionOf`] asks which login session an app is
//! (privd takes the app from a requester's stamp, never from what it sent: Review Focus 4)
//! and is answered by [`SessionReply`], or a bare `NOT_FOUND` for an app that is no session.
//! [`SessionsOfUid`] (phase 7.6 spec §5.2 step 3) asks how many sessions a user has, started
//! or starting, and is answered by [`SessionsCount`]: `privd` refuses to remove a user who has
//! one. [`EndSessionsOfUid`] (phase 7.6 Task 2b, review I3), which `privd` sends once it has
//! removed a user, has `logind` look the account of each of that uid's sessions up again and
//! end those whose account is gone (a login that raced the removal); answered by a bare `OK`
//! once the lookups are sent.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::screen::Ticket;
use crate::term::valid_console;
use crate::{BAD_MESSAGE, Status};

/// [`SessionOf`] and its reply [`SessionReply`].
pub const SESSION_OF: u32 = 0xD00;
/// [`SessionsOfUid`] and its reply [`SessionsCount`].
pub const SESSIONS_OF_UID: u32 = 0xD01;
/// [`EndSessionsOfUid`], answered by a bare status.
pub const END_SESSIONS_OF_UID: u32 = 0xD02;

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

/// F6 is a graphical session with a required nonzero screen ticket.
/// Keep the terminal protocol restricted to the five real consoles.
pub const GRAPHICAL: u8 = 6;
fn valid_screen(n: u8, ticket: Ticket) -> bool {
    valid_console(n) || (n == GRAPHICAL && ticket != [0; 16])
}
/// The reply to [`SessionOf`] carries the session's screen and its ticket as the console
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
        if !valid_screen(self.console, self.ticket) || self.session == 0 {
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
        if !valid_screen(console, ticket) || session == 0 {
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

/// How many sessions has the user `uid`?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionsOfUid {
    pub uid: u32,
}

impl<'a> Body<'a> for SessionsOfUid {
    const ORDINAL: u32 = SESSIONS_OF_UID;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SessionsOfUid { uid: r.u32()? })
    }
}

codec!(SessionsOfUid);

/// The reply to [`SessionsOfUid`]: the user's sessions, each from its start (its probe) to its
/// end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionsCount {
    pub count: u32,
}

impl<'a> Body<'a> for SessionsCount {
    const ORDINAL: u32 = SESSIONS_OF_UID;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.count)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SessionsCount { count: r.u32()? })
    }
}

codec!(SessionsCount);

/// The user `uid` was removed: each of its sessions, started or starting, is looked up again
/// on `/svc/accounts` and ends if its account is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndSessionsOfUid {
    pub uid: u32,
}

impl<'a> Body<'a> for EndSessionsOfUid {
    const ORDINAL: u32 = END_SESSIONS_OF_UID;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(EndSessionsOfUid { uid: r.u32()? })
    }
}

codec!(EndSessionsOfUid);
