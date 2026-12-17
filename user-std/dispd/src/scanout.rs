//! Ownership at the display/driver boundary. A barrier and a single
//! outstanding read may coexist. Neither reply substitutes for the other.
use sumi_proto::{
    CANCELLED, OK,
    header::Header,
    scanout::{self, Command, pool::Request},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    pub generation: u64,
    pub epoch: u64,
    pub submission: u64,
    pub slot: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Private,
    Desktop(Frame),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Retired(Reader, bool),
    Blank,
}
#[derive(Clone, Copy)]
struct Pending {
    id: Header,
    deadline: u64,
}

#[derive(Default)]
pub struct Stream {
    seq: u32,
    active: Option<(Pending, Reader)>,
    barrier: Option<Pending>,
    // Includes an admitted transition that may still reach SET_SCANOUT.
    visible: Option<Frame>,
}
impl Stream {
    pub fn fresh(&mut self, ordinal: u32) -> Option<Header> {
        self.seq = self.seq.checked_add(1)?;
        Some(Header {
            txid: self.seq,
            ..Header::new(ordinal)
        })
    }
    /// Exclusive setup and asynchronous presents share one sequence on
    /// the authenticated connection. A refusal is just as specific to a
    /// request as a successful reply, even for an identical mode.
    pub fn setup(&mut self, command: Command) -> Option<(Header, [u8; scanout::LEN])> {
        if self.pending() {
            return None;
        }
        let mut bytes = command.encode().ok()?;
        let header = self.fresh(Header::decode(&bytes).ok()?.ordinal)?;
        header.encode(&mut bytes).ok()?;
        Some((header, bytes))
    }

    pub fn pending(&self) -> bool {
        self.active.is_some() || self.barrier.is_some()
    }
    pub fn private(&self) -> bool {
        matches!(self.active, Some((_, Reader::Private)))
    }
    pub fn deadline(&self) -> Option<u64> {
        self.active
            .map(|(p, _)| p.deadline)
            .into_iter()
            .chain(self.barrier.map(|p| p.deadline))
            .min()
    }
    pub fn visible(&self) -> Option<Frame> {
        self.visible
    }
    pub fn barrier_needed(&self, live: Option<(u64, u64)>) -> Option<Request> {
        let f = self.visible?;
        if self.barrier.is_some() || live == Some((f.generation, f.epoch)) {
            return None;
        }
        Some(Request::Barrier {
            generation: f.generation,
            epoch: f.epoch.saturating_add(1),
        })
    }
    pub fn start(&mut self, reader: Reader, ordinal: u32, deadline: u64) -> Option<Header> {
        if self.pending() {
            return None;
        }
        match reader {
            Reader::Private if self.visible.is_some() => return None,
            Reader::Desktop(f) if self.barrier_needed(Some((f.generation, f.epoch))).is_some() => {
                return None;
            }
            _ => {}
        }
        let id = self.fresh(ordinal)?;
        if let Reader::Desktop(f) = reader {
            self.visible = Some(f);
        }
        self.active = Some((Pending { id, deadline }, reader));
        Some(id)
    }
    pub fn fence(&mut self, deadline: u64) -> Option<Header> {
        let req = self.barrier_needed(None)?;
        let id = self.fresh(req.ordinal())?;
        self.barrier = Some(Pending { id, deadline });
        Some(id)
    }
    /// The driver replies to a superseded read before acknowledging the
    /// fence. An invalid reply leaves ownership unchanged for quarantine.
    pub fn complete(&mut self, reply: Header) -> Option<Event> {
        if let Some((p, reader)) = self.active {
            if reply != p.id && !(self.barrier.is_some() && reply == p.id.reply(CANCELLED)) {
                return None;
            }
            self.active = None;
            return Some(Event::Retired(
                reader,
                reply.status == OK && self.barrier.is_none(),
            ));
        }
        if self.barrier?.id != reply {
            return None;
        }
        self.visible = None;
        self.barrier = None;
        Some(Event::Blank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::scanout::PRESENT;
    const F: Frame = Frame {
        generation: 7,
        epoch: 3,
        submission: 5,
        slot: 1,
    };
    #[test]
    fn older_mode_refusal_cannot_answer_a_new_configuration() {
        use sumi_proto::{
            UNSUPPORTED,
            scanout::{BGRX, Command, Mode},
        };
        let mut s = Stream::default();
        let mode = Command::SetMode(Mode {
            width: 640,
            height: 480,
            stride: 640,
            format: BGRX,
        });
        let (old, _) = s.setup(mode).unwrap();
        let (next, msg) = s.setup(mode).unwrap();
        assert_eq!(Header::decode(&msg), Ok(next));
        assert_ne!(old, next);
        assert_ne!(old.reply(UNSUPPORTED), next.reply(UNSUPPORTED));
        s.start(Reader::Private, PRESENT, 30).unwrap();
        assert!(s.setup(mode).is_none());
        s = Stream {
            seq: u32::MAX,
            ..Default::default()
        };
        assert!(s.setup(mode).is_none());
    }
    #[test]
    fn protected_switch_wins_at_every_completion_boundary() {
        for before in [false, true] {
            for cancelled in [false, true] {
                let mut s = Stream::default();
                let id = s.start(Reader::Desktop(F), 9, 15).unwrap();
                assert_eq!(s.deadline(), Some(15));
                assert_eq!(s.barrier_needed(Some((7, 3))), None);
                assert!(s.barrier_needed(Some((7, 4))).is_some());
                if before {
                    assert_eq!(
                        s.complete(id),
                        Some(Event::Retired(Reader::Desktop(F), true))
                    );
                }
                let fence = s.fence(19).unwrap();
                assert!(s.fence(25).is_none());
                assert!(s.start(Reader::Private, PRESENT, 20).is_none());
                if !before {
                    assert_eq!(s.deadline(), Some(15));
                    assert_eq!(s.complete(fence), None);
                    assert_eq!(
                        s.complete(if cancelled { id.reply(CANCELLED) } else { id }),
                        Some(Event::Retired(Reader::Desktop(F), false))
                    );
                }
                assert_eq!(s.deadline(), Some(19));
                assert!(s.start(Reader::Private, PRESENT, 20).is_none());
                assert_eq!(s.complete(fence), Some(Event::Blank));
                assert_eq!(s.complete(id), None);
                let next = s.start(Reader::Private, PRESENT, 22).unwrap();
                assert!(s.private());
                assert_eq!(s.complete(fence), None);
                assert_eq!(
                    s.complete(next),
                    Some(Event::Retired(Reader::Private, true))
                );
                assert!(!s.pending());
            }
        }
    }

    #[test]
    fn never_retire_on_timeout_malformed_reply_or_unexpected_cancellation() {
        let mut s = Stream::default();
        let id = s.start(Reader::Desktop(F), 9, 15).unwrap();
        for bad in [
            id.reply(CANCELLED),
            Header { ordinal: 8, ..id },
            Header { flags: 1, ..id },
            Header { txid: 99, ..id },
        ] {
            assert_eq!(s.complete(bad), None);
            assert!(s.pending());
        }
        assert!(s.start(Reader::Private, PRESENT, 21).is_none());
        assert_eq!(s.deadline(), Some(15));
        assert_eq!(s.visible(), Some(F));
        s.seq = u32::MAX;
        assert!(s.fence(19).is_none());
        assert!(s.pending());
    }
}
