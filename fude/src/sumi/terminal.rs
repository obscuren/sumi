//! The terminal brush's `vt` editor edits on, on Sumi (plan 7e Task 2; consoles spec §12.2,
//! §12.3, §13): the job the shell is in front as, through its job connection and its stdin.
//!
//! - Raw mode for editing is `SET_MODES` with the editor's modes ([`EDITING`]: no line
//!   editing, no echo, Ctrl+C as the byte 0x03, output's LF still shown as CR LF, as brush's
//!   editor draws), after `GET_MODES` saved the modes in force; leaving it sets the saved ones
//!   again (cooked, when the shell started). `consoled` keeps modes per job, and refuses them
//!   from a job not in front (`UNAVAILABLE`): an error, which the editor reports.
//! - Its width is `GET_SIZE`'s, asked once a line (the editor reads it once a line); the
//!   `RESIZED` events on the job connection are let go by those calls (`sumi_rt::call` drops
//!   what is not its reply).
//! - Keys are read from the job's stdin stream, waiting while it is empty; its end (the console
//!   closed it, or Ctrl+D) reads as 0 bytes.
//!
//! Only the interpreter thread uses the job connection (one caller a channel, F31).
//!
//! This is brush's editor's terminal, the fallback (`FUDE_EDITOR=brush`, or Fude's own editor
//! cannot start). Fude's own editor (phase 7.5b Task 7, `crate::sumi::editor`) edits on the same
//! job through `std`'s terminal, another connection to it and a duplicate of its stdin; the
//! shell then closes this one before the first line is read, having set no modes on it, so the
//! job's keys have one reader and its modes one connection that sets them (pre-flight A9).

use std::io;
use std::os::sumi::handle::{AsRawHandle, OwnedHandle};
use std::time::Duration;

use brush_interactive::vt::Terminal;
use sumi_proto::OK;
use sumi_proto::header::Header;
use sumi_proto::term::{CurrentModes, GetModes, GetSize, Modes, SetModes, Size};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, call, deadline_after, stream_read,
    wait_one,
};

/// The modes brush's editor edits in: every key a byte, nothing echoed, Ctrl+C the byte 0x03
/// (the editor's interrupt), and output's LF shown as CR LF (the editor draws lines with `\n`).
pub const EDITING: Modes = Modes {
    canonical: false,
    echo: false,
    keys_as_events: false,
    map_newline: true,
};

/// How long the console may take to answer a request on the job connection.
const ANSWER_NS: u64 = 5_000_000_000;

/// The session's terminal for brush's editor: a job connection and the job's stdin.
pub struct SessionTerminal {
    conn: OwnedHandle,
    input: OwnedHandle,
    /// The modes to set again when the editor is done, saved when it started.
    saved: Option<Modes>,
}

fn status_of(reply: &[u8]) -> sumi_proto::Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

impl SessionTerminal {
    /// The terminal of the job whose connection is `conn` and whose stdin stream's read end is
    /// `input`; it keeps both.
    #[must_use]
    pub const fn new(conn: OwnedHandle, input: OwnedHandle) -> Self {
        Self {
            conn,
            input,
            saved: None,
        }
    }

    fn conn(&self) -> Handle {
        Handle(self.conn.as_raw_handle())
    }

    fn input(&self) -> Handle {
        Handle(self.input.as_raw_handle())
    }

    /// One request on the job connection: the reply's bytes.
    fn ask(
        &self,
        encode: impl FnOnce(&mut [u8]) -> Result<usize, sumi_proto::Status>,
    ) -> io::Result<Vec<u8>> {
        let mut request = vec![0u8; 64];
        let n = encode(&mut request)
            .map_err(|s| io::Error::other(format!("encode: {}", StatusName(s))))?;
        request.truncate(n);
        let mut reply = vec![0u8; 64];
        let info = call(
            self.conn(),
            &mut request,
            &[],
            &mut reply,
            &mut [],
            deadline_after(ANSWER_NS),
        )
        .map_err(|e| io::Error::other(format!("the terminal: {e:?}")))?;
        reply.truncate(info.bytes as usize);
        Ok(reply)
    }

    /// The job's modes now (`GET_MODES`).
    fn modes(&self) -> io::Result<Modes> {
        let reply = self.ask(|b| GetModes.encode(b))?;
        CurrentModes::decode(&reply).map(|m| m.modes).map_err(|_| {
            io::Error::other(format!(
                "GetModes answered {}",
                StatusName(status_of(&reply))
            ))
        })
    }

    /// Sets the job's modes (`SET_MODES`).
    fn set_modes(&self, modes: Modes) -> io::Result<()> {
        let reply = self.ask(|b| SetModes { modes }.encode(b))?;
        match status_of(&reply) {
            OK => Ok(()),
            s => Err(io::Error::other(format!(
                "SetModes answered {}",
                StatusName(s)
            ))),
        }
    }
}

impl Terminal for SessionTerminal {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        // The modes in force before the first switch are the ones to go back to.
        if self.saved.is_none() {
            self.saved = Some(self.modes().unwrap_or(Modes::COOKED));
        }
        self.set_modes(EDITING)
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        let modes = self.saved.take().unwrap_or(Modes::COOKED);
        self.set_modes(modes)
    }

    fn columns(&self) -> Option<usize> {
        let reply = self.ask(|b| GetSize.encode(b)).ok()?;
        Size::decode(&reply).ok().map(|s| usize::from(s.cols))
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match stream_read(self.input(), buf) {
                Ok(n) => return Ok(n),
                Err(Error::ShouldWait) => {
                    wait_one(self.input(), SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(|e| io::Error::other(format!("the terminal: {e:?}")))?;
                }
                Err(Error::PeerClosed) => return Ok(0),
                Err(e) => return Err(io::Error::other(format!("the terminal: {e:?}"))),
            }
        }
    }

    fn wait_for_input(&mut self, timeout: Duration) -> io::Result<bool> {
        let ns = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
        match wait_one(
            self.input(),
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(ns),
        ) {
            Ok(_) => Ok(true),
            Err(Error::TimedOut) => Ok(false),
            Err(e) => Err(io::Error::other(format!("the terminal: {e:?}"))),
        }
    }
}
