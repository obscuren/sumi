use super::*;
use sumi_exchange::transfer::Offer;
use sumi_proto::window::admission::Evidence;

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub(super) src: Peer,
    pub(super) hover: Option<Peer>,
    pub(super) until: u64,
    launch: u64,
    serial: u64,
    offer: Offer,
}
type Jobs = BTreeMap<Instance, ChildJob>;

impl Clients {
    pub(super) fn begin_drag(
        &mut self,
        peer: Peer,
        child: &ChildJob,
        serial: u64,
    ) -> Result<(), Error> {
        self.end_drag();
        let launch = child.launch_id().ok_or(Error::PeerClosed)?;
        let offer = self
            .transfers
            .offer(peer, Slot::Drag, vec![Format::Text], false)
            .map_err(|_| Error::Invalid)?;
        self.drag = Some(Drag {
            src: peer,
            hover: None,
            until: deadline_after(30_000_000_000),
            launch,
            serial,
            offer,
        });
        Ok(())
    }
    pub(super) fn end_drag(&mut self) {
        if let Some(d) = self.drag.take() {
            if self.pending.is_some_and(|p| p.ticket.offer == d.offer) {
                self.cancel()
            }
            if let Some(dst) = d.hover {
                let _ = self.send(dst, Clip::Preview(false));
            }
            let _ = self.transfers.withdraw(d.src, d.offer);
        }
    }
    /// The issuer alone converts the launch and press into a query on
    /// another client's lease. Never forward a destination from a sender.
    pub(super) fn target(&self, jobs: &Jobs, purpose: Purpose) -> Option<Peer> {
        let d = self.drag?;
        let until = d.until.min(deadline_after(250_000_000));
        self.clients.iter().find_map(|(i, c)| {
            if c.peer == d.src
                || clock_get() >= until
                || (purpose == Purpose::Deliver && Some(c.peer) != d.hover)
            {
                return None;
            }
            jobs.get(i)?
                .exchange(
                    Evidence {
                        purpose,
                        epoch: d.launch,
                        serial: d.serial,
                    },
                    until,
                )
                .ok()?;
            Some(c.peer)
        })
    }
    pub(super) fn update_drag(&mut self, peer: Peer, jobs: &Jobs, release: bool) {
        let Some(d) = self.drag.filter(|d| d.src == peer) else {
            return;
        };
        if self.pending.is_some_and(|p| p.ticket.offer == d.offer) {
            return;
        }
        let dst = self.target(
            jobs,
            if release {
                Purpose::Drop
            } else {
                Purpose::Hover
            },
        );
        if dst != d.hover {
            if let Some(old) = d.hover {
                let _ = self.send(old, Clip::Preview(false));
            }
            self.transfers.leave();
            self.drag.as_mut().unwrap().hover = dst;
            if let Some(next) = dst
                && (self.transfers.hover(d.offer, next).is_err()
                    || self.send(next, Clip::Preview(true)).is_err())
            {
                self.end_drag();
                return;
            }
        }
        if release && dst.is_none_or(|dest| !self.fetch_drop(d, dest)) {
            self.end_drag()
        }
    }
    fn fetch_drop(&mut self, d: Drag, dst: Peer) -> bool {
        let now = clock_get();
        if self.pending.is_some() || self.transfers.gesture(dst, Gesture::Drop, now).is_err() {
            return false;
        }
        let Ok(t) = self
            .transfers
            .request(dst, d.offer, Format::Text, Operation::Copy, now)
        else {
            return false;
        };
        if !matches!(self.transfers.fetch(t),Ok((src,_)) if src==d.src) {
            return false;
        }
        let until = d.until.min(deadline_after(2_000_000_000));
        self.pending = Some(Pending {
            src: d.src,
            dst,
            ticket: t,
            until,
            delivered: false,
        });
        self.drag.as_mut().unwrap().until = until;
        self.send(d.src, Clip::FetchDrag(t.serial)).is_ok()
    }
}
