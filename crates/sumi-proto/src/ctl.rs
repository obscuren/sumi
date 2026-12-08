//! The `ctl` protocol (consoles spec §12.4): the control channel between a process and whoever
//! started it, passed to the process under the handle name `ctl`. Both messages are bare
//! headers (no body) and events (`txid` 0, no reply):
//!
//! - [`HandlesInterrupts`], from the process, once, at start: it handles [`Interrupt`]. A
//!   process that never says so is killed on Ctrl+C instead (most programs need nothing).
//! - [`Interrupt`], from the starter: Ctrl+C reached the process's job.
//!
//! Each side's messages are untrusted bytes for the other: [`Message::decode`] reads either one
//! and refuses anything else with [`BAD_MESSAGE`](crate::BAD_MESSAGE).

use crate::header::{Header, empty_message};
use crate::{BAD_MESSAGE, HEADER_LEN, OK, Status};

/// [`HandlesInterrupts`].
pub const HANDLES_INTERRUPTS: u32 = 0xA00;
/// [`Interrupt`].
pub const INTERRUPT: u32 = 0xA01;

empty_message!(
    /// The process handles [`Interrupt`]: sent once, at start, by the process to its starter.
    HandlesInterrupts = HANDLES_INTERRUPTS
);

empty_message!(
    /// Ctrl+C: sent by the starter to a process that said [`HandlesInterrupts`].
    Interrupt = INTERRUPT
);

/// A message on a `ctl` channel, either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// [`HandlesInterrupts`].
    HandlesInterrupts,
    /// [`Interrupt`].
    Interrupt,
}

impl Message {
    /// Writes the message (a bare header, `txid` 0) to the start of `buf`; returns
    /// [`HEADER_LEN`].
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, Status> {
        match self {
            Message::HandlesInterrupts => HandlesInterrupts.encode(buf),
            Message::Interrupt => Interrupt.encode(buf),
        }
    }

    /// The `ctl` message in `buf` (the whole of it): exactly a header with one of the two
    /// ordinals, `txid` 0, status `OK` and no flags; anything else is [`BAD_MESSAGE`].
    pub fn decode(buf: &[u8]) -> Result<Message, Status> {
        if buf.len() != HEADER_LEN {
            return Err(BAD_MESSAGE);
        }
        let header = Header::decode(buf)?;
        if header.txid != 0 || header.status != OK || header.flags != 0 {
            return Err(BAD_MESSAGE);
        }
        match header.ordinal {
            HANDLES_INTERRUPTS => Ok(Message::HandlesInterrupts),
            INTERRUPT => Ok(Message::Interrupt),
            _ => Err(BAD_MESSAGE),
        }
    }
}
