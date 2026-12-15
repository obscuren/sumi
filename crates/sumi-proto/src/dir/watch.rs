//! Dedicated live directory connection. Wait is a deferred reply, so
//! no notification can fill another connection's reply channel.
use crate::{
    BAD_MESSAGE, NAME_MAX, OK, Status,
    header::{Body, Header, Reader, Writer, codec},
    path,
};
use alloc::string::String;

pub const WATCH: u32 = 0x1124;
pub const MAX: usize = 64 + 2 * NAME_MAX;
pub const REGISTER: u8 = 1;
pub const SCAN: u8 = 2;
pub const ACK: u8 = 3;
pub const WAIT: u8 = 4;
pub const READY: u8 = 0;
pub const ENTRY: u8 = 1;
pub const CREATE: u8 = 2;
pub const REMOVE: u8 = 3;
pub const CHANGE: u8 = 4;
pub const RENAME: u8 = 5;
pub const OVERFLOW: u8 = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub op: u8,
    pub seq: u64,
    pub cursor: u64,
}
impl Request {
    pub fn valid(self) -> bool {
        match self.op {
            REGISTER => self.seq == 0 && self.cursor == 0,
            SCAN => (self.seq == 0) == (self.cursor == 0),
            WAIT | ACK => self.seq != 0 && self.cursor == 0,
            _ => false,
        }
    }
}
impl<'a> Body<'a> for Request {
    const ORDINAL: u32 = WATCH;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.op)?;
        w.u64(self.seq)?;
        w.u64(self.cursor)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let q = Self {
            op: r.u8()?,
            seq: r.u64()?,
            cursor: r.u64()?,
        };
        if h.status != OK || h.flags != 0 || !q.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(q)
    }
}
codec!(Request);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    pub seq: u64,
    pub op: u8,
    pub object: u64,
    pub name: String,
    pub to: String,
    pub next: u64,
}
impl Event {
    pub fn marker(seq: u64, op: u8) -> Self {
        Self {
            seq,
            op,
            object: 0,
            name: String::new(),
            to: String::new(),
            next: 0,
        }
    }
    fn valid(&self) -> bool {
        self.seq != 0
            && (self.op == ENTRY || self.next == 0)
            && match self.op {
                READY | OVERFLOW => self.name.is_empty() && self.to.is_empty() && self.object == 0,
                ENTRY..=RENAME => {
                    self.object != 0
                        && path::check_name(&self.name).is_ok()
                        && if self.op == RENAME {
                            path::check_name(&self.to).is_ok() && self.to != self.name
                        } else {
                            self.to.is_empty()
                        }
                }
                _ => false,
            }
    }
}
impl<'a> Body<'a> for Event {
    const ORDINAL: u32 = WATCH;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.seq)?;
        w.u8(self.op)?;
        w.u64(self.object)?;
        w.str8(&self.name, NAME_MAX)?;
        w.str8(&self.to, NAME_MAX)?;
        w.u64(self.next)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let e = Self {
            seq: r.u64()?,
            op: r.u8()?,
            object: r.u64()?,
            name: r.str8(NAME_MAX)?.into(),
            to: r.str8(NAME_MAX)?.into(),
            next: r.u64()?,
        };
        if h.status != OK || h.flags != 0 || !e.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(e)
    }
}
codec!(Event);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_bounds_and_cursor_rules() {
        let mut buf = [0; MAX];
        let q = Request {
            op: SCAN,
            seq: 7,
            cursor: 1,
        };
        let n = q.encode(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]).unwrap(), q);
        assert!(!Request { cursor: 0, ..q }.valid());
        let e = Event {
            seq: 9,
            op: RENAME,
            name: "a".repeat(NAME_MAX),
            to: "b".repeat(NAME_MAX),
            object: 4,
            next: 0,
        };
        let n = e.encode(&mut buf).unwrap();
        for i in 0..n {
            assert!(Event::decode(&buf[..i]).is_err());
        }
        assert_eq!(Event::decode(&buf[..n]).unwrap(), e);
    }
}
