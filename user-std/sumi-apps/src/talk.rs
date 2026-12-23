//! The rules of the conversation, which are the same on the Mac.
use super::*;
use std::io;
use sumi_exchange::open::{ANSWER_MAX, Request};
use sumi_proto::app::tool::BUSY;

/// The connection to `appd`.
pub trait Wire {
    type File;
    fn send(&mut self, b: &[u8], file: Option<Self::File>) -> io::Result<()>;
    /// The next message, also one that came before the other end closed. Without
    /// `wait`, only one that is already there, or `WouldBlock` if there is none and
    /// the other end is still open.
    fn receive(&mut self, max: usize, wait: bool) -> io::Result<Vec<u8>>;
}
/// One request at a time. An error means that `appd` did not get it.
pub struct Talk<W> {
    /// None once an answer was missed, since the next one could be for that, once
    /// `appd` is gone, and after `BUSY`, since `appd` then closes it.
    wire: Option<W>,
    serial: u64,
}
impl<W: Wire> Talk<W> {
    pub fn new(wire: W) -> Self {
        Self {
            wire: Some(wire),
            serial: 0,
        }
    }
    pub fn open(&mut self, file: W::File, q: File) -> io::Result<Answer> {
        let serial = self.serial + 1;
        let File {
            name,
            app,
            mime,
            keep,
        } = q;
        let q = Request::File {
            serial,
            name,
            app,
            mime,
            keep,
        };
        self.ask(q, Some(file))
    }
    pub fn start(&mut self, app: App) -> io::Result<Answer> {
        let serial = self.serial + 1;
        self.ask(Request::Start { serial, app }, None)
    }
    fn ask(&mut self, q: Request, file: Option<W::File>) -> io::Result<Answer> {
        let b = q.encode().map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut wire = self.wire.take().ok_or(io::ErrorKind::NotConnected)?;
        self.serial = q.serial();
        // A connection too many may be closed before this. The reason is then
        // already there to read. Any other failure gets no answer, so if `appd` is
        // still there, the next request can use the connection.
        let sent = wire.send(&b, file);
        let reply = wire.receive(ANSWER_MAX, sent.is_ok());
        if reply.as_ref().is_ok_and(|b| b == BUSY) {
            return Ok(Answer::Busy);
        }
        if let Err(why) = sent {
            if reply.is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock) {
                self.wire = Some(wire);
                return Err(why);
            }
            return Err(io::ErrorKind::NotConnected.into());
        }
        match reply.ok().and_then(|b| Answer::decode(&b).ok()) {
            Some((serial, answer)) if serial == self.serial => {
                self.wire = Some(wire);
                Ok(answer)
            }
            _ => Ok(Answer::Uncertain),
        }
    }
}

#[cfg(test)]
mod tests;
