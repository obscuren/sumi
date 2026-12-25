//! Bounded Kura directory change stream. The wait is a blocking call with
//! a caller-supplied deadline. A transport failure requires reopening.
//! [`Watch::wait_or`] can also be ended from outside, and goes on after its deadline.
use crate::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, call,
    call::{send, wait_reply, wait_reply_with},
    handle_close, ns, port_create, port_wait, wait_async, wait_one,
};
use alloc::{collections::BTreeMap, string::String};
use core::cell::Cell;
use sumi_proto::{
    BAD_MESSAGE, BUSY, OK, Status,
    dir::{DIRECTORY, watch::*},
    from_error,
    header::Header,
};

/// What ends [`Watch::wait_or`] on its `stop` handle.
pub const STOP: u32 = SIG_SIGNALED | SIG_PEER_CLOSED;

pub struct Watch {
    channel: Handle,
    seq: u64,
    dead: bool,
    /// The `txid` of a wait that the server has and has not answered. It takes only one.
    out: Option<u32>,
    /// Hears of the channel and the stop at once. Made by the first `wait_or`.
    both: Option<Both>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = handle_close(self.channel);
    }
}

/// How [`Watch::wait_or`] ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Woken {
    Event(Event),
    /// The deadline has passed. The watch is as good as before.
    Time,
    /// The watch is used up: drop it.
    Stop,
}

/// A port on which each handle has its own value as the key.
struct Both {
    port: Handle,
    /// Whether the port still owes a packet for the channel, and for which stop.
    channel: Cell<bool>,
    stop: Cell<Option<Handle>>,
}
impl Drop for Both {
    fn drop(&mut self) {
        let _ = handle_close(self.port);
    }
}
impl Both {
    fn new() -> Result<Self, Error> {
        Ok(Self {
            port: port_create()?,
            channel: Cell::new(false),
            stop: Cell::new(None),
        })
    }
    /// Waits until there is something on `channel`. True: until `stop` said so.
    fn wait(&self, channel: Handle, stop: Handle, until: u64) -> Result<bool, Error> {
        if !self.channel.get() {
            wait_async(
                channel,
                SIG_READABLE | SIG_PEER_CLOSED,
                self.port,
                channel.0,
            )?;
            self.channel.set(true);
        }
        if self.stop.get() != Some(stop) {
            wait_async(stop, STOP, self.port, stop.0)?;
            self.stop.set(Some(stop));
        }
        loop {
            let key = port_wait(self.port, until)?.key;
            if key == stop.0 {
                return Ok(true);
            }
            // Any other is that of a stop from an earlier call.
            if key == channel.0 {
                self.channel.set(false);
                return Ok(false);
            }
        }
    }
}
impl Watch {
    pub fn open(view: Handle, path: &str, until: u64) -> Result<Self, Status> {
        let (channel, _) = ns::open(view, path, DIRECTORY, until)?;
        let mut this = Self {
            channel,
            seq: 0,
            dead: false,
            out: None,
            both: None,
        };
        let event = this.send(REGISTER, 0, 0, until)?;
        if event.op != READY {
            return Err(BAD_MESSAGE);
        }
        this.seq = event.seq;
        Ok(this)
    }
    fn send(&mut self, op: u8, seq: u64, cursor: u64, until: u64) -> Result<Event, Status> {
        if self.dead {
            return Err(sumi_proto::UNAVAILABLE);
        }
        let mut m = [0; 64];
        let len = Request { op, seq, cursor }.encode(&mut m)?;
        let input = m.get_mut(..len).ok_or(BAD_MESSAGE)?;
        let mut output = [0; MAX];
        self.dead = true;
        let info =
            call(self.channel, input, &[], &mut output, &mut [], until).map_err(from_error)?;
        let txid = Header::decode(input)?.txid;
        self.answer(txid, &output, &info)
    }
    /// Reads the answer to `txid`. The watch is dead if it is none that a server gives.
    fn answer(&mut self, txid: u32, output: &[u8], info: &MsgInfo) -> Result<Event, Status> {
        let b = output.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        let h = Header::decode(b)?;
        if h.ordinal != WATCH || h.flags != 0 || h.txid != txid || info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        if h.status == BUSY {
            self.dead = false;
        }
        if h.status != OK {
            return Err(h.status);
        }
        let event = Event::decode(b)?;
        self.dead = false;
        Ok(event)
    }
    pub fn sequence(&self) -> u64 {
        self.seq
    }
    /// Build a complete replacement listing. The prior listing stays with the
    /// caller until ACK succeeds. BUSY means a mutation raced a scan page.
    /// BUSY is returned only if a [`wait_or`](Watch::wait_or) that ended
    /// with [`Woken::Time`] is still to be answered.
    pub fn scan(&mut self, until: u64) -> Result<BTreeMap<String, u64>, Status> {
        if self.out.is_some() {
            return Err(BUSY);
        }
        'again: loop {
            let mut entries = BTreeMap::new();
            let mut at = 0;
            let mut seq = 0;
            loop {
                let event = match self.send(SCAN, seq, at, until) {
                    Err(BUSY) => continue 'again,
                    r => r?,
                };
                if at != 0 && event.seq != seq {
                    return Err(BAD_MESSAGE);
                }
                seq = event.seq;
                match event.op {
                    ENTRY if entries.len() < 512 => {
                        if entries.insert(event.name, event.object).is_some() {
                            return Err(BAD_MESSAGE);
                        }
                    }
                    READY if at == 0 => {}
                    _ => return Err(BAD_MESSAGE),
                }
                if event.next == 0 {
                    break;
                }
                if event.next <= at {
                    return Err(BAD_MESSAGE);
                }
                at = event.next;
            }
            match self.send(ACK, seq, 0, until) {
                Err(BUSY) => continue,
                Ok(e) if e.seq == seq && e.op == READY => {
                    self.seq = seq;
                    return Ok(entries);
                }
                Err(s) => return Err(s),
                _ => return Err(BAD_MESSAGE),
            }
        }
    }
    /// OVERFLOW requires a new scan. It can arrive as the last event.
    pub fn wait(&mut self, until: u64) -> Result<Event, Status> {
        if self.dead {
            return Err(sumi_proto::UNAVAILABLE);
        }
        let event = match self.out.take() {
            None => self.send(WAIT, self.seq, 0, until)?,
            Some(txid) => {
                let mut output = [0; MAX];
                self.dead = true;
                let info = wait_reply(self.channel, txid, &mut output, &mut [], until)
                    .map_err(from_error)?;
                self.answer(txid, &output, &info)?
            }
        };
        self.heard(event)
    }
    /// [`wait`](Watch::wait), which `stop` can end: a handle that signals any of [`STOP`]
    /// from then on. It stays the caller's, and a stop goes before an event.
    ///
    /// After [`Woken::Time`] the request stays with the server, and the next call takes its
    /// answer. So no event is lost by a short deadline.
    pub fn wait_or(&mut self, until: u64, stop: Handle) -> Result<Woken, Status> {
        if self.dead {
            return Err(sumi_proto::UNAVAILABLE);
        }
        self.dead = true;
        match wait_one(stop, STOP, 0) {
            Ok(_) => return Ok(Woken::Stop),
            Err(Error::TimedOut) => {}
            Err(e) => return Err(from_error(e)),
        }
        let both = match self.both.take() {
            Some(both) => both,
            None => Both::new().map_err(from_error)?,
        };
        let txid = match self.out {
            Some(txid) => txid,
            None => {
                let mut m = [0; 64];
                let request = Request {
                    op: WAIT,
                    seq: self.seq,
                    cursor: 0,
                };
                let len = request.encode(&mut m)?;
                let input = m.get_mut(..len).ok_or(BAD_MESSAGE)?;
                send(self.channel, input, &[]).map_err(from_error)?
            }
        };
        self.out = Some(txid);
        let mut output = [0; MAX];
        let stopped = Cell::new(false);
        let info = wait_reply_with(
            self.channel,
            txid,
            &mut output,
            &mut [],
            until,
            |channel, until| {
                stopped.set(both.wait(channel, stop, until)?);
                // Only to end the wait: `stopped` says what it was.
                if stopped.get() {
                    Err(Error::TimedOut)
                } else {
                    Ok(())
                }
            },
        );
        self.both = Some(both);
        match info {
            Err(Error::TimedOut) if stopped.get() => Ok(Woken::Stop),
            Err(Error::TimedOut) => {
                self.dead = false;
                Ok(Woken::Time)
            }
            Err(e) => Err(from_error(e)),
            Ok(info) => {
                self.out = None;
                let event = self.answer(txid, &output, &info)?;
                self.heard(event).map(Woken::Event)
            }
        }
    }
    fn heard(&mut self, event: Event) -> Result<Event, Status> {
        if event.op == OVERFLOW {
            return Ok(event);
        }
        if !(CREATE..=RENAME).contains(&event.op) || self.seq.checked_add(1) != Some(event.seq) {
            return Ok(Event::marker(event.seq, OVERFLOW));
        }
        self.seq = event.seq;
        Ok(event)
    }
}
