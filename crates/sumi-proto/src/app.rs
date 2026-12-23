//! Events on a private broker/instance connection. The endpoint and
//! kernel stamp establish authority. A generation or request ID never does.
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub mod action;
pub mod consent;
pub mod control;
mod document;
pub use document::{DOCUMENT_MAX, Document, NAME_MAX, UNNAMED, deliverable, label};
pub mod permissions;
pub mod termination;
pub mod tool;
pub const CONTEXT: u32 = 0x1500;
pub const READY: u32 = 0x1501;
pub const DELIVER: u32 = 0x1502;
pub const COMPLETE: u32 = 0x1503;
pub const VERSION: u16 = 1;
/// Every event but the delivery of a document. See [`Document`].
pub const SIZE: usize = 48;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u16)]
pub enum Intent {
    Launch = 1,
    New,
    // 3 was `Documents` without a file name. See `OLD_DOCUMENTS`.
    Url = 4,
    Action,
    Login,
    Restore,
    Direct,
    Reopen,
    Quit,
    Documents,
}
impl Intent {
    pub fn bit(self) -> u16 {
        1 << (self as u16 - 1)
    }
    /// The bit of the retired number 3: a file without its name. An app that was
    /// built then still registers it, so never use the number or the bit again.
    /// It stands for no intent, so nothing is ever delivered for it.
    pub const OLD_DOCUMENTS: u16 = 1 << 2;
    /// Every bit that an app may register, the retired one too.
    pub const ALL: u16 = (1 << 11) - 1;
    fn parse(n: u16) -> Result<Self, Status> {
        use Intent::*;
        [
            Launch, New, Url, Action, Login, Restore, Direct, Reopen, Quit, Documents,
        ]
        .into_iter()
        .find(|i| *i as u16 == n)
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
    fn carries_document(self) -> bool {
        self.event == Event::Deliver(Intent::Documents)
    }
    /// Every event but a delivered document, which needs [`Document::encode`].
    pub fn encode(self, buf: &mut [u8]) -> Result<usize, Status> {
        if self.carries_document() {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(buf);
        self.write(&mut w)?;
        Ok(w.len())
    }
    fn write(self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        let (op, detail) = match self.event {
            Event::Context(i) => (CONTEXT, i as u16),
            Event::Ready(mask) => (READY, mask),
            Event::Deliver(i) => (DELIVER, i as u16),
            Event::Complete(r) => (COMPLETE, r as u16),
        };
        w.header(&Header::new(op))?;
        w.u16(VERSION)?;
        w.u16(detail)?;
        w.u32(0)?;
        w.u64(self.instance.session)?;
        w.u64(self.instance.serial)?;
        w.u64(self.request)
    }
    /// Every event but a delivered document, for a program that opens none.
    pub fn decode(buf: &[u8], handles: usize) -> Result<Self, Status> {
        match Self::receive(buf, handles)? {
            (packet, None) => Ok(packet),
            _ => Err(BAD_MESSAGE),
        }
    }
    /// Any event. Exactly the delivery of a document has one.
    pub fn receive(buf: &[u8], handles: usize) -> Result<(Self, Option<Document<'_>>), Status> {
        let mut r = Reader::new(buf);
        let packet = Self::read(&mut r)?;
        let document = if packet.carries_document() {
            Some(Document::read(&mut r)?)
        } else {
            None
        };
        r.end()?;
        if packet.handles() != handles {
            return Err(BAD_MESSAGE);
        }
        Ok((packet, document))
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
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
        Self {
            instance,
            request: r.u64()?,
            event,
        }
        .check()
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
            Event::Context(Intent::Documents),
            Event::Ready(Intent::ALL),
            Event::Deliver(Intent::Action),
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
    fn the_number_of_the_old_file_event_stays_retired() {
        use Intent::*;
        let intents = [
            (Launch, 1),
            (New, 2),
            (Url, 4),
            (Action, 5),
            (Login, 6),
            (Restore, 7),
            (Direct, 8),
            (Reopen, 9),
            (Quit, 10),
            // An app that was built for the old form knows no number above 10.
            (Documents, 11),
        ];
        for n in 0..=u16::MAX {
            let known = intents.iter().find(|(_, m)| *m == n).map(|(i, _)| *i);
            assert_eq!(Intent::parse(n).ok(), known, "{n}");
        }
        assert_eq!(Intent::ALL, (1 << 11) - 1);
        let bits = intents.iter().fold(0, |b, (i, _)| b | i.bit());
        assert_eq!(bits, Intent::ALL & !Intent::OLD_DOCUMENTS);
        assert_eq!(Intent::OLD_DOCUMENTS, 1 << 2);

        // An old app still gets through its start with all of its old bits.
        let old = sample(Event::Ready((1 << 10) - 1));
        let mut b = [0; SIZE];
        old.encode(&mut b).unwrap();
        assert_eq!(Packet::decode(&b, 0), Ok(old));
        // The old number itself is refused as a context and as a delivery.
        for event in [Event::Context(Url), Event::Deliver(Url)] {
            let p = sample(event);
            p.encode(&mut b).unwrap();
            assert_eq!(Packet::decode(&b, p.handles()), Ok(p));
            b[18] = 3;
            for handles in [0, 1] {
                assert_eq!(Packet::receive(&b, handles), Err(BAD_MESSAGE));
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
