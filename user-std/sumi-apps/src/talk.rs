//! The rules of the conversation, which are the same on the Mac.
use super::*;
use std::io;
use sumi_exchange::open::{ANSWER_MAX, Request};
use sumi_proto::app::{permissions::Identity, tool::BUSY};

/// The connection to `appd`.
pub trait Wire {
    type File;
    fn send(&mut self, b: &[u8], file: Option<Self::File>) -> io::Result<()>;
    /// The next message, also one that came before the other end closed. Without
    /// `wait`, only one that is already there, or `WouldBlock` if there is none and
    /// the other end is still open.
    fn receive(&mut self, max: usize, wait: bool) -> io::Result<Vec<u8>>;
}
/// What came back for a request that was sent.
enum Got<T> {
    Clear(T),
    /// Too many connections, so this one is over and nothing was done.
    Busy,
    /// Nobody knows whether it was done. This connection is over.
    Unclear,
}
/// One request at a time. An error means that `appd` did not get it.
pub struct Talk<W> {
    /// None once an answer was missed, since the next one could be for that, once
    /// `appd` is gone, and after `BUSY`, since `appd` then closes it.
    wire: Option<W>,
    serial: u64,
    /// From the list of running apps, 0 before that. `appd`'s numbers count within it.
    session: u64,
    /// From the last list of rights. A reset names one of these.
    installed: Vec<(Place, Identity)>,
}
impl<W: Wire> Talk<W> {
    /// `serial` is that of the last request that `appd` had on this connection.
    pub fn after(wire: W, serial: u64) -> Self {
        Self {
            wire: Some(wire),
            serial,
            session: 0,
            installed: Vec::new(),
        }
    }
    pub fn new(wire: W) -> Self {
        Self::after(wire, 0)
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
        self.request(q, Some(file))
    }
    pub fn start(&mut self, app: App) -> io::Result<Answer> {
        let serial = self.serial + 1;
        self.request(Request::Start { serial, app }, None)
    }
    fn request(&mut self, q: Request, file: Option<W::File>) -> io::Result<Answer> {
        let b = q.encode().map_err(|_| io::ErrorKind::InvalidInput)?;
        let read = |b: &[u8]| Answer::decode(b).ok();
        Ok(match self.ask(&b, file, ANSWER_MAX, read)? {
            Got::Clear(answer) => answer,
            Got::Busy => Answer::Busy,
            Got::Unclear => Answer::Uncertain,
        })
    }
    /// Sends `b`, which has the next serial. `read` gives the serial of an answer and what it says.
    fn ask<T>(
        &mut self,
        b: &[u8],
        file: Option<W::File>,
        max: usize,
        read: impl FnOnce(&[u8]) -> Option<(u64, T)>,
    ) -> io::Result<Got<T>> {
        let mut wire = self.wire.take().ok_or(io::ErrorKind::NotConnected)?;
        self.serial += 1;
        // A connection too many may be closed before this. The reason is then
        // already there to read. Any other failure gets no answer, so if `appd` is
        // still there, the next request can use the connection.
        let sent = wire.send(b, file);
        let reply = wire.receive(max, sent.is_ok());
        if reply.as_ref().is_ok_and(|b| b == BUSY) {
            return Ok(Got::Busy);
        }
        if let Err(why) = sent {
            if reply.is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock) {
                self.wire = Some(wire);
                return Err(why);
            }
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(match reply.ok().and_then(|b| read(&b)) {
            Some((serial, answer)) if serial == self.serial => {
                self.wire = Some(wire);
                Got::Clear(answer)
            }
            _ => Got::Unclear,
        })
    }
}

mod security;
mod tell;
#[cfg(test)]
mod tests;
