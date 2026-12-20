//! The registry belongs to the login. A tray host only receives
//! presentation data and expiring tokens, never application handles.
use super::*;
use appd::{Owner, tray::Tray};
use sumi_exchange::tray::{MAX, Message as M};
// Prompt numbers start at one. Use the otherwise unused zero prompt slot.
pub(super) const KEY: u64 = access::KEY;
struct Host {
    h: OwnedHandle,
    owner: Owner,
}
impl Host {
    fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(raw(&self.h), SIG_READABLE | SIG_PEER_CLOSED, port, KEY)
    }
}
#[derive(Default)]
pub(super) struct Registry {
    host: Option<Host>,
    displayed: Option<u64>,
    entries: Tray,
    pending: std::collections::BTreeSet<u64>,
}
fn send(h: Handle, m: M) -> Result<(), Error> {
    channel_write(h, &m.encode().map_err(|_| Error::Invalid)?, &[])
}
impl Registry {
    pub(super) fn connected(&self) -> bool {
        self.host.is_some()
    }
    pub(super) fn notices(&mut self, preview: Option<&sumi_exchange::notice::Preview>) {
        let token = preview.map(|p| p.token);
        if self.displayed == token {
            return;
        }
        if let Some(h) = &self.host
            && let Ok(b) = sumi_exchange::notice::Message::Display(preview.cloned()).encode()
        {
            if channel_write(raw(&h.h), &b, &[]).is_err() {
                self.host = None;
            } else {
                self.displayed = token;
            }
        }
    }
    fn publish(&mut self) {
        if let Some(h) = &self.host
            && send(raw(&h.h), M::Snapshot(self.entries.snapshot())).is_err()
        {
            self.host = None;
        }
    }
    pub(super) fn retire(&mut self, owner: Instance) {
        if self.entries.retire(owner) {
            self.publish();
        }
    }
    pub(super) fn settle(&mut self, broker: &mut Broker) {
        self.pending.retain(|id| broker.take(*id).is_none());
    }
    pub(super) fn post(&mut self, i: Instance, m: M, reply: OwnedHandle, broker: &super::Broker) {
        if let M::Stay(key) = m {
            let _ = send(raw(&reply), M::Ack(self.entries.can_stay(broker, i, key)));
            return;
        }
        let ok = match m {
            M::Post(item) => self.entries.post(i, item).is_ok(),
            M::Remove(id) => self.entries.remove(i, id),
            _ => false,
        };
        if ok {
            self.publish();
        }
        let _ = send(raw(&reply), M::Ack(ok));
    }
}
impl Driver {
    pub(super) fn attach_tray(
        &mut self,
        b: &[u8],
        transfer: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        if b.len() != 28 {
            return Err(Error::Invalid);
        }
        let n = |from: usize| u64::from_le_bytes(b[from..from + 8].try_into().unwrap());
        let serial = n(4);
        if serial <= self.serial {
            return Err(Error::Invalid);
        }
        self.serial = serial;
        let owner = Owner {
            uid: self.owner.uid,
            pid: n(12),
            app: n(20),
        };
        if owner.pid == 0 || owner.app == 0 || owner.pid == self.owner.pid {
            return self.answer(serial, 0, Code::Denied);
        }
        if self.tray.host.is_some() {
            return self.answer(serial, 0, Code::Busy);
        }
        self.install_tray(owner, transfer.ok_or(Error::Invalid)?)?;
        self.answer(serial, 0, Code::Reset)
    }
    pub(super) fn install_tray(&mut self, owner: Owner, h: OwnedHandle) -> Result<(), Error> {
        let host = Host { owner, h };
        host.arm(raw(&self.port))?;
        if self.inbox.is_quiet() {
            let q = sumi_exchange::notice::Message::Quiet(true)
                .encode()
                .map_err(|_| Error::Invalid)?;
            if channel_write(raw(&host.h), &q, &[]).is_err() {
                return Err(Error::PeerClosed);
            }
        }
        self.tray.displayed = None;
        self.tray.host = Some(host);
        self.tray.publish();
        Ok(())
    }
    pub(super) fn tray_packet(&mut self) -> Result<(), Error> {
        let h = self.tray.host.take().ok_or(Error::PeerClosed)?;
        let mut b = [0; MAX];
        let (stamp, n, transfer) = match read(raw(&h.h), &mut b) {
            Err(Error::ShouldWait) => {
                self.tray.host = Some(h);
                return Ok(());
            }
            result => result?,
        };
        if Owner::from(&stamp) != h.owner || transfer.is_some() {
            return Err(Error::AccessDenied);
        }
        if let Ok(sumi_exchange::program::Menu::Tray(width)) =
            sumi_exchange::program::Menu::decode(&b[..n])
        {
            if let Some(d) = &mut self.desktop {
                d.tray_width(width);
            }
            h.arm(raw(&self.port))?;
            self.tray.host = Some(h);
            return Ok(());
        }
        if b[..n].starts_with(b"SN01") {
            let m = sumi_exchange::notice::Message::decode(&b[..n]).map_err(|_| Error::Invalid)?;
            self.notice_event(m);
            h.arm(raw(&self.port))?;
            self.tray.host = Some(h);
            return Ok(());
        }
        let (token, intent) = match M::decode(&b[..n]).map_err(|_| Error::Invalid)? {
            M::Activate(token) => (token, Intent::Reopen),
            M::Quit(token) => (token, Intent::Quit),
            _ => return Err(Error::Invalid),
        };
        if self.tray.pending.len() < 8
            && let Some(i) = self.tray.entries.resolve(token)
        {
            if let Ok(t) = self.broker.admit(
                Destination::Live(i),
                intent,
                clock_get(),
                deadline_after(STARTUP),
                None,
            ) {
                self.tray.pending.insert(t.id);
            }
        }
        h.arm(raw(&self.port))?;
        self.tray.host = Some(h);
        Ok(())
    }
}
