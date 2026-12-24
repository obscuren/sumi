//! A terminal in raw mode, and a scripted desktop that answers when a test
//! says so. `Rig` does with the input what the client does.
use super::*;
use crate::{
    Pane, Shortcut,
    drag::{Drag, Tell},
};
use consoled::{
    history::Bounded,
    jobs::{Jobs, Out},
};
use sumi_abi::CHANNEL_QUEUE_MAX;
use sumi_exchange::wire::Message;
use sumi_proto::{screen::mods::SUPER, window::*};
use sumi_term::modes::Modes;
use sumi_window::hold::{LIMIT_NS, MAX_KEYS};

const V: u16 = 0x19;
const ENTER: u16 = 0x28;
const MS: u64 = 1_000_000;

struct Rig {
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
    drag: Drag,
    /// Sent since the desktop last read its channel.
    channel: Vec<Message>,
    /// The messages to a program that has borrowed the screen.
    lent: Option<Vec<Vec<LocalInput>>>,
}
impl Rig {
    fn new() -> Self {
        let (pane, term) = Pane::new(720, 440).unwrap();
        let mut jobs = Jobs::new();
        let job = jobs.open().unwrap();
        jobs.set_front(job).unwrap();
        jobs.set_modes(job, 0, Modes::RAW).unwrap();
        Self {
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
            drag: Drag::default(),
            channel: Vec::new(),
            lent: None,
        }
    }
    fn out(&mut self, out: Vec<Out>) {
        for o in out {
            if let Out::Input { bytes, .. } = o {
                self.typed.push_str(std::str::from_utf8(&bytes).unwrap())
            }
        }
    }
    fn send(&mut self, m: Message) {
        assert!(self.channel.len() < CHANNEL_QUEUE_MAX, "the terminal ends");
        self.channel.push(m);
    }
    fn tell(&mut self, what: impl IntoIterator<Item = Tell>) {
        for t in what {
            match t {
                Tell::Motion if self.channel.len() == CHANNEL_QUEUE_MAX => (),
                Tell::Motion => self.send(Message::DragMotion),
                Tell::Release => self.send(Message::DragRelease),
                Tell::Cancel => self.send(Message::DragCancel),
            }
        }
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
            Input::Batch(b) if self.lent.is_some() => {
                self.lent.as_mut().unwrap().push(b.events);
                self.action = None;
            }
            Input::Batch(b) => {
                let news = self.drag.input(&b.events);
                self.tell(news);
                let (out, action) =
                    self.pane
                        .input(&mut self.term, &mut self.jobs, &b.events, &b.edits);
                self.out(out);
                self.action = action;
            }
            Input::Gesture(g) => {
                let purpose = match self.action.take() {
                    Some(Shortcut::Paste) => Purpose::Paste,
                    Some(Shortcut::Middle) => Purpose::Primary,
                    Some(Shortcut::Copy) => Purpose::Copy,
                    Some(Shortcut::Drag) => {
                        self.drag.start();
                        return self.send(Message::Input(Evidence {
                            purpose: Purpose::Drag,
                            epoch: g.epoch,
                            serial: g.serial,
                        }));
                    }
                    _ => return,
                };
                let text = (purpose == Purpose::Copy)
                    .then(|| self.pane.selected(&self.term))
                    .flatten();
                let r = self.requests.ask(purpose, g, text, self.now);
                self.request(r);
            }
        }
    }
    /// The client's loop, until there is nothing to do.
    fn turn(&mut self) {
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
    }
    /// What windowd sends for these events: a batch, and the proof of its last press.
    fn window(&mut self, events: &[(u16, u16, i32, u16)]) {
        self.at(events, (20, 20));
    }
    fn at(&mut self, events: &[(u16, u16, i32, u16)], at: (i32, i32)) {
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
        let press = events.iter().any(|e| e.value == 1 && e.kind != MOTION);
        self.requests.push(Input::Batch(OrderedInput {
            epoch: self.focus,
            events,
            edits,
        }));
        if press {
            self.serial += 1;
            self.requests.push(Input::Gesture(Gesture {
                epoch: self.focus,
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
        let wanted = self.requests.answered();
        let mut taken = false;
        if let Some(text) = text
            && wanted == Some(self.focus)
            && let Some(out) = self.pane.paste(&mut self.term, &mut self.jobs, text)
        {
            self.out(out);
            taken = true;
        }
        let r = self.requests.again(self.now);
        self.request(r);
        self.turn();
        taken
    }
    fn focus(&mut self) {
        self.requests.leave();
        self.turn();
        self.action = None;
        self.focus += 1;
    }
    /// Writes a word and selects it.
    fn select(&mut self, word: &str) {
        self.term.feed(word.as_bytes());
        self.pane.start(&self.term, (10, 10));
        self.pane.extend(&self.term, (35, 10), true);
        assert_eq!(self.pane.selected(&self.term).as_deref(), Some(word));
    }
    /// In the selection.
    fn button(&mut self, value: i32) {
        self.at(&[(BUTTON, 1, value, 0)], (18, 10));
    }
    fn purposes(&self) -> Vec<Purpose> {
        self.sent.iter().map(|q| q.purpose).collect()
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
#[test]
fn a_refusal_lets_the_keys_go_on_at_once() {
    let mut r = Rig::new();
    r.paste();
    r.window(&[(KEY, 4, 1, 0), (KEY, 4, 2, 0), (KEY, 4, 2, 0)]);
    r.window(&[(KEY, 4, 0, 0)]);
    r.press(ENTER, 0);
    assert!(!r.answer(None));
    assert_eq!(r.typed, "aaa\r");
    // A text the terminal does not take is no reason to keep the keys either.
    r.paste();
    r.press(5, 0);
    assert!(!r.answer(Some("a\u{1b}")));
    assert_eq!(r.typed, "aaa\rb");
}
#[test]
fn a_late_text_is_refused_and_the_keys_have_gone_on() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    assert_eq!(r.requests.deadline(), r.now + LIMIT_NS);
    r.now += LIMIT_NS - 1;
    r.turn();
    assert_eq!(r.typed, "");
    r.now += 1;
    r.turn();
    assert_eq!(r.typed, "a");
    assert_eq!(r.requests.deadline(), u64::MAX, "no wait without an end");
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
    assert_eq!(r.typed, "aaa");
    assert_eq!(r.sent.len(), 1);
    assert!(r.now - start <= 2 * LIMIT_NS);
}
#[test]
fn past_sixty_four_keys_all_go_on_without_the_text() {
    let mut r = Rig::new();
    r.paste();
    for _ in 0..MAX_KEYS {
        r.press(4, 0);
    }
    assert_eq!(r.typed, "");
    r.press(5, 0);
    assert_eq!(r.typed, "a".repeat(MAX_KEYS) + "b");
    assert!(!r.answer(Some("late")));
    r.press(6, 0);
    assert_eq!(r.typed, "a".repeat(MAX_KEYS) + "bc");
}
#[test]
fn another_focus_gets_no_text_and_loses_no_key() {
    let mut r = Rig::new();
    r.paste();
    r.press(4, 0);
    r.paste();
    r.press(5, 0);
    r.focus();
    assert_eq!(r.typed, "ab");
    assert_eq!((r.sent.len(), r.requests.deadline()), (1, u64::MAX));
    // The answer is for the focus before.
    r.press(6, 0);
    assert!(!r.answer(Some("old")));
    assert_eq!(r.typed, "abc");
    // Also if the person pastes in the new focus before it comes.
    r.paste();
    r.focus();
    r.paste();
    assert!(!r.answer(Some("old")));
    assert!(r.answer(Some("new")));
    assert_eq!(r.typed, "abcnew");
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
        assert!(r.typed.starts_with('a'));
        let typed = r.typed.clone();
        assert!(!r.answer(Some("old")));
        assert_eq!((r.sent.len(), r.requests.deadline()), (1, u64::MAX));
        assert_eq!(r.typed, typed);
    }
}
#[test]
fn a_program_goes_on_writing_and_interrupts_keep_their_place() {
    let mut r = Rig::new();
    r.paste();
    r.press(ENTER, 0);
    r.press(6, sumi_proto::screen::mods::CTRL);
    r.term.feed(b"still running");
    assert!(r.pane.needs_frame(&mut r.term));
    assert_eq!(r.term.cell(0, 0).c, 's');
    assert_eq!(r.typed, "");
    // Ctrl+C before the text would leave text and Return for the next prompt.
    assert!(r.answer(Some("sumi")));
    assert_eq!(r.typed, "sumi\r\u{3}");
}
#[test]
fn a_proof_that_is_too_old_is_not_sent() {
    let mut r = Rig::new();
    for _ in 0..3 {
        r.paste();
        r.now += 10 * MS;
    }
    r.press(4, 0);
    // The first answer comes just in time, and the second one after the two
    // seconds in which the desktop would still believe the third press.
    r.now += LIMIT_NS - 40 * MS;
    assert!(r.answer(Some("one")));
    r.now += 500 * MS;
    assert!(r.answer(Some("two")));
    assert_eq!((r.sent.len(), r.typed.as_str()), (2, "onetwoa"));
    assert_eq!(r.requests.deadline(), u64::MAX);
}
#[test]
fn a_paste_right_after_a_copy_waits_for_the_copy() {
    let mut r = Rig::new();
    r.press(6, SUPER);
    r.paste();
    r.press(4, 0);
    // Two under way would leave open whose refusal comes.
    assert_eq!(r.purposes(), [Purpose::Copy]);
    r.answer(None);
    assert_eq!(r.purposes(), [Purpose::Copy, Purpose::Paste]);
    assert!(r.answer(Some("sumi")));
    assert_eq!(r.typed, "sumia");
}
#[test]
fn a_drag_that_waited_does_not_fill_the_channel() {
    let evidence = |purpose, serial| {
        Message::Input(Evidence {
            purpose,
            epoch: 1,
            serial,
        })
    };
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
        assert_eq!(r.channel, [evidence(Purpose::Copy, 1)]);
        r.answer(None);
        assert_eq!(
            r.channel[1..3],
            [evidence(Purpose::Drag, 2), Message::DragMotion]
        );
        assert_eq!(
            r.channel[3..],
            [Message::DragRelease][..usize::from(released)]
        );
        assert_eq!(r.drag.held(), !released);
    }
}
#[test]
fn motion_that_need_not_wait_is_told_at_once_and_left_out_if_there_is_no_room() {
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
    // A desktop that does not read for a while does not end the terminal.
    for _ in 0..2 * CHANNEL_QUEUE_MAX {
        r.at(&[(MOTION, 0, 0, 0)], (20, 10));
    }
    assert!(r.drag.held());
    r.channel.clear();
    r.button(0);
    assert_eq!(r.channel, [Message::DragRelease]);
    // A key ends the next one, and motion from before it is of no use.
    r.button(1);
    r.window(&[(MOTION, 0, 0, 0), (KEY, 4, 1, 0)]);
    assert_eq!(r.channel.last(), Some(&Message::DragCancel));
    assert!(!r.drag.held());
}
#[test]
fn a_copy_that_waits_has_the_text_that_was_chosen() {
    let mut r = Rig::new();
    r.select("sumi");
    r.paste();
    r.now += LIMIT_NS;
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
    r.paste();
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
    // And the release of the paste's own key.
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
