use super::*;
pub(super) use appd::exchange::drag::Drag;
use sumi_proto::window::admission::Evidence;

type Jobs = BTreeMap<Instance, ChildJob>;

impl Clients {
    pub(super) fn begin_drag(
        &mut self,
        peer: Peer,
        child: &ChildJob,
        serial: u64,
        operation: Operation,
        tagged: bool,
    ) -> Result<(), Error> {
        self.end_drag();
        let Some(mut drag) = child.launch_id().and_then(|launch| {
            Drag::begin(
                &mut self.transfers,
                peer,
                launch,
                serial,
                operation,
                deadline_after(30_000_000_000),
            )
            .ok()
        }) else {
            return self.send(
                peer,
                if tagged {
                    Clip::DragCancelled(serial)
                } else {
                    Clip::Denied
                },
            );
        };
        drag.tagged = tagged;
        self.drag = Some(drag);
        Ok(())
    }
    // Even a copy source waits for the fetch if no destination accepts.
    // Never echo a source's own DragCancel into its next operation.
    pub(super) fn end_drag(&mut self) {
        if let Some(d) = self.drag
            && let Some(reply) = d.cancellation()
        {
            let _ = self.send(d.src, reply);
        }
        self.clear_drag()
    }
    pub(super) fn clear_drag(&mut self) {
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
                || (d.operation == Operation::Move && !c.move_support)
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
            .request(dst, d.offer, Format::Text, d.operation, now)
        else {
            return false;
        };
        if !matches!(self.transfers.fetch(t),Ok((src,_)) if src==d.src) {
            return false;
        }
        let until = d.until.min(now.saturating_add(2_000_000_000));
        self.pending = Some(Pending {
            src: d.src,
            dst,
            ticket: t,
            until,
            delivered: false,
        });
        self.drag.as_mut().unwrap().until = until;
        self.send(d.src, d.fetch(t.serial)).is_ok()
    }
}
