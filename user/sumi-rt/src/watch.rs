//! Bounded Kura directory change stream. The wait is a blocking call with
//! a caller-supplied deadline. A transport failure requires reopening.
use crate::{Handle, call, handle_close, ns};
use alloc::{collections::BTreeMap, string::String};
use sumi_proto::{
    BAD_MESSAGE, BUSY, OK, Status,
    dir::{DIRECTORY, watch::*},
    from_error,
    header::Header,
};

pub struct Watch {
    channel: Handle,
    seq: u64,
    dead: bool,
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = handle_close(self.channel);
    }
}
impl Watch {
    pub fn open(view: Handle, path: &str, until: u64) -> Result<Self, Status> {
        let (channel, _) = ns::open(view, path, DIRECTORY, until)?;
        let mut this = Self {
            channel,
            seq: 0,
            dead: false,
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
        let b = output.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        let h = Header::decode(b)?;
        if h.ordinal != WATCH
            || h.flags != 0
            || h.txid != Header::decode(input)?.txid
            || info.handles != 0
        {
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
    pub fn scan(&mut self, until: u64) -> Result<BTreeMap<String, u64>, Status> {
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
        let event = self.send(WAIT, self.seq, 0, until)?;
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
