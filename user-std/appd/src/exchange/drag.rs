//! A drag retains the verified press throughout the lazy transfer.
//! Only a publication receipt can complete a move.
use sumi_exchange::{
    Peer, Result,
    transfer::{Finish, Format, Offer, Operation, Session, Slot, Ticket},
    wire::Message,
};

#[derive(Clone, Copy)]
pub struct Drag {
    pub tagged: bool,
    pub src: Peer,
    pub hover: Option<Peer>,
    pub until: u64,
    pub launch: u64,
    pub serial: u64,
    pub offer: Offer,
    pub operation: Operation,
}

impl Drag {
    pub fn begin(
        session: &mut Session,
        src: Peer,
        launch: u64,
        serial: u64,
        operation: Operation,
        until: u64,
    ) -> Result<Self> {
        let offer = session.offer(
            src,
            Slot::Drag,
            vec![Format::Text],
            operation == Operation::Move,
        )?;
        Ok(Self {
            tagged: false,
            src,
            hover: None,
            until,
            launch,
            serial,
            offer,
            operation,
        })
    }

    pub fn fetch(&self, ticket: u64) -> Message {
        if self.tagged {
            Message::FetchSelection(self.serial, ticket)
        } else {
            Message::FetchDrag(ticket)
        }
    }

    pub fn cancellation(&self) -> Option<Message> {
        self.tagged.then_some(Message::DragCancelled(self.serial))
    }

    pub fn drop_text(&self, id: u64, text: String) -> Message {
        match self.operation {
            Operation::Copy => Message::DropText(id, text),
            Operation::Move => Message::DropMove(id, text),
        }
    }

    /// Return the complete source reply. Copy sources already ended at fetch.
    /// The caller clears the drag without sending a second notification.
    pub fn finish(
        &self,
        session: &mut Session,
        peer: Peer,
        ticket: Ticket,
        receipt: &Message,
        now: u64,
    ) -> Option<Message> {
        if self.hover != Some(peer) || self.offer != ticket.offer || now >= self.until {
            return self.cancellation();
        }
        let accepted = match receipt {
            Message::Published(id) if *id == ticket.serial => self.operation == Operation::Move,
            Message::Accepted(id) if *id == ticket.serial => self.operation == Operation::Copy,
            _ => return self.cancellation(),
        };
        match session.finish(peer, ticket, accepted, now) {
            Ok(Finish::Remove { source, offer })
                if source == self.src
                    && offer == self.offer
                    && self.operation == Operation::Move =>
            {
                Some(Message::Moved(self.serial, ticket.serial))
            }
            Ok(Finish::Keep) if accepted && self.operation == Operation::Copy => None,
            _ => self.cancellation(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_exchange::{transfer::Gesture, wire::Message::*};
    const SRC: Peer = Peer {
        session: 8,
        uid: 3,
        app: 5,
        pid: 7,
    };
    const DST: Peer = Peer {
        app: 9,
        pid: 11,
        ..SRC
    };

    fn start(op: Operation) -> (Session, Drag, Ticket) {
        let mut s = Session::new(8, 3).unwrap();
        let mut d = Drag::begin(&mut s, SRC, 42, 17, op, 100).unwrap();
        s.hover(d.offer, DST).unwrap();
        d.hover = Some(DST);
        s.gesture(DST, Gesture::Drop, 1).unwrap();
        let t = s
            .request(DST, d.offer, Format::Text, d.operation, 1)
            .unwrap();
        assert_eq!(s.fetch(t), Ok((SRC, &Format::Text)));
        (s, d, t)
    }

    fn deliver(s: &mut Session, t: Ticket) {
        let data = s
            .deliver_bytes(SRC, t, Format::Text, b"text".to_vec(), 2)
            .unwrap();
        assert_eq!(data.destination, DST);
    }

    #[test]
    fn only_matching_publication_consumes_the_move_once() {
        let (mut s, d, t) = start(Operation::Move);
        let receipt = Published(t.serial);
        assert_eq!(d.finish(&mut s, DST, t, &receipt, 1), None);
        deliver(&mut s, t);
        assert_eq!(
            d.drop_text(t.serial, "text".into()),
            DropMove(t.serial, "text".into())
        );
        assert_eq!(d.finish(&mut s, SRC, t, &receipt, 3), None);
        assert_eq!(d.finish(&mut s, DST, t, &Published(t.serial + 1), 3), None);
        assert_eq!(
            d.finish(&mut s, DST, t, &receipt, 3),
            Some(Moved(17, t.serial))
        );
        assert_eq!(d.finish(&mut s, DST, t, &receipt, 4), None);
    }

    #[test]
    fn replies_follow_the_source_protocol_and_transfer_ticket() {
        use crate::exchange::Pending;
        for op in [Operation::Copy, Operation::Move] {
            let (_, mut drag, ticket) = start(op);
            assert_eq!(drag.cancellation(), None);
            assert_eq!(drag.fetch(ticket.serial), FetchDrag(ticket.serial));
            drag.tagged = true;
            assert_eq!(drag.cancellation(), Some(DragCancelled(17)));
            assert_eq!(drag.fetch(ticket.serial), FetchSelection(17, ticket.serial));
            for delivered in [true, false] {
                let pending = Pending {
                    src: SRC,
                    dst: DST,
                    ticket,
                    until: drag.until,
                    delivered,
                };
                let expected = if delivered { DST } else { SRC };
                assert!(pending.refused(expected, ticket.serial));
                assert!(!pending.refused(expected, ticket.serial + 1));
                assert!(!pending.refused(if delivered { SRC } else { DST }, ticket.serial));
            }
        }
    }

    #[test]
    fn queued_replies_require_live_endpoints_and_an_unexpired_transfer() {
        use crate::exchange::Pending;
        for delivered in [false, true] {
            for (closed, now) in [(Some(SRC), 3), (Some(DST), 3), (None, 100)] {
                let (mut s, d, t) = start(Operation::Move);
                if delivered {
                    deliver(&mut s, t);
                }
                let pending = Pending {
                    src: SRC,
                    dst: DST,
                    ticket: t,
                    until: d.until,
                    delivered,
                };
                assert!(pending.live(3, |_| true));
                assert!(!pending.live(now, |peer| Some(peer) != closed));
                s.cancel(DST, t).unwrap();
                assert_eq!(d.finish(&mut s, DST, t, &Published(t.serial), 4), None);

                let mut next = Drag::begin(&mut s, SRC, 42, 18, Operation::Move, 200).unwrap();
                s.hover(next.offer, DST).unwrap();
                next.hover = Some(DST);
                s.gesture(DST, Gesture::Drop, 101).unwrap();
                let retry = s
                    .request(DST, next.offer, Format::Text, Operation::Move, 101)
                    .unwrap();
                s.deliver_bytes(SRC, retry, Format::Text, b"retry".to_vec(), 102)
                    .unwrap();
                assert_eq!(
                    next.finish(&mut s, DST, retry, &Published(t.serial), 103),
                    None
                );
                assert_eq!(
                    next.finish(&mut s, DST, retry, &Published(retry.serial), 104),
                    Some(Moved(18, retry.serial))
                );
            }
        }
    }

    #[test]
    fn failed_moves_keep_the_source() {
        let failures: [fn(&mut Session, Ticket); 7] = [
            |s, t| {
                s.cancel(SRC, t).unwrap();
            },
            |s, t| {
                s.cancel(DST, t).unwrap();
            },
            |s, _| s.disconnect(SRC),
            |s, _| s.disconnect(DST),
            |s, _| s.suspend(),
            |s, _| s.logout(),
            |s, _| {
                s.offer(SRC, Slot::Drag, vec![Format::Text], true).unwrap();
            },
        ];
        for fail in failures {
            let (mut s, d, t) = start(Operation::Move);
            deliver(&mut s, t);
            fail(&mut s, t);
            assert_eq!(d.finish(&mut s, DST, t, &Published(t.serial), 3), None);
        }
        let (mut s, d, t) = start(Operation::Move);
        deliver(&mut s, t);
        assert_eq!(d.finish(&mut s, DST, t, &Published(t.serial), 100), None);
    }

    #[test]
    fn tagged_receipts_send_only_the_expected_source_reply() {
        for op in [Operation::Copy, Operation::Move] {
            for published in [false, true] {
                let (mut s, mut d, t) = start(op);
                d.tagged = true;
                deliver(&mut s, t);
                let receipt = if published {
                    Published(t.serial)
                } else {
                    Accepted(t.serial)
                };
                let expected = match (op, published) {
                    (Operation::Copy, false) => None,
                    (Operation::Move, true) => Some(Moved(17, t.serial)),
                    _ => Some(DragCancelled(17)),
                };
                assert_eq!(d.finish(&mut s, DST, t, &receipt, 3), expected);
            }
        }
    }

    #[test]
    fn copy_ack_never_authorizes_removal() {
        for op in [Operation::Copy, Operation::Move] {
            let (mut s, d, t) = start(op);
            deliver(&mut s, t);
            if op == Operation::Copy {
                assert_eq!(
                    d.drop_text(t.serial, "text".into()),
                    DropText(t.serial, "text".into())
                );
            }
            assert_eq!(d.finish(&mut s, DST, t, &Accepted(t.serial), 3), None);
            assert_eq!(d.finish(&mut s, DST, t, &Published(t.serial), 4), None);
        }
    }
}
