//! Events on a private broker/instance connection. The endpoint and
//! kernel stamp establish authority. A generation or request ID never does.
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub mod action;
pub mod consent;
pub mod control;
pub mod permissions;
pub mod termination;
pub const CONTEXT: u32 = 0x1500;
pub const READY: u32 = 0x1501;
pub const DELIVER: u32 = 0x1502;
pub const COMPLETE: u32 = 0x1503;
pub const VERSION: u16 = 1;
pub const SIZE: usize = 48;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u16)]
pub enum Intent {
    Launch = 1,
    New,
    Documents,
    Url,
    Action,
    Login,
    Restore,
    Direct,
    Reopen,
    Quit,
}
impl Intent {
    pub fn bit(self) -> u16 {
        1 << (self as u16 - 1)
    }
    pub const ALL: u16 = (1 << 10) - 1;
    fn parse(n: u16) -> Result<Self, Status> {
        use Intent::*;
        [
            Launch, New, Documents, Url, Action, Login, Restore, Direct, Reopen, Quit,
        ]
        .get(n.wrapping_sub(1) as usize)
        .copied()
        .ok_or(BAD_MESSAGE)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Reply {
    Handled = 1,
    Unsupported,
    Cancelled,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Context(Intent),
    Ready(u16),
    Deliver(Intent),
    Complete(Reply),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instance {
    pub session: u64,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub instance: Instance,
    pub request: u64,
    pub event: Event,
}
impl Packet {
    /// One selected document or a narrow request data connection.
    pub fn handles(self) -> usize {
        usize::from(matches!(
            self.event,
            Event::Deliver(
                Intent::Documents | Intent::Url | Intent::Action | Intent::Restore | Intent::Direct
            )
        ))
    }
    fn check(self) -> Result<Self, Status> {
        let ready = matches!(self.event, Event::Ready(_));
        if self.instance.session == 0
            || self.instance.serial == 0
            || ready != (self.request == 0)
            || matches!(self.event,Event::Ready(mask) if mask & !Intent::ALL !=0)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, buf: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let (op, detail) = match self.event {
            Event::Context(i) => (CONTEXT, i as u16),
            Event::Ready(mask) => (READY, mask),
            Event::Deliver(i) => (DELIVER, i as u16),
            Event::Complete(r) => (COMPLETE, r as u16),
        };
        let mut w = Writer::new(buf);
        w.header(&Header::new(op))?;
        w.u16(VERSION)?;
        w.u16(detail)?;
        w.u32(0)?;
        w.u64(self.instance.session)?;
        w.u64(self.instance.serial)?;
        w.u64(self.request)?;
        Ok(w.len())
    }
    pub fn decode(buf: &[u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(buf);
        let h = r.header()?;
        if h != Header::new(h.ordinal) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let d = r.u16()?;
        if r.u32()? != 0 {
            return Err(BAD_MESSAGE);
        }
        let event = match h.ordinal {
            CONTEXT => Event::Context(Intent::parse(d)?),
            READY => Event::Ready(d),
            DELIVER => Event::Deliver(Intent::parse(d)?),
            COMPLETE => Event::Complete(match d {
                1 => Reply::Handled,
                2 => Reply::Unsupported,
                3 => Reply::Cancelled,
                4 => Reply::Failed,
                _ => return Err(BAD_MESSAGE),
            }),
            _ => return Err(BAD_MESSAGE),
        };
        let instance = Instance {
            session: r.u64()?,
            serial: r.u64()?,
        };
        let packet = Self {
            instance,
            request: r.u64()?,
            event,
        }
        .check()?;
        r.end()?;
        if packet.handles() != handles {
            return Err(BAD_MESSAGE);
        }
        Ok(packet)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample(event: Event) -> Packet {
        Packet {
            instance: Instance {
                session: 3,
                serial: 1 << 40,
            },
            request: if matches!(event, Event::Ready(_)) {
                0
            } else {
                7
            },
            event,
        }
    }
    #[test]
    fn app_events_are_versioned_exact_and_handle_checked() {
        for e in [
            Event::Context(Intent::Action),
            Event::Ready(Intent::ALL),
            Event::Deliver(Intent::Documents),
            Event::Complete(Reply::Cancelled),
        ] {
            let p = sample(e);
            let mut b = [0; SIZE + 1];
            assert_eq!(p.encode(&mut b), Ok(SIZE));
            let h = p.handles();
            for n in 0..=SIZE + 1 {
                assert_eq!(
                    Packet::decode(&b[..n], h),
                    if n == SIZE { Ok(p) } else { Err(BAD_MESSAGE) }
                )
            }
            assert_eq!(Packet::decode(&b[..SIZE], 1 - h), Err(BAD_MESSAGE));
            for i in [0, 5, 8, 12, 16, 19, 20] {
                b[i] ^= 128;
                assert_eq!(Packet::decode(&b[..SIZE], h), Err(BAD_MESSAGE));
                b[i] ^= 128;
            }
        }
    }
    #[test]
    fn app_ready_does_not_consume_a_request() {
        let mut p = sample(Event::Ready(1));
        p.request = 1;
        assert_eq!(p.encode(&mut [0; SIZE]), Err(BAD_MESSAGE));
        assert_eq!(
            sample(Event::Ready(!0)).encode(&mut [0; SIZE]),
            Err(BAD_MESSAGE)
        );
    }
}
