//! Broker-owned lazy transfers. Peers come from authenticated channel
//! stamps. Only the trusted input route can supply gestures or hover.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
mod tests;
pub const MAX_BYTES: usize = 48 * 1024;
const INTERVAL: u64 = 2_000_000_000;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Slot {
    Clipboard,
    Primary,
    Drag,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Copy,
    Move,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gesture {
    Paste,
    Middle,
    Drop,
}
impl Gesture {
    fn slot(self) -> Slot {
        match self {
            Self::Paste => Slot::Clipboard,
            Self::Middle => Slot::Primary,
            Self::Drop => Slot::Drag,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Format {
    Text,
    Image,
    Rich,
    Files,
    Custom(String),
}
impl Format {
    fn valid(&self) -> bool {
        match self {
            Self::Custom(s) => {
                s.len() <= 96
                    && s.split_once('/').is_some_and(|(a, b)| {
                        !a.is_empty()
                            && !b.is_empty()
                            && a.bytes()
                                .chain(b.bytes())
                                .all(|v| v.is_ascii_alphanumeric() || b"+.-".contains(&v))
                    })
            }
            _ => true,
        }
    }
}
/// F is a broker-confined read-only file connection. File paths in byte
/// strings never acquire authority, even when labelled as files.
pub enum Payload<F> {
    Bytes(Vec<u8>),
    Files(Vec<F>),
}
impl<F> Payload<F> {
    fn check(&self, format: &Format) -> bool {
        match (self, format) {
            (Self::Files(f), Format::Files) => (1..=8).contains(&f.len()),
            (Self::Files(_), _) | (_, Format::Files) => false,
            (Self::Bytes(b), f) => {
                b.len() <= MAX_BYTES && (*f != Format::Text || std::str::from_utf8(b).is_ok())
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer {
    pub session: u64,
    pub slot: Slot,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub offer: Offer,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Finish {
    Keep,
    Remove { source: Peer, offer: Offer },
}
pub struct Delivery<F> {
    pub destination: Peer,
    pub payload: Payload<F>,
}
struct Owner {
    id: Offer,
    peer: Peer,
    formats: Vec<Format>,
    movable: bool,
}
struct Pending {
    ticket: Ticket,
    source: Peer,
    destination: Peer,
    format: Format,
    op: Operation,
    until: u64,
    delivered: bool,
}
pub struct Session {
    session: u64,
    uid: u32,
    serial: u64,
    primary: bool,
    owners: BTreeMap<Slot, Owner>,
    hover: Option<Peer>,
    gesture: Option<(Peer, Offer, u64)>,
    requests: BTreeMap<u64, Pending>,
}
impl Session {
    pub fn new(session: u64, uid: u32) -> Result<Self> {
        if session == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            session,
            uid,
            serial: 0,
            primary: false,
            owners: BTreeMap::new(),
            gesture: None,
            hover: None,
            requests: BTreeMap::new(),
        })
    }
    fn verify(&self, p: Peer) -> Result<()> {
        if !p.valid() || p.uid != self.uid || p.session != self.session {
            return Err(Error::Denied);
        }
        Ok(())
    }
    fn next(&mut self) -> Result<u64> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Unavailable)?;
        Ok(self.serial)
    }
    fn clear(&mut self, slot: Slot) {
        self.owners.remove(&slot);
        if slot == Slot::Drag {
            self.hover = None
        }
        if self.gesture.is_some_and(|(_, o, _)| o.slot == slot) {
            self.gesture = None
        }
        self.requests.retain(|_, r| r.ticket.offer.slot != slot)
    }
    pub fn primary(&mut self, on: bool) {
        self.primary = on;
        if !on {
            self.clear(Slot::Primary)
        }
    }
    pub fn offer(
        &mut self,
        source: Peer,
        slot: Slot,
        formats: Vec<Format>,
        movable: bool,
    ) -> Result<Offer> {
        self.verify(source)?;
        if slot == Slot::Primary && (!self.primary || formats != [Format::Text])
            || movable && slot != Slot::Drag
        {
            return Err(Error::Denied);
        }
        if formats.is_empty()
            || formats.len() > 8
            || formats.iter().any(|f| !f.valid())
            || formats.iter().collect::<BTreeSet<_>>().len() != formats.len()
        {
            return Err(Error::Invalid);
        }
        let id = Offer {
            session: self.session,
            slot,
            serial: self.next()?,
        };
        self.clear(slot);
        self.owners.insert(
            slot,
            Owner {
                id,
                peer: source,
                formats,
                movable,
            },
        );
        Ok(id)
    }
    pub fn withdraw(&mut self, source: Peer, id: Offer) -> Result<()> {
        if self.owner(id)?.peer != source {
            return Err(Error::Denied);
        }
        self.clear(id.slot);
        Ok(())
    }
    fn owner(&self, id: Offer) -> Result<&Owner> {
        self.owners
            .get(&id.slot)
            .filter(|o| o.id == id)
            .ok_or(Error::Stale)
    }
    pub fn hover(&mut self, id: Offer, dest: Peer) -> Result<&[Format]> {
        self.verify(dest)?;
        if id.slot != Slot::Drag || self.requests.values().any(|p| p.ticket.offer == id) {
            return Err(Error::Denied);
        }
        self.owner(id)?;
        if self.hover != Some(dest) {
            self.gesture = None;
            self.hover = Some(dest)
        }
        Ok(&self.owner(id)?.formats)
    }
    pub fn leave(&mut self) {
        self.hover = None;
        self.gesture = None
    }
    pub fn gesture(&mut self, dest: Peer, g: Gesture, now: u64) -> Result<(Offer, &[Format])> {
        self.verify(dest)?;
        self.gesture = None;
        let o = self.owners.get(&g.slot()).ok_or(Error::Stale)?;
        if g == Gesture::Drop && self.hover != Some(dest) {
            return Err(Error::Denied);
        }
        self.gesture = Some((dest, o.id, now.saturating_add(INTERVAL)));
        Ok((o.id, &o.formats))
    }
    /// The request yields only a fetch ticket. No content has left the owner.
    pub fn request(
        &mut self,
        dest: Peer,
        offer: Offer,
        format: Format,
        op: Operation,
        now: u64,
    ) -> Result<Ticket> {
        self.verify(dest)?;
        self.expire(now);
        let (p, o, _) = self.gesture.ok_or(Error::Denied)?;
        if p != dest || o != offer {
            return Err(Error::Denied);
        }
        self.gesture = None;
        let provider = self.owner(offer)?;
        if !provider.formats.contains(&format) || op == Operation::Move && !provider.movable {
            return Err(Error::Denied);
        }
        let source = provider.peer;
        if self.requests.len() >= 16 {
            return Err(Error::Unavailable);
        }
        if offer.slot == Slot::Drag {
            self.leave()
        }
        let ticket = Ticket {
            offer,
            serial: self.next()?,
        };
        self.requests.insert(
            ticket.serial,
            Pending {
                ticket,
                source,
                destination: dest,
                format,
                op,
                until: now.saturating_add(INTERVAL),
                delivered: false,
            },
        );
        Ok(ticket)
    }
    fn pending(&self, t: Ticket) -> Result<&Pending> {
        self.requests
            .get(&t.serial)
            .filter(|p| p.ticket == t)
            .ok_or(Error::Stale)
    }
    pub fn fetch(&self, t: Ticket) -> Result<(Peer, &Format)> {
        let p = self.pending(t)?;
        if p.delivered {
            return Err(Error::Stale);
        }
        Ok((p.source, &p.format))
    }
    pub fn deliver<F>(
        &mut self,
        source: Peer,
        t: Ticket,
        payload: Payload<F>,
        now: u64,
    ) -> Result<Delivery<F>> {
        self.expire(now);
        let p = self.pending(t)?;
        if source != p.source || p.delivered {
            return Err(Error::Denied);
        }
        if !payload.check(&p.format) {
            self.retire(t);
            return Err(Error::Invalid);
        }
        let destination = p.destination;
        self.requests.get_mut(&t.serial).unwrap().delivered = true;
        Ok(Delivery {
            destination,
            payload,
        })
    }
    pub fn finish(&mut self, dest: Peer, t: Ticket, accepted: bool, now: u64) -> Result<Finish> {
        self.expire(now);
        let p = self.pending(t)?;
        if dest != p.destination || !p.delivered {
            return Err(Error::Denied);
        }
        let result = if accepted && p.op == Operation::Move {
            Finish::Remove {
                source: p.source,
                offer: t.offer,
            }
        } else {
            Finish::Keep
        };
        self.retire(t);
        Ok(result)
    }
    fn retire(&mut self, t: Ticket) {
        self.requests.remove(&t.serial);
        if t.offer.slot == Slot::Drag {
            self.clear(Slot::Drag)
        }
    }
    pub fn cancel(&mut self, peer: Peer, t: Ticket) -> Result<()> {
        let p = self.pending(t)?;
        if peer != p.source && peer != p.destination {
            return Err(Error::Denied);
        }
        self.retire(t);
        Ok(())
    }
    pub fn expire(&mut self, now: u64) {
        if self.gesture.is_some_and(|(_, _, until)| now >= until) {
            self.gesture = None
        }
        if self
            .requests
            .values()
            .any(|p| p.ticket.offer.slot == Slot::Drag && now >= p.until)
        {
            self.clear(Slot::Drag)
        }
        self.requests.retain(|_, p| now < p.until)
    }
    pub fn disconnect(&mut self, peer: Peer) {
        if self.hover == Some(peer) || self.gesture.is_some_and(|(p, _, _)| p == peer) {
            self.leave()
        }
        for slot in [Slot::Drag, Slot::Clipboard, Slot::Primary] {
            if self.owners.get(&slot).is_some_and(|o| o.peer == peer) {
                self.clear(slot)
            }
        }
        if self
            .requests
            .values()
            .any(|p| p.ticket.offer.slot == Slot::Drag && p.destination == peer)
        {
            self.clear(Slot::Drag)
        }
        self.requests.retain(|_, p| p.destination != peer)
    }
    pub fn suspend(&mut self) {
        self.clear(Slot::Drag);
        self.gesture = None;
        self.requests.clear()
    }
    pub fn logout(&mut self) {
        self.suspend();
        self.owners.clear();
        self.session = 0
    }
}
