//! A session-owned, lazy clipboard. The broker consumes a fresh
//! operation-specific gesture on the focused window for every request.
pub use sumi_exchange::{Error, Result};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Idle,
    Copied,
    /// Recheck the original selection before removing it.
    Moved,
    /// A source drag ended without authorising removal.
    DragEnded,
    Preview(bool),
    /// Whether this destination published the incoming drop.
    Dropped(bool),
    Cut,
    Inserted,
    Cancelled,
}

/// A paste delivers one negotiated representation. Rich content is
/// opaque, untrusted data, never a command, file grant or rendering request.
pub enum Content<'a> {
    Text(&'a str),
    Rich(&'a [u8]),
}

/// Two representations of the same public selection. Each is bounded
/// independently, and only the requested representation leaves the source.
pub struct RichSelection<'a> {
    plain: &'a str,
    bytes: &'a [u8],
}

impl<'a> RichSelection<'a> {
    /// Pass the source field's secrecy flag. Never export a secret field,
    /// including its fallback text or length.
    pub fn new(plain: &'a str, bytes: &'a [u8], secret: bool) -> Result<Self> {
        use sumi_exchange::transfer::MAX_BYTES;
        if secret {
            return Err(Error::Denied);
        }
        if plain.is_empty() || bytes.is_empty() {
            return Err(Error::Invalid);
        }
        if plain.len() > MAX_BYTES || bytes.len() > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(Self { plain, bytes })
    }

    /// Borrow the validated text fallback and opaque rich representation.
    pub fn representations(&self) -> (&'a str, &'a [u8]) {
        (self.plain, self.bytes)
    }
}

/// Whether a message is about the reading of windows. It comes over the same channel, and that is all:
/// a copy or a drag goes on as if it had not come.
pub fn about_windows(m: &sumi_exchange::wire::Message) -> bool {
    use sumi_exchange::wire::Message::*;
    matches!(
        m,
        Describe(..) | Find(..) | WindowRows(..) | ReadPart(..) | SeekPart(..) | ReadFailed(..)
    )
}

#[cfg(any(test, target_os = "sumi"))]
mod drag;
#[cfg(any(test, target_os = "sumi"))]
mod state {
    use super::*;
    use sumi_exchange::{transfer::MAX_BYTES, wire::Message};
    use sumi_proto::window::{
        Gesture,
        admission::{Evidence, Purpose},
    };
    pub(super) enum Request<'a> {
        Plain(&'a str),
        Rich(RichSelection<'a>),
        Paste { prefer_rich: bool },
    }

    struct Offer {
        text: String,
        rich: Option<Vec<u8>>,
    }

    enum Pending {
        Offer(Purpose, Offer),
        Paste { prefer_rich: bool },
    }

    #[derive(Default)]
    pub(super) struct State {
        offered: Option<Offer>,
        pending: Option<(Option<u64>, Pending)>,
        last: u64,
        drag: Option<drag::Drag>,
        preview: bool,
    }

    /// Whether a program may send this for the reading of windows.
    pub(super) fn sends_reading(m: &Message) -> Result<()> {
        use Message::*;
        match m {
            Described(..) | Found(..) | ReadFailed(..) | Windows(..) | Read(..) | Seek(..) => {
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }

    impl State {
        pub(super) fn unsent(&mut self) {
            self.pending = None;
        }
        pub(super) fn cancel_drag(&mut self) -> bool {
            self.preview = false;
            self.drag.take().is_some()
        }
        pub(super) fn invalidate(&mut self) -> bool {
            // Drain the old reply before accepting another operation.
            if let Some((epoch, _)) = &mut self.pending {
                *epoch = None
            }
            self.cancel_drag()
        }
        pub(super) fn begin_drag(
            &mut self,
            g: &Gesture,
            text: &str,
            moving: bool,
            secret: bool,
            now: u64,
        ) -> Result<Message> {
            if self.pending.is_some() || self.drag.is_some() {
                return Err(Error::Unavailable);
            }
            if g.epoch == 0 || g.serial <= self.last || now >= g.expires {
                return Err(Error::Stale);
            }
            let (drag, request) = drag::Drag::begin(g, text, moving, secret, now)?;
            self.last = g.serial;
            self.drag = Some(drag);
            Ok(request)
        }
        pub(super) fn update_drag(&mut self, release: bool, now: u64) -> Result<Message> {
            self.drag.as_mut().ok_or(Error::Stale)?.update(release, now)
        }
        pub(super) fn begin(
            &mut self,
            g: &Gesture,
            op: Purpose,
            request: Request<'_>,
            now: u64,
        ) -> Result<Message> {
            if self.pending.is_some() || self.drag.is_some() {
                return Err(Error::Unavailable);
            }
            if g.epoch == 0 || g.serial <= self.last || now >= g.expires {
                return Err(Error::Stale);
            }
            let pending = match (op, request) {
                (Purpose::Paste, Request::Paste { prefer_rich }) => Pending::Paste { prefer_rich },
                (Purpose::Copy | Purpose::Cut, Request::Plain(text)) if !text.is_empty() => {
                    if text.len() > MAX_BYTES {
                        return Err(Error::TooLarge);
                    }
                    Pending::Offer(
                        op,
                        Offer {
                            text: text.into(),
                            rich: None,
                        },
                    )
                }
                (Purpose::Copy | Purpose::Cut, Request::Rich(s)) => {
                    let (plain, bytes) = s.representations();
                    Pending::Offer(
                        op,
                        Offer {
                            text: plain.into(),
                            rich: Some(bytes.into()),
                        },
                    )
                }
                _ => return Err(Error::Invalid),
            };
            let rich = match &pending {
                Pending::Offer(_, offer) => offer.rich.is_some(),
                Pending::Paste { prefer_rich } => *prefer_rich,
            };
            self.pending = Some((Some(g.epoch), pending));
            self.last = g.serial;
            let evidence = Evidence {
                purpose: op,
                epoch: g.epoch,
                serial: g.serial,
            };
            Ok(if rich {
                Message::RichInput(evidence)
            } else {
                Message::Input(evidence)
            })
        }

        #[cfg(test)]
        pub(super) fn receive(
            &mut self,
            m: Message,
            focus: Option<u64>,
            apply: impl FnOnce(Content<'_>) -> bool,
        ) -> Result<(Event, Option<Message>)> {
            self.receive_exchange(m, focus, 0, apply, |_, _| false)
        }
        pub(super) fn receive_exchange(
            &mut self,
            m: Message,
            focus: Option<u64>,
            now: u64,
            apply: impl FnOnce(Content<'_>) -> bool,
            drop_text: impl FnOnce(&str, bool) -> bool,
        ) -> Result<(Event, Option<Message>)> {
            use Message::*;
            if about_windows(&m) {
                return Ok((Event::Idle, None));
            }
            if self.drag.as_ref().is_some_and(|d| !d.current(focus, now)) {
                let expired = self.drag.take().unwrap();
                match m {
                    DragCancelled(serial) | Moved(serial, _) if expired.matches(serial) => {
                        return Ok((Event::DragEnded, None));
                    }
                    FetchSelection(serial, id) if expired.matches(serial) => {
                        return Ok((Event::DragEnded, Some(Refused(id))));
                    }
                    _ => {}
                }
            }
            Ok(match m {
                Fetch(n) => (
                    Event::Idle,
                    Some(
                        self.offered
                            .as_ref()
                            .map_or(Refused(n), |s| Data(n, s.text.clone())),
                    ),
                ),
                FetchRich(n) => (
                    Event::Idle,
                    Some(
                        self.offered
                            .as_ref()
                            .and_then(|s| s.rich.as_ref())
                            .map_or(Refused(n), |bytes| RichData(n, bytes.clone())),
                    ),
                ),
                Offered(_) => {
                    let Some((epoch, Pending::Offer(op, offer))) = self.pending.take() else {
                        return Err(Error::Stale);
                    };
                    self.offered = Some(offer);
                    let event = if op == Purpose::Copy {
                        Event::Copied
                    } else if epoch.is_some() && epoch == focus {
                        Event::Cut
                    } else {
                        Event::Cancelled
                    };
                    (event, None)
                }
                Insert(n, _) | InsertRich(n, _) => {
                    if let Some((Some(epoch), Pending::Paste { prefer_rich })) = self.pending.take()
                        && Some(epoch) == focus
                        && match &m {
                            Insert(_, text) => apply(Content::Text(text)),
                            InsertRich(_, bytes) if prefer_rich => apply(Content::Rich(bytes)),
                            _ => false,
                        }
                    {
                        (Event::Inserted, Some(Accepted(n)))
                    } else {
                        (Event::Cancelled, Some(Refused(n)))
                    }
                }
                Primary(_) => (Event::Idle, None),
                Preview(on) => {
                    self.preview = on;
                    (Event::Preview(on), None)
                }
                DropText(id, ref text) | DropMove(id, ref text) => drag::drop_reply(
                    std::mem::take(&mut self.preview),
                    id,
                    text,
                    matches!(m, DropMove(..)),
                    drop_text,
                ),
                // A legacy fetch has no gesture binding. Never supply the
                // current selection in response to an unidentified press.
                FetchDrag(id) => (Event::Idle, Some(Refused(id))),
                FetchSelection(serial, id) => {
                    if !self.drag.as_ref().is_some_and(|d| d.matches(serial)) {
                        return Ok((Event::Idle, Some(Refused(id))));
                    }
                    match self.drag.take().and_then(|d| d.fetch(id, now)) {
                        Some((reply, next)) => {
                            self.drag = next;
                            let event = if self.drag.is_some() {
                                Event::Idle
                            } else {
                                Event::DragEnded
                            };
                            (event, Some(reply))
                        }
                        None => (Event::DragEnded, Some(Refused(id))),
                    }
                }
                DragCancelled(serial) | Moved(serial, _) => {
                    if !self.drag.as_ref().is_some_and(|d| d.matches(serial)) {
                        return Ok((Event::Idle, None));
                    }
                    let drag = self.drag.take().unwrap();
                    match m {
                        Moved(_, ticket) if drag.published(serial, ticket) => (Event::Moved, None),
                        _ => (Event::DragEnded, None),
                    }
                }
                Denied | Cancelled => {
                    if self.pending.take().is_none() {
                        return Ok((Event::Idle, None));
                    }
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
    use state::Request;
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
        /// Opt the endpoint into move messages before accepting moves
        /// with receive_exchange. A drop still needs explicit publication.
        pub fn enable_move_drops(&self) -> Result<()> {
            channel::send(self.handle(), &Message::MoveSupport)
        }
        /// Say that this program answers when it is asked what is in a window. Call it once, and
        /// receive with [`message`](Self::message) from then on.
        pub fn enable_describing(&self) -> Result<()> {
            channel::send(self.handle(), &Message::Describes)
        }
        /// The same for a search in the tables of its windows, see [`find`](sumi_exchange::find).
        pub fn enable_finding(&self) -> Result<()> {
            channel::send(self.handle(), &Message::Finds)
        }
        /// Send what belongs to the reading of windows, and nothing else.
        pub fn send_reading(&self, m: &Message) -> Result<()> {
            state::sends_reading(m)?;
            channel::send(self.handle(), m)
        }
        fn request(&mut self, g: &Gesture, op: Purpose, data: Request<'_>) -> Result<()> {
            let m = self.state.begin(g, op, data, clock_get())?;
            channel::send(self.handle(), &m).inspect_err(|_| self.state.unsent())
        }
        pub fn copy(&mut self, g: &Gesture, text: &str) -> Result<()> {
            self.request(g, Purpose::Copy, Request::Plain(text))
        }
        /// Keep the source until Event::Cut and recheck the selected range.
        pub fn cut(&mut self, g: &Gesture, text: &str) -> Result<()> {
            self.request(g, Purpose::Cut, Request::Plain(text))
        }
        pub fn paste(&mut self, g: &Gesture) -> Result<()> {
            self.request(g, Purpose::Paste, Request::Paste { prefer_rich: false })
        }
        pub fn copy_rich(&mut self, g: &Gesture, selection: RichSelection<'_>) -> Result<()> {
            self.request(g, Purpose::Copy, Request::Rich(selection))
        }
        /// Keep the source until Event::Cut and recheck the selected range.
        pub fn cut_rich(&mut self, g: &Gesture, selection: RichSelection<'_>) -> Result<()> {
            self.request(g, Purpose::Cut, Request::Rich(selection))
        }
        /// Prefer opaque rich bytes, falling back to plain text when absent.
        /// Handle the response through receive_typed.
        pub fn paste_rich(&mut self, g: &Gesture) -> Result<()> {
            self.request(g, Purpose::Paste, Request::Paste { prefer_rich: true })
        }
        /// Call on focus, selection or document changes before handling replies.
        pub fn invalidate(&mut self) {
            if self.state.invalidate() {
                let _ = channel::send(self.handle(), &Message::DragCancel);
            }
        }
        /// Offer a public selection lazily. Invalidate on any selection, focus
        /// or document change and before starting another operation. Keep the
        /// source intact until Moved and recheck the selection then.
        pub fn begin_drag(
            &mut self,
            g: &Gesture,
            text: &str,
            moving: bool,
            secret: bool,
        ) -> Result<()> {
            let m = self
                .state
                .begin_drag(g, text, moving, secret, clock_get())?;
            channel::send(self.handle(), &m).inspect_err(|_| {
                self.state.cancel_drag();
            })
        }
        fn update_drag(&mut self, release: bool) -> Result<()> {
            self.state
                .update_drag(release, clock_get())
                .and_then(|m| channel::send(self.handle(), &m))
                .inspect_err(|_| self.cancel_drag())
        }
        pub fn drag_motion(&mut self) -> Result<()> {
            self.update_drag(false)
        }
        pub fn drag_release(&mut self) -> Result<()> {
            self.update_drag(true)
        }
        pub fn cancel_drag(&mut self) {
            if self.state.cancel_drag() {
                let _ = channel::send(self.handle(), &Message::DragCancel);
            }
        }
        /// Acknowledge insertion only if the responder accepts the text.
        pub fn receive(
            &mut self,
            focus: Option<u64>,
            until: u64,
            apply: impl FnOnce(&str) -> bool,
        ) -> Result<Event> {
            self.receive_typed(focus, until, |content| match content {
                Content::Text(text) => apply(text),
                Content::Rich(_) => false,
            })
        }
        /// Recheck the destination selection before accepting either type.
        pub fn receive_typed(
            &mut self,
            focus: Option<u64>,
            until: u64,
            apply: impl FnOnce(Content<'_>) -> bool,
        ) -> Result<Event> {
            self.receive_exchange(focus, until, apply, |_, _| false)
                .map(|event| match event {
                    Event::Preview(_) | Event::Dropped(_) => Event::Idle,
                    other => other,
                })
        }
        /// A preview can target an unfocused window. Return true from
        /// drop_text(text, moving) only after publication succeeds. For moves
        /// this authorizes removal at the source.
        pub fn receive_exchange(
            &mut self,
            focus: Option<u64>,
            until: u64,
            apply: impl FnOnce(Content<'_>) -> bool,
            drop_text: impl FnOnce(&str, bool) -> bool,
        ) -> Result<Event> {
            let m = self.message(until)?;
            self.receive_message(m, focus, apply, drop_text)
        }
        /// The first half of [`receive_exchange`](Self::receive_exchange), for a program that is also
        /// asked about its windows. It changes nothing yet. The program answers a message that is
        /// [`about_windows`], and gives any other to [`receive_message`](Self::receive_message).
        pub fn message(&self, until: u64) -> Result<Message> {
            Ok(channel::receive(self.handle(), Some(self.issuer), until)?.1)
        }
        /// The second half.
        pub fn receive_message(
            &mut self,
            m: Message,
            focus: Option<u64>,
            apply: impl FnOnce(Content<'_>) -> bool,
            drop_text: impl FnOnce(&str, bool) -> bool,
        ) -> Result<Event> {
            let (event, reply) =
                self.state
                    .receive_exchange(m, focus, clock_get(), apply, drop_text)?;
            if let Some(m) = reply {
                channel::send(self.handle(), &m).inspect_err(|_| self.cancel_drag())?;
            }
            Ok(event)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use state::Request;
    use sumi_exchange::wire::Message::*;
    use sumi_proto::window::{
        Gesture,
        admission::{Evidence, Purpose},
    };
    fn gesture(serial: u64) -> Gesture {
        Gesture {
            serial,
            epoch: 1,
            expires: 100,
        }
    }
    #[test]
    fn rich_selection_is_private_until_requested_and_keeps_a_plain_fallback() {
        use sumi_exchange::transfer::MAX_BYTES;
        let huge = vec![0; MAX_BYTES + 1];
        assert!(matches!(
            RichSelection::new("hidden", &huge, true),
            Err(Error::Denied)
        ));
        assert!(matches!(
            RichSelection::new("plain", &huge, false),
            Err(Error::TooLarge)
        ));
        assert!(matches!(
            RichSelection::new("", &[1], false),
            Err(Error::Invalid)
        ));
        let selection = RichSelection::new("public", &[0, 255], false).unwrap();
        let mut s = state::State::default();
        assert!(matches!(
            s.begin(&gesture(1), Purpose::Cut, Request::Rich(selection), 1),
            Ok(RichInput(_))
        ));
        assert_eq!(
            s.receive(FetchRich(2), None, |_| panic!()).unwrap().1,
            Some(Refused(2))
        );
        s.invalidate();
        assert_eq!(
            s.receive(Offered(2), Some(1), |_| panic!()).unwrap().0,
            Event::Cancelled
        );
        assert_eq!(
            s.receive(Fetch(3), None, |_| panic!()).unwrap().1,
            Some(Data(3, "public".into()))
        );
        assert_eq!(
            s.receive(FetchRich(4), None, |_| panic!()).unwrap().1,
            Some(RichData(4, vec![0, 255]))
        );
        s.begin(&gesture(2), Purpose::Copy, Request::Plain("replacement"), 2)
            .unwrap();
        s.receive(Offered(5), None, |_| panic!()).unwrap();
        assert_eq!(
            s.receive(FetchRich(6), None, |_| panic!()).unwrap().1,
            Some(Refused(6))
        );
    }

    #[test]
    fn only_a_focused_rich_request_accepts_binary_and_can_fall_back_to_text() {
        let mut s = state::State::default();
        for (serial, request) in [
            (1, Request::Paste { prefer_rich: false }),
            (2, Request::Paste { prefer_rich: true }),
        ] {
            s.begin(&gesture(serial), Purpose::Paste, request, 1)
                .unwrap();
            if serial == 2 {
                s.invalidate();
            }
            assert_eq!(
                s.receive(InsertRich(serial, vec![255]), Some(1), |_| panic!()),
                Ok((Event::Cancelled, Some(Refused(serial))))
            );
        }
        for (id, message) in [
            (3, InsertRich(3, vec![255])),
            (4, Insert(4, "plain".into())),
        ] {
            assert!(matches!(
                s.begin(
                    &gesture(id),
                    Purpose::Paste,
                    Request::Paste { prefer_rich: true },
                    1
                ),
                Ok(RichInput(_))
            ));
            let result = s.receive(message, Some(1), |content| {
                matches!(
                    (id, content),
                    (3, Content::Rich([255])) | (4, Content::Text("plain"))
                )
            });
            assert_eq!(result, Ok((Event::Inserted, Some(Accepted(id)))));
        }
    }

    #[test]
    fn unsent_request_does_not_replace_a_live_offer_or_stall_the_channel() {
        let mut s = state::State::default();
        s.begin(&gesture(1), Purpose::Copy, Request::Plain("one"), 1)
            .unwrap();
        s.receive(Offered(2), None, |_| panic!()).unwrap();
        s.begin(&gesture(2), Purpose::Copy, Request::Plain("two"), 2)
            .unwrap();
        s.unsent();
        assert_eq!(
            s.receive(Fetch(3), None, |_| panic!()),
            Ok((Event::Idle, Some(Data(3, "one".into()))))
        );
        assert!(
            s.begin(
                &gesture(3),
                Purpose::Paste,
                Request::Paste { prefer_rich: false },
                4
            )
            .is_ok()
        );
    }
    #[test]
    fn only_a_current_ack_can_authorize_cut() {
        let mut s = state::State::default();
        assert_eq!(
            s.begin(&gesture(1), Purpose::Cut, Request::Plain("text"), 100),
            Err(Error::Stale)
        );
        s.begin(&gesture(1), Purpose::Cut, Request::Plain("text"), 10)
            .unwrap();
        assert_eq!(
            s.receive(Fetch(2), None, |_| panic!()),
            Ok((Event::Idle, Some(Refused(2))))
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
            s.begin(&gesture(1), Purpose::Cut, Request::Plain("text"), 11),
            Err(Error::Stale)
        );
        s.begin(&gesture(2), Purpose::Cut, Request::Plain("text"), 12)
            .unwrap();
        assert_eq!(
            s.receive(Offered(4), Some(1), |_| panic!()),
            Ok((Event::Cut, None))
        );
        assert_eq!(
            s.receive(Offered(4), Some(1), |_| panic!()),
            Err(Error::Stale)
        );
    }
    fn query() -> sumi_exchange::find::Query {
        sumi_exchange::find::Query {
            table: 3,
            ..Default::default()
        }
    }
    #[test]
    fn the_reading_of_windows_does_not_touch_the_clipboard() {
        use sumi_exchange::wire::{ReadError, WindowRow};
        let row = WindowRow {
            window: 7,
            ..WindowRow::default()
        };
        let mut s = state::State::default();
        s.begin(&gesture(1), Purpose::Cut, Request::Plain("text"), 1)
            .unwrap();
        for m in [
            Describe(9, 7, 0),
            WindowRows(9, vec![row]),
            ReadPart(9, vec![1]),
            Find(9, 7, 0, query()),
            SeekPart(9, vec![1]),
            ReadFailed(9, ReadError::Gone),
        ] {
            assert!(about_windows(&m));
            assert_eq!(s.receive(m, Some(1), |_| panic!()), Ok((Event::Idle, None)));
        }
        // What only the broker gets is still an error here.
        for m in [
            Describes,
            Described(9, vec![1]),
            Windows(9),
            Read(9, 7, 0),
            Finds,
            Found(9, vec![1]),
            Seek(9, 7, 0, query()),
        ] {
            assert!(!about_windows(&m));
            assert_eq!(s.receive(m, Some(1), |_| panic!()), Err(Error::Invalid));
        }
        assert_eq!(
            s.receive(Offered(2), Some(1), |_| panic!()),
            Ok((Event::Cut, None))
        );
        // Not even a drag that is over ends with one of these: its own end is still to come.
        s.begin_drag(&gesture(2), "text", false, false, 3).unwrap();
        let late = |s: &mut state::State, m| {
            s.receive_exchange(m, None, 200, |_| panic!(), |_, _| panic!())
        };
        assert_eq!(late(&mut s, Describe(9, 7, 0)), Ok((Event::Idle, None)));
        assert_eq!(late(&mut s, DragCancelled(2)), Ok((Event::DragEnded, None)));
    }
    #[test]
    fn only_what_is_about_the_reading_of_windows_goes_out_as_that() {
        use sumi_exchange::wire::ReadError;
        for m in [
            Described(9, vec![1]),
            ReadFailed(9, ReadError::Gone),
            Windows(9),
            Read(9, 7, 0),
            Found(9, vec![1]),
            Seek(9, 7, 0, query()),
        ] {
            assert_eq!(state::sends_reading(&m), Ok(()), "{m:?}");
        }
        let evidence = Evidence {
            purpose: Purpose::Copy,
            epoch: 1,
            serial: 1,
        };
        for m in [
            Input(evidence),
            RichInput(evidence),
            DragCopy(evidence),
            DragCancel,
            Data(9, "text".into()),
            Accepted(9),
            Published(9),
            MoveSupport,
            Describes,
            Finds,
            // What only the broker sends.
            Describe(9, 7, 0),
            Find(9, 7, 0, query()),
            SeekPart(9, vec![1]),
            WindowRows(9, vec![]),
            ReadPart(9, vec![1]),
        ] {
            assert_eq!(state::sends_reading(&m), Err(Error::Invalid), "{m:?}");
        }
    }
    #[test]
    fn paste_is_scoped_to_one_live_epoch_and_requires_acceptance() {
        let mut s = state::State::default();
        let data = || Insert(2, "京都".into());
        for i in 1..=3 {
            s.begin(
                &gesture(i),
                Purpose::Paste,
                Request::Paste { prefer_rich: false },
                20,
            )
            .unwrap();
            let (event, reply) = s
                .receive(data(), Some(if i == 1 { 2 } else { 1 }), |text| {
                    assert_ne!(i, 1);
                    assert!(matches!(text, Content::Text("京都")));
                    i == 3
                })
                .unwrap();
            if i == 3 {
                assert_eq!((event, reply), (Event::Inserted, Some(Accepted(2))))
            } else {
                assert_eq!((event, reply), (Event::Cancelled, Some(Refused(2))))
            }
        }
        assert_eq!(
            s.receive(data(), Some(1), |_| panic!()),
            Ok((Event::Cancelled, Some(Refused(2))))
        );
    }
}
