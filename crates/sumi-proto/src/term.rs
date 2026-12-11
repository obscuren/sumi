//! The terminal protocol (consoles spec §12.2, plan 7c Task 5): how a console (`consoled`)
//! hands its terminal to the login service and serves the shell and its jobs.
//!
//! **Handing over** (`/admin/login`): `consoled` sends [`AttachConsole`] with one handle, the
//! client end of a new **session connection**, and gets a bare status header (`OK`). A console
//! that attached its screen again (`dispd` restarted: a new ticket) sends [`Reticket`] on a
//! fresh `/admin/login` connection, answered by a bare status header (`NOT_FOUND` if the login
//! service holds no session or dialogue of that console with the old ticket; ruling K20).
//!
//! **On the session connection** (held by `logind`, then by the shell as its `tty`):
//! - [`OpenJob`] → [`JobOpened`] with four handles: the job's stdin (a stream's read end),
//!   its stdout and stderr (streams' write ends) and the client end of a new **job
//!   connection**;
//! - [`SetForeground`] (job 0: none) → a bare status header (`NOT_FOUND` for a job the
//!   session does not have);
//! - [`GetSize`] → [`Size`];
//! - [`ConnectJob`] → a bare `OK` header with one handle, the client end of another
//!   connection to a job the session has (`NOT_FOUND` for one it lacks, `BUSY` past the
//!   console's limit): each program of a pipeline holds a job connection of its own, since a
//!   channel end cannot be duplicated (plan 7e Task 3);
//! - events from the console (`txid` 0): [`Resized`] and [`Event`] (Ctrl+C, Ctrl+Z, Ctrl+\
//!   with keys as events). Its closing is the hang-up (spec §12.6).
//!
//! **On a job connection** (held by the job's programs as their `tty`): [`GetSize`] →
//! [`Size`], [`Resized`] events, [`SetModes`] → a bare status header, [`GetModes`] →
//! [`CurrentModes`], [`OpenInput`] → a bare `OK` header with one handle (a stream's read end
//! that key input goes to instead of the job's stdin while it is open), and [`Borrow`] →
//! [`Borrowed`] (borrowing the whole screen, spec §9; plan 7c Task 7). `SetModes`,
//! `OpenInput` and `Borrow` from a job not in front are `UNAVAILABLE`. The modes a connection
//! set are put back as they were before its first `SetModes` when it closes (phase 7.5b
//! spec §5.4). The job ends when the last of its job connections closes.
//!
//! A program passes its terminal on (phase 7.5b spec §5.1, §5.5; phase 7.6 spec §5.5.1) with
//! three more requests on its job connection:
//! - [`ConnectAgain`] → a bare `OK` header with one handle, the client end of another
//!   connection to the same job (`BUSY` past the console's limit of connections a job), for a
//!   child whose stream is the console's;
//! - [`TakeInput`] → a bare `OK` header with one handle, a read end of the job's current stdin:
//!   after Ctrl+D the new stream the console made for the job, which a shell asks for before
//!   each program it starts on the terminal (phase 7.6 spec §5.5.1);
//! - [`OpenSubsession`] → a bare `OK` header with one handle, the session connection of a new
//!   **sub-session** of that job, for a shell inside a shell (`BUSY` if the job has one, or
//!   it would be more than four below the console's own session). It speaks the session
//!   protocol above, for the jobs it opens itself and no others (`NOT_FOUND`); `OpenJob` on it
//!   is `BUSY` when the console's jobs, which all sessions share, are nearly used up. Its
//!   closing ends its jobs as a hang-up does; so does the end of the job it hangs off.

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::screen::{self, Ticket};
use crate::{BAD_MESSAGE, Status};

/// [`OpenJob`] and its reply [`JobOpened`] (session connection).
pub const OPEN_JOB: u32 = 0x900;
/// [`SetForeground`] (session connection; answered by a bare status header).
pub const SET_FOREGROUND: u32 = 0x901;
/// [`GetSize`] and its reply [`Size`] (session and job connections).
pub const GET_SIZE: u32 = 0x902;
/// [`Resized`] (an event on session and job connections).
pub const RESIZED: u32 = 0x903;
/// [`Event`] (an event on the session connection).
pub const EVENT: u32 = 0x904;
/// [`ConnectJob`] (session connection; answered by a bare status header and one handle).
pub const CONNECT_JOB: u32 = 0x905;
/// [`SetModes`] (job connection; answered by a bare status header).
pub const SET_MODES: u32 = 0x910;
/// [`GetModes`] and its reply [`CurrentModes`] (job connection).
pub const GET_MODES: u32 = 0x911;
/// [`OpenInput`] (job connection; answered by a bare `OK` header and one handle).
pub const OPEN_INPUT: u32 = 0x912;
/// [`Borrow`] and its reply [`Borrowed`] (job connection; plan 7c Task 7).
pub const BORROW: u32 = 0x913;
/// [`ConnectAgain`] (job connection; answered by a bare `OK` header and one handle).
pub const CONNECT_AGAIN: u32 = 0x914;
/// [`OpenSubsession`] (job connection; answered by a bare `OK` header and one handle).
pub const OPEN_SUBSESSION: u32 = 0x915;
/// [`TakeInput`] (job connection; answered by a bare `OK` header and one handle).
pub const TAKE_INPUT: u32 = 0x916;
/// [`AttachConsole`] (on `/admin/login`; answered by a bare status header).
pub const ATTACH_CONSOLE: u32 = 0x920;
/// [`Reticket`] (on `/admin/login`; answered by a bare status header).
pub const RETICKET: u32 = 0x921;

/// [`Event`] kinds: Ctrl+C.
pub const EVENT_INTERRUPT: u8 = 1;
/// Ctrl+Z.
pub const EVENT_SUSPEND: u8 = 2;
/// Ctrl+\.
pub const EVENT_QUIT: u8 = 3;

/// Whether `console` is one that hands a session over: 1–5 (the log screen does not).
pub const fn valid_console(console: u8) -> bool {
    matches!(console, 1..=5)
}

/// A console hands its terminal over: the message carries one handle, the client end of the
/// session connection. `ticket` is its screen's ticket ([`crate::screen::Attached`]), for
/// `SetMark` and `SetUser` on the marks connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachConsole {
    /// 1–5.
    pub console: u8,
    pub ticket: Ticket,
}

impl AttachConsole {
    /// The handles the message carries: the session connection's client end.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for AttachConsole {
    const ORDINAL: u32 = ATTACH_CONSOLE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !valid_console(self.console) {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.console)?;
        w.bytes(&self.ticket)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let console = r.u8()?;
        if !valid_console(console) {
            return Err(BAD_MESSAGE);
        }
        let ticket = Ticket::try_from(r.take(16)?).map_err(|_| BAD_MESSAGE)?;
        Ok(AttachConsole { console, ticket })
    }
}

codec!(AttachConsole);

/// Console `console`, which handed its session over with the ticket `old`, attached its screen
/// again and has the ticket `new` (ruling K20): the login service sets the screen's mark and
/// user again under `new`, and answers `SessionOf` with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reticket {
    /// 1–5.
    pub console: u8,
    pub old: Ticket,
    pub new: Ticket,
}

impl<'a> Body<'a> for Reticket {
    const ORDINAL: u32 = RETICKET;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !valid_console(self.console) {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.console)?;
        w.bytes(&self.old)?;
        w.bytes(&self.new)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let console = r.u8()?;
        if !valid_console(console) {
            return Err(BAD_MESSAGE);
        }
        let old = Ticket::try_from(r.take(16)?).map_err(|_| BAD_MESSAGE)?;
        let new = Ticket::try_from(r.take(16)?).map_err(|_| BAD_MESSAGE)?;
        Ok(Reticket { console, old, new })
    }
}

codec!(Reticket);

empty_message!(
    /// Opens a job (one pipeline): answered by [`JobOpened`].
    OpenJob = OPEN_JOB
);

/// The reply to [`OpenJob`], carrying [`JobOpened::HANDLES`] handles in this order: the job's
/// stdin (a stream's read end), stdout and stderr (streams' write ends), and the client end
/// of its job connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobOpened {
    /// The job's number on this console: never 0 (0 names no job in [`SetForeground`]).
    pub job: u32,
}

impl JobOpened {
    pub const HANDLES: usize = 4;
}

impl<'a> Body<'a> for JobOpened {
    const ORDINAL: u32 = OPEN_JOB;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.job == 0 {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.job)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let job = r.u32()?;
        if job == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(JobOpened { job })
    }
}

codec!(JobOpened);

/// Puts `job` in front (0: none): key input goes to it. Answered by a bare status header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetForeground {
    pub job: u32,
}

impl<'a> Body<'a> for SetForeground {
    const ORDINAL: u32 = SET_FOREGROUND;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.job)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetForeground { job: r.u32()? })
    }
}

codec!(SetForeground);

/// Another connection to `job` (plan 7e Task 3): answered by a bare `OK` header with
/// [`ConnectJob::REPLY_HANDLES`] handle, the client end of a new job connection to it, which
/// serves as the first does; the job ends when the last of them closes. Job 0 names no job and
/// is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectJob {
    pub job: u32,
}

impl ConnectJob {
    pub const REPLY_HANDLES: usize = 1;
}

impl<'a> Body<'a> for ConnectJob {
    const ORDINAL: u32 = CONNECT_JOB;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.job == 0 {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.job)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let job = r.u32()?;
        if job == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(ConnectJob { job })
    }
}

codec!(ConnectJob);

empty_message!(
    /// Asks for the terminal's size: answered by [`Size`].
    GetSize = GET_SIZE
);

/// The terminal's size: `cols` × `rows` cells, `width` × `height` pixels of text area. Any
/// values decode: a program clamps what it uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub width: u32,
    pub height: u32,
}

impl Size {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u16(self.cols)?;
        w.u16(self.rows)?;
        w.u32(self.width)?;
        w.u32(self.height)
    }

    fn get(r: &mut Reader<'_>) -> Result<Size, Status> {
        Ok(Size {
            cols: r.u16()?,
            rows: r.u16()?,
            width: r.u32()?,
            height: r.u32()?,
        })
    }
}

impl<'a> Body<'a> for Size {
    const ORDINAL: u32 = GET_SIZE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Size::get(r)
    }
}

codec!(Size);

/// The terminal's size changed (an event): the new [`Size`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resized(pub Size);

impl<'a> Body<'a> for Resized {
    const ORDINAL: u32 = RESIZED;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.0.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Size::get(r).map(Resized)
    }
}

codec!(Resized);

/// A key the session's holder acts on (an event): [`EVENT_INTERRUPT`], [`EVENT_SUSPEND`] or
/// [`EVENT_QUIT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
}

fn check_kind(kind: u8) -> Result<(), Status> {
    if matches!(kind, EVENT_INTERRUPT | EVENT_SUSPEND | EVENT_QUIT) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

impl<'a> Body<'a> for Event {
    const ORDINAL: u32 = EVENT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_kind(self.kind)?;
        w.u8(self.kind)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let kind = r.u8()?;
        check_kind(kind)?;
        Ok(Event { kind })
    }
}

codec!(Event);

/// A job's terminal modes (spec §12.3): four booleans on the wire, each 0 or 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// Line editing.
    pub canonical: bool,
    pub echo: bool,
    /// Ctrl+C, Ctrl+Z and Ctrl+\ are session [`Event`]s, not bytes.
    pub keys_as_events: bool,
    /// Output: LF is shown as CR LF.
    pub map_newline: bool,
}

impl Modes {
    /// What a job starts with, and what a console is restored to.
    pub const COOKED: Modes = Modes {
        canonical: true,
        echo: true,
        keys_as_events: true,
        map_newline: true,
    };
    /// Every key a byte, nothing echoed or mapped.
    pub const RAW: Modes = Modes {
        canonical: false,
        echo: false,
        keys_as_events: false,
        map_newline: false,
    };

    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bool(self.canonical)?;
        w.bool(self.echo)?;
        w.bool(self.keys_as_events)?;
        w.bool(self.map_newline)
    }

    fn get(r: &mut Reader<'_>) -> Result<Modes, Status> {
        Ok(Modes {
            canonical: r.bool()?,
            echo: r.bool()?,
            keys_as_events: r.bool()?,
            map_newline: r.bool()?,
        })
    }
}

/// Sets the job's modes (only while it is in front). Answered by a bare status header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetModes {
    pub modes: Modes,
}

impl<'a> Body<'a> for SetModes {
    const ORDINAL: u32 = SET_MODES;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.modes.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Modes::get(r).map(|modes| SetModes { modes })
    }
}

codec!(SetModes);

empty_message!(
    /// Asks for the job's modes: answered by [`CurrentModes`].
    GetModes = GET_MODES
);

/// The reply to [`GetModes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CurrentModes {
    pub modes: Modes,
}

impl<'a> Body<'a> for CurrentModes {
    const ORDINAL: u32 = GET_MODES;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.modes.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Modes::get(r).map(|modes| CurrentModes { modes })
    }
}

codec!(CurrentModes);

empty_message!(
    /// Opens a key-input stream for the job (Unix's `/dev/tty`, for a program whose stdin is
    /// not the terminal): answered by a bare `OK` header with [`OpenInput::REPLY_HANDLES`]
    /// handle, the stream's read end. While it is open, key input goes there, not to the
    /// job's stdin; a second open replaces the first.
    OpenInput = OPEN_INPUT
);

impl OpenInput {
    pub const REPLY_HANDLES: usize = 1;
}

empty_message!(
    /// Asks for another connection to the job this connection is to (phase 7.5b spec §5.1): a
    /// program hands it to a child whose stream is the console's, since a channel end cannot
    /// be duplicated. Answered by a bare `OK` header with [`ConnectAgain::REPLY_HANDLES`]
    /// handle, the client end of a new job connection, which serves as this one does; the job
    /// ends when the last of them closes. `BUSY` past the console's limit of connections a job.
    ConnectAgain = CONNECT_AGAIN
);

impl ConnectAgain {
    pub const REPLY_HANDLES: usize = 1;
}

empty_message!(
    /// Opens a sub-session of the job this connection is to (phase 7.5b spec §5.5): a shell
    /// started inside a shell runs its own jobs there. Answered by a bare `OK` header with
    /// [`OpenSubsession::REPLY_HANDLES`] handle, the sub-session's session connection (see the
    /// module's text). `BUSY` if the job has a sub-session already, or the new one would be
    /// more than four below the console's own session.
    OpenSubsession = OPEN_SUBSESSION
);

impl OpenSubsession {
    pub const REPLY_HANDLES: usize = 1;
}

empty_message!(
    /// Takes the job's current stdin (phase 7.6 spec §5.5.1, ruling 76-D28): Ctrl+D on an
    /// empty line ends the input of the stream it was typed into and the console makes the
    /// job a new one, which the next program to read the terminal asks for with this. Answered
    /// by a bare `OK` header with [`TakeInput::REPLY_HANDLES`] handle, a read end (`READ`) of
    /// that new stream if one waits, else of the one key input goes to now.
    TakeInput = TAKE_INPUT
);

impl TakeInput {
    pub const REPLY_HANDLES: usize = 1;
}

/// Borrows the whole screen for the job (spec §9.2; only while it is in front): the body and
/// the one handle (a quota of the job's, room for two buffers: [`screen::Borrow`] gives the
/// size) of [`screen::Borrow`], which the console forwards to `dispd`. Answered by
/// [`Borrowed`], or a bare status header (`UNAVAILABLE` from a job not in front, while the
/// console has no screen, or from a job whose borrow was taken back with Ctrl+Alt+Backspace,
/// for the rest of its life; `BUSY` while a borrow is being asked for; and whatever `dispd`
/// answered).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrow(pub screen::Borrow);

impl Borrow {
    pub const HANDLES: usize = screen::Borrow::HANDLES;
}

impl<'a> Body<'a> for Borrow {
    const ORDINAL: u32 = BORROW;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.0.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        screen::Borrow::get(r).map(Borrow)
    }
}

codec!(Borrow);

/// The reply to [`Borrow`]: [`screen::Borrowed`]'s body and its four handles (buffers A and B,
/// the input channel, the control channel), passed on from `dispd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrowed(pub screen::Borrowed);

impl Borrowed {
    pub const HANDLES: usize = screen::Borrowed::HANDLES;
}

impl<'a> Body<'a> for Borrowed {
    const ORDINAL: u32 = BORROW;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.0.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        screen::Borrowed::get(r).map(Borrowed)
    }
}

codec!(Borrowed);
