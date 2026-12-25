//! Scope changes share the compositor's dispatch turn. The acknowledgement
//! is emitted only after the client and the live desk enforce the reduction.
use super::*;
mod placement;
use sumi_proto::app::consent as rights;
use sumi_proto::window::{
    listing,
    starting::{self, Shown},
};
use windowd::observe::{Asker, Grants};
pub(crate) struct Dispatch<'a> {
    pub layout: &'a AttachedDesktop,
    pub hub: &'a mut Hub,
    pub desk: &'a mut Desk,
}
impl Dispatch<'_> {
    fn set_appearance(&mut self, conn: u64, b: &[u8], info: &MsgInfo) -> Result<(), Status> {
        let (binding, text) = sumi_proto::window::admission::appearance_request(b)?;
        if info.handles != 0
            || self.hub.brokers.get(&conn) != Some(&info.stamp)
            || !self.hub.slots.iter().any(|s| {
                s.owner == conn
                    && s.component == Some(Component::Panel)
                    && s.binding == binding
                    && s.client.is_some()
            })
        {
            return Err(from_error(Error::AccessDenied));
        }
        let mut a = sumi_gfx::appearance::Appearance::new(binding.launch);
        a.update(binding.launch, 2, text).map_err(|_| BAD_MESSAGE)?;
        if !self
            .desk
            .appearance(self.layout, binding.launch, &a.snapshot())
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    fn list(&self, conn: u64, h: Header, b: &[u8], info: &MsgInfo) -> Result<Reply, Status> {
        if h.txid == 0 || h.status != OK || h.flags != 0 || info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        // Refuses anything but 52 bytes.
        let binding = Binding::decode(b)?;
        let lease = self
            .hub
            .slots
            .iter()
            .find(|s| s.owner == conn && s.binding == binding)
            .map(|s| Asker {
                binding: s.binding,
                live: s.client.is_some(),
                window: s.client.as_ref().and_then(|c| c.standing()),
                scoped: s.scope.is_some(),
                component: s.component.is_some(),
                direct: s.direct,
            });
        let rows = self
            .desk
            .answer_list(self.hub.brokers.get(&conn), &info.stamp, lease)?;
        let mut reply = Reply::status(&h, OK);
        listing::encode(&h.reply(OK), &rows, &mut reply.bytes)?;
        Ok(reply)
    }
    /// For the broker, which waits for the program of this lease. It says no more
    /// than the lease would learn from its own pictures.
    fn shown(&self, conn: u64, h: Header, b: &[u8], info: &MsgInfo) -> Result<Reply, Status> {
        if h.txid == 0 || h.status != OK || h.flags != 0 || info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        // Refuses anything but 52 bytes.
        let binding = Binding::decode(b)?;
        if self.hub.brokers.get(&conn) != Some(&info.stamp) {
            return Err(from_error(Error::AccessDenied));
        }
        let mut slots = self.hub.slots.iter();
        let slot = slots
            .find(|s| s.owner == conn && s.binding == binding && s.client.is_some())
            .ok_or(NOT_FOUND)?;
        let seen = &self.hub.seen;
        let shown = Shown {
            time_ns: seen.total(sumi_rt::clock_get()).saturating_sub(slot.from),
            now: seen.now(),
        };
        let mut reply = Reply::status(&h, OK);
        reply.bytes = starting::encode(&h.reply(OK), shown)?.to_vec();
        Ok(reply)
    }
    fn scope(&mut self, conn: u64, h: Header, b: &[u8], info: &MsgInfo) -> Result<(), Status> {
        if h.txid == 0
            || h.status != OK
            || h.flags != 0
            || b.len() != if h.ordinal == SCOPE { 54 } else { PROOF_SIZE }
            || info.handles != 0
        {
            return Err(BAD_MESSAGE);
        }
        if self.hub.brokers.get(&conn) != Some(&info.stamp) {
            return Err(from_error(Error::AccessDenied));
        }
        let binding = Binding::decode(&b[..52])?;
        let mask = u16::from_le_bytes([b[52], b[53]]);
        if (h.ordinal != EXCHANGE && mask & !rights::ALL != 0) || binding.pid == 0 {
            return Err(BAD_MESSAGE);
        }
        let i = self
            .hub
            .slots
            .iter()
            .position(|s| s.owner == conn && s.binding == binding)
            .ok_or(NOT_FOUND)?;
        let slot = &mut self.hub.slots[i];
        // Component grants are immutable. Closing the lease revokes
        // them. Generic permission messages can never widen or replace one.
        if slot.component.is_some() || slot.direct {
            return Err(from_error(Error::AccessDenied));
        }
        // What the place gives stays, whatever the rights say.
        let grant = |mask| Grants::scoped(mask, slot.sheet);
        let c = slot.client.as_mut().ok_or(NOT_FOUND)?;
        if h.ordinal != SCOPE {
            let old = slot.scope.ok_or(NOT_FOUND)?;
            if h.ordinal == EXCHANGE {
                return c.answer(self.desk, binding.launch, Evidence::decode(b)?);
            }
            let (_, q) = parse_proof(b)?;
            if h.ordinal == PROVE {
                c.consume_permission(self.desk, q)?;
                slot.proof = Some((q, sumi_rt::deadline_after(125_000_000_000)));
            } else {
                let (issued, until) = slot.proof.take().ok_or(NOT_FOUND)?;
                if q != issued || sumi_rt::clock_get() >= until {
                    return Err(sumi_proto::UNAVAILABLE);
                }
                c.widen(grant(old | q.rights));
                slot.scope = Some(old | q.rights);
            }
            return Ok(());
        }
        slot.proof = None;
        match slot.scope {
            None if c.awaiting_hello() => c.observer.grants = grant(mask),
            Some(old) if old & mask == mask => {
                if let Err(e) = c.restrict(self.desk, grant(mask)) {
                    self.hub.fail(i, e);
                    return Err(sumi_proto::UNAVAILABLE);
                }
            }
            _ => return Err(from_error(Error::AccessDenied)),
        }
        slot.scope = Some(mask);
        Ok(())
    }
}
impl Handler for Dispatch<'_> {
    fn open(&mut self, o: &OpenRequest<'_>) -> Result<u32, Status> {
        self.hub.open(o)
    }
    fn closed(&mut self, conn: u64) {
        self.hub.closed(conn)
    }
    fn request(
        &mut self,
        conn: u64,
        b: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        self.hub.look(self.desk);
        if let Ok(h) = Header::decode(b)
            && h.ordinal == sumi_proto::window::admission::APPEARANCE
        {
            for &end in handles {
                let _ = handle_close(end);
            }
            let status = self.set_appearance(conn, b, info).err().unwrap_or(OK);
            return (h.txid != 0).then(|| Reply::status(&h, status));
        }
        use sumi_proto::window::placement::{READ, REOPEN, RESTORE};
        if let Ok(h) = Header::decode(b)
            && matches!(h.ordinal, READ | RESTORE | REOPEN)
        {
            for &end in handles {
                let _ = handle_close(end);
            }
            return (h.txid != 0).then(|| {
                self.placement(conn, h, b, info)
                    .unwrap_or_else(|e| Reply::status(&h, e))
            });
        }
        if let Ok(h) = Header::decode(b)
            && h.ordinal == listing::LIST
        {
            for &end in handles {
                let _ = handle_close(end);
            }
            return (h.txid != 0).then(|| {
                self.list(conn, h, b, info)
                    .unwrap_or_else(|e| Reply::status(&h, e))
            });
        }
        if let Ok(h) = Header::decode(b)
            && h.ordinal == starting::SHOWN
        {
            for &end in handles {
                let _ = handle_close(end);
            }
            return (h.txid != 0).then(|| {
                self.shown(conn, h, b, info)
                    .unwrap_or_else(|e| Reply::status(&h, e))
            });
        }
        if let Ok(h) = Header::decode(b)
            && matches!(h.ordinal, SCOPE | PROVE | CONFIRM | EXCHANGE)
        {
            for h in handles {
                let _ = handle_close(*h);
            }
            let status = self.scope(conn, h, b, info).err().unwrap_or(OK);
            return (h.txid != 0).then(|| Reply::status(&h, status));
        }
        if let Ok(h) = Header::decode(b)
            && h.ordinal == LOCKED
        {
            for &end in handles {
                let _ = handle_close(end);
            }
            let place = self.hub.slots.iter().find(|s| s.owner == conn && s.sheet);
            let broker = self.hub.brokers.get(&conn);
            #[cfg(feature = "desktop-tests")]
            let broker = broker.or(self.hub.control.as_ref().map(|(_, stamp)| stamp));
            let place = place.map(|s| s.binding);
            let status =
                self.desk
                    .lock_by(self.layout, broker, &info.stamp, place, handles.len(), b);
            return (h.txid != 0).then(|| Reply::status(&h, status));
        }
        self.hub.request(conn, b, info, handles)
    }
}
