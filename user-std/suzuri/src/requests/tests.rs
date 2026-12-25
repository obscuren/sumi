//! A terminal in raw mode, and a scripted desktop that answers when a test
//! says so. `Rig` takes the steps of the client's loop, in the same order, and
//! `the_loop_takes_the_steps_of_the_rig` reads client.rs to see that they are.
//! windowd's `only_a_batch_with_text_goes_with_it` pins the kinds of events.
use super::*;
use crate::{Pane, Shortcut, drag::Drag, outbox::Outbox, tests::picture};
use consoled::{
    history::Bounded,
    jobs::{Jobs, Out},
};
use std::collections::VecDeque;
use sumi_abi::{CHANNEL_QUEUE_MAX, Error};
use sumi_exchange::wire::Message;
use sumi_proto::{
    screen::mods::{CTRL, SUPER},
    window::*,
};
use sumi_term::modes::Modes;
use sumi_window::hold::{LIMIT_NS, LOOK_NS, MAX_KEYS, is_press};

const V: u16 = 0x19;
const ENTER: u16 = 0x28;
const MS: u64 = 1_000_000;

/// What windowd sends. This is `sumi_window::Event`, which is only built for Sumi.
enum Wire {
    Input(WindowInput),
    Ordered(OrderedInput),
    Gesture(Gesture),
    /// A new focus, with its epoch.
    Focus(u64),
}
struct Rig {
    /// What the window has not read yet.
    wire: VecDeque<Wire>,
    /// `Dispatcher::prepared`. The loop acts on it one step after the window's input.
    prepared: bool,
    pane: Pane,
    term: Bounded,
    jobs: Jobs,
    requests: Requests,
    action: Option<Shortcut>,
    focus: u64,
    serial: u64,
    now: u64,
    /// What the program in the terminal reads.
    typed: String,
    /// What the desktop has been asked, oldest first.
    sent: Vec<Evidence>,
    /// The text of the last copy that went out.
    proposed: Option<String>,
    /// What the desktop has taken as copied.
    offer: Option<String>,
    drag: Drag,
    out: Outbox,
    /// Sent since the desktop last read its channel.
    channel: Vec<Message>,
    /// The messages to a program that has borrowed the screen.
    lent: Option<Vec<Vec<LocalInput>>>,
    /// A middle click pastes.
    primary: bool,
}
impl Rig {
    fn new() -> Self {
        let (pane, term) = Pane::new(720, 440).unwrap();
        let mut jobs = Jobs::new();
        let job = jobs.open().unwrap();
        jobs.set_front(job).unwrap();
        jobs.set_modes(job, 0, Modes::RAW).unwrap();
        Self {
            wire: VecDeque::new(),
            prepared: false,
            pane,
            term,
            jobs,
            requests: Requests::default(),
            action: None,
            focus: 1,
            serial: 0,
            now: 10 * MS,
            typed: String::new(),
            sent: Vec::new(),
            proposed: None,
            offer: None,
            out: Outbox::default(),
            drag: Drag::default(),
            channel: Vec::new(),
            lent: None,
            primary: true,
        }
    }
    fn typed(&mut self, out: Vec<Out>) {
        for o in out {
            if let Out::Input { bytes, .. } = o {
                self.typed.push_str(std::str::from_utf8(&bytes).unwrap())
            }
        }
    }
    fn send(&mut self, m: Message) {
        self.out.push(m);
        self.flush();
    }
    fn flush(&mut self) {
        let channel = &mut self.channel;
        let sent = self.out.flush(self.now, |m| {
            if channel.len() == CHANNEL_QUEUE_MAX {
                return Err(Error::ShouldWait);
            }
            channel.push(m.clone());
            Ok(())
        });
        sent.expect("the terminal ends");
    }
    fn tell(&mut self, what: impl IntoIterator<Item = Message>) {
        what.into_iter().for_each(|m| self.send(m));
    }
    /// All that the terminal has said by now, if the desktop reads again.
    fn read(&mut self) -> Vec<Message> {
        let mut all = std::mem::take(&mut self.channel);
        while self.out.deadline() != u64::MAX {
            self.now = self.now.max(self.out.deadline());
            self.flush();
            all.append(&mut self.channel);
        }
        all
    }
    fn request(&mut self, r: Option<Request>) {
        let Some(r) = r else { return };
        if r.text.is_some() {
            self.proposed = r.text
        }
        self.sent.push(r.evidence);
        self.send(Message::Input(r.evidence));
    }
    fn input(&mut self, input: Input) {
        match input {
            Input::Batch(mut b) => {
                self.unproved();
                if let Some(lent) = &mut self.lent {
                    lent.push(b.events);
                    return;
                }
                if loses_copy(&b.events) {
                    self.requests.nothing_copied(self.now)
                }
                let news = self.drag.input(&mut b.events, &mut b.edits);
                self.tell(news);
                let (out, action) =
                    self.pane
                        .input(&mut self.term, &mut self.jobs, &b.events, &b.edits);
                self.typed(out);
                self.action = action;
                let middle = action == Some(Shortcut::Middle) && self.primary;
                if action == Some(Shortcut::Paste) || middle {
                    self.requests.pressed()
                }
            }
            Input::Gesture(g) => {
                let purpose = match self.action.take() {
                    Some(Shortcut::Paste) => Purpose::Paste,
                    Some(Shortcut::Middle) if self.primary => Purpose::Primary,
                    Some(Shortcut::Copy) => Purpose::Copy,
                    Some(Shortcut::Drag) => {
                        let press = Evidence {
                            purpose: Purpose::Drag,
                            epoch: g.epoch,
                            serial: g.serial,
                        };
                        let Some(text) = self.pane.selected(&self.term) else {
                            return;
                        };
                        let m = self.drag.start(press, text);
                        return self.send(m);
                    }
                    _ => return,
                };
                let mut text = None;
                if purpose == Purpose::Copy {
                    text = self.pane.selected(&self.term);
                    if text.is_none() {
                        return self.requests.nothing_copied(self.now);
                    }
                }
                let r = self.requests.ask(purpose, g, text, self.now);
                self.request(r);
            }
        }
    }
    fn unproved(&mut self) {
        if self.action.take() == Some(Shortcut::Copy) {
            self.requests.nothing_copied(self.now)
        }
    }
    /// The client's loop, once. `desktop` is the same with an answer.
    fn turn(&mut self) {
        self.poll();
        self.drain();
        self.stop_or_go_on()
    }
    /// The window's events come first.
    fn poll(&mut self) {
        while let Some(event) = self.wire.pop_front() {
            self.wire(event);
            self.drain()
        }
    }
    /// What comes last. The loop has heard in between whether it is to end.
    fn stop_or_go_on(&mut self) {
        if self.requests.freeze(self.prepared) {
            self.drain();
            let rest = self.drag.cancel();
            self.tell(rest)
        }
    }
    /// Some events of its own, which wait for `turn`.
    fn push(&mut self, input: Input) {
        self.wire.push_back(match input {
            Input::Gesture(g) => Wire::Gesture(g),
            Input::Batch(b) if b.edits.is_empty() => Wire::Input(WindowInput {
                epoch: b.epoch,
                events: b.events,
            }),
            Input::Batch(b) => Wire::Ordered(b),
        })
    }
    fn wire(&mut self, event: Wire) {
        let takes = Takes {
            ready: true,
            prepared: self.prepared,
            focus: Some(self.focus),
            lent: self.lent.is_some(),
            primary: self.primary,
        };
        match event {
            Wire::Input(WindowInput { epoch, events }) => {
                let edits = Vec::new();
                let b = OrderedInput {
                    epoch,
                    events,
                    edits,
                };
                self.requests.window(Input::Batch(b), takes)
            }
            Wire::Ordered(b) => self.requests.window(Input::Batch(b), takes),
            Wire::Gesture(g) => self.requests.window(Input::Gesture(g), takes),
            Wire::Focus(epoch) => {
                self.requests.leave(self.now);
                self.drain();
                self.focus = epoch;
                self.unproved();
                let rest = self.drag.cancel();
                self.tell(rest)
            }
        }
    }
    fn drain(&mut self) {
        if let Some(text) = self.requests.kept() {
            let taken = self.insert(&text);
            self.requests.took(taken, self.now)
        }
        loop {
            let next = if self.lent.is_some() {
                self.requests.next_lent(self.now)
            } else {
                self.requests.next(self.now)
            };
            let Some(input) = next else { break };
            self.input(input);
        }
        let rest = self.drag.settle();
        self.tell(rest);
        self.flush();
    }
    fn insert(&mut self, text: &str) -> bool {
        let out = self.pane.paste(&mut self.term, &mut self.jobs, text);
        let taken = out.is_some();
        self.typed(out.unwrap_or_default());
        taken
    }
    /// The terminal has said that it is ready for the log-out, or that is called off.
    fn freeze(&mut self, on: bool) {
        assert_ne!(self.requests.frozen(), on);
        self.prepared = on;
        self.turn();
        assert_eq!(self.requests.frozen(), on)
    }
    /// What windowd sends for these events: a batch, and the proof of its last press.
    fn window(&mut self, events: &[(u16, u16, i32, u16)]) {
        self.at(events, (20, 20));
    }
    fn at(&mut self, events: &[(u16, u16, i32, u16)], at: (i32, i32)) {
        // The person has seen what is there.
        picture(&mut self.pane, &mut self.term);
        let events: Vec<_> = events
            .iter()
            .map(|&(kind, code, value, mods)| LocalInput {
                time_ns: self.now,
                kind,
                code,
                value,
                mods,
                position: (kind != KEY).then_some(at),
            })
            .collect();
        let edits = events.iter().enumerate().filter_map(|(i, e)| {
            let letter = (4..=0x1d).contains(&e.code) && e.kind == KEY && e.mods == 0;
            (letter && e.value != 0).then(|| Edit {
                index: i as u8,
                kind: COMMIT_TEXT,
                text: ((b'a' + e.code as u8 - 4) as char).into(),
            })
        });
        let edits = edits.collect();
        let press = events.iter().any(is_press);
        let epoch = self.focus;
        self.push(Input::Batch(OrderedInput {
            epoch,
            events,
            edits,
        }));
        if press {
            self.serial += 1;
            self.push(Input::Gesture(Gesture {
                epoch,
                serial: self.serial,
                expires: self.now + LIMIT_NS,
            }));
        }
        self.turn();
    }
    fn press(&mut self, code: u16, mods: u16) {
        self.window(&[(KEY, code, 1, mods)]);
        self.window(&[(KEY, code, 0, mods)]);
    }
    fn paste(&mut self) {
        self.press(V, SUPER);
    }
    fn middle(&mut self) {
        self.window(&[(BUTTON, 3, 1, 0)]);
        self.window(&[(BUTTON, 3, 0, 0)]);
    }
    /// `None`: Denied or Cancelled. The result: whether the text was taken.
    fn answer(&mut self, text: Option<&str>) -> bool {
        self.desktop(match text {
            Some(text) => Message::Insert(1, text.into()),
            None => Message::Denied,
        })
    }
    fn desktop(&mut self, m: Message) -> bool {
        self.poll();
        let mut taken = false;
        match m {
            Message::Insert(_, text) => {
                let wanted = self.requests.answered();
                taken = wanted
                    && if self.requests.frozen() {
                        let takes = self.pane.takes(&self.term, &self.jobs, &text);
                        if takes {
                            self.requests.keep(text)
                        }
                        takes
                    } else {
                        self.insert(&text)
                    };
                if wanted {
                    self.requests.took(taken, self.now)
                }
            }
            Message::Offered(_) => {
                self.requests.copied();
                self.offer = self.proposed.take()
            }
            Message::Denied | Message::Cancelled => {
                self.requests.refused(self.now);
                self.proposed = None
            }
            Message::DragCancelled(serial) => self.drag.ended(serial),
            m => panic!("{m:?}"),
        }
        let r = self.requests.again(self.now);
        self.request(r);
        self.drain();
        self.stop_or_go_on();
        self.now += 1;
        taken
    }
    /// The desktop refuses the drag that was begun with this message, as appd does.
    fn refuse(&mut self, drag: &Message) {
        match drag {
            Message::Input(_) => self.desktop(Message::Denied),
            Message::DragCopy(q) => self.desktop(Message::DragCancelled(q.serial)),
            m => panic!("{m:?}"),
        };
    }
    fn focus(&mut self) {
        self.wire.push_back(Wire::Focus(self.focus + 1));
        self.turn();
        self.now += 1;
    }
    /// Writes a word and selects it.
    fn select(&mut self, word: &str) {
        self.term.feed(word.as_bytes());
        self.mark();
        assert_eq!(self.pane.selected(&self.term).as_deref(), Some(word));
    }
    fn mark(&mut self) {
        picture(&mut self.pane, &mut self.term);
        self.pane.start(&mut self.term, (10, 10));
        self.pane.extend(&mut self.term, (35, 10), true);
    }
    /// In the selection.
    fn button(&mut self, value: i32) {
        self.at(&[(BUTTON, 1, value, 0)], (18, 10));
    }
    fn purposes(&self) -> Vec<Purpose> {
        self.sent.iter().map(|q| q.purpose).collect()
    }
}
fn evidence(purpose: Purpose, serial: u64) -> Evidence {
    Evidence {
        purpose,
        epoch: 1,
        serial,
    }
}

#[test]
fn return_after_a_paste_comes_after_a_slow_text() {
    for middle in [false, true] {
        let mut r = Rig::new();
        r.press(4, 0);
        if middle {
            r.middle()
        } else {
            r.paste()
        }
        r.now += 330 * MS;
        r.press(ENTER, 0);
        r.press(5, 0);
        assert_eq!(r.typed, "a", "nothing runs before the text is there");
        r.now += 1600 * MS;
        assert!(r.answer(Some("sumi")));
        assert_eq!(r.typed, "asumi\rb");
        assert_eq!(r.sent.len(), 1);
        // Nothing waits any more.
        assert_eq!(r.requests.deadline(), u64::MAX);
        r.press(6, 0);
        assert!(r.typed.ends_with("bc"));
    }
}
#[test]
fn quick_pastes_arrive_in_order_whatever_came_between() {
    let mut r = Rig::new();
    r.middle();
    r.now += 400 * MS;
    r.paste();
    r.press(4, 0);
    r.paste();
    r.press(ENTER, 0);
    assert_eq!(r.purposes(), [Purpose::Primary]);
    assert!(r.answer(Some("one")));
    assert_eq!(r.purposes(), [Purpose::Primary, Purpose::Paste]);
    assert!(r.answer(Some("two")));
    assert_eq!(r.typed, "onetwoa");
    assert!(r.answer(Some("three")));
    assert_eq!(r.typed, "onetwoathree\r");
    // Each with the proof of its own press.
    let serials: Vec<_> = r.sent.iter().map(|q| q.serial).collect();
    assert_eq!(serials, [1, 2, 4]);
}
/// Everything here was typed for a line that has no text now.
#[test]
fn what_was_typed_behind_a_lost_paste_is_left_out_whatever_the_reason() {
    type End = fn(&mut Rig);
    let ends: [(&str, End); 9] = [
        ("refused", |r| assert!(!r.answer(None))),
        ("not a text for a terminal", |r| {
            assert!(!r.answer(Some("a\u{1b}")))
        }),
        ("time", |r| {
            r.now += LIMIT_NS;
            r.turn();
        }),
        ("too many keys", |r| {
            (0..MAX_KEYS).for_each(|_| r.press(4, 0));
        }),
        ("focus", Rig::focus),
        ("refused before a log-out", |r| {
            r.freeze(true);
            r.answer(None);
            r.now += 30 * LIMIT_NS;
            r.freeze(false);
        }),
        ("time before a log-out", |r| {
            r.freeze(true);
            r.now += LIMIT_NS;
            r.freeze(false);
        }),
        ("focus before a log-out", |r| {
            r.freeze(true);
            r.focus();
            assert!(!r.answer(Some("one")));
            r.freeze(false);
        }),
        ("not a text for a terminal before a log-out", |r| {
            r.freeze(true);
            assert!(!r.answer(Some("a\u{1b}")));
            r.freeze(false);
        }),
    ];
    for middle in [false, true] {
        for (name, end) in ends {
            let mut r = Rig::new();
            r.press(4, 0);
            assert!(!r.requests.news());
            if middle {
                r.middle()
            } else {
                r.paste()
            }
            // Letters, what runs a line, Backspace, Ctrl+C, and one more paste.
            r.press(5, 0);
            r.press(ENTER, 0);
            r.press(0x2a, 0);
            r.press(6, CTRL);
            r.paste();
            r.press(ENTER, 0);
            end(&mut r);
            assert_eq!(r.typed, "a", "{name}");
            assert_eq!(r.requests.deadline(), u64::MAX, "{name}");
            assert!(r.requests.news() && !r.requests.news(), "{name}: once");
            assert_eq!(r.sent.len(), 1, "{name}");
            // What is typed once they have seen it is as always, Ctrl+C too.
            r.now += LOOK_NS;
            r.press(6, CTRL);
            r.press(7, 0);
            r.press(ENTER, 0);
            assert_eq!(r.typed, "a\u{3}d\r", "{name}");
            // So is the next paste, once an answer that is still due has come.
            r.paste();
            r.press(ENTER, 0);
            if r.sent.len() == 1 {
                assert!(!r.answer(Some("late")));
            }
            assert!(r.answer(Some("two")), "{name}");
            assert_eq!(r.typed, "a\u{3}d\rtwo\r", "{name}");
            assert!(!r.requests.news());
        }
    }
}
/// The case of a review: `rm -r /tmp/` was the first of two texts.
#[test]
fn a_text_that_came_goes_on_up_to_the_paste_that_was_lost() {
    for log_out in [true, false] {
        let mut r = Rig::new();
        r.paste();
        r.press(4, 0);
        r.paste();
        r.press(ENTER, 0);
        if log_out {
            r.freeze(true);
        }
        assert!(r.answer(Some("rm -r /tmp/")));
        if log_out {
            r.now += 3000 * MS;
            r.freeze(false);
        } else {
            assert!(!r.answer(None));
        }
        assert_eq!(r.typed, "rm -r /tmp/a");
        assert!(r.requests.news());
    }
}
#[test]
fn a_key_is_left_out_up_to_the_moment_of_the_loss() {
    let key = |time_ns, code| LocalInput {
        time_ns,
        kind: KEY,
        code,
        value: 1,
        mods: 0,
        position: None,
    };
    let mut r = Rig::new();
    r.paste();
    r.answer(None);
    // `answer` lets the time go on by one.
    let lost = r.now - 1;
    let seen = lost + LOOK_NS;
    // Typed before the loss, and still on the way then. One batch has both sides
    // of that moment, and a letter keeps its own key.
    let letter = |index, text: &str| Edit {
        index,
        kind: COMMIT_TEXT,
        text: text.into(),
    };
    r.push(Input::Batch(OrderedInput {
        epoch: 1,
        events: vec![
            key(lost - 1, 4),
            key(lost, 5),
            key(lost, ENTER),
            key(seen, 6),
            key(seen + 1, ENTER),
            key(seen + 2, 7),
        ],
        edits: vec![
            letter(0, "p"),
            letter(1, "q"),
            letter(3, "r"),
            letter(5, "s"),
        ],
    }));
    r.turn();
    assert_eq!(r.typed, "r\rs");
    // For a borrower too, whatever the order of two devices.
    r.push(Input::Batch(OrderedInput {
        epoch: 1,
        events: vec![key(seen + 3, 8)],
        edits: Vec::new(),
    }));
    r.push(Input::Batch(OrderedInput {
        epoch: 1,
        events: vec![key(lost, 9), key(seen + 4, 10)],
        edits: Vec::new(),
    }));
    r.lent = Some(Vec::new());
    r.turn();
    let events = r.lent.iter().flatten().flatten();
    assert_eq!(events.map(|e| e.code).collect::<Vec<_>>(), [8, 10]);
}
#[test]
fn a_paste_without_a_proof_is_lost_too() {
    // The person pressed Super+V, and windowd believes the press no more.
    let mut r = Rig::new();
    let press = |r: &Rig, code, mods, value| {
        Input::Batch(OrderedInput {
            epoch: 1,
            events: vec![LocalInput {
                time_ns: r.now,
                kind: KEY,
                code,
                value,
                mods,
                position: None,
            }],
            edits: Vec::new(),
        })
    };
    r.push(press(&r, V, SUPER, 1));
    r.turn();
    assert!(!r.requests.news(), "the proof can still come");
    r.now += 3 * LIMIT_NS;
    r.push(press(&r, V, SUPER, 0));
    r.push(press(&r, ENTER, 0, 1));
    r.turn();
    assert_eq!(r.typed, "");
    assert!(r.requests.news());
    // It comes too late.
    let mut r = Rig::new();
    let expires = r.now + LIMIT_NS;
    r.push(press(&r, V, SUPER, 1));
    r.push(Input::Gesture(Gesture {
        epoch: 1,
        serial: 1,
        expires,
    }));
    r.push(press(&r, ENTER, 0, 1));
    r.now = expires;
    r.turn();
    assert_eq!((r.typed.as_str(), r.sent.len()), ("", 0));
    // The second press has a proof, but was made behind the first one.
    let mut r = Rig::new();
    r.push(press(&r, V, SUPER, 1));
    r.push(press(&r, V, SUPER, 1));
    r.push(Input::Gesture(Gesture {
        epoch: 1,
        serial: 2,
        expires: r.now + LIMIT_NS,
    }));
    r.push(press(&r, ENTER, 0, 1));
    r.turn();
    assert_eq!((r.typed.as_str(), r.sent.len()), ("", 0));
    // The terminal takes no proof once it is ready to end, and none of another
    // focus. What is typed long after that is as always.
    let ends: [fn(&mut Rig); 2] = [
        |r| {
            r.freeze(true);
            r.freeze(false)
        },
        Rig::focus,
    ];
    for end in ends {
        let mut r = Rig::new();
        r.push(press(&r, V, SUPER, 1));
        r.turn();
        end(&mut r);
        assert!(r.requests.news());
        r.now += LIMIT_NS;
        r.press(4, 0);
        assert_eq!(r.typed, "a");
        assert!(!r.requests.news());
    }
    // The one that waited behind a copy goes with the focus.
    let mut r = Rig::new();
    r.press(6, SUPER);
    r.press(4, 0);
    r.paste();
    r.press(ENTER, 0);
    r.focus();
    assert_eq!(r.typed, "a");
}
#[test]
fn keys_behind_a_copy_go_on_whatever_becomes_of_it() {
    type End = fn(&mut Rig);
    let ends: [End; 3] = [
        |r| assert!(!r.answer(None)),
        |r| {
            r.now += LIMIT_NS;
            r.turn()
        },
        Rig::focus,
    ];
    for end in ends {
        let mut r = Rig::new();
        r.select("sumi");
        r.press(6, SUPER);
        r.press(4, 0);
        r.press(ENTER, 0);
        assert_eq!(r.typed, "");
        end(&mut r);
        assert_eq!(r.typed, "a\r");
        assert!(!r.requests.news());
    }
    // Two of them, and the second one waits for the first.
    for end in ends {
        let mut r = Rig::new();
        r.select("sumi");
        r.press(6, SUPER);
        r.press(6, SUPER);
        r.press(4, 0);
        end(&mut r);
        r.now += LIMIT_NS;
        r.turn();
        assert_eq!(r.typed, "a");
        assert!(!r.requests.news());
    }
    // The second one has had its turn, but the first one has no answer yet.
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    r.now += LIMIT_NS;
    r.turn();
    r.press(6, SUPER);
    r.press(4, 0);
    assert_eq!((r.typed.as_str(), r.sent.len()), ("", 1));
    r.focus();
    assert_eq!(r.typed, "a");
    assert!(!r.requests.news());
    // A paste that comes in time, and then the proof of the copy has ended.
    let mut r = Rig::new();
    r.select("sumi");
    r.paste();
    r.press(6, SUPER);
    r.press(4, 0);
    r.freeze(true);
    assert!(r.answer(Some("one")));
    r.now += LIMIT_NS;
    r.freeze(false);
    assert_eq!((r.typed.as_str(), r.sent.len()), ("onea", 1));
    assert!(!r.requests.news());
}
#[test]
fn the_mouse_goes_on_behind_a_lost_paste() {
    let mut r = Rig::new();
    r.term.feed(b"sumi");
    // The button is down when the keys come, and up before the answer.
    r.at(&[(BUTTON, 1, 1, 0)], (10, 10));
    r.paste();
    r.press(ENTER, 0);
    r.at(&[(MOTION, 0, 0, 0)], (35, 10));
    r.at(&[(BUTTON, 1, 0, 0)], (35, 10));
    r.middle();
    r.answer(None);
    assert_eq!(r.pane.selected(&r.term).as_deref(), Some("sumi"));
    r.at(&[(MOTION, 0, 0, 0)], (10, 10));
    assert_eq!(r.pane.selected(&r.term).as_deref(), Some("sumi"));
    assert_eq!((r.typed.as_str(), r.sent.len()), ("", 1));
}
#[test]
fn a_kept_text_that_the_terminal_does_not_take_any_more_is_a_lost_paste() {
    // Two lines are only for a program that knows pasted text.
    let mut r = Rig::new();
    r.term.feed(b"\x1b[?2004h");
    r.paste();
    r.press(ENTER, 0);
    r.freeze(true);
    assert!(r.answer(Some("one\ntwo")));
    r.term.feed(b"\x1b[?2004l");
    r.freeze(false);
    assert_eq!(r.typed, "");
    assert!(r.requests.news());
}
#[test]
fn a_late_text_is_refused() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    assert_eq!(r.requests.deadline(), r.now + LIMIT_NS);
    r.now += LIMIT_NS - 1;
    r.turn();
    assert_eq!(r.typed, "");
    r.now += 1;
    r.turn();
    assert_eq!(r.typed, "");
    assert_eq!(r.requests.deadline(), u64::MAX, "no wait without an end");
    r.now += LOOK_NS;
    r.press(4, 0);
    assert_eq!(r.typed, "a");
    // The next paste does not take the late text for its own.
    r.paste();
    r.press(5, 0);
    assert_eq!(r.sent.len(), 1);
    assert!(!r.answer(Some("late")));
    assert_eq!((r.sent.len(), r.typed.as_str()), (2, "a"));
    assert!(r.answer(Some("new")));
    assert_eq!(r.typed, "anewb");
}
#[test]
fn a_desktop_that_never_answers_holds_no_key_for_good() {
    let mut r = Rig::new();
    let start = r.now;
    // Somebody tries again and again.
    for _ in 0..3 {
        r.paste();
        r.press(4, 0);
        r.now += 300 * MS;
    }
    while r.requests.deadline() != u64::MAX {
        assert!(r.requests.deadline() > r.now, "a turn that does nothing");
        r.now = r.requests.deadline();
        r.turn();
    }
    assert!(
        r.now - start <= 600 * MS + LIMIT_NS,
        "two seconds after the last"
    );
    r.now += LOOK_NS;
    r.press(5, 0);
    assert_eq!(r.typed, "b");
    assert_eq!(r.sent.len(), 1);
}
#[test]
fn past_sixty_four_keys_the_paste_is_lost_and_new_keys_count() {
    let mut r = Rig::new();
    r.paste();
    for _ in 0..MAX_KEYS {
        r.press(4, 0);
    }
    assert_eq!(r.typed, "");
    r.press(5, 0);
    assert_eq!(r.typed, "", "this one was typed for the text too");
    r.now += LOOK_NS;
    r.press(6, 0);
    assert_eq!(r.typed, "c");
    assert!(!r.answer(Some("late")));
    r.press(7, 0);
    assert_eq!(r.typed, "cd");
}
#[test]
fn another_focus_gets_no_text() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    r.paste();
    r.press(5, 0);
    r.focus();
    assert_eq!(r.typed, "");
    assert_eq!((r.sent.len(), r.requests.deadline()), (1, u64::MAX));
    // The answer is for the focus before.
    r.now += LOOK_NS;
    r.press(6, 0);
    assert!(!r.answer(Some("old")));
    assert_eq!(r.typed, "c");
    // Also if the person pastes in the new focus before it comes.
    r.paste();
    r.focus();
    r.paste();
    assert!(!r.answer(Some("old")));
    assert!(r.answer(Some("new")));
    assert_eq!(r.typed, "cnew");
}
#[test]
fn a_request_that_was_given_up_is_never_sent_later() {
    for by_focus in [false, true] {
        let mut r = Rig::new();
        r.paste();
        r.focus();
        // This one waits for the old answer, and then nobody waits for it.
        r.paste();
        r.press(4, 0);
        if by_focus {
            r.focus()
        } else {
            for _ in 0..MAX_KEYS {
                r.press(4, 0);
            }
        }
        assert!(!r.answer(Some("old")));
        assert_eq!((r.sent.len(), r.requests.deadline()), (1, u64::MAX));
        assert_eq!(r.typed, "");
    }
}
#[test]
fn a_program_goes_on_writing_and_interrupts_keep_their_place() {
    let mut r = Rig::new();
    r.paste();
    r.press(ENTER, 0);
    r.press(6, CTRL);
    r.term.feed(b"still running");
    assert!(r.pane.needs_frame(&mut r.term));
    assert_eq!(r.term.cell(0, 0).c, 's');
    assert_eq!(r.typed, "");
    // Ctrl+C before the text would leave text and Return for the next prompt.
    assert!(r.answer(Some("sumi")));
    assert_eq!(r.typed, "sumi\r\u{3}");
}
#[test]
fn a_wait_ends_with_the_proof_of_its_request() {
    let mut r = Rig::new();
    let start = r.now;
    for _ in 0..3 {
        r.paste();
        r.now += 100 * MS;
    }
    r.press(4, 0);
    // Each answer takes long. A request has its turn when the one before it has
    // its answer, and its two seconds began at its press.
    assert_eq!(r.requests.deadline(), start + LIMIT_NS);
    r.now = start + LIMIT_NS - 100 * MS;
    assert!(r.answer(Some("one")));
    assert_eq!(r.sent.len(), 2);
    assert_eq!(r.requests.deadline(), start + 100 * MS + LIMIT_NS);
    r.now = start + LIMIT_NS + 50 * MS;
    assert!(r.answer(Some("two")));
    assert_eq!((r.sent.len(), r.typed.as_str()), (3, "onetwo"));
    r.now = start + 200 * MS + LIMIT_NS;
    r.turn();
    assert_eq!(r.typed, "onetwo");
    assert_eq!(r.requests.deadline(), u64::MAX);
    assert!(!r.answer(Some("three")));
}
#[test]
fn a_proof_that_is_too_old_is_not_sent() {
    // The next one has its turn too late.
    let mut r = Rig::new();
    r.paste();
    r.paste();
    r.press(4, 0);
    r.now += LIMIT_NS;
    r.answer(Some("one"));
    assert_eq!((r.sent.len(), r.requests.deadline()), (1, u64::MAX));
    assert_eq!(r.typed, "one");
    // Or it waits for an old answer, which comes at the very end.
    let mut r = Rig::new();
    r.paste();
    r.now += LIMIT_NS;
    r.turn();
    r.now += 1;
    let press = r.now;
    r.paste();
    r.now += 10 * MS;
    r.press(4, 0);
    assert_eq!(r.requests.deadline(), press + LIMIT_NS);
    r.now = press + LIMIT_NS;
    assert!(!r.answer(Some("late")));
    assert_eq!((r.sent.len(), r.typed.as_str()), (1, ""));
}
#[test]
fn a_paste_right_after_a_copy_waits_for_the_copy() {
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    r.paste();
    r.press(4, 0);
    // Two under way would leave open whose refusal comes.
    assert_eq!(r.purposes(), [Purpose::Copy]);
    // No text is an answer to a copy.
    assert!(!r.answer(Some("who?")));
    assert_eq!(r.purposes(), [Purpose::Copy, Purpose::Paste]);
    assert!(r.answer(Some("sumi")));
    assert_eq!(r.typed, "sumia");
}
#[test]
fn a_drag_that_waited_does_not_fill_the_channel() {
    for released in [true, false] {
        let mut r = Rig::new();
        r.select("sumi");
        r.press(6, SUPER);
        // The desktop has not answered, and the person drags the word.
        r.button(1);
        for x in 0..500 {
            r.at(&[(MOTION, 0, 0, 0)], (20 + x, 10));
        }
        if released {
            r.button(0);
        }
        assert_eq!(r.channel, [Message::Input(evidence(Purpose::Copy, 1))]);
        r.answer(None);
        assert_eq!(
            r.channel[1..3],
            [
                Message::DragCopy(evidence(Purpose::Drag, 2)),
                Message::DragMotion
            ]
        );
        assert_eq!(
            r.channel[3..],
            [Message::DragRelease][..usize::from(released)]
        );
        assert_eq!(r.drag.held(), !released);
    }
}
#[test]
fn motion_that_need_not_wait_is_told_at_once() {
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    for n in 1..=3 {
        r.at(&[(MOTION, 0, 0, 0)], (20, 10));
        assert_eq!(r.channel.len(), 1 + n);
    }
    // No motion, nothing to tell.
    r.window(&[(KEY, 4, 0, 0)]);
    assert_eq!(r.channel.len(), 4);
    r.button(0);
    assert_eq!(r.channel.last(), Some(&Message::DragRelease));
    // A key or another button ends the next one, and motion from before it is
    // of no use.
    for (kind, code) in [(KEY, 4), (BUTTON, 2)] {
        r.select("sumi");
        r.button(1);
        assert!(r.drag.held());
        r.channel.clear();
        r.window(&[(MOTION, 0, 0, 0), (kind, code, 1, 0)]);
        assert_eq!(r.channel, [Message::DragCancel]);
        assert!(!r.drag.held());
        r.button(0);
        assert_eq!(r.channel.len(), 1, "it is over");
    }
}
#[test]
fn a_copy_that_waits_has_the_text_that_was_chosen() {
    let mut r = Rig::new();
    r.select("sumi");
    r.paste();
    r.now += LIMIT_NS;
    r.turn();
    r.now += 1;
    // The paste has no answer yet, so the copy cannot go.
    r.press(6, SUPER);
    assert_eq!(r.purposes(), [Purpose::Paste]);
    r.term.feed(b"\rnine");
    r.answer(None);
    assert_eq!(r.purposes(), [Purpose::Paste, Purpose::Copy]);
    assert_eq!(r.proposed.as_deref(), Some("sumi"));
}
#[test]
fn a_borrower_of_the_screen_gets_what_waited_in_few_messages() {
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    for n in 0..MAX_KEYS as i32 {
        r.press(4 + (n % 26) as u16, 0);
        for x in 0..12 {
            r.at(&[(MOTION, 0, x, 0)], (x, 10));
        }
    }
    let all = |r: &Rig| -> Vec<_> {
        let events = r.lent.iter().flatten().flatten();
        events.map(|e| (e.kind, e.code, e.value)).collect()
    };
    r.lent = Some(Vec::new());
    r.answer(None);
    let messages = r.lent.as_ref().unwrap();
    assert!(
        messages.len() <= CHANNEL_QUEUE_MAX / 2,
        "{}",
        messages.len()
    );
    assert!(messages.iter().all(|m| (1..=MAX_INPUTS).contains(&m.len())));
    let events = all(&r);
    // And the release of the copy's own key.
    assert_eq!(events.len(), MAX_KEYS * 14 + 1);
    let presses = events
        .iter()
        .filter(|e| e.0 == KEY && e.2 == 1)
        .map(|e| e.1);
    assert!(presses.eq((0..MAX_KEYS as u16).map(|n| 4 + n % 26)));
    // Without a wait each batch is a message.
    r.lent = Some(Vec::new());
    r.press(4, 0);
    assert_eq!(r.lent.as_ref().unwrap().len(), 2);
}
#[test]
fn a_borrower_of_the_screen_gets_nothing_from_behind_a_lost_paste() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    r.button(1);
    r.press(5, 0);
    r.lent = Some(Vec::new());
    r.answer(None);
    r.button(0);
    r.now += LOOK_NS;
    r.press(6, 0);
    let events = r.lent.iter().flatten().flatten();
    let events: Vec<_> = events.map(|e| (e.kind, e.code, e.value)).collect();
    assert_eq!(events, [(BUTTON, 1, 0), (KEY, 6, 1), (KEY, 6, 0)]);
}
#[test]
fn only_super_and_backspace_together_take_the_screen_back() {
    let key = |code, value, mods| LocalInput {
        time_ns: 1,
        kind: KEY,
        code,
        value,
        mods,
        position: None,
    };
    assert!(takes_back(&[key(4, 1, 0), key(0x2a, 1, SUPER)]));
    for other in [
        key(0x2a, 1, 0),
        key(0x2a, 1, SUPER | sumi_proto::screen::mods::SHIFT),
        key(0x2a, 0, SUPER),
        key(0x2b, 1, SUPER),
    ] {
        assert!(!takes_back(&[other]));
    }
}
#[test]
fn keys_after_the_screen_was_taken_back_are_for_the_terminal() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    r.press(0x2a, SUPER);
    r.press(5, 0);
    r.lent = Some(Vec::new());
    r.requests.answered();
    // The release of the paste's key and one letter, then what takes it back.
    for expected in [3, 1] {
        let Some(Input::Batch(b)) = r.requests.next_lent(r.now) else {
            panic!("no input")
        };
        assert_eq!(
            (b.events.len(), takes_back(&b.events)),
            (expected, expected == 1)
        );
    }
    r.lent = None;
    r.turn();
    assert_eq!(r.typed, "b");
}

/// Nothing that was begun is without its end, and no end is without its beginning.
fn drags(all: &[Message]) -> usize {
    let mut begun = false;
    let mut count = 0;
    for m in all {
        match m {
            Message::DragCopy(_) => {
                assert!(!std::mem::replace(&mut begun, true));
                count += 1
            }
            Message::DragMotion => assert!(begun),
            Message::DragRelease | Message::DragCancel => assert!(std::mem::take(&mut begun)),
            _ => (),
        }
    }
    assert!(!begun);
    count
}
#[test]
fn a_desktop_that_does_not_read_does_not_end_the_terminal() {
    // As many clicks into the selection as can wait for one answer.
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    for _ in 0..MAX_KEYS {
        r.button(1);
        r.button(0);
    }
    r.desktop(Message::Offered(1));
    assert_eq!(r.channel.len(), CHANNEL_QUEUE_MAX);
    // What is pressed meanwhile comes after it.
    r.paste();
    r.press(4, 0);
    let all = r.read();
    assert_eq!(drags(&all), MAX_KEYS);
    let last = Message::Input(evidence(Purpose::Paste, MAX_KEYS as u64 + 2));
    assert_eq!((all.len(), all.last()), (2 * MAX_KEYS + 2, Some(&last)));
    r.answer(Some("one"));
    assert_eq!(r.typed, "onea");
    // A drag that is under way.
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    for _ in 0..2 * CHANNEL_QUEUE_MAX {
        r.at(&[(MOTION, 0, 0, 0)], (20, 10));
    }
    r.button(0);
    assert_eq!(r.channel.len(), CHANNEL_QUEUE_MAX);
    let all = r.read();
    assert_eq!(drags(&all), 1);
    assert_eq!(
        all[all.len() - 2..],
        [Message::DragMotion, Message::DragRelease]
    );
}
#[test]
fn a_refused_drag_is_not_the_answer_to_a_paste_or_a_copy() {
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    r.button(0);
    // The proof of the click is gone with this press.
    r.paste();
    r.press(ENTER, 0);
    let click = r.channel[0].clone();
    r.refuse(&click);
    assert_eq!(
        (r.typed.as_str(), r.requests.deadline()),
        ("", r.now - 1 + LIMIT_NS)
    );
    assert!(r.answer(Some("one")));
    assert_eq!(r.typed, "one\r");
    // A paste of the next moment does not get this text either.
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    r.button(0);
    r.press(6, SUPER);
    let click = r.channel[0].clone();
    r.refuse(&click);
    r.desktop(Message::Offered(1));
    assert_eq!(r.offer.as_deref(), Some("sumi"));
}
#[test]
fn a_drag_that_was_ended_is_told_no_more_and_its_text_is_for_nobody() {
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    r.button(0);
    r.button(1);
    // The first one is over since the second began.
    r.drag.ended(1);
    assert!(r.drag.held());
    r.drag.ended(2);
    assert!(!r.drag.held());
    r.channel.clear();
    r.at(&[(MOTION, 0, 0, 0)], (20, 10));
    r.button(0);
    assert_eq!(r.channel, []);
    assert_eq!(r.drag.fetch(2, 7), Message::Refused(7));
    // The text goes once, after the release, and only for its own drag.
    r.button(1);
    assert_eq!(r.drag.fetch(3, 7), Message::Refused(7));
    r.button(0);
    assert_eq!(r.drag.fetch(2, 7), Message::Refused(7));
    assert_eq!(r.drag.fetch(3, 7), Message::Data(7, "sumi".into()));
    assert_eq!(r.drag.fetch(3, 8), Message::Refused(8));
    assert_eq!(r.drag.cancel(), None);
}
#[test]
fn before_a_log_out_what_waits_stays_and_goes_on_if_that_is_called_off() {
    // The text comes while the terminal is ready to end, or afterwards.
    for during in [true, false] {
        for focus in [false, true] {
            let mut r = Rig::new();
            r.paste();
            r.press(4, 0);
            r.press(ENTER, 0);
            r.freeze(true);
            assert_eq!(r.requests.deadline(), u64::MAX, "nothing to do meanwhile");
            if during {
                r.now += LIMIT_NS / 2;
                assert!(r.answer(Some("one")));
                r.now += 5 * LIMIT_NS;
                // The text is there, so it is for the keys behind it.
                if focus {
                    r.focus()
                }
            }
            r.turn();
            assert_eq!(r.typed, "", "a shell that is about to end runs nothing");
            r.freeze(false);
            if !during {
                assert_eq!(r.typed, "");
                assert!(r.answer(Some("one")));
            }
            assert_eq!(r.typed, "onea\r");
            assert_eq!(r.requests.deadline(), u64::MAX);
            assert!(!r.requests.news());
            // And the next one is as ever.
            r.paste();
            r.press(5, 0);
            assert!(r.answer(Some("two")));
            assert_eq!(r.typed, "onea\rtwob");
        }
    }
}
#[test]
fn before_a_log_out_a_new_focus_ends_a_request_that_was_not_sent() {
    let mut r = Rig::new();
    r.paste();
    r.now += LIMIT_NS;
    r.turn();
    // This one waits for the old answer.
    r.paste();
    r.press(4, 0);
    r.freeze(true);
    r.focus();
    assert!(!r.answer(Some("old")));
    assert_eq!(r.sent.len(), 1, "its proof was for the focus before");
    r.freeze(false);
    assert_eq!((r.typed.as_str(), r.requests.deadline()), ("", u64::MAX));
}
/// With the real dispatcher, in the order of the client's loop.
#[test]
fn a_log_out_that_goes_through_runs_nothing_of_what_waited() {
    use sumi_app::{Dispatcher, Event, Launch};
    use sumi_proto::app::{Instance, Intent, termination::*};
    let instance = Instance {
        session: 1,
        serial: 3,
    };
    let message = |step| sumi_proto::app::termination::Message {
        instance,
        attempt: Attempt {
            session: 1,
            number: 1,
        },
        step,
    };
    for last in [Step::Commit, Step::Force, Step::Abort] {
        let mut app = Dispatcher::<()>::new(Launch {
            reason: Intent::Launch,
            instance: Some(instance),
            window: 4,
            generation: 1,
        });
        while let Some(e) = app.poll() {
            app.default_action(&e)
        }
        app.opened();
        let mut r = Rig::new();
        // Says whether the terminal goes on.
        let turn = |r: &mut Rig, app: &mut Dispatcher<()>| {
            r.prepared = app.prepared();
            r.poll();
            r.drain();
            while let Some(e) = app.poll() {
                if matches!(e, Event::WillClose | Event::WillTerminate) {
                    return false;
                }
                app.default_action(&e)
            }
            r.prepared = app.prepared();
            r.stop_or_go_on();
            true
        };
        assert!(turn(&mut r, &mut app));
        r.paste();
        r.press(ENTER, 0);
        assert!(app.session_message(message(Step::Prepare(Reason::Logout))));
        assert!(turn(&mut r, &mut app) && app.prepared());
        r.answer(Some("one"));
        assert!(app.session_message(message(last)));
        assert!(!app.prepared());
        let goes_on = turn(&mut r, &mut app);
        assert_eq!(goes_on, last == Step::Abort);
        assert_eq!(r.typed, if goes_on { "one\r" } else { "" });
    }
}
#[test]
fn a_drag_ends_when_the_terminal_is_ready_to_end() {
    let mut r = Rig::new();
    r.select("sumi");
    r.button(1);
    r.freeze(true);
    // Its release is not taken any more.
    assert_eq!(r.channel.last(), Some(&Message::DragCancel));
    assert!(!r.drag.held());
}
/// Letters, pastes and clicks into the selection, a desktop that is slow but in
/// time, and drags and pastes that are refused at any moment.
#[test]
fn a_text_comes_at_the_place_of_its_own_paste_whatever_becomes_of_the_drags() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut any = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut r = Rig::new();
    r.select("sumi");
    // Until when a letter is typed blind behind a lost paste.
    let mut blind = 0;
    for _ in 0..2000 {
        r.typed.clear();
        // What was typed, and where in it the text of each paste belongs.
        let (mut wanted, mut places, mut pastes) = (String::new(), VecDeque::new(), 0);
        // Read by the desktop, and still without a reply: drags and requests.
        let (mut clicks, mut asked) = (VecDeque::new(), 0);
        let mut left = 12;
        while left > 0 || asked > 0 || !clicks.is_empty() {
            r.now += any(20) * MS;
            match any(6) {
                0 if left > 0 => {
                    r.paste();
                    blind = 0;
                    places.push_back((wanted.len(), pastes));
                    wanted += &format!("<{pastes}>");
                    pastes += 1;
                    left -= 1
                }
                1 | 2 if left > 0 => {
                    let code = 4 + any(20) as u16;
                    r.press(code, 0);
                    left -= 1;
                    if r.now < blind {
                        blind = r.now + LOOK_NS;
                        continue;
                    }
                    wanted.push((b'a' + code as u8 - 4) as char);
                }
                3 if left > 0 => {
                    r.mark();
                    r.button(1);
                    r.button(0);
                    left -= 1
                }
                4 if !clicks.is_empty() => {
                    let click = clicks.pop_front().unwrap();
                    r.refuse(&click)
                }
                5 if asked > 0 => {
                    asked -= 1;
                    let (place, n) = places.pop_front().unwrap();
                    if any(4) == 0 {
                        blind = r.now + LOOK_NS;
                        r.answer(None);
                        wanted.truncate(place);
                        places.clear();
                    } else {
                        assert!(r.answer(Some(&format!("<{n}>"))));
                    }
                }
                _ => (),
            }
            for m in r.read() {
                match m {
                    Message::Input(q) if q.purpose == Purpose::Paste => asked += 1,
                    m @ (Message::Input(_) | Message::DragCopy(_)) => clicks.push_back(m),
                    _ => (),
                }
            }
        }
        assert_eq!(r.typed, wanted);
    }
}
#[test]
fn a_batch_ends_a_drag_with_what_comes_first_in_it() {
    let start = || {
        let mut r = Rig::new();
        r.select("sumi");
        r.button(1);
        r.channel.clear();
        r
    };
    // The drop had happened when the next key or button came.
    for (kind, code) in [(KEY, 4), (BUTTON, 2)] {
        let mut r = start();
        r.window(&[(MOTION, 0, 0, 0), (BUTTON, 1, 0, 0), (kind, code, 1, 0)]);
        assert_eq!(r.channel, [Message::DragMotion, Message::DragRelease]);
        assert_eq!(r.drag.fetch(1, 7), Message::Data(7, "sumi".into()));
        // Motion after the end is told to nobody.
        let mut r = start();
        r.window(&[(kind, code, 1, 0), (BUTTON, 1, 0, 0), (MOTION, 0, 0, 0)]);
        assert_eq!(r.channel, [Message::DragCancel]);
        let mut r = start();
        r.window(&[(BUTTON, 1, 0, 0), (MOTION, 0, 0, 0)]);
        assert_eq!(r.channel, [Message::DragRelease]);
    }
    // A click that was over before its proof came drags nothing.
    let mut r = Rig::new();
    r.select("sumi");
    r.at(&[(BUTTON, 1, 1, 0), (BUTTON, 1, 0, 0)], (18, 10));
    assert_eq!(r.channel, []);
    assert!(!r.drag.held());
}
/// One batch as windowd sends it when it cuts no further: at these times, with the
/// text of each letter, and with a proof for the last press only.
fn uncut(r: &mut Rig, keys: &[(u16, u16)]) {
    let time_ns = r.now;
    let events: Vec<_> = keys
        .iter()
        .flat_map(|&(code, mods)| [(code, 1, mods), (code, 0, mods)])
        .map(|(code, value, mods)| LocalInput {
            time_ns,
            kind: KEY,
            code,
            value,
            mods,
            position: None,
        })
        .collect();
    let edits = events.iter().enumerate().filter_map(|(i, e)| {
        let letter = (4..=0x1d).contains(&e.code) && (e.value, e.mods) == (1, 0);
        letter.then(|| Edit {
            index: i as u8,
            kind: COMMIT_TEXT,
            text: ((b'p' + e.code as u8 - 4) as char).into(),
        })
    });
    let edits = edits.collect();
    r.push(Input::Batch(OrderedInput {
        epoch: r.focus,
        events,
        edits,
    }));
    r.serial += 1;
    r.push(Input::Gesture(Gesture {
        epoch: r.focus,
        serial: r.serial,
        expires: time_ns + LIMIT_NS,
    }));
    r.turn();
    r.now += 1;
}
#[test]
fn keys_behind_a_paste_in_one_batch_are_left_out_too() {
    const C: u16 = 6;
    let mut r = Rig::new();
    uncut(&mut r, &[(4, 0), (V, SUPER), (5, 0), (ENTER, 0)]);
    assert_eq!((r.typed.as_str(), r.sent.len()), ("p", 0));
    assert!(r.requests.news());
    r.now += LOOK_NS;
    r.press(7, 0);
    assert_eq!(r.typed, "pd");
    // The proof is for the paste, but it was given up when the repeat came. So no text comes.
    for paste in [(KEY, V, 1, SUPER), (BUTTON, 3, 1, 0)] {
        let mut r = Rig::new();
        r.window(&[(KEY, 4, 1, 0)]);
        r.window(&[paste, (KEY, 4, 2, 0)]);
        assert!(r.requests.news());
        assert_eq!((r.typed.as_str(), r.sent.len()), ("a", 0));
    }
    // The last press has the proof, also if it is one more paste behind the lost one.
    let mut r = Rig::new();
    uncut(&mut r, &[(4, 0), (V, SUPER)]);
    assert_eq!((r.typed.as_str(), r.sent.len()), ("p", 1));
    assert!(r.answer(Some("one")));
    assert_eq!(r.typed, "pone");
    uncut(&mut r, &[(V, SUPER), (V, SUPER)]);
    assert_eq!(r.sent.len(), 1);
    assert!(r.requests.news());
    // A copy types nothing, before or behind it.
    let mut r = Rig::new();
    r.select("sumi");
    uncut(&mut r, &[(C, SUPER), (V, SUPER), (4, 0), (C, SUPER)]);
    assert_eq!((r.typed.as_str(), r.purposes()), ("", vec![Purpose::Copy]));
    assert_eq!(r.proposed.as_deref(), Some("sumi"));
    // What was typed behind a copy was typed for no text.
    let mut r = Rig::new();
    uncut(&mut r, &[(C, SUPER), (4, 0), (ENTER, 0)]);
    assert_eq!(r.typed, "p\r");
    // It keeps its proof if only a modifier comes after it, or if it is held down.
    for (code, value) in [(V, 2), (0xe1, 1)] {
        let mut r = Rig::new();
        r.window(&[(KEY, V, 1, SUPER), (KEY, code, value, SUPER)]);
        assert_eq!(r.purposes(), [Purpose::Paste], "{code}");
        assert!(r.answer(Some("one")));
        assert_eq!(r.typed, "one");
    }
    // A middle click is a paste as well.
    let mut r = Rig::new();
    r.window(&[(BUTTON, 3, 1, 0), (BUTTON, 3, 0, 0), (KEY, 4, 1, 0)]);
    assert_eq!((r.typed.as_str(), r.sent.len()), ("", 0));
    assert!(r.requests.news());
    // What has borrowed the screen gets all in one, as its channel is short.
    let mut r = Rig::new();
    r.lent = Some(Vec::new());
    r.window(&[(KEY, V, 1, SUPER), (KEY, V, 1, SUPER), (KEY, 4, 1, 0)]);
    assert_eq!(r.lent.map(|all| all.len()), Some(1));
    // A key that is held down behind it is typed as well.
    let mut r = Rig::new();
    let time_ns = r.now;
    let key = |code, value, mods| LocalInput {
        time_ns,
        kind: KEY,
        code,
        value,
        mods,
        position: None,
    };
    let events = vec![key(V, 1, SUPER), key(V, 2, SUPER), key(ENTER, 2, 0)];
    r.push(Input::Batch(OrderedInput {
        epoch: 1,
        events,
        edits: Vec::new(),
    }));
    r.turn();
    assert_eq!(r.typed, "");
}
/// It types nothing, and the person sees what is selected.
#[test]
fn a_copy_goes_on_behind_a_lost_paste() {
    type End = fn(&mut Rig);
    let ends: [End; 3] = [
        |r| assert!(!r.answer(None)),
        |r| {
            r.now += LIMIT_NS - 1;
            r.press(6, SUPER);
            r.now += 1;
            r.turn();
            assert!(!r.answer(Some("late")));
        },
        |r| {
            r.freeze(true);
            r.answer(None);
            r.freeze(false)
        },
    ];
    for end in ends {
        let mut r = Rig::new();
        r.select("sumi");
        r.paste();
        r.press(4, 0);
        r.press(6, SUPER);
        r.press(5, 0);
        r.press(ENTER, 0);
        end(&mut r);
        assert_eq!(r.typed, "", "the letters would have ended the selection");
        assert_eq!(r.purposes(), [Purpose::Paste, Purpose::Copy]);
        r.desktop(Message::Offered(1));
        assert_eq!(r.offer.as_deref(), Some("sumi"));
        assert_eq!((r.typed.as_str(), r.requests.deadline()), ("", u64::MAX));
        // What is pressed once they have seen it is as always.
        r.now += LOOK_NS;
        r.press(4, 0);
        assert_eq!(r.typed, "a");
    }
    // A paste behind it has no part in this.
    let mut r = Rig::new();
    r.select("sumi");
    r.paste();
    r.press(6, SUPER);
    r.paste();
    r.middle();
    r.answer(None);
    r.desktop(Message::Offered(1));
    assert_eq!(r.purposes(), [Purpose::Paste, Purpose::Copy]);
    // What has borrowed the screen would take it for its own key.
    let mut r = Rig::new();
    r.paste();
    r.press(6, SUPER);
    r.lent = Some(Vec::new());
    r.answer(None);
    assert_eq!(r.lent, Some(vec![]));
}
/// `a`, a paste that is refused after 5 ms, and then this at that time after it.
fn refused(then: &[(u64, u16, u16)]) -> Rig {
    let mut r = Rig::new();
    r.press(4, 0);
    r.paste();
    r.now += 5 * MS;
    r.answer(None);
    let lost = r.now - 1;
    for &(ms, code, mods) in then {
        r.now = lost + ms * MS;
        r.press(code, mods);
    }
    r
}
/// `rm -rf ` and a Return on an empty clipboard. Nobody can have seen by then that there is no text.
#[test]
fn a_return_that_was_pressed_blind_runs_nothing() {
    for (then, typed) in [
        (&[(95, ENTER, 0)][..], "a"),
        (&[(499, ENTER, 0)], "a"),
        (&[(500, ENTER, 0)], "a\r"),
        // The end of a line that is still being typed is no command of its own.
        (&[(95, 5, 0), (495, ENTER, 0)], "a"),
        (&[(95, 5, 0), (594, ENTER, 0)], "a"),
        (&[(95, 5, 0), (695, ENTER, 0)], "a\r"),
        // Each press counts, a Ctrl+C too.
        (&[(400, 5, 0), (800, 6, CTRL), (1200, ENTER, 0)], "a"),
        (&[(400, 6, CTRL), (900, 6, CTRL)], "a\u{3}"),
        // Whoever only wants to get out, again and again, gets through.
        (&[(150, 6, CTRL), (300, 6, CTRL), (450, 6, CTRL)], "a"),
        (
            &[
                (150, 6, CTRL),
                (300, 6, CTRL),
                (450, 6, CTRL),
                (600, 6, CTRL),
            ],
            "a\u{3}",
        ),
        (&[(300, 6, CTRL), (600, 6, CTRL)], "a\u{3}"),
        (&[(450, 6, CTRL), (900, 6, CTRL)], "a\u{3}"),
        // Then the line is gone, and with it the reason to wait.
        (&[(450, 6, CTRL), (600, 6, CTRL), (601, 5, 0)], "a\u{3}b"),
        // But not from the middle of a line, nor does one that was left out open the way
        // for others: what stands on the line is still there.
        (&[(400, 5, 0), (600, 6, CTRL), (899, 6, CTRL)], "a"),
        (&[(400, 5, 0), (600, 6, CTRL), (900, 6, CTRL)], "a\u{3}"),
        (&[(450, 6, CTRL), (520, 5, 0), (600, ENTER, 0)], "a"),
        // Super+C goes on and types nothing, so nobody waits longer for it.
        (&[(400, 6, SUPER), (500, ENTER, 0)], "a\r"),
        // Nor for a modifier.
        (&[(400, 0xe1, 0), (500, ENTER, 0)], "a\r"),
    ] {
        assert_eq!(refused(then).typed, typed, "{then:?}");
    }
    // Whoever types on without a look, line after line. `rm -rf ` is still there, so none of
    // them may go on, however long it takes.
    let line = |n| if n % 5 == 4 { ENTER } else { 5 };
    let mut all: Vec<_> = (0..100).map(|n| (100 * n, line(n), 0)).collect();
    assert_eq!(refused(&all).typed, "a");
    all.push((9900 + 500, ENTER, 0));
    assert_eq!(refused(&all).typed, "a\r");
    // A paste that is lost while they type begins it again.
    let mut r = refused(&[(400, V, SUPER)]);
    r.press(ENTER, 0);
    r.now += 5 * MS;
    r.answer(None);
    r.now += 499 * MS;
    r.press(ENTER, 0);
    assert_eq!(r.typed, "a");
    r.now += LOOK_NS;
    r.press(ENTER, 0);
    assert_eq!(r.typed, "a\r");
}
/// A keyboard begins to repeat about 500 ms after the press, so just when the time to look is over.
#[test]
fn a_held_key_is_left_out_until_it_is_let_go() {
    // Its press comes after the loss, or was still on its way then.
    for on_its_way in [false, true] {
        for lent in [false, true] {
            for first in [499, 500, 600, 1000] {
                let mut r = Rig::new();
                r.press(4, 0);
                r.paste();
                if on_its_way {
                    r.window(&[(KEY, ENTER, 1, 0)]);
                }
                if lent {
                    r.lent = Some(Vec::new());
                }
                r.answer(None);
                if !on_its_way {
                    r.now += 100 * MS;
                    r.window(&[(KEY, ENTER, 1, 0)]);
                }
                r.now += first * MS;
                for _ in 0..150 {
                    r.window(&[(KEY, ENTER, 2, 0)]);
                    r.now += 33 * MS;
                }
                let what = format!("{first} ms, {on_its_way}, {lent}");
                assert_eq!(r.typed, "a", "{what}");
                assert!(r.lent.as_ref().is_none_or(Vec::is_empty), "{what}");
                r.window(&[(KEY, ENTER, 0, 0)]);
                r.lent = None;
                // The hand was on the keyboard until now.
                r.now += LOOK_NS - 34 * MS;
                r.press(ENTER, 0);
                assert_eq!(r.typed, "a", "{what}");
                r.now += LOOK_NS;
                r.window(&[(KEY, ENTER, 1, 0), (KEY, ENTER, 2, 0)]);
                assert_eq!(r.typed, "a\r\r", "{what}");
            }
        }
    }
    // Before a log-out that is called off, and in a new focus.
    let mut r = refused(&[]);
    r.window(&[(KEY, ENTER, 1, 0)]);
    r.freeze(true);
    r.freeze(false);
    r.now += LOOK_NS;
    r.window(&[(KEY, ENTER, 2, 0)]);
    assert_eq!(r.typed, "a");
    r.now += LOOK_NS;
    r.window(&[(KEY, 5, 1, 0), (KEY, ENTER, 2, 0)]);
    assert_eq!(r.typed, "ab", "another key does not change that");
    r.now += LOOK_NS;
    r.focus();
    r.window(&[(KEY, ENTER, 2, 0)]);
    assert_eq!(r.typed, "ab\r");
    // The keys of a paste that are still down type nothing.
    let mut r = refused(&[]);
    r.now += 400 * MS;
    r.window(&[(KEY, V, 2, SUPER)]);
    r.now += 100 * MS;
    r.press(ENTER, 0);
    assert_eq!(r.typed, "a\r");
}
/// The person sees the text, or the empty line, so what comes behind it is not blind.
#[test]
fn a_held_key_holds_nothing_back_when_the_line_is_right() {
    let held = [(KEY, 5, 2, 0)];
    let mut r = refused(&[]);
    r.now += 10 * MS;
    r.window(&[(KEY, 5, 1, 0)]);
    r.paste();
    assert!(r.answer(Some("sumi")));
    r.window(&held);
    r.press(ENTER, 0);
    // It is left out itself all the same.
    r.window(&held);
    assert_eq!(r.typed, "asumi\r");
    // Pressed behind a paste that is lost too, it counts again.
    r.paste();
    r.answer(None);
    r.now += LOOK_NS;
    r.window(&held);
    r.press(ENTER, 0);
    assert_eq!(r.typed, "asumi\r");
    // A Ctrl+C that got through.
    r.now += LOOK_NS;
    r.press(6, CTRL);
    r.window(&held);
    r.press(ENTER, 0);
    assert_eq!(r.typed, "asumi\r\u{3}\r");
}
#[test]
fn a_paste_or_a_copy_right_after_a_lost_paste_works_at_once() {
    for middle in [false, true] {
        let mut r = refused(&[(50, 5, 0), (60, ENTER, 0)]);
        r.now += 10 * MS;
        if middle {
            r.middle()
        } else {
            r.paste()
        }
        r.press(ENTER, 0);
        assert!(r.answer(Some("sumi")));
        assert_eq!(r.typed, "asumi\r");
        // That has ended it.
        r.press(5, 0);
        r.press(6, CTRL);
        assert_eq!(r.typed, "asumi\rb\u{3}");
    }
    let mut r = refused(&[]);
    r.select("sumi");
    r.press(6, SUPER);
    // What waits for the copy was typed blind all the same.
    r.press(ENTER, 0);
    r.desktop(Message::Offered(1));
    assert_eq!(r.offer.as_deref(), Some("sumi"));
    r.press(ENTER, 0);
    assert_eq!(r.typed, "a");
}
#[test]
fn a_quick_return_runs_the_line_with_its_text() {
    let mut r = Rig::new();
    r.paste();
    r.press(ENTER, 0);
    r.now += 5 * MS;
    assert!(r.answer(Some("one")));
    assert_eq!(r.typed, "one\r");
    r.paste();
    r.now += 5 * MS;
    assert!(r.answer(Some("two")));
    r.press(ENTER, 0);
    assert_eq!(r.typed, "one\rtwo\r");
}
#[test]
fn a_borrower_of_the_screen_gets_no_press_that_was_blind() {
    let mut r = refused(&[]);
    r.lent = Some(Vec::new());
    r.now += 100 * MS;
    r.window(&[(KEY, 5, 1, 0), (KEY, 5, 2, 0), (BUTTON, 1, 1, 0)]);
    r.window(&[(KEY, V, 1, SUPER), (KEY, 6, 1, SUPER)]);
    // Something can still be down from before.
    r.window(&[(KEY, 5, 0, 0), (BUTTON, 1, 0, 0), (MOTION, 0, 1, 0)]);
    // The way out of that program is always open.
    r.window(&[(KEY, 0x2a, 1, SUPER)]);
    r.now += LOOK_NS;
    r.window(&[(KEY, 7, 1, 0)]);
    let events = r.lent.iter().flatten().flatten();
    let events: Vec<_> = events.map(|e| (e.kind, e.code, e.value)).collect();
    let releases = [(KEY, 5, 0), (BUTTON, 1, 0), (MOTION, 0, 1)];
    assert_eq!(events[..3], releases);
    assert_eq!(events[3..], [(KEY, 0x2a, 1), (KEY, 7, 1)]);
}
/// They get no proof, so the one that comes is still for the key before them.
#[test]
fn a_movement_or_a_modifier_is_no_press() {
    for after in [
        (MOTION, SCROLL, 1, 0),
        (MOTION, 0, 1, 0),
        (KEY, 0xe1, 1, SUPER),
    ] {
        let mut r = Rig::new();
        r.window(&[(KEY, V, 1, SUPER), after]);
        r.press(ENTER, 0);
        assert!(r.answer(Some("sumi")), "{after:?}");
        assert_eq!((r.typed.as_str(), r.sent.len()), ("sumi\r", 1));
        // A letter behind them is typed all the same.
        let mut r = Rig::new();
        r.window(&[(KEY, V, 1, SUPER), after, (KEY, 4, 1, 0)]);
        assert_eq!((r.typed.as_str(), r.sent.len()), ("", 0));
        // Behind a lost paste.
        let mut r = Rig::new();
        r.select("sumi");
        r.paste();
        r.window(&[(KEY, 6, 1, SUPER), after]);
        r.answer(None);
        assert_eq!(r.action, None, "{after:?}: the proof was left out");
        assert_eq!(r.purposes(), [Purpose::Paste, Purpose::Copy], "{after:?}");
        assert_eq!(r.proposed.as_deref(), Some("sumi"));
    }
}
#[test]
fn a_key_long_after_a_lost_paste_is_not_left_out() {
    // The proof of the paste went with the focus, and its keys were still down. Or
    // the terminal was ready to end before the proof came.
    let ends: [fn(&mut Rig); 3] = [
        Rig::focus,
        |r| {
            r.freeze(true);
            r.freeze(false);
            r.answer(None);
        },
        |r| {
            r.freeze(true);
            r.focus();
            r.freeze(false)
        },
    ];
    for (i, end) in ends.into_iter().enumerate() {
        let mut r = Rig::new();
        r.select("sumi");
        r.press(6, SUPER);
        r.window(&[(KEY, V, 1, SUPER)]);
        if i == 1 {
            // Its batch has come, and no proof.
            r = Rig::new();
            r.select("sumi");
            r.press(6, SUPER);
            let events = vec![LocalInput {
                time_ns: r.now,
                kind: KEY,
                code: V,
                value: 1,
                mods: SUPER,
                position: None,
            }];
            r.push(Input::Batch(OrderedInput {
                epoch: 1,
                events,
                edits: Vec::new(),
            }));
            r.turn();
        }
        end(&mut r);
        assert!(r.requests.news(), "{i}");
        r.now += LIMIT_NS;
        r.press(4, 0);
        assert_eq!(r.typed, "a", "{i}");
        assert!(!r.requests.news(), "{i}");
        // And a paste is as always.
        r.paste();
        if i != 1 {
            r.answer(None);
        }
        assert_eq!(r.purposes(), [Purpose::Copy, Purpose::Paste], "{i}");
    }
}
#[test]
fn escape_ends_a_drag_and_takes_nothing_else_with_it() {
    const ESCAPE: u16 = 0x29;
    let start = || {
        let mut r = Rig::new();
        r.select("sumi");
        r.button(1);
        r.channel.clear();
        r
    };
    let mut r = start();
    r.press(ESCAPE, 0);
    assert_eq!(
        (r.typed.as_str(), &r.channel[..]),
        ("", &[Message::DragCancel][..])
    );
    r.press(ESCAPE, 0);
    assert_eq!(r.typed, "\u{1b}");
    // The paste behind it is asked for, and the Return waits for it.
    let mut r = start();
    r.window(&[(KEY, ESCAPE, 1, 0), (KEY, ESCAPE, 0, 0), (KEY, V, 1, SUPER)]);
    r.press(ENTER, 0);
    assert_eq!(r.purposes(), [Purpose::Paste]);
    assert!(r.answer(Some("one")));
    assert_eq!(r.typed, "one\r");
    // Letters behind it keep their own keys, and a second Escape is for the program.
    let mut r = start();
    uncut(&mut r, &[(ESCAPE, 0), (4, 0), (ESCAPE, 0), (5, 0)]);
    assert_eq!(r.typed, "p\u{1b}q");
    // Another key has ended the drag before it.
    let mut r = start();
    uncut(&mut r, &[(4, 0), (ESCAPE, 0)]);
    assert_eq!(r.typed, "p\u{1b}");
}
use crate::strip::Says::{self, Copied, LeftOut, Pasted};
impl Rig {
    /// The loop makes a picture, and it comes on the screen at once.
    fn show(&mut self) -> Option<Says> {
        self.requests.tick(self.now);
        let anew = self.requests.strip.changed();
        self.pane.say(self.requests.says(), anew);
        if self.pane.needs_frame(&mut self.term) {
            self.requests.strip.sent(None);
            self.requests.strip.ended(true, self.now);
            self.pane.committed()
        }
        self.requests.says()
    }
}
// Written out: a person notices if this changes.
const TELL_NS: u64 = 2_000 * MS;
#[test]
fn a_lost_paste_is_told_for_two_seconds_and_as_long_as_keys_are_left_out() {
    let mut r = Rig::new();
    r.paste();
    assert_eq!(r.show(), None);
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    let from = r.now;
    assert_eq!(r.requests.strip_ends(), from + TELL_NS);
    // No press takes it away, as in the terminal more is missing than the text.
    r.now += LOOK_NS;
    r.press(4, 0);
    assert_eq!((r.show(), r.typed.as_str()), (Some(Pasted), "a"));
    r.now = from + TELL_NS - 1;
    assert_eq!(r.show(), Some(Pasted));
    r.now += 1;
    assert_eq!((r.show(), r.requests.strip_ends()), (None, u64::MAX));
    // Somebody types on and on.
    r.paste();
    r.answer(None);
    r.show();
    let from = r.now;
    while r.now < from + 3 * TELL_NS {
        r.press(4, 0);
        assert_eq!(r.show(), Some(LeftOut));
        r.now += LOOK_NS - 1
    }
    assert_eq!(r.typed, "a");
    assert_eq!(r.show(), Some(LeftOut));
    assert_eq!(r.requests.strip_ends(), r.now + 1);
    r.now += 1;
    assert_eq!(r.show(), None);
    r.press(5, 0);
    assert_eq!(r.typed, "ab")
}
#[test]
fn the_time_to_read_begins_when_it_is_on_the_screen() {
    let mut r = Rig::new();
    r.paste();
    r.answer(None);
    for shown in [false, true] {
        r.now += 5 * TELL_NS;
        r.requests.tick(r.now);
        assert_eq!(r.requests.strip_ends(), u64::MAX);
        r.requests.strip.sent(None);
        r.requests.strip.ended(shown, r.now)
    }
    assert_eq!(r.requests.strip_ends(), r.now + TELL_NS);
    // A picture without it that was still on its way counts for nothing.
    let mut r = Rig::new();
    r.requests.strip.sent(None);
    r.paste();
    r.answer(None);
    r.requests.strip.ended(true, r.now);
    assert_eq!(r.requests.strip_ends(), u64::MAX);
}
#[test]
fn a_copy_that_the_desktop_has_not_got_is_told() {
    type Do = fn(&mut Rig);
    let copies: [(&str, Do); 8] = [
        ("refused", |r| {
            r.press(6, SUPER);
            assert_eq!(r.show(), None);
            r.answer(None);
        }),
        ("refused after the wait", |r| {
            r.press(6, SUPER);
            r.now += LIMIT_NS;
            r.press(4, 0);
            assert_eq!(r.show(), None);
            r.answer(None);
        }),
        ("nothing is selected", |r| {
            r.pane.clear();
            r.press(6, SUPER)
        }),
        ("too late", |r| {
            let old = Gesture {
                epoch: 1,
                serial: 9,
                expires: r.now,
            };
            let text = Some("sumi".into());
            let asked = r.requests.ask(Purpose::Copy, old, text, r.now);
            assert!(asked.is_none())
        }),
        ("given up", |r| {
            r.press(6, SUPER);
            r.now += LIMIT_NS;
            r.press(6, SUPER);
            assert_eq!(r.show(), None);
            r.focus()
        }),
        ("no proof", |r| {
            r.push(Input::Batch(OrderedInput {
                epoch: 1,
                events: vec![LocalInput {
                    time_ns: r.now,
                    kind: KEY,
                    code: 6,
                    value: 1,
                    mods: SUPER,
                    position: None,
                }],
                edits: vec![],
            }));
            r.turn();
            assert_eq!(r.show(), None);
            r.window(&[(KEY, 6, 0, SUPER)])
        }),
        ("no proof, and another focus", |r| {
            r.action = Some(Shortcut::Copy);
            r.focus()
        }),
        ("another press in its batch", |r| {
            r.window(&[(KEY, 6, 1, SUPER), (KEY, 7, 1, SUPER)])
        }),
    ];
    for (why, copy) in copies {
        let mut r = Rig::new();
        r.select("sumi");
        copy(&mut r);
        assert_eq!(r.show(), Some(Copied), "{why}");
        assert_eq!(r.requests.strip_ends(), r.now + TELL_NS, "{why}");
        r.now += TELL_NS;
        assert_eq!(r.show(), None, "{why}")
    }
}
#[test]
fn what_went_through_is_not_called_nothing() {
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    r.desktop(Message::Offered(1));
    r.answer(None);
    assert_eq!(r.show(), None);
    r.paste();
    r.answer(Some("one"));
    assert_eq!(r.show(), None);
    // A refusal that is for nothing.
    r.answer(None);
    assert_eq!(r.show(), None);
    // The next one goes through.
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    r.paste();
    r.answer(Some("two"));
    assert_eq!((r.show(), r.typed.as_str()), (None, "onetwo"));
    r.mark();
    r.press(6, SUPER);
    r.answer(None);
    assert_eq!(r.show(), Some(Copied));
    r.press(6, SUPER);
    r.desktop(Message::Offered(1));
    assert_eq!(r.show(), None);
    // The refusal of a drag is not that of a copy.
    r.button(1);
    r.window(&[(MOTION, 0, 0, 0)]);
    let drag = r
        .channel
        .iter()
        .rev()
        .find(|m| matches!(m, Message::DragCopy(_)));
    let drag = drag.cloned().expect("a drag");
    r.refuse(&drag);
    assert_eq!(r.show(), None);
    // What is said of a paste also tells why keys do nothing.
    r.paste();
    r.answer(None);
    r.pane.clear();
    r.press(6, SUPER);
    assert_eq!(r.show(), Some(Pasted));
}
/// Nothing is asked for it, and nobody hears that until the end is called off.
#[test]
fn a_paste_while_the_terminal_is_ready_to_end_is_lost() {
    for middle in [false, true] {
        let mut r = Rig::new();
        r.press(4, 0);
        r.freeze(true);
        if middle {
            r.middle()
        } else {
            r.paste()
        }
        r.window(&[(KEY, 5, 1, 0)]);
        r.now += LIMIT_NS;
        r.turn();
        assert_eq!((r.requests.news(), r.show()), (false, None));
        r.freeze(false);
        assert!(r.requests.news(), "{middle}");
        assert_eq!(r.show(), Some(LeftOut));
        assert_eq!((r.purposes(), r.requests.deadline()), (vec![], u64::MAX));
        r.press(ENTER, 0);
        assert_eq!(r.typed, "a", "{middle}");
        // The key that is still held does nothing, and a new press does.
        r.now += LOOK_NS;
        r.window(&[(KEY, 5, 2, 0)]);
        assert_eq!(r.typed, "a", "{middle}");
        r.now += LOOK_NS;
        r.window(&[(KEY, 5, 1, 0), (KEY, 5, 2, 0)]);
        r.press(ENTER, 0);
        assert_eq!(r.typed, "abb\r", "{middle}");
        // This was for one log-out only.
        r.freeze(true);
        r.freeze(false);
        r.press(ENTER, 0);
        assert_eq!(r.typed, "abb\r\r", "{middle}");
    }
    // Without a paste nothing is missing in the line.
    let nothing: [fn(&mut Rig); 3] = [
        |r| r.press(4, 0),
        |r| {
            r.primary = false;
            r.middle()
        },
        |r| r.press(V, 0),
    ];
    for press in nothing {
        let mut r = Rig::new();
        r.freeze(true);
        press(&mut r);
        r.freeze(false);
        assert_eq!(r.show(), None);
        r.press(ENTER, 0);
        assert_eq!(r.typed, "\r");
    }
    let mut r = Rig::new();
    r.select("sumi");
    r.freeze(true);
    r.press(6, SUPER);
    r.freeze(false);
    assert_eq!((r.show(), r.sent.len()), (Some(Copied), 0));
}
#[test]
fn what_waited_before_a_log_out_goes_on_up_to_a_paste_that_was_not_taken() {
    for lent in [false, true] {
        let mut r = Rig::new();
        r.paste();
        r.press(4, 0);
        r.press(ENTER, 0);
        r.freeze(true);
        assert!(r.answer(Some("one")));
        r.paste();
        r.press(ENTER, 0);
        r.freeze(false);
        assert_eq!(r.typed, "onea\r");
        r.press(ENTER, 0);
        assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), "onea\r"));
        // The answer to the first one comes only after a second log-out was called off.
        let mut r = Rig::new();
        r.paste();
        r.freeze(true);
        r.paste();
        r.freeze(false);
        r.press(4, 0);
        r.freeze(true);
        r.freeze(false);
        assert_eq!(r.show(), None);
        if lent {
            r.lent = Some(vec![])
        }
        r.now += LOOK_NS;
        r.press(5, 0);
        r.answer(Some("one"));
        assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), "one"));
        if let Some(lent) = &r.lent {
            assert!(lent.iter().flatten().all(|e| !is_press(e)))
        }
    }
}
/// The keys that are down belong to the focus in which they were pressed.
#[test]
fn a_new_focus_has_no_held_key_from_a_log_out() {
    let mut r = Rig::new();
    r.freeze(true);
    r.window(&[(KEY, 5, 1, 0)]);
    r.focus();
    r.paste();
    r.freeze(false);
    r.now += LOOK_NS;
    r.window(&[(KEY, 5, 2, 0)]);
    assert_eq!(r.typed, "b");
}
/// The steps of `cargo xtask editor-check`, by the clock of the host: Super+V, Return and `x` in a few
/// milliseconds, which is before the desktop has refused the paste. So a terminal that leaves out only
/// what came before that would pass without the row of Returns behind them. Then a pause, and the end
/// of the line.
#[test]
fn a_row_of_returns_behind_a_lost_paste_runs_nothing() {
    for refusal in [6, 10, 50, 330] {
        // The clock of the guest runs as fast as that of the host, or half as fast.
        for slow in [1, 2] {
            let mut r = Rig::new();
            r.press(4, 0);
            let start = r.now;
            let mut keys = vec![(0, V, SUPER), (1, ENTER, 0), (2, 0x1b, 0)];
            keys.extend((1..=14).map(|n| (50 * n, ENTER, 0)));
            keys.extend([(700 + 1800, 0x17, 0), (2550, ENTER, 0)]);
            let mut refused = false;
            for (ms, code, mods) in keys {
                let now = start + ms * MS / slow;
                if now > start + refusal * MS && !refused {
                    refused = true;
                    r.now = start + refusal * MS;
                    r.answer(None);
                }
                r.now = now;
                r.press(code, mods);
            }
            assert_eq!(r.typed, "at\r", "{refusal} ms, {slow}");
        }
    }
}
/// The keys that waited are taken in the new focus, and the paste among them is a lost one.
#[test]
fn a_new_focus_does_not_forget_a_paste_from_a_log_out() {
    let mut r = Rig::new();
    r.select("sumi");
    r.press(6, SUPER);
    r.freeze(true);
    r.paste();
    r.freeze(false);
    r.press(5, 0);
    r.press(ENTER, 0);
    r.focus();
    assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), ""));
    assert!(r.requests.news());
    // The next log-out has only its own.
    r.now += LIMIT_NS;
    r.freeze(true);
    r.press(ENTER, 0);
    r.freeze(false);
    assert!(!r.requests.news());
    r.press(ENTER, 0);
    assert_eq!(r.typed, "\r");
}
/// The loop reads the window before it lets go on what waits.
#[test]
fn a_key_that_is_read_before_the_loop_goes_on_is_behind_the_lost_paste() {
    let mut r = Rig::new();
    r.press(4, 0);
    r.freeze(true);
    r.paste();
    r.now += LOOK_NS;
    r.prepared = false;
    r.press(ENTER, 0);
    assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), "a"));
    // The same for a paste, which waits for nothing then.
    let mut r = Rig::new();
    r.freeze(true);
    r.press(6, SUPER);
    r.paste();
    r.prepared = false;
    r.press(5, 0);
    r.focus();
    r.press(ENTER, 0);
    assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), ""));
}
/// The terminal is ready to end before its loop has seen that.
#[test]
fn a_paste_that_is_read_before_the_loop_stops_is_lost_too() {
    let mut r = Rig::new();
    r.prepared = true;
    r.paste();
    r.press(5, 0);
    assert_eq!((r.show(), r.requests.news()), (None, false));
    r.freeze(false);
    r.press(ENTER, 0);
    assert_eq!((r.show(), r.typed.as_str()), (Some(LeftOut), ""));
}
/// A key that is held since the log-out does nothing in the focus where it was pressed.
#[test]
fn a_held_key_from_a_log_out_is_that_of_its_own_focus() {
    let mut r = Rig::new();
    r.press(4, 0);
    r.freeze(true);
    r.focus();
    r.paste();
    r.window(&[(KEY, 5, 1, 0)]);
    r.freeze(false);
    r.now += LOOK_NS;
    r.window(&[(KEY, 5, 2, 0)]);
    assert_eq!(r.typed, "a");
    r.now += LOOK_NS;
    r.focus();
    r.window(&[(KEY, 5, 2, 0)]);
    assert_eq!(r.typed, "ab");
}
/// The same text a second time needs a picture of its own, also without focus.
#[test]
fn a_second_loss_is_told_in_a_picture_of_its_own() {
    let mut r = Rig::new();
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    r.now += LOOK_NS;
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    assert_eq!(r.requests.strip_ends(), r.now + TELL_NS);
}
/// What is said of the paste stays only while keys are held back.
#[test]
fn a_copy_that_is_lost_later_takes_the_place_of_the_paste() {
    for (after, says) in [(LOOK_NS - 2, Pasted), (LOOK_NS, Copied)] {
        let mut r = Rig::new();
        r.paste();
        r.answer(None);
        r.show();
        r.now += after;
        r.press(6, SUPER);
        assert_eq!(r.show(), Some(says), "{after}");
    }
}
/// The second sentence is there only if it is true, and there is time to read it.
#[test]
fn it_tells_of_what_was_typed_only_if_that_was_left_out() {
    // Behind the paste, and before anybody can know that it is lost.
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    r.answer(None);
    assert_eq!(r.show(), Some(LeftOut));
    // It comes later, while the first one is there.
    let mut r = Rig::new();
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    r.now += LOOK_NS - 2;
    r.press(4, 0);
    assert_eq!(r.show(), Some(LeftOut));
    let ends = r.now + TELL_NS;
    assert_eq!(r.requests.strip_ends(), ends);
    r.press(4, 0);
    r.show();
    assert_eq!(r.requests.strip_ends(), ends, "only once");
    // The next lost paste does not make it untrue as long as it is there.
    r.now += MS;
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(LeftOut));
    r.now += TELL_NS;
    assert_eq!(r.show(), None);
    r.paste();
    r.answer(None);
    assert_eq!(r.show(), Some(Pasted));
    // Nothing here is typed text.
    let nothing: [fn(&mut Rig); 5] = [
        |r| r.window(&[(BUTTON, 1, 1, 0)]),
        |r| r.window(&[(KEY, 0xe1, 1, SUPER)]),
        |r| r.window(&[(KEY, V, 2, SUPER)]),
        |r| r.press(6, SUPER),
        Rig::paste,
    ];
    for (i, press) in nothing.into_iter().enumerate() {
        for frozen in [false, true] {
            let mut r = Rig::new();
            if frozen {
                r.freeze(true);
                r.press(4, 0)
            }
            r.paste();
            press(&mut r);
            if frozen {
                r.freeze(false)
            } else {
                r.answer(None);
            }
            assert_eq!(r.show(), Some(Pasted), "{i} {frozen}")
        }
    }
    // A program that has borrowed the screen gets no such press either.
    let mut r = refused(&[]);
    r.lent = Some(Vec::new());
    r.window(&[(BUTTON, 1, 1, 0)]);
    assert_eq!(r.show(), Some(Pasted));
    r.press(ENTER, 0);
    assert_eq!(r.show(), Some(LeftOut));
}
/// client.rs is only built for Sumi, so this reads it. It takes the steps of `Rig`, each of them once
/// and in this order. Without one of them something waits for ever or goes too early, or the strip
/// never comes or never goes.
#[test]
fn the_loop_takes_the_steps_of_the_rig() {
    let text = include_str!("../client.rs");
    let words: Vec<_> = text.split_whitespace().collect();
    let text = words.join(" ");
    let mut from = text.find("pub fn run()").expect("the loop");
    for step in [
        "loop { while let Some(e) = win.poll().map_err(bad)? { let takes = Takes { ready, prepared: \
         app.prepared(), focus, lent: loans.active(), primary: clip.primary, }; match e {",
        "Event::Focus(f) => {",
        "clip.requests.leave(clock_get()); clip.drain(scale, &mut loans, &mut pane, &mut tty)?; \
         focus = f.focused.then_some(f.epoch); clip.unproved(); clip.cancel_drag()?;",
        "Event::Input(WindowInput { epoch, events }) => { let edits = Vec::new(); let b = \
         OrderedInput { epoch, events, edits, }; clip.requests.window(Input::Batch(b), takes) }",
        "Event::Ordered(b) => clip.requests.window(Input::Batch(b), takes),",
        "Event::Gesture(g) => clip.requests.window(Input::Gesture(g), takes),",
        "Event::FrameDone(d) => { clip.requests.strip.ended(true, clock_get());",
        "Event::Discarded(_) => { clip.requests.strip.ended(false, clock_get()); pane.invalidate()",
        "_ => (), } clip.drain(scale, &mut loans, &mut pane, &mut tty)?; }",
        "clip.receive(!loans.active() && ready, &mut pane, &mut tty)?;",
        "clip.drain(scale, &mut loans, &mut pane, &mut tty)?; while let Some(e) = app.poll() {",
        "if clip.requests.freeze(app.prepared()) { clip.drain(scale, &mut loans, &mut pane, &mut \
         tty)?;",
        "clip.cancel_drag()? }",
        "clip.requests.tick(clock_get()); pane.say(clip.requests.says(), \
         clip.requests.strip.changed()); if pane.needs_frame(",
        "pane.paint_strip(&tty.term, lent, frame.pixels())",
        "loans.submitted(id); clip.requests.strip.sent(None)",
        ".min(clip.requests.deadline()) .min(clip.requests.strip_ends())",
        "app.session_message(q)",
    ] {
        assert_eq!(text.matches(step).count(), 1, "{step}");
        let at = text[from..].find(step);
        from += at.unwrap_or_else(|| panic!("too early: {step}")) + step.len()
    }
    assert_eq!(text.matches("clip.requests.window(").count(), 3);
}
/// What the loop gives to `Requests::window` when it is not all as it should be.
#[test]
fn only_input_for_the_terminal_and_its_focus_counts() {
    let takes = Takes {
        ready: true,
        prepared: false,
        focus: Some(1),
        lent: false,
        primary: true,
    };
    let paste = || {
        let press = LocalInput {
            time_ns: 1,
            kind: KEY,
            code: V,
            value: 1,
            mods: SUPER,
            position: None,
        };
        Input::Batch(OrderedInput {
            epoch: 1,
            events: vec![press],
            edits: vec![],
        })
    };
    for (takes, comes) in [
        (takes, true),
        // The desktop does not know the terminal yet.
        (
            Takes {
                ready: false,
                ..takes
            },
            false,
        ),
        (
            Takes {
                focus: Some(2),
                ..takes
            },
            false,
        ),
        (
            Takes {
                focus: None,
                ..takes
            },
            false,
        ),
    ] {
        let mut requests = Requests::default();
        requests.window(paste(), takes);
        assert_eq!(requests.next(2).is_some(), comes);
        // The same for what is not taken: only a paste for the terminal is a lost one.
        for lent in [false, true] {
            let mut requests = Requests::default();
            requests.freeze(true);
            let takes = Takes {
                prepared: true,
                lent,
                ..takes
            };
            requests.window(paste(), takes);
            requests.freeze(false);
            assert!(requests.next(2).is_none());
            assert_eq!(requests.news(), comes && !lent)
        }
    }
}
