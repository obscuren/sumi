use super::{Error, Event, Result};
use sumi_exchange::{transfer::MAX_BYTES, wire::Message};
use sumi_proto::window::{
    Gesture,
    admission::{Evidence, Purpose},
};

// Mirror the broker's upper bounds. Gesture expiry limits admission only.
const DRAG_NS: u64 = 30_000_000_000;
const TRANSFER_NS: u64 = 2_000_000_000;

enum Phase {
    Held(String),
    Released(String),
    AwaitingPublication(u64),
}

pub(super) struct Drag {
    proof: Evidence,
    moving: bool,
    until: u64,
    phase: Phase,
}

impl Drag {
    pub(super) fn begin(
        g: &Gesture,
        text: &str,
        moving: bool,
        secret: bool,
        now: u64,
    ) -> Result<(Self, Message)> {
        if secret {
            return Err(Error::Denied);
        }
        if text.is_empty() {
            return Err(Error::Invalid);
        }
        if text.len() > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        let proof = Evidence {
            purpose: Purpose::Drag,
            epoch: g.epoch,
            serial: g.serial,
        };
        let request = if moving {
            Message::MoveInput(proof)
        } else {
            Message::Input(proof)
        };
        Ok((
            Self {
                proof,
                moving,
                until: now.saturating_add(DRAG_NS),
                phase: Phase::Held(text.into()),
            },
            request,
        ))
    }

    pub(super) fn update(&mut self, release: bool, now: u64) -> Result<Message> {
        let Phase::Held(text) = &mut self.phase else {
            return Err(Error::Stale);
        };
        if now >= self.until {
            return Err(Error::Stale);
        }
        if release {
            self.phase = Phase::Released(std::mem::take(text));
            Ok(Message::DragRelease)
        } else {
            Ok(Message::DragMotion)
        }
    }

    pub(super) fn current(&self, focus: Option<u64>, now: u64) -> bool {
        focus == Some(self.proof.epoch) && now < self.until
    }

    pub(super) fn fetch(mut self, ticket: u64, now: u64) -> Option<(Message, Option<Self>)> {
        let Phase::Released(text) = self.phase else {
            return None;
        };
        if ticket == 0 {
            return None;
        }
        self.phase = Phase::AwaitingPublication(ticket);
        self.until = self.until.min(now.saturating_add(TRANSFER_NS));
        Some((Message::Data(ticket, text), self.moving.then_some(self)))
    }

    pub(super) fn published(&self, serial: u64, ticket: u64) -> bool {
        self.proof.serial == serial
            && matches!(self.phase, Phase::AwaitingPublication(id) if ticket == id)
    }
}

pub(super) fn drop_reply(
    armed: bool,
    id: u64,
    text: &str,
    moving: bool,
    publish: impl FnOnce(&str, bool) -> bool,
) -> (Event, Option<Message>) {
    let ok =
        armed && id != 0 && !text.is_empty() && text.len() <= MAX_BYTES && publish(text, moving);
    let reply = if !ok {
        Message::Cancelled
    } else if moving {
        Message::Published(id)
    } else {
        Message::Accepted(id)
    };
    (Event::Dropped(ok), Some(reply))
}

#[cfg(test)]
mod tests {
    use super::super::state::{Request, State};
    use super::*;
    use Message::*;

    fn gesture(serial: u64) -> Gesture {
        Gesture {
            epoch: 3,
            serial,
            expires: 100,
        }
    }

    fn receive(
        s: &mut State,
        m: Message,
        focus: Option<u64>,
        now: u64,
    ) -> (Event, Option<Message>) {
        s.receive_exchange(m, focus, now, |_| panic!(), |_, _| panic!())
            .unwrap()
    }

    fn released(moving: bool) -> State {
        let mut s = State::default();
        let m = s.begin_drag(&gesture(5), "drag", moving, false, 1).unwrap();
        let proof = Evidence {
            epoch: 3,
            serial: 5,
            purpose: Purpose::Drag,
        };
        assert_eq!(
            m,
            if moving {
                MoveInput(proof)
            } else {
                Input(proof)
            }
        );
        assert_eq!(s.update_drag(false, 2), Ok(DragMotion));
        assert_eq!(s.update_drag(true, 3), Ok(DragRelease));
        assert_eq!(s.update_drag(true, 4), Err(Error::Stale));
        s
    }

    #[test]
    fn drag_requires_a_fresh_public_selection_and_release() {
        let mut s = State::default();
        let g = gesture(5);
        assert_eq!(
            s.begin_drag(&g, "secret", true, true, 1),
            Err(Error::Denied)
        );
        assert_eq!(s.begin_drag(&g, "", false, false, 1), Err(Error::Invalid));
        assert_eq!(
            s.begin_drag(&g, &"a".repeat(MAX_BYTES + 1), true, false, 1),
            Err(Error::TooLarge)
        );
        assert_eq!(
            s.begin_drag(&g, "text", true, false, 100),
            Err(Error::Stale)
        );
        s.begin_drag(&g, "text", true, false, 1).unwrap();
        assert_eq!(receive(&mut s, FetchDrag(6), Some(3), 2).1, Some(Denied));
        assert_eq!(s.begin_drag(&g, "text", true, false, 3), Err(Error::Stale));
        let mut s = released(true);
        assert_eq!(
            receive(&mut s, FetchDrag(8), Some(3), DRAG_NS + 1).1,
            Some(Denied)
        );
    }

    #[test]
    fn drag_copy_preserves_clipboard_and_never_authorizes_removal() {
        let mut s = State::default();
        s.begin(&gesture(1), Purpose::Copy, Request::Plain("clip"), 1)
            .unwrap();
        receive(&mut s, Offered(2), Some(3), 2);
        s.begin_drag(&gesture(5), "drag", false, false, 3).unwrap();
        s.update_drag(true, 4).unwrap();
        assert_eq!(
            receive(&mut s, Fetch(6), Some(3), 5).1,
            Some(Data(6, "clip".into()))
        );
        assert_eq!(
            receive(&mut s, FetchDrag(7), Some(3), 6).1,
            Some(Data(7, "drag".into()))
        );
        assert_eq!(receive(&mut s, Moved(5, 7), Some(3), 7).0, Event::Idle);
        assert_eq!(receive(&mut s, FetchDrag(8), Some(3), 8).1, Some(Denied));
    }

    #[test]
    fn only_a_current_exact_publication_can_remove_once() {
        let mut early = released(true);
        assert_eq!(receive(&mut early, Moved(5, 7), Some(3), 4).0, Event::Idle);
        for (msg, focus, now, invalidate, expected) in [
            (Moved(5, 7), Some(3), 5, false, Event::Moved),
            (Moved(4, 7), Some(3), 5, false, Event::Idle),
            (Moved(5, 8), Some(3), 5, false, Event::Idle),
            (Moved(5, 7), Some(4), 5, false, Event::Idle),
            (Moved(5, 7), None, 5, false, Event::Idle),
            (Moved(5, 7), Some(3), TRANSFER_NS + 4, false, Event::Idle),
            (Moved(5, 7), Some(3), 5, true, Event::Idle),
            (Cancelled, Some(3), 5, false, Event::Cancelled),
            (Denied, Some(3), 5, false, Event::Cancelled),
        ] {
            let mut s = released(true);
            assert_eq!(
                receive(&mut s, FetchDrag(7), Some(3), 4).1,
                Some(Data(7, "drag".into()))
            );
            if invalidate {
                assert!(s.invalidate());
            }
            assert_eq!(receive(&mut s, msg, focus, now).0, expected);
            assert_eq!(
                receive(&mut s, Moved(5, 7), Some(3), now + 1).0,
                Event::Idle
            );
        }
    }

    #[test]
    fn only_one_armed_and_published_drop_is_acknowledged() {
        let mut s = State::default();
        let drop_move = || DropMove(8, "drag".into());
        assert_eq!(receive(&mut s, drop_move(), None, 1).1, Some(Cancelled));
        assert_eq!(
            receive(&mut s, Preview(true), None, 2).0,
            Event::Preview(true)
        );
        s.invalidate();
        assert_eq!(receive(&mut s, drop_move(), None, 3).1, Some(Cancelled));
        s.begin(&gesture(1), Purpose::Cut, Request::Plain("clip"), 4)
            .unwrap();
        for (msg, moving, ok, reply) in [
            (drop_move(), true, false, Cancelled),
            (drop_move(), true, true, Published(8)),
            (DropText(8, "drag".into()), false, true, Accepted(8)),
        ] {
            receive(&mut s, Preview(true), None, 5);
            let result = s.receive_exchange(
                msg,
                None,
                6,
                |_| panic!(),
                |text, is_move| {
                    assert_eq!((text, is_move), ("drag", moving));
                    ok
                },
            );
            assert_eq!(result, Ok((Event::Dropped(ok), Some(reply))));
            assert_eq!(receive(&mut s, drop_move(), None, 7).1, Some(Cancelled));
            receive(&mut s, Preview(false), None, 8);
        }
        assert_eq!(receive(&mut s, Offered(9), Some(3), 9).0, Event::Cut);
    }
}
