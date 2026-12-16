//! A session-owned, lazy text clipboard. The broker consumes a fresh
//! operation-specific gesture on the focused window for every request.
pub use sumi_exchange::{Error, Result};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Idle,
    Copied,
    Cut,
    Inserted,
    Cancelled,
}

#[cfg(any(test, target_os = "sumi"))]
mod state {
    use super::*;
    use sumi_exchange::{transfer::MAX_BYTES, wire::Message};
    use sumi_proto::window::{
        Gesture,
        admission::{Evidence, Purpose},
    };
    #[derive(Default)]
    pub(super) struct State {
        offered: Option<String>,
        pending: Option<(Option<u64>, Purpose, String)>,
        last: u64,
    }

    impl State {
        pub(super) fn unsent(&mut self) {
            self.pending = None;
        }
        pub(super) fn invalidate(&mut self) {
            // Drain the old reply before accepting another operation.
            if let Some((epoch, _, _)) = &mut self.pending {
                *epoch = None
            }
        }
        pub(super) fn begin(
            &mut self,
            g: &Gesture,
            op: Purpose,
            text: &str,
            now: u64,
        ) -> Result<Message> {
            if self.pending.is_some() {
                return Err(Error::Unavailable);
            }
            if g.epoch == 0 || g.serial <= self.last || now >= g.expires {
                return Err(Error::Stale);
            }
            if text.len() > MAX_BYTES {
                return Err(Error::TooLarge);
            }
            match op {
                Purpose::Copy | Purpose::Cut if !text.is_empty() => (),
                Purpose::Paste if text.is_empty() => (),
                _ => return Err(Error::Invalid),
            }
            self.pending = Some((Some(g.epoch), op, text.into()));
            self.last = g.serial;
            Ok(Message::Input(Evidence {
                purpose: op,
                epoch: g.epoch,
                serial: g.serial,
            }))
        }
        pub(super) fn receive(
            &mut self,
            m: Message,
            focus: Option<u64>,
            apply: impl FnOnce(&str) -> bool,
        ) -> Result<(Event, Option<Message>)> {
            use Message::*;
            Ok(match m {
                Fetch(n) => (
                    Event::Idle,
                    Some(self.offered.clone().map_or(Denied, |s| Data(n, s))),
                ),
                Offered(_) => {
                    let Some((epoch, op @ (Purpose::Cut | Purpose::Copy), text)) =
                        self.pending.take()
                    else {
                        return Err(Error::Stale);
                    };
                    self.offered = Some(text);
                    let event = if op == Purpose::Copy {
                        Event::Copied
                    } else if epoch.is_some() && epoch == focus {
                        Event::Cut
                    } else {
                        Event::Cancelled
                    };
                    (event, None)
                }
                Insert(n, s) => {
                    if let Some((Some(epoch), Purpose::Paste, _)) = self.pending.take()
                        && Some(epoch) == focus
                        && apply(&s)
                    {
                        (Event::Inserted, Some(Accepted(n)))
                    } else {
                        (Event::Cancelled, Some(Cancelled))
                    }
                }
                Primary(_) | Preview(_) => (Event::Idle, None),
                DropText(..) => (Event::Idle, Some(Cancelled)),
                Denied | Cancelled => {
                    self.pending = None;
                    (Event::Cancelled, None)
                }
                _ => return Err(Error::Invalid),
            })
        }
    }
}

#[cfg(target_os = "sumi")]
pub use guest::Clipboard;
#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use std::os::sumi::{
        handle::{AsRawHandle, OwnedHandle},
        startup,
    };
    use sumi_exchange::wire::{Message, channel};
    use sumi_proto::{
        Stamp,
        window::{Gesture, admission::Purpose},
    };
    use sumi_rt::{Handle, clock_get};
    pub struct Clipboard {
        endpoint: OwnedHandle,
        issuer: Stamp,
        state: state::State,
    }
    impl Clipboard {
        /// Only a broker-launched interactive client has a startup endpoint.
        pub fn take(session: u64, until: u64) -> Result<Option<Self>> {
            let Some(endpoint) = startup::take("clipboard") else {
                return Ok(None);
            };
            let (issuer, m) = channel::receive(Handle(endpoint.as_raw_handle()), None, until)?;
            if m != Message::Start(session) {
                return Err(Error::Denied);
            }
            Ok(Some(Self {
                endpoint,
                issuer,
                state: Default::default(),
            }))
        }
        pub fn handle(&self) -> Handle {
            Handle(self.endpoint.as_raw_handle())
        }
        fn request(&mut self, g: &Gesture, op: Purpose, text: &str) -> Result<()> {
            let m = self.state.begin(g, op, text, clock_get())?;
            channel::send(self.handle(), &m).inspect_err(|_| self.state.unsent())
        }
        pub fn copy(&mut self, g: &Gesture, text: &str) -> Result<()> {
            self.request(g, Purpose::Copy, text)
        }
        /// Keep the source until Event::Cut and recheck the selected range.
        pub fn cut(&mut self, g: &Gesture, text: &str) -> Result<()> {
            self.request(g, Purpose::Cut, text)
        }
        pub fn paste(&mut self, g: &Gesture) -> Result<()> {
            self.request(g, Purpose::Paste, "")
        }
        /// Call on focus, selection or document changes before handling replies.
        pub fn invalidate(&mut self) {
            self.state.invalidate()
        }
        /// Acknowledge insertion only if the responder accepts the text.
        pub fn receive(
            &mut self,
            focus: Option<u64>,
            until: u64,
            apply: impl FnOnce(&str) -> bool,
        ) -> Result<Event> {
            let (_, m) = channel::receive(self.handle(), Some(self.issuer), until)?;
            let (event, reply) = self.state.receive(m, focus, apply)?;
            if let Some(m) = reply {
                channel::send(self.handle(), &m)?;
            }
            Ok(event)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_exchange::wire::Message::*;
    use sumi_proto::window::{Gesture, admission::Purpose};
    fn gesture(serial: u64) -> Gesture {
        Gesture {
            serial,
            epoch: 1,
            expires: 100,
        }
    }
    #[test]
    fn unsent_request_does_not_replace_a_live_offer_or_stall_the_channel() {
        let mut s = state::State::default();
        s.begin(&gesture(1), Purpose::Copy, "one", 1).unwrap();
        s.receive(Offered(2), None, |_| panic!()).unwrap();
        s.begin(&gesture(2), Purpose::Copy, "two", 2).unwrap();
        s.unsent();
        assert_eq!(
            s.receive(Fetch(3), None, |_| panic!()),
            Ok((Event::Idle, Some(Data(3, "one".into()))))
        );
        assert!(s.begin(&gesture(3), Purpose::Paste, "", 4).is_ok());
    }
    #[test]
    fn only_a_current_ack_can_authorize_cut() {
        let mut s = state::State::default();
        assert_eq!(
            s.begin(&gesture(1), Purpose::Cut, "text", 100),
            Err(Error::Stale)
        );
        s.begin(&gesture(1), Purpose::Cut, "text", 10).unwrap();
        assert_eq!(
            s.receive(Fetch(2), None, |_| panic!()),
            Ok((Event::Idle, Some(Denied)))
        );
        s.invalidate();
        assert_eq!(
            s.receive(Offered(2), Some(1), |_| panic!()),
            Ok((Event::Cancelled, None))
        );
        assert_eq!(
            s.receive(Fetch(3), None, |_| panic!()),
            Ok((Event::Idle, Some(Data(3, "text".into()))))
        );
        assert_eq!(
            s.begin(&gesture(1), Purpose::Cut, "text", 11),
            Err(Error::Stale)
        );
        s.begin(&gesture(2), Purpose::Cut, "text", 12).unwrap();
        assert_eq!(
            s.receive(Offered(4), Some(1), |_| panic!()),
            Ok((Event::Cut, None))
        );
        assert_eq!(
            s.receive(Offered(4), Some(1), |_| panic!()),
            Err(Error::Stale)
        );
    }
    #[test]
    fn paste_is_scoped_to_one_live_epoch_and_requires_acceptance() {
        let mut s = state::State::default();
        let data = || Insert(2, "京都".into());
        for i in 1..=3 {
            s.begin(&gesture(i), Purpose::Paste, "", 20).unwrap();
            let (event, reply) = s
                .receive(data(), Some(if i == 1 { 2 } else { 1 }), |text| {
                    assert_ne!(i, 1);
                    assert_eq!(text, "京都");
                    i == 3
                })
                .unwrap();
            if i == 3 {
                assert_eq!((event, reply), (Event::Inserted, Some(Accepted(2))))
            } else {
                assert_eq!((event, reply), (Event::Cancelled, Some(Cancelled)))
            }
        }
        assert_eq!(
            s.receive(data(), Some(1), |_| panic!()),
            Ok((Event::Cancelled, Some(Cancelled)))
        );
    }
}
