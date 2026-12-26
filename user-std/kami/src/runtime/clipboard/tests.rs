//! A window with two fields, and a scripted desktop that answers when a test says so. `Rig` does
//! what the run loop and `windowd` do.
use super::{super::pointer_input::*, *};
use crate::keys::{DOWN, END, ESCAPE, HOME, LEFT, MENU, RETURN, SPACE, TAB};
use std::{cell::RefCell, collections::VecDeque};
use sumi::lifecycle::{Launch, Token, Vote};
use sumi_exchange::wire;
use sumi_proto::{
    app::termination::{Attempt, Message, Reason, Step},
    screen::mods,
    window::{CANCEL_TEXT, COMMIT_TEXT, Configure, KEY, LocalInput, NORMAL, PREEDIT},
};

mod cuts;
mod lost;
mod strip;
mod typing;
mod views;

const MS: u64 = 1_000_000;
// Written out: a person notices if these change.
const LIMIT_NS: u64 = 2_000 * MS;
const MAX_KEYS: usize = 64;
const HIGH: u32 = 400;
type Log = Rc<RefCell<Vec<String>>>;

enum Say {
    Yes,
    No,
    /// The connection has ended.
    Gone,
    /// It asks for a description, with this serial.
    Describe(u64),
    /// It answers a [`Reader`].
    Read(wire::Message),
    Else(Event),
}
/// Refuses what `sumi::clipboard` refuses.
#[derive(Default)]
struct Desk {
    /// What is on the clipboard.
    board: String,
    /// The key, what a copy or cut offers, and the focus, as long as somebody wants the answer.
    pending: Option<(u16, String, Option<u64>)>,
    last: u64,
    /// What it was asked: the key and the number of the proof.
    asked: Vec<(u16, u64)>,
    drag: bool,
    /// It takes no drag, or no more of one.
    no_drag: bool,
    told: Vec<&'static str>,
    /// What was dropped on the window, and what became of it.
    dropped: Option<(String, bool, bool)>,
    /// Its channel is full.
    full: bool,
    say: Option<Say>,
}
impl Desktop for Desk {
    fn request(&mut self, key: u16, g: &Gesture, of: &Responder) -> bool {
        assert!(matches!(key, COPY | CUT | PASTE));
        assert!(self.pending.is_none(), "one at a time");
        assert!(g.serial > self.last, "each with a press of its own");
        if self.full {
            return false;
        }
        self.last = g.serial;
        self.asked.push((key, g.serial));
        self.pending = Some((key, of.selection.clone(), Some(g.epoch)));
        true
    }
    fn begin_drag(&mut self, _: &Gesture, _: &DragText) -> bool {
        if self.pending.is_some() || self.drag || self.no_drag {
            return false;
        }
        self.drag = true;
        self.told.push("drag");
        true
    }
    fn drag_motion(&mut self) -> bool {
        assert!(self.drag);
        self.told.push("motion");
        !self.no_drag
    }
    fn drag_release(&mut self) -> bool {
        assert!(self.drag);
        self.told.push("release");
        !self.no_drag
    }
    fn invalidate(&mut self) {
        if let Some((.., wanted)) = &mut self.pending {
            *wanted = None
        }
        if std::mem::take(&mut self.drag) {
            self.told.push("cancel")
        }
    }
    fn message(&mut self) -> sumi::clipboard::Result<wire::Message> {
        match &self.say {
            Some(Say::Gone) => Err(sumi::clipboard::Error::Unavailable),
            Some(Say::Describe(serial)) => Ok(wire::Message::Describe(*serial, 4, 0)),
            Some(Say::Read(answer)) => Ok(answer.clone()),
            // What it says of the clipboard is in `say`.
            _ => Ok(wire::Message::Cancelled),
        }
    }
    fn receive(
        &mut self,
        message: wire::Message,
        focus: Option<u64>,
        insert: impl FnOnce(Content<'_>) -> bool,
        drop_text: impl FnOnce(&str, bool) -> bool,
    ) -> sumi::clipboard::Result<Event> {
        assert_eq!(message, wire::Message::Cancelled);
        let yes = match self.say.take().expect("nothing was said") {
            Say::Yes => true,
            Say::No => false,
            Say::Gone | Say::Describe(_) | Say::Read(_) => panic!("not about the clipboard"),
            Say::Else(event) => {
                if let (Event::Dropped(_), Some((text, moving, taken))) =
                    (&event, &mut self.dropped)
                {
                    *taken = drop_text(text, *moving)
                }
                if matches!(event, Event::DragEnded | Event::Moved) {
                    self.drag = false
                }
                return Ok(event);
            }
        };
        let (key, text, wanted) = self.pending.take().expect("nothing was asked");
        let wanted = wanted.is_some() && wanted == focus;
        if yes && key != PASTE {
            self.board = text
        }
        Ok(match key {
            COPY if yes => Event::Copied,
            CUT if yes && wanted => Event::Cut,
            PASTE if yes && wanted && insert(Content::Text(&self.board)) => Event::Inserted,
            _ => Event::Cancelled,
        })
    }
}
/// What `windowd` keeps for a window.
#[derive(Default)]
struct Screen {
    /// The text mode. A key brings its text only if this is on when the key comes.
    typing: bool,
    accent: bool,
    /// How often the text mode was asked for.
    asked: u32,
    pictures: u32,
    /// It takes its time to show a picture, and until then it takes no other one.
    slow: bool,
    sent: bool,
}
impl draw::Screen for Screen {
    fn input_supported(&self) -> bool {
        true
    }
    fn set_text_input(&mut self) -> Result<bool> {
        self.asked += 1;
        self.typing = true;
        Ok(true)
    }
    fn set_title(&mut self, _: &str) -> Result<bool> {
        Ok(true)
    }
    fn prepare_single(&mut self, _: u64) -> Result<bool> {
        Ok(!self.sent)
    }
    fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
        paint(&mut vec![0; 300 * HIGH as usize])?;
        self.pictures += 1;
        self.sent = true;
        Ok(true)
    }
    fn sheet(&mut self, _: u32, _: u32) -> Result<bool> {
        unreachable!()
    }
    fn sheet_waits(&mut self) -> bool {
        unreachable!()
    }
    fn memory(&self) -> draw::Memory {
        unreachable!()
    }
    fn give_back(&mut self) {
        unreachable!()
    }
    fn sheet_key(&mut self) -> Result<bool> {
        unreachable!()
    }
}
impl Screen {
    /// As `Keyboard::edits` in `windowd`, for letters and Space.
    fn edit(&mut self, e: &LocalInput) -> Option<(u8, String)> {
        if !self.typing {
            return None;
        }
        if e.ends_composition() {
            self.accent = false;
            return None;
        }
        if e.kind != KEY || !matches!(e.value, 1 | 2) {
            return None;
        }
        if (e.code, e.mods, e.value) == (ACCENT, mods::ALT, 1) {
            self.accent = true;
            return Some((PREEDIT, "´".into()));
        }
        if matches!(e.code, ESCAPE | 0x2a) && std::mem::take(&mut self.accent) {
            return Some((CANCEL_TEXT, String::new()));
        }
        let letter = match e.code {
            _ if e.mods & !mods::SHIFT != 0 => return None,
            4..30 => char::from(b'a' + e.code as u8 - 4),
            SPACE => ' ',
            0x35 => '`',
            _ => return None,
        };
        let letter = if e.mods == 0 {
            letter
        } else {
            letter.to_ascii_uppercase()
        };
        let text = match (std::mem::take(&mut self.accent), letter) {
            (false, _) => letter.into(),
            (_, 'a') => "á".into(),
            (_, 'e') => "é".into(),
            (_, ' ') => "´".into(),
            _ => format!("´{letter}"),
        };
        Some((COMMIT_TEXT, text))
    }
}
const ACCENT: u16 = 0x34;

struct Rig {
    scene: Scene,
    clip: Clipboard<Desk>,
    screen: Screen,
    mode: bool,
    redraw: bool,
    texts: [State<String>; 2],
    /// What the app was told to send, and that the window is to be closed.
    log: Log,
    /// The app shows a dialog with the second field.
    dialog: State<bool>,
    /// A job of the app has done something.
    job: State<u32>,
    app: Dispatcher<()>,
    /// The app has not said yet whether its window may go.
    asks: Option<Token>,
    epoch: u64,
    serial: u64,
    now: u64,
    /// It stays open when somebody closes it.
    stays: bool,
    /// This window has no `Clipboard`: the test does at once what a desktop would do.
    plain: Option<Plain>,
    /// The app is slow, and draws nothing.
    late: bool,
}
impl Rig {
    fn new() -> Self {
        Self::with(|_| None)
    }
    /// `below` can add something to the window.
    fn with(below: impl Fn(&State<u32>) -> Option<View> + 'static) -> Self {
        let texts = [(); 2].map(|_| State::new(String::new()));
        let (log, dialog, job) = (Log::default(), State::new(false), State::new(0));
        let states = (texts.clone(), log.clone(), dialog.clone(), job.clone());
        let scene = Scene::new(move |_| {
            let ([a, b], log, dialog, job) = &states;
            let send = || {
                let (a, log) = (a.clone(), log.clone());
                move || log.borrow_mut().push(format!("send {}", a.get()))
            };
            let on_return = send();
            let first = TextEditor::new(a.binding())
                .key(1)
                .autofocus(true)
                .context_menu(Menu::standard_editing)
                .on_key(move |code, _, repeat| {
                    let sends = code == RETURN && !repeat;
                    if sends {
                        on_return()
                    }
                    sends
                });
            let second = || TextEditor::new(b.binding()).key(2);
            let mut all = vec![
                Text::new(format!("{} jobs", job.get())),
                first,
                Button::new("Send", send()).key(3),
            ];
            all.extend(below(job));
            all.push(if dialog.get() {
                let log = log.clone();
                let delete = Button::new("Delete", move || log.borrow_mut().push("delete".into()));
                Dialog::new((second().autofocus(true), delete.key(4))).key(9)
            } else {
                second()
            });
            let (saved, exists) = (log.clone(), |_| true);
            Column::new(all).on_command(Command::Save, exists, move |_| {
                saved.borrow_mut().push("save".into())
            })
        });
        let app = Dispatcher::new(Launch {
            reason: sumi::Intent::Launch,
            instance: Some(INSTANCE),
            window: 4,
            generation: 1,
        });
        let mut rig = Self {
            scene,
            clip: Clipboard::new(Some(Desk {
                board: "sumi".into(),
                ..Desk::default()
            })),
            screen: Screen::default(),
            mode: false,
            redraw: true,
            texts,
            log,
            dialog,
            job,
            app,
            asks: None,
            epoch: 0,
            serial: 0,
            now: 10 * MS,
            stays: false,
            plain: None,
            late: false,
        };
        rig.app_events();
        rig.app.opened();
        rig.focus(true);
        rig.turns();
        rig
    }
    fn desk(&mut self) -> &mut Desk {
        self.clip.desktop.as_mut().unwrap()
    }
    fn asked(&mut self) -> Vec<u16> {
        self.desk().asked.iter().map(|(key, _)| *key).collect()
    }
    fn text(&self) -> String {
        self.texts[0].get()
    }
    fn app_events(&mut self) {
        use sumi::lifecycle::Event;
        while let Some(event) = self.app.poll() {
            match event {
                Event::ShouldClose(token) => {
                    if self.stays {
                        let texts = self.texts.each_ref().map(State::get);
                        self.log.borrow_mut().push(format!("close {texts:?}"));
                        self.app.decide(token, Vote::Cancel);
                        continue;
                    }
                    self.log.borrow_mut().push("close".into());
                    self.asks = Some(token)
                }
                Event::ShouldTerminate(token) => self.asks = Some(token),
                Event::TerminationCancelled(_) => self.asks = None,
                _ => (),
            }
        }
    }
    /// The app says whether its window may go, or the session may end.
    fn answer(&mut self, vote: Vote) {
        let token = self.asks.take().expect("the app was not asked");
        assert!(self.app.decide(token, vote));
        self.asks = (vote == Vote::Defer).then_some(token);
        self.app_events()
    }
    fn draw(&mut self) {
        self.scene.tick(self.now);
        if self.late {
            return;
        }
        let size = Configure {
            serial: 1,
            width: 300,
            height: HIGH,
            scale: 1,
            state: NORMAL,
        };
        let (redraw, mode) = (&mut self.redraw, &mut self.mode);
        draw::draw(&mut self.screen, &mut self.scene, &size, true, redraw, mode).unwrap();
        if self.screen.sent && !self.screen.slow {
            self.shown(true)
        }
    }
    /// The picture that was sent is on screen, or the desktop has dropped it.
    fn shown(&mut self, yes: bool) {
        assert!(std::mem::take(&mut self.screen.sent));
        self.scene.picture_ended(yes, self.now);
        self.redraw |= !yes
    }
    /// The run loop, until there is nothing to do.
    fn turns(&mut self) {
        loop {
            self.app_events();
            self.draw();
            let Some(turn) = self.clip.next(&mut self.scene, self.now) else {
                break;
            };
            let prepared = self.app.prepared();
            let left = self.clip.turn(turn, &mut self.scene, prepared, self.now);
            match left.unwrap() {
                Left::Close => self.app.close(),
                Left::Key(key, _) => self.log.borrow_mut().push(format!("key {key}")),
                Left::Nothing | Left::Dragged | Left::Blind => (),
            }
        }
    }
    /// A batch as `windowd` sends it. The proof of its last press follows.
    fn input(&mut self, events: Vec<LocalInput>) {
        let press = events
            .iter()
            .any(|e| e.value == 1 && matches!(e.kind, KEY | BUTTON));
        let batch = self.arriving(events);
        if self.plain.is_some() {
            return self.plain(batch, press);
        }
        self.clip.batch(batch, &self.scene);
        self.turns();
        if press {
            let proof = self.proof();
            self.clip.push(Turn::Proof(proof));
            self.turns();
        }
    }
    fn arriving(&mut self, mut events: Vec<LocalInput>) -> OrderedInput {
        events.iter_mut().for_each(|e| e.time_ns = self.now);
        let edits = events.iter().enumerate().filter_map(|(i, e)| {
            let (kind, text) = self.screen.edit(e)?;
            Some(sumi_proto::window::Edit {
                index: i as u8,
                kind,
                text,
            })
        });
        OrderedInput {
            epoch: self.epoch,
            edits: edits.collect(),
            events,
        }
    }
    fn proof(&mut self) -> Gesture {
        self.serial += 1;
        Gesture {
            epoch: self.epoch,
            serial: self.serial,
            expires: self.now + LIMIT_NS,
        }
    }
    fn key(&mut self, code: u16, mods: u16) {
        for value in [1, 0] {
            self.input(vec![held(code, mods, value)])
        }
    }
    fn letters(&mut self, text: &str) {
        for letter in text.bytes() {
            let code = u16::from(letter.to_ascii_lowercase());
            match letter {
                b' ' => self.key(SPACE, 0),
                b'A'..=b'Z' => self.key(code - 93, mods::SHIFT),
                _ => self.key(code - 93, 0),
            }
        }
    }
    fn desktop(&mut self, key: u16) {
        self.key(key, mods::SUPER)
    }
    fn click(&mut self, at: (i32, i32)) {
        for down in [1, 0] {
            self.input(vec![event(BUTTON, 1, down, at)])
        }
    }
    fn close(&mut self) {
        if self.plain.is_some() {
            self.app.close()
        } else {
            self.clip.push(Turn::Close)
        }
        self.turns()
    }
    fn at(&self, key: Id) -> (i32, i32) {
        let r = self.scene.tree.bounds(self.scene.id(key).unwrap()).unwrap();
        (r.x + 5, r.y + 5)
    }
    fn say(&mut self, say: Say) {
        self.hears(say);
        self.turns()
    }
    fn hears(&mut self, say: Say) {
        self.desk().say = Some(say);
        let prepared = self.app.prepared();
        assert_eq!(self.clip.receive(&mut self.scene, prepared, self.now), None)
    }
    fn leave(&mut self) {
        let (scene, app) = (&mut self.scene, &mut self.app);
        self.clip.leave(scene, app, self.now).unwrap();
        assert!(!self.clip.holds());
        self.app_events()
    }
    /// Another window gets the focus, and this one gets it back or not.
    fn focus(&mut self, back: bool) {
        for focused in [false, back] {
            self.leave();
            self.epoch += 1;
            let epoch = focused.then_some(self.epoch);
            self.clip.focus(epoch, &mut self.scene, self.now);
            self.scene.window_focus();
            self.redraw = true;
            self.screen.accent = false;
        }
        self.turns()
    }
    /// The window is hidden for a moment. It keeps the focus.
    fn hide(&mut self) {
        self.leave();
        self.scene.cancel();
        self.turns()
    }
    fn session(&mut self, number: u64, step: Step) {
        let message = Message {
            instance: INSTANCE,
            attempt: Attempt { session: 1, number },
            step,
        };
        let (scene, app) = (&mut self.scene, &mut self.app);
        assert!(self.clip.session(message, scene, app, self.now).unwrap());
        self.turns()
    }
    fn vote(&mut self) -> Option<Step> {
        self.app.take_vote().map(|m| m.step)
    }
    fn nothing_waits(&self) -> bool {
        self.clip.deadline() == u64::MAX && !self.clip.holds()
    }
}
const INSTANCE: sumi::Instance = sumi::Instance {
    session: 1,
    serial: 3,
};
fn held(code: u16, mods: u16, value: i32) -> LocalInput {
    LocalInput {
        mods,
        position: None,
        ..event(KEY, code, value, (0, 0))
    }
}

#[test]
fn what_is_typed_after_a_paste_comes_after_a_slow_text() {
    let mut r = Rig::new();
    r.letters("a");
    r.desktop(PASTE);
    r.now += 330 * MS;
    r.key(RETURN, 0);
    r.letters("b");
    let send = r.at(3);
    r.click(send);
    assert_eq!((r.text(), r.log.borrow().len()), ("a".into(), 0));
    r.now += 1600 * MS;
    r.say(Say::Yes);
    assert_eq!(r.text(), "asumib");
    assert_eq!(*r.log.borrow(), ["send asumi", "send asumib"]);
    assert!(r.nothing_waits());
    // The click has the focus on the button now. A key that need not wait goes at once.
    r.key(RETURN, 0);
    assert_eq!(r.log.borrow().len(), 3);
}
/// The desktop adds the text to a key when it comes. But the focus is where the keys before it lead.
#[test]
fn a_key_that_waited_is_for_what_has_the_focus_at_its_turn() {
    // With an answer, and without one until the wait has to end.
    for answers in [true, false] {
        let end = |r: &mut Rig| {
            if answers {
                return r.say(Say::Yes);
            }
            r.now += LIMIT_NS;
            r.turns()
        };
        // From a field to a button. Return and Space press it, and letters do nothing.
        for press in [SPACE, RETURN] {
            let mut r = Rig::new();
            r.desktop(PASTE);
            r.key(TAB, 0);
            r.letters("x");
            r.input(vec![held(press, 0, 1)]);
            r.input(vec![held(press, 0, 2)]);
            r.input(vec![held(press, 0, 0)]);
            end(&mut r);
            // Without the text the button would send the form without it.
            let (sent, text) = if answers { (1, "sumi") } else { (0, "") };
            assert_eq!(*r.log.borrow(), vec!["send sumi"; sent]);
            assert_eq!(r.text(), text);
        }
        // From a drawing to a field, with capitals, an accent and a key that is held down.
        for by_click in [true, false] {
            let codes = Rc::new(RefCell::new(vec![]));
            let out = codes.clone();
            let mut r = Rig::with(move |_| {
                let out = out.clone();
                let page = Drawing::new("Page", |_, _| {})
                    .on_clipboard(|| Some((1, "page".into())), |_| {})
                    .on_key(move |code, mods, repeat| {
                        let shown = code != TAB && mods & mods::SUPER == 0;
                        if shown {
                            out.borrow_mut().push((code, mods, repeat))
                        }
                        shown
                    });
                Some(page.key(5))
            });
            r.scene.focus(r.scene.id(5).unwrap()).unwrap();
            r.turns();
            let field = r.at(2);
            r.desktop(COPY);
            r.letters("ab C");
            r.key(ACCENT, mods::ALT);
            r.letters("e");
            r.key(ESCAPE, 0);
            if by_click {
                r.click(field)
            } else {
                r.key(TAB, 0)
            }
            r.letters("ab C");
            r.key(ACCENT, mods::ALT);
            r.input(vec![held(8, 0, 1)]);
            r.input(vec![held(8, 0, 2)]);
            r.input(vec![held(8, 0, 0)]);
            r.key(ACCENT, mods::ALT);
            end(&mut r);
            // The second letter of the accent comes after the wait.
            r.letters("ad");
            assert_eq!(r.texts[1].get(), "ab Céeád");
            let plain = |code| (code, 0, false);
            let shift = (6, mods::SHIFT, false);
            let accent = (ACCENT, mods::ALT, false);
            let all = [
                plain(4),
                plain(5),
                plain(SPACE),
                shift,
                accent,
                plain(8),
                plain(ESCAPE),
            ];
            assert_eq!(*codes.borrow(), all, "all that it would get without a wait");
        }
    }
}
#[test]
fn a_cut_is_done_before_what_is_typed_after_it() {
    for (after, expected) in [(None, "a"), (Some(END), " twoa")] {
        let mut r = Rig::new();
        r.texts[0].set(if after.is_some() { "one two" } else { "one" }.into());
        r.turns();
        r.key(HOME, 0);
        for _ in 0..3 {
            r.key(0x4f, mods::SHIFT)
        }
        r.desktop(CUT);
        if let Some(code) = after {
            r.key(code, 0)
        }
        r.letters("a");
        assert!(r.text().starts_with("one"), "it stays until the answer");
        r.say(Say::Yes);
        assert_eq!(
            (r.text(), r.desk().board.clone()),
            (expected.into(), "one".into())
        );
    }
}
#[test]
fn quick_requests_all_arrive_in_order() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.desktop(PASTE);
    r.letters("a");
    r.key(4, mods::CTRL);
    r.desktop(COPY);
    r.key(END, 0);
    r.desktop(PASTE);
    r.letters("b");
    for asked in 1..=4 {
        assert_eq!(r.asked().len(), asked, "one at a time");
        r.say(Say::Yes);
    }
    assert_eq!(r.text(), "sumisumiasumisumiab");
    // Each with the proof of its own press.
    let asked = [(PASTE, 1), (PASTE, 2), (COPY, 5), (PASTE, 7)];
    assert_eq!(r.desk().asked, asked);
    assert!(r.nothing_waits());
}
#[test]
fn whatever_the_answer_is_no_letter_is_lost() {
    for say in [Say::No, Say::Yes, Say::Gone] {
        let gone = matches!(say, Say::Gone);
        let mut r = Rig::new();
        let yes = matches!(say, Say::Yes);
        r.desktop(PASTE);
        // Held down, and let go after the answer.
        for value in [1, 2, 2] {
            r.input(vec![held(4, 0, value)])
        }
        r.letters("b");
        assert_eq!(r.text(), "");
        r.say(say);
        assert_eq!(r.text(), if yes { "sumiaaab" } else { "aaab" });
        assert!(r.nothing_waits());
        if gone {
            // The app goes on without a clipboard.
            assert!(r.clip.desktop.is_none());
            r.desktop(PASTE);
            r.letters("c");
            assert_eq!(r.text(), "aaabc");
        }
    }
    // It could not even be asked.
    let mut r = Rig::new();
    r.desk().full = true;
    r.desktop(PASTE);
    r.letters("a");
    assert_eq!(r.text(), "a");
}
#[test]
fn past_two_seconds_the_keys_go_on_without_the_text() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.letters("a");
    assert_eq!(r.clip.deadline(), r.now + LIMIT_NS);
    r.now += LIMIT_NS - 1;
    r.turns();
    assert_eq!(r.text(), "");
    r.now += 1;
    r.turns();
    assert_eq!(r.text(), "a");
    assert!(r.nothing_waits(), "no wait without an end");
    // The next paste does not take the late text for its own.
    r.desktop(PASTE);
    r.letters("b");
    assert_eq!(r.asked(), [PASTE]);
    r.desk().board = "late".into();
    r.say(Say::Yes);
    assert_eq!((r.asked().len(), r.text()), (2, "a".into()));
    r.desk().board = "new".into();
    r.say(Say::Yes);
    assert_eq!(r.text(), "anewb");
}
/// A proof is good for two seconds from its press, also if the request had to wait for its turn.
#[test]
fn a_request_waits_no_longer_than_its_proof_is_good() {
    let mut r = Rig::new();
    let start = r.now;
    r.desktop(PASTE);
    r.focus(true);
    r.now += 1500 * MS;
    // This one cannot be sent before the old answer is there. Its keys wait for it.
    r.desktop(PASTE);
    r.letters("a");
    assert_eq!(r.clip.deadline(), start + 3500 * MS);
    // And this one is sent late.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.now += 300 * MS;
    r.desktop(PASTE);
    r.letters("a");
    r.now += 1200 * MS;
    r.say(Say::Yes);
    assert_eq!(r.asked().len(), 2);
    assert_eq!(r.clip.deadline(), start + 2300 * MS);
    r.now = start + 2300 * MS;
    r.turns();
    assert_eq!(r.text(), "sumia");
}
/// Motion and releases have no bound of their own, so there is one for everything.
#[test]
fn past_a_thousand_events_of_any_kind_the_wait_ends() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.letters("a");
    // The release of Super+V, and a press, a proof and a release for the letter.
    for _ in 0..1024 - 4 {
        r.input(vec![event(MOTION, 0, 0, (5, 5))]);
    }
    assert_eq!(r.text(), "");
    r.input(vec![event(MOTION, 0, 0, (5, 5))]);
    assert_eq!(r.text(), "a");
}
/// Nothing is out of order then, so there is no reason to refuse it.
#[test]
fn a_late_text_still_comes_if_nobody_has_typed() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.now += 3 * LIMIT_NS;
    r.turns();
    r.input(vec![event(MOTION, 0, 0, (5, 5))]);
    r.say(Say::Yes);
    assert_eq!(r.text(), "sumi");
}
#[test]
fn past_sixty_four_keys_all_go_on_without_the_text() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.letters(&"a".repeat(MAX_KEYS));
    assert_eq!(r.text(), "");
    r.letters("b");
    let all = "a".repeat(MAX_KEYS) + "b";
    assert_eq!(r.text(), all);
    r.say(Say::Yes);
    r.letters("c");
    assert_eq!(r.text(), all + "c");
}
#[test]
fn a_desktop_that_never_answers_holds_no_key_for_good() {
    let mut r = Rig::new();
    let start = r.now;
    for _ in 0..3 {
        r.desktop(PASTE);
        r.letters("a");
        r.now += 300 * MS;
    }
    r.close();
    while !r.nothing_waits() {
        assert!(r.clip.deadline() > r.now, "a turn that does nothing");
        r.now = r.clip.deadline();
        r.turns();
    }
    assert_eq!((r.text(), r.asked()), ("aaa".into(), vec![PASTE]));
    assert_eq!(*r.log.borrow(), ["close"]);
    assert!(r.now - start <= 2 * LIMIT_NS);
}
#[test]
fn another_focus_gets_no_text_and_loses_no_key() {
    for back in [true, false] {
        let mut r = Rig::new();
        r.desktop(PASTE);
        r.letters("a");
        r.desktop(PASTE);
        r.letters("b");
        // To another window of this app, for example.
        r.focus(back);
        assert_eq!((r.text(), r.asked()), ("ab".into(), vec![PASTE]));
        assert!(r.nothing_waits());
        // The answer is for the focus before, also if the person asks again before it comes.
        if back {
            r.desktop(PASTE)
        }
        r.say(Say::Yes);
        assert_eq!(r.text(), "ab");
        if !back {
            r.focus(true);
            r.desktop(PASTE);
        }
        r.say(Say::Yes);
        assert_eq!(r.text(), "absumi");
    }
    // Also if nothing was typed after it.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.focus(true);
    r.say(Say::Yes);
    assert_eq!(r.text(), "");
}
/// The window keeps its focus then, so only this says that the text is not wanted any more.
#[test]
fn a_window_that_was_hidden_gets_no_late_text() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.hide();
    r.say(Say::Yes);
    assert_eq!(r.text(), "");
    r.desktop(PASTE);
    r.say(Say::Yes);
    assert_eq!(r.text(), "sumi");
}
#[test]
fn a_request_that_was_given_up_is_never_sent_later() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.focus(true);
    // This one waits for the old answer, and then nobody waits for it.
    r.desktop(PASTE);
    r.letters(&"a".repeat(MAX_KEYS + 1));
    assert_eq!(r.text().len(), MAX_KEYS + 1);
    r.say(Say::Yes);
    assert!(r.nothing_waits());
    assert_eq!((r.text().len(), r.asked()), (MAX_KEYS + 1, vec![PASTE]));
}
/// The app asks whether to save what was typed, so that has to be there.
#[test]
fn a_window_is_closed_after_the_text_that_was_pasted_before() {
    let mut r = Rig::new();
    r.close();
    assert_eq!(r.log.take(), ["close"], "at once if nothing waits");
    r.answer(Vote::Cancel);
    r.desktop(PASTE);
    r.key(RETURN, 0);
    r.close();
    // The app did not close it, and this was typed after the question.
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), Vec::<String>::new());
    r.say(Say::Yes);
    assert_eq!(r.log.take(), ["send sumi", "close", "send sumi"]);
    r.answer(Vote::Cancel);
    r.desktop(PASTE);
    r.close();
    r.letters("a");
    r.focus(false);
    assert_eq!(r.log.take(), ["close"]);
}
/// The app may keep the window open, and then its text is the one that it was asked about.
#[test]
fn a_text_that_is_later_than_the_wish_to_close_is_for_nobody() {
    let mut r = Rig::new();
    r.stays = true;
    r.desktop(PASTE);
    r.close();
    r.now += LIMIT_NS;
    r.turns();
    assert_eq!(r.log.borrow().len(), 1, "it was asked");
    r.say(Say::Yes);
    assert_eq!(r.text(), "");
}
#[test]
fn a_job_that_ends_meanwhile_is_shown_and_costs_no_text() {
    for cut in [false, true] {
        let mut r = Rig::new();
        r.letters("one");
        r.key(4, mods::CTRL);
        r.desktop(if cut { CUT } else { PASTE });
        r.key(END, 0);
        r.letters("a");
        let before = r.screen.pictures;
        for n in 1..=3 {
            r.job.set(n);
            r.turns();
        }
        assert_eq!(r.screen.pictures, before + 3);
        assert_eq!(r.text(), "one");
        r.say(Say::Yes);
        assert_eq!(r.text(), if cut { "a" } else { "sumia" });
    }
}
/// An area that takes text gets it also while a text in it has the focus, as after a click there.
#[test]
fn an_area_takes_what_is_pasted_while_its_text_has_the_focus() {
    let text = State::new(String::new());
    let out = text.clone();
    let mut r = Rig::new();
    r.scene = Scene::new(move |_| {
        let out = out.clone();
        let page = Paragraph::new("Order 1042\n".repeat(60)).key(1);
        let area = Scroll::new(page).key(2);
        area.on_text(move |s| out.set(out.get() + s))
    });
    r.focus(true);
    r.turns();
    let page = r.scene.id(1).unwrap();
    r.scene.focus(page).unwrap();
    r.desktop(PASTE);
    r.letters("a");
    r.say(Say::Yes);
    assert_eq!(text.get(), "sumia");
    assert_eq!(r.scene.focused(), Some(page));
}
/// A text that nobody types in gives a paste to the field from before, and what is typed after it. So
/// does a label in a field.
#[test]
fn what_is_pasted_on_a_text_goes_to_the_field() {
    let mut r = Rig::with(|_| Some(Paragraph::new("Order 1042 is not paid.").key(7)));
    let at = r.scene.tree.bounds(r.scene.id(7).unwrap()).unwrap();
    for answer in [Say::Yes, Say::No] {
        r.click((at.x + 2, at.y + 5));
        assert_eq!(r.scene.focused(), r.scene.id(7));
        r.desktop(PASTE);
        r.letters("a");
        r.say(answer);
        assert_eq!(r.scene.focused(), r.scene.id(1));
    }
    assert_eq!(r.texts[0].get(), "sumiaa");
    // Who goes elsewhere meanwhile gets it nowhere.
    r.click((at.x + 2, at.y + 5));
    r.desktop(PASTE);
    r.scene.focus(r.scene.id(2).unwrap()).unwrap();
    r.say(Say::Yes);
    assert_eq!(
        (r.texts[0].get(), r.texts[1].get()),
        ("sumiaa".into(), String::new())
    );
}
/// Nothing tells whether a drawing still shows the same document in the new window.
#[test]
fn a_drawing_takes_no_text_after_a_new_window() {
    for changes in [false, true] {
        let (text, job) = (State::new(String::new()), State::new(0));
        let (out, turn) = (text.clone(), job.clone());
        let mut r = Rig::new();
        r.scene = Scene::new(move |_| {
            let (n, out) = (turn.get(), out.clone());
            Column::new((
                Text::new(format!("{n}")),
                Drawing::new("Page", |_, _| {})
                    .on_text(move |s| out.set(out.get() + s))
                    .autofocus(true),
            ))
        });
        r.focus(true);
        r.desktop(PASTE);
        r.letters("a");
        if changes {
            job.set(1);
            r.turns();
        }
        r.say(Say::Yes);
        assert_eq!(text.get(), if changes { "a" } else { "sumia" });
    }
}
/// The mails of an app that takes one away at each press and each key, and leaves both to Kami.
struct Mails(table::Version, Vec<u64>);
impl table::Rows for Mails {
    fn len(&self) -> usize {
        self.1.len()
    }
    fn version(&self) -> table::Version {
        self.0
    }
    fn key(&self, at: usize) -> u64 {
        self.1[at]
    }
    fn row(&self, at: usize) -> table::RowData {
        table::RowData::default().cell(1, format!("Mail {}", self.1[at]))
    }
}
#[test]
fn a_press_that_waited_acts_once_on_the_rows_that_the_app_has_left() {
    // `taken` is the mail that the click takes away.
    let run = |taken: u64, waits: bool| {
        let mails = State::new((1..=9).collect::<Vec<u64>>());
        let picked = State::new(table::Picked::default());
        let calls = Log::default();
        let (all, rows, log) = (mails.clone(), picked.clone(), calls.clone());
        let mut r = Rig::with(move |_| {
            let take = |what: &'static str, mail: u64| {
                let (all, log) = (all.clone(), log.clone());
                move || {
                    log.borrow_mut().push(what.into());
                    all.update(|all| all.retain(|m| *m != mail))
                }
            };
            let (point, key) = (take("point", taken), take("key", 4));
            let gone = |mail: &u64| !all.get().contains(mail);
            if rows.get().keys.iter().any(gone) {
                log.borrow_mut().push("a gone one is selected".into())
            }
            let mails = Rc::new(Mails(table::Version::new(), all.get()));
            let columns = vec![TableColumn::new(1, "From")];
            let table = Table::new(columns, mails, rows.binding());
            let (rows, log) = (rows.clone(), log.clone());
            let table = table.on_point(move |_, _| point()).on_key(move |_, _, _| {
                // What the click before this key has selected.
                log.borrow_mut().push(format!("{:?}", rows.get().keys));
                key();
                false
            });
            Some(table.key(6))
        });
        let list = r.scene.id(6).unwrap();
        let (x, y) = r.at(6);
        let third = |y: &i32| r.scene.tree.row_at(list, x, *y) == Some(3);
        let third = (y..y + 200).find(third).unwrap() + 2;
        r.desktop(PASTE);
        if !waits {
            r.say(Say::Yes)
        }
        r.click((x, third));
        r.key(DOWN, 0);
        if waits {
            assert_eq!(calls.borrow().len(), 0);
            r.say(Say::Yes)
        }
        assert_eq!(r.text(), "sumi");
        (mails.get(), picked.get().keys, calls.take())
    };
    let (mails, picked, calls) = run(1, true);
    assert_eq!(mails, [2, 3, 5, 6, 7, 8, 9]);
    assert_eq!(picked, [5].into());
    assert_eq!(calls, ["point", "{3}", "key"]);
    assert_eq!((mails, picked, calls), run(1, false));
    // The row under the pointer itself.
    let (mails, picked, calls) = run(3, true);
    assert_eq!(mails, [1, 2, 5, 6, 7, 8, 9]);
    assert_eq!(calls, ["point", "{}", "key"]);
    assert_eq!((mails, picked, calls), run(3, false));
}
/// What was seen when an input came counts for that input only.
#[test]
fn after_a_click_that_waited_the_rows_on_screen_count_again() {
    let first = State::new(1);
    let from = first.clone();
    let mut r = Rig::new();
    r.scene = Scene::new(move |_| {
        let rows = (from.get()..99).map(|i| (i, format!("File {i}")));
        FileTree::new(rows.collect(), State::new(vec![]).binding()).key(6)
    });
    r.focus(true);
    let at = r.at(6);
    let motion = vec![event(MOTION, 0, 0, at)];
    let look = r.scene.look_at(&motion);
    first.set(50);
    r.turns();
    r.scene.dispatch_seen(motion, vec![], look).unwrap();
    let list = r.scene.id(6).unwrap();
    assert_eq!(r.scene.tree.row_at(list, at.0, at.1), Some(50));
}
/// Nobody has seen the dialog when they typed. It gets no text, no letter and no answer.
#[test]
fn a_dialog_that_opens_meanwhile_gets_nothing_that_waited() {
    // How the wait ends: with the text, with a refusal, at the bound, or as the window is hidden.
    for end in 0..4 {
        for clicks in [false, true] {
            let mut r = Rig::new();
            r.dialog.set(true);
            r.turns();
            let delete = r.at(4);
            r.dialog.set(false);
            r.turns();
            // A button of the mouse is down before. It goes up while the dialog is open.
            let field = r.at(1);
            r.input(vec![event(BUTTON, 1, 1, field)]);
            assert!(r.scene.held.is_some());
            r.input(vec![held(PASTE, mods::SUPER, 1)]);
            if clicks {
                r.click(delete);
            } else {
                r.letters("a");
                r.key(TAB, 0);
            }
            for code in [SPACE, RETURN] {
                r.key(code, 0)
            }
            r.desktop(PASTE);
            r.desktop(SAVE);
            // All in one batch, and one more that begins before the dialog and ends after it.
            let all = [TAB, RETURN, SPACE].map(|code| held(code, 0, 1));
            r.input(all.into());
            r.input(vec![event(BUTTON, 1, 0, field)]);
            r.dialog.set(true);
            r.turns();
            match end {
                0 => r.say(Say::Yes),
                1 => r.say(Say::No),
                2 => {
                    r.now += LIMIT_NS;
                    r.turns()
                }
                _ => r.hide(),
            }
            assert!(r.nothing_waits() && r.scene.held.is_none());
            assert_eq!(r.texts.each_ref().map(State::get), ["", ""], "{end}");
            assert_eq!((r.log.take(), r.asked()), (vec![], vec![PASTE]), "{end}");
            // From here on the person has seen it.
            r.now += sumi_window::hold::LOOK_NS;
            r.letters("b");
            r.key(TAB, 0);
            r.key(RETURN, 0);
            assert_eq!(r.texts[1].get(), "b");
            assert_eq!(r.log.take(), ["delete"]);
        }
    }
}
/// The dialog was there when these keys came, so they are for it, also if another one is gone.
#[test]
fn a_dialog_that_was_seen_gets_what_waited() {
    let mut r = Rig::new();
    r.dialog.set(true);
    r.turns();
    r.desktop(PASTE);
    r.letters("a");
    r.key(TAB, 0);
    r.key(RETURN, 0);
    r.job.set(1);
    r.turns();
    r.say(Say::Yes);
    assert_eq!(r.texts[1].get(), "sumia");
    assert_eq!(r.log.take(), ["delete"]);
}
/// A key that waited opens it itself. What came after that had not seen it either.
#[test]
fn a_dialog_that_a_waiting_key_opens_is_not_answered_by_the_next_one() {
    for at_once in [false, true] {
        let mut r = Rig::new();
        let dialog = r.dialog.clone();
        let open = dialog.clone();
        r.scene = Scene::new(move |_| {
            let (dialog, open) = (dialog.clone(), open.clone());
            let mut all = vec![
                Drawing::new("Page", |_, _| {})
                    .on_clipboard(|| Some((1, "page".into())), |_| {})
                    .on_key(move |code, _, _| {
                        if code == RETURN {
                            open.set(true)
                        }
                        code == RETURN
                    })
                    .autofocus(true),
            ];
            if dialog.get() {
                all.push(Dialog::new(Button::new("Yes", move || dialog.set(false))));
            }
            Column::new(all)
        });
        r.focus(true);
        r.desktop(COPY);
        if at_once {
            r.input(vec![held(RETURN, 0, 1), held(RETURN, 0, 1)]);
        } else {
            r.key(RETURN, 0);
            r.key(RETURN, 0);
        }
        r.say(Say::Yes);
        assert!(r.dialog.get());
        r.key(RETURN, 0);
        assert!(!r.dialog.get());
        // Without a wait two quick keys do the same as two slow ones.
        r.input(vec![held(RETURN, 0, 1), held(RETURN, 0, 1)]);
        assert!(!r.dialog.get());
    }
}
/// What waited goes on before the app reads the file. It was typed into the document that is there.
#[test]
fn what_waits_is_for_the_old_document() {
    // Whether the app takes files, and whether it accepts this one.
    for (takes, accepts) in [(true, true), (true, false), (false, false)] {
        let mut r = Rig::new();
        r.desktop(PASTE);
        r.letters("b");
        assert_eq!(r.text(), "");
        let (text, read) = (r.texts[0].clone(), Cell::new(0));
        let handler = || {
            read.set(read.get() + 1);
            assert_eq!(text.get(), "b", "the file came before what was typed");
            accepts.then(|| text.set("another".into()))
        };
        let (scene, app) = (&mut r.scene, &mut r.app);
        let taken = r.clip.document(scene, app, r.now, takes.then_some(handler));
        assert_eq!(taken.unwrap(), takes.then_some(accepts));
        assert_eq!(read.get(), u32::from(takes));
        assert_eq!(r.text(), if accepts { "another" } else { "b" });
        assert!(!r.clip.holds());
    }
}
/// Undo and passwords are of one document. Another one starts without them.
#[test]
fn only_a_document_that_came_ends_the_old_one() {
    for accepts in [true, false] {
        let mut r = Rig::new();
        let before = r.scene.generation.clone();
        let (scene, app) = (&mut r.scene, &mut r.app);
        let read = || accepts.then_some(());
        let taken = r.clip.document(scene, app, r.now, Some(read));
        assert_eq!(taken.unwrap(), Some(accepts));
        assert_eq!(!Arc::ptr_eq(&before, &r.scene.generation), accepts);
    }
}
/// An app that has said that it is ready to end must not change any more.
#[test]
fn an_app_that_is_ready_to_end_reads_no_document() {
    let mut r = Rig::new();
    r.session(1, Step::Prepare(Reason::Logout));
    r.answer(Vote::Allow);
    let (scene, app) = (&mut r.scene, &mut r.app);
    let read = || -> Option<()> { panic!("read while the session ends") };
    let taken = r.clip.document(scene, app, r.now, Some(read));
    assert_eq!(taken.unwrap(), None);
}
/// A key that waited opens a dialog. Its question is about the old document, so no other one comes.
#[test]
fn a_dialog_that_a_waiting_key_opens_keeps_another_document_out() {
    let mut r = Rig::new();
    let dialog = r.dialog.clone();
    r.scene = Scene::new(move |_| {
        let open = dialog.clone();
        let page = Drawing::new("Page", |_, _| {})
            .on_clipboard(|| Some((1, "page".into())), |_| {})
            .on_key(move |code, _, _| {
                if code == RETURN {
                    open.set(true)
                }
                code == RETURN
            })
            .autofocus(true);
        let mut all = vec![page];
        if dialog.get() {
            all.push(Dialog::new(Text::new("Delete it?")))
        }
        Column::new(all)
    });
    r.focus(true);
    r.desktop(COPY);
    r.key(RETURN, 0);
    assert!(!r.dialog.get(), "the key waits");
    let (scene, app) = (&mut r.scene, &mut r.app);
    let read = || -> Option<()> { panic!("read behind a dialog") };
    let taken = r.clip.document(scene, app, r.now, Some(read));
    assert_eq!(taken.unwrap(), Some(false));
    assert!(r.dialog.get());
}
/// Keys that come in one batch follow the focus too.
#[test]
fn a_key_is_for_what_the_one_before_it_opened() {
    let mut r = Rig::new();
    let (text, opened) = (State::new(String::new()), State::new(false));
    let (into, open, log) = (text.clone(), opened.clone(), r.log.clone());
    r.scene = Scene::new(move |_| {
        let (set, log) = (open.clone(), log.clone());
        if open.get() {
            TextEditor::new(into.binding())
                .autofocus(true)
                .key(1)
                .on_key(move |code, _, _| {
                    let closes = code == RETURN;
                    if closes {
                        set.set(false)
                    }
                    closes
                })
        } else {
            Button::new("Open", move || {
                log.borrow_mut().push("open".into());
                set.set(true)
            })
            .autofocus(true)
            .key(2)
        }
    });
    r.focus(true);
    let keys = |all: &[u16]| all.iter().map(|code| held(*code, 0, 1)).collect();
    r.input(keys(&[SPACE, 4]));
    assert_eq!(text.get(), "a");
    r.input(keys(&[RETURN, SPACE, 5]));
    assert_eq!((text.get(), r.log.borrow().len()), ("ab".into(), 2));
}
#[test]
fn a_menu_comes_after_the_text_and_asks_the_desktop_nothing() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    // Select All is the last one of the menu.
    for code in [MENU, 0x52, RETURN] {
        r.key(code, 0)
    }
    r.letters("a");
    r.say(Say::Yes);
    assert_eq!(r.text(), "a", "it was all selected, with the text");
    r.key(MENU, 0);
    assert!(r.scene.popup.is_some());
    r.desktop(PASTE);
    r.desktop(SAVE);
    assert!(r.nothing_waits() && r.log.borrow().is_empty());
    r.key(ESCAPE, 0);
    r.letters("b");
    assert_eq!((r.text(), r.asked()), ("ab".into(), vec![PASTE]));
}
/// A person clicks on what is there. The text can move that, and a job too.
#[test]
fn a_click_that_waits_is_for_what_was_seen() {
    for (text, job) in [(true, false), (false, true)] {
        let picked = State::new(vec![]);
        let ran = Log::default();
        let (selection, log) = (picked.clone(), ran.clone());
        let mut r = Rig::with(move |job| {
            let n = u64::from(job.get());
            let row = |i| (i, format!("File {i}"));
            // The new ones come at the top.
            let list = FileTree::new((10 - n..20).map(row).collect(), selection.binding());
            Some(Column::new((
                Column::new(Vec::from_iter((0..n).map(|i| {
                    let log = log.clone();
                    let name = format!("Delete {i}");
                    let say = name.clone();
                    Button::new(name, move || log.borrow_mut().push(say.clone())).grow(0)
                })))
                .grow(0),
                Button::new("Keep", {
                    let log = log.clone();
                    move || log.borrow_mut().push("Keep".into())
                })
                .grow(0)
                .key(5),
                list.key(6),
            )))
        });
        let (keep, list) = (r.at(5), r.at(6));
        let row = r.scene.tree.row_at(r.scene.id(6).unwrap(), list.0, list.1);
        r.desktop(PASTE);
        r.click(keep);
        r.click(list);
        if job {
            r.job.set(1);
            r.turns();
        }
        if text {
            // What the text itself changes.
            r.hears(Say::Yes);
            r.job.set(1);
            r.turns();
        } else {
            r.say(Say::Yes);
        }
        assert_eq!(r.text(), "sumi");
        assert_ne!(r.at(5), keep, "it has moved");
        assert_eq!(*ran.borrow(), ["Keep"]);
        assert_eq!((picked.get(), row), (vec![10], Some(10)));
    }
}
#[test]
fn a_drag_that_waited_tells_of_its_motion_once() {
    for released in [true, false] {
        let mut r = Rig::new();
        r.scene = Scene::new(|_| {
            Drawing::new("Page", |_, _| {})
                .on_clipboard(|| Some((1, "sumi".into())), |_| {})
                .on_text_drag(
                    |_, _| DragText::new(1, "sumi".into(), DragOperation::Move, false),
                    |_| {},
                )
        });
        r.focus(true);
        r.desktop(COPY);
        let press = |down| vec![event(BUTTON, 1, down, (20, 20))];
        r.input(press(1));
        for x in 0..300 {
            r.input(vec![event(MOTION, 0, 0, (20 + x, 20))]);
        }
        if released {
            r.input(press(0))
        }
        assert_eq!(r.desk().told, Vec::<&str>::new());
        r.say(Say::Yes);
        let all = ["drag", "motion", "release"];
        assert_eq!(r.desk().told, all[..2 + usize::from(released)]);
        if !released {
            // Without a wait each batch is told at once.
            r.input(vec![event(MOTION, 0, 0, (30, 20))]);
            assert_eq!(r.desk().told, ["drag", "motion", "motion"]);
            // The refusal of a drag ends only that.
            r.say(Say::Else(Event::DragEnded));
            r.input(vec![event(MOTION, 0, 0, (30, 20))]);
            assert_eq!(r.desk().told.len(), 3);
        }
    }
}
/// A page whose text can be dragged. The app writes down what the desktop makes it do.
fn page() -> (Rig, State<String>) {
    let mut r = Rig::new();
    let text = State::new("text".to_owned());
    let (now, log) = (text.clone(), r.log.clone());
    r.scene = Scene::new(move |_| {
        // The window is not made anew if this changes, as in an app that draws by itself.
        let (select, dropped, moved) = (now.clone(), log.clone(), log.clone());
        Drawing::new("Page", |_, _| {})
            .on_clipboard(|| Some((1, "page".into())), |_| {})
            .on_text(|_| {})
            .on_text_drag(
                move |_, _| DragText::new(1, select.get(), DragOperation::Move, false),
                move |_| moved.borrow_mut().push("moved".into()),
            )
            .on_window_text_drop(move |text, how| {
                dropped.borrow_mut().push(format!("{text} {how:?}"));
                true
            })
            .key(5)
    });
    r.focus(true);
    r.desk().told.clear();
    (r, text)
}
const HERE: (i32, i32) = (20, 20);
impl Rig {
    fn press(&mut self) {
        self.input(vec![event(BUTTON, 1, 1, HERE)])
    }
    fn motion(&mut self) {
        self.input(vec![event(MOTION, 0, 0, (30, 20))])
    }
    fn release(&mut self) {
        self.input(vec![event(BUTTON, 1, 0, (30, 20))])
    }
    fn told(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.desk().told)
    }
}
#[test]
fn a_drag_ends_with_what_it_was_for() {
    // The text goes only if the desktop says so, after the release, and if it is still the same.
    for (released, changes, moved) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let (mut r, text) = page();
        r.press();
        r.motion();
        if released {
            r.release()
        }
        let all = ["drag", "motion", "release"];
        assert_eq!(r.told(), all[..2 + usize::from(released)]);
        if changes {
            text.set("other".into())
        }
        r.say(Say::Else(Event::Moved));
        assert_eq!(r.log.take().len(), usize::from(moved));
        // It is over.
        r.motion();
        r.release();
        assert!(!r.told().contains(&"motion"));
        r.say(Say::Else(Event::Moved));
        assert_eq!(r.log.take().len(), 0);
    }
    // A change before the text is fetched ends it, and so does a copy.
    let (mut r, text) = page();
    r.press();
    text.set("other".into());
    r.say(Say::Else(Event::Idle));
    assert_eq!(r.told(), ["drag", "cancel"]);
    let (mut r, _) = page();
    r.press();
    r.say(Say::Else(Event::DragEnded));
    r.motion();
    r.release();
    assert_eq!(r.told(), ["drag"]);
}
#[test]
fn a_drag_that_cannot_go_on_is_ended() {
    // The desktop does not take it, or no more of it.
    let (mut r, _) = page();
    r.desk().no_drag = true;
    r.press();
    r.say(Say::Else(Event::Moved));
    r.motion();
    r.release();
    assert_eq!((r.told(), r.log.borrow().len()), (vec![], 0));
    // A key ends it, and its motion is not told after that.
    let (mut r, _) = page();
    r.desktop(COPY);
    r.press();
    r.motion();
    r.letters("a");
    r.say(Say::Yes);
    assert_eq!(r.told(), ["drag", "cancel"]);
    for release in [false, true] {
        let (mut r, _) = page();
        r.press();
        r.desk().no_drag = true;
        if release {
            r.release()
        } else {
            r.motion()
        }
        let last = if release { "release" } else { "motion" };
        assert_eq!(r.told(), ["drag", last, "cancel"]);
        r.motion();
        r.release();
        assert_eq!(r.told(), Vec::<&str>::new());
    }
    // The button is up before the proof comes.
    let (mut r, _) = page();
    let press = r.arriving(vec![event(BUTTON, 1, 1, HERE)]);
    r.clip.batch(press, &r.scene);
    r.turns();
    r.release();
    let proof = r.proof();
    r.clip.push(Turn::Proof(proof));
    r.turns();
    assert_eq!(r.told(), Vec::<&str>::new());
    // It is for another focus, or the window is another one now.
    for old in [true, false] {
        let (mut r, _) = page();
        r.press();
        if old {
            r.epoch -= 1
        } else {
            r.scene.change_document();
            r.turns()
        }
        r.motion();
        assert_eq!(r.told(), ["drag", "cancel"], "{old}");
    }
}
#[test]
fn a_text_that_is_dropped_comes_once_and_only_after_its_preview() {
    let (mut r, _) = page();
    let drops = |r: &mut Rig, how: &[Event]| {
        for event in how {
            r.desk().dropped = Some(("new".into(), true, false));
            r.say(Say::Else(*event))
        }
        let taken = r.desk().dropped.take().unwrap().2;
        assert_eq!(taken, !r.log.borrow().is_empty());
        r.log.take()
    };
    let over = Event::Preview(true);
    let drop = Event::Dropped(true);
    assert_eq!(drops(&mut r, &[over, drop]), ["new Move"]);
    assert_eq!(drops(&mut r, &[drop]), Vec::<String>::new());
    assert_eq!(drops(&mut r, &[over, Event::Preview(false), drop]).len(), 0);
    // A key ends it, and so does another focus.
    drops(&mut r, &[over]);
    r.letters("a");
    assert_eq!(drops(&mut r, &[drop]).len(), 0);
    drops(&mut r, &[over]);
    r.focus(true);
    assert_eq!(drops(&mut r, &[drop]).len(), 0);
    // An app that is ready to end takes nothing, also if the pointer was there before.
    drops(&mut r, &[over]);
    r.session(1, Step::Prepare(Reason::Logout));
    r.answer(Vote::Allow);
    assert_eq!(drops(&mut r, &[drop]).len(), 0);
    assert_eq!(drops(&mut r, &[over, drop]).len(), 0);
}
/// The text of the paste can be where the person pressed, and that was never chosen.
#[test]
fn a_press_that_waited_drags_nothing_that_was_not_seen() {
    for say in [Say::Yes, Say::No] {
        let text = State::new("old".to_owned());
        let no = matches!(say, Say::No);
        let mut r = Rig::new();
        r.scene = Scene::new(move |_| {
            let (now, out) = (text.get(), text.clone());
            Drawing::new("Page", |_, _| {})
                .on_text(move |s| out.set(s.into()))
                .on_text_drag(
                    move |_, _| DragText::new(1, now.clone(), DragOperation::Move, false),
                    |_| {},
                )
        });
        r.focus(true);
        r.desktop(PASTE);
        r.input(vec![event(BUTTON, 1, 1, (20, 20))]);
        r.say(say);
        assert_eq!(r.desk().told, ["drag"][..usize::from(no)]);
        assert!(r.nothing_waits());
    }
}
#[test]
fn nothing_is_asked_without_a_press_of_its_own() {
    let mut r = Rig::new();
    let proof = |epoch, serial, expires| {
        Turn::Proof(Gesture {
            epoch,
            serial,
            expires,
        })
    };
    // Not without the keys, for another focus, or too late.
    let (epoch, later) = (r.epoch, r.now + LIMIT_NS);
    r.clip.push(proof(epoch, 90, later));
    r.turns();
    let old = epoch - 1;
    for (batch, epoch, expires) in [
        (epoch, old, later),
        (old, epoch, later),
        (epoch, epoch, r.now),
    ] {
        r.clip.batch(
            OrderedInput {
                epoch: batch,
                events: vec![held(PASTE, mods::SUPER, 1)],
                edits: vec![],
            },
            &r.scene,
        );
        r.clip.push(proof(epoch, 91, expires));
        r.turns();
        assert!(!r.clip.holds());
        // One press has one proof.
        r.key(ESCAPE, 0);
        r.clip.push(proof(r.epoch, 92, later));
        r.turns();
    }
    // Held down it is one paste.
    for value in [1, 2, 2, 0] {
        r.input(vec![held(PASTE, mods::SUPER, value)])
    }
    r.say(Say::Yes);
    assert_eq!((r.asked(), r.text()), (vec![PASTE], "sumi".into()));
    // A second press that waited too long is not believed, and holds nothing.
    r.desktop(PASTE);
    r.desktop(PASTE);
    r.now += LIMIT_NS - 1;
    r.letters("a");
    r.hears(Say::Yes);
    r.now += 1;
    r.turns();
    assert_eq!((r.asked().len(), r.text()), (2, "sumisumia".into()));
    // A press is used up with its request.
    r.desktop(PASTE);
    r.say(Say::Yes);
    r.clip.push(proof(r.epoch, 93, r.now + LIMIT_NS));
    r.turns();
    assert_eq!((r.asked().len(), r.nothing_waits()), (3, true));
}
/// An app that has said that it is ready to end does not change any more.
#[test]
fn an_app_that_is_ready_to_end_gets_no_input() {
    // What comes then: the end, or something else that lets go what waits.
    for end in [
        Some(Step::Commit),
        Some(Step::Force),
        Some(Step::Abort),
        None,
    ] {
        let mut r = Rig::new();
        r.desktop(PASTE);
        r.letters("a");
        r.session(1, Step::Prepare(Reason::Logout));
        assert_eq!(r.text(), "a", "typed before the question");
        r.say(Say::No);
        // The app asks the person first, and saves.
        r.answer(Vote::Defer);
        assert_eq!(r.vote(), Some(Step::Pending));
        r.letters("b");
        r.desktop(PASTE);
        r.key(RETURN, 0);
        r.close();
        r.answer(Vote::Allow);
        assert!(r.app.prepared());
        assert_eq!(r.vote(), Some(Step::Ready));
        match end {
            Some(step) => r.session(1, step),
            None => {
                r.hide();
                r.focus(true)
            }
        }
        r.say(Say::Yes);
        assert_eq!((r.text(), r.log.borrow().len()), ("ab".into(), 0));
        if end == Some(Step::Abort) {
            r.desktop(PASTE);
            r.say(Say::Yes);
            assert_eq!(r.text(), "absumi");
        }
    }
    // Its answer comes, or the wait ends, while the app is ready.
    for answered in [true, false] {
        let mut r = Rig::new();
        r.session(1, Step::Prepare(Reason::Logout));
        r.answer(Vote::Defer);
        r.desktop(PASTE);
        r.key(RETURN, 0);
        r.answer(Vote::Allow);
        if answered {
            r.say(Say::Yes)
        } else {
            r.now += LIMIT_NS;
            r.turns()
        }
        assert_eq!((r.text(), r.log.borrow().len()), ("".into(), 0));
    }
}
/// The question of the session is about the same window. A second one would only say no to it.
#[test]
fn a_wish_to_close_that_waits_does_not_stop_the_end_of_the_session() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.letters("a");
    r.close();
    r.session(1, Step::Prepare(Reason::Logout));
    assert_eq!(r.vote(), None, "nobody has refused");
    assert_eq!((r.text(), r.log.borrow().len()), ("a".into(), 0));
    r.answer(Vote::Allow);
    assert_eq!(r.vote(), Some(Step::Ready));
}
/// Super+S and Super+O are not for the clipboard, but they keep their place.
#[test]
fn a_file_is_saved_with_the_text_that_was_pasted_before() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.key(RETURN, 0);
    r.desktop(SAVE);
    r.say(Say::Yes);
    assert_eq!(*r.log.borrow(), ["send sumi", "key 22"]);
}

/// What a window does if it does not have to wait, written without `Clipboard`.
#[derive(Default)]
struct Plain {
    board: String,
    /// The requests, by the number of their press: those that the desktop does, and those of which
    /// the window gets the answer too.
    granted: BTreeSet<u64>,
    told: BTreeSet<u64>,
    asked: Vec<u64>,
    /// Of each batch to come, whether it came behind a lost paste in the slow window.
    behind: VecDeque<bool>,
}
impl Rig {
    fn plain(&mut self, batch: OrderedInput, press: bool) {
        let first = batch.events[0].clone();
        let menu = self.scene.popup.is_some();
        let behind = self.plain.as_mut().unwrap().behind.pop_front().unwrap();
        if behind && first.value > 0 && !self.only_types(&first, !batch.edits.is_empty()) {
            self.serial += u64::from(press);
            // An accent ends all the same, or is nobody's.
            if first.ends_composition() {
                self.scene.accent = None;
                self.scene.tree.cancel_preedit()
            }
            for edit in batch.edits {
                self.scene.own_edit(TextOwner::Nobody, edit);
            }
            return self.turns();
        }
        let mut look = self.scene.look_at(&batch.events);
        look.pastes = true;
        self.scene
            .dispatch_seen(batch.events, batch.edits, look)
            .unwrap();
        self.turns();
        self.serial += u64::from(press);
        let is_page = self.scene.focused() == self.scene.id(5);
        let desktop = (first.kind, first.value, first.mods) == (KEY, 1, mods::SUPER);
        let code = first.code;
        let Some(id) = self.scene.focused().filter(|_| desktop && !menu) else {
            return;
        };
        let selected = if is_page {
            Some("page".to_owned())
        } else {
            self.scene.selection(id).map(str::to_owned)
        };
        let is_field = [1, 2].iter().any(|key| self.scene.id(*key) == Some(id));
        let (serial, p) = (self.serial, self.plain.as_mut().unwrap());
        match (code, selected) {
            (COPY | CUT, Some(text)) => {
                p.asked.push(serial);
                if p.granted.contains(&serial) {
                    p.board = text
                }
                if code == CUT && is_field && p.told.contains(&serial) {
                    self.scene.edit(Edit::Delete).unwrap()
                }
            }
            (PASTE, _) if is_field => {
                p.asked.push(serial);
                if p.told.contains(&serial) {
                    self.scene.edit(Edit::Insert(&p.board)).unwrap()
                }
            }
            _ => (),
        }
        self.turns()
    }
}
impl Rig {
    /// What goes on behind a lost paste, in the window of the random test.
    fn only_types(&self, e: &LocalInput, has_text: bool) -> bool {
        let is_field = |id| [1, 2].iter().any(|key| self.scene.id(*key) == Some(id));
        let in_field = self.scene.popup.is_none() && self.scene.focused().is_some_and(is_field);
        match (e.kind, e.code, e.mods) {
            _ if has_text => in_field || self.scene.popup.is_some(),
            (BUTTON, 1, _) => {
                let (x, y) = e.position.unwrap();
                self.scene.popup.is_none() && self.scene.tree.hit(x, y).is_some_and(is_field)
            }
            (KEY, COPY | CUT | PASTE, mods::SUPER) | (KEY, TAB, 0 | mods::SHIFT) => true,
            (KEY, 0x2a | 0x4c | LEFT | DOWN | HOME | END | 0x4f, 0 | mods::SHIFT) => in_field,
            _ => false,
        }
    }
}
/// The desktop of the random test. It takes its time, and sometimes more than a window waits.
#[derive(Default)]
struct Slow {
    hangs: bool,
    /// How many requests it has seen.
    asked: usize,
    /// The answer that is due: the number of its request, when it comes, and whether it is a yes.
    due: Option<(u64, u64, bool)>,
    /// The answers that nobody waited for any more: the request, and the last press by then.
    late: Vec<(u64, u64)>,
    drags: usize,
}
impl Slow {
    /// Gives all answers that come until then, and lets the window go on when its waits end. What
    /// it grants is noted in `plain`.
    fn answers(&mut self, r: &mut Rig, until: u64, dice: &mut Dice, plain: &mut Plain) {
        loop {
            if r.desk().told.last() == Some(&"release") && r.desk().drag {
                r.say(Say::Else(Event::DragEnded));
                r.desk().told.clear();
                self.drags += 1
            }
            if r.desk().asked.len() > self.asked {
                self.asked = r.desk().asked.len();
                let hang = self.hangs && dice.below(4) == 0;
                let time = if hang {
                    1900 + dice.below(600)
                } else {
                    dice.below(60)
                };
                let at = r.now + time as u64 * MS;
                self.due = Some((r.desk().last, at, dice.below(8) > 0))
            }
            let at = self.due.map_or(u64::MAX, |due| due.1);
            let next = r.clip.deadline().min(at);
            if next > until || next == u64::MAX {
                return;
            }
            r.now = r.now.max(next);
            if next < at {
                r.turns();
                assert!(r.clip.deadline() > r.now);
                continue;
            }
            let (serial, _, yes) = self.due.take().unwrap();
            // Nobody waits for it any more, and no program gets a text for a focus that is over.
            let wanted = r.desk().pending.as_ref().is_some_and(|p| p.2.is_some());
            if yes {
                plain.granted.insert(serial);
            }
            if yes && wanted {
                plain.told.insert(serial);
            }
            if !wanted {
                self.late.push((serial, r.serial))
            }
            r.say(if yes { Say::Yes } else { Say::No })
        }
    }
}
/// One thing that a person does, and how long it takes.
#[derive(Clone, Copy, Debug)]
enum Do {
    Key(u16, u16),
    Repeat(u16, i32),
    Letters(&'static str),
    Accent(&'static str),
    Click(Id, i32, u16),
    Drag,
    /// Opens the menu with the key, goes down and chooses.
    Menu(i32),
    Job,
    Focus,
    Hide,
    Close,
}
impl Do {
    fn run(&self, r: &mut Rig) {
        match self {
            Do::Key(code, mods) => r.key(*code, *mods),
            Do::Repeat(code, times) => {
                let mods = if *code == PASTE { mods::SUPER } else { 0 };
                let values = [1].into_iter().chain((0..*times).map(|_| 2)).chain([0]);
                values.for_each(|value| r.input(vec![held(*code, mods, value)]))
            }
            Do::Letters(text) => r.letters(text),
            Do::Accent(text) => {
                r.key(ACCENT, mods::ALT);
                r.letters(text)
            }
            Do::Click(key, x, button) => {
                let at = r.at(*key);
                for down in [1, 0] {
                    r.input(vec![event(BUTTON, *button, down, (at.0 + x, at.1))])
                }
                // A menu that the person has not seen yet takes no click.
                r.key(ESCAPE, 0)
            }
            Do::Drag => {
                let (x, y) = r.at(5);
                r.input(vec![event(BUTTON, 1, 1, (x, y))]);
                for x in x..x + 3 {
                    r.input(vec![event(MOTION, 0, 0, (x, y))])
                }
                r.input(vec![event(BUTTON, 1, 0, (x + 2, y))])
            }
            Do::Menu(down) => {
                r.key(MENU, 0);
                (0..*down).for_each(|_| r.key(DOWN, 0));
                r.key(RETURN, 0);
                r.key(ESCAPE, 0)
            }
            Do::Job => {
                r.job.set(r.job.get() + 1);
                r.turns()
            }
            Do::Focus => r.focus(true),
            Do::Hide => r.hide(),
            Do::Close => r.close(),
        }
    }
}
/// The same input to two windows. One has `Clipboard` and a slow desktop that sometimes takes longer
/// than the wait. The other has none, and does at once what the desktop would do. It is told which
/// requests the slow desktop refused or answered too late. Then all is the same: the fields, what the
/// app was told, the clipboard, what is selected and all pixels.
///
/// No request may be missing without a reason.
#[test]
fn a_slow_desktop_does_the_same_as_a_quick_one() {
    let seeds = std::env::var("KAMI_SEEDS").map_or(200, |seeds| seeds.parse().unwrap());
    // Requests, those that were answered in time, steps that waited, answers that came too late,
    // requests that were never sent, drags, and batches behind a lost paste.
    let mut count = [0; 7];
    for seed in 1_u64..=seeds {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let steps: Vec<(Do, u64)> = (0..12 + dice.below(20))
            .map(|_| {
                let what = match dice.below(26) {
                    0..=3 => Do::Key(PASTE, mods::SUPER),
                    4 | 5 => Do::Key(COPY, mods::SUPER),
                    6 | 7 => Do::Key(CUT, mods::SUPER),
                    8..=10 => Do::Letters(dice.one(&["a", "b C", "def", " "])),
                    11 => Do::Repeat(dice.one(&[4, 0x2a, PASTE, SPACE]), dice.below(3) as i32),
                    12 | 13 => Do::Key(dice.one(&[LEFT, HOME, END, 0x4f, TAB]), mods::SHIFT),
                    14 => Do::Key(dice.one(&[4, COPY, CUT, PASTE, 29]), mods::CTRL),
                    15 => Do::Key(dice.one(&[RETURN, 0x4c, LEFT, DOWN]), 0),
                    16 | 17 => Do::Key(TAB, 0),
                    18 | 19 => Do::Click(
                        dice.one(&[1, 2, 3, 5]),
                        dice.below(60) as i32,
                        dice.one(&[1, 2]),
                    ),
                    20 => Do::Menu(dice.below(7) as i32),
                    21 => Do::Accent(dice.one(&["a", "e", " ", "b"])),
                    22 => Do::Drag,
                    23 => Do::Job,
                    24 => dice.one(&[Do::Focus, Do::Hide]),
                    _ => Do::Close,
                };
                (what, dice.below(30) as u64 * MS + 1)
            })
            .collect();
        let hangs = dice.below(3) == 0;
        let window = || {
            let (codes, cuts) = (Log::default(), Rc::new(Cell::new(0)));
            let (out, cut) = (codes.clone(), cuts.clone());
            let mut r = Rig::with(move |_| {
                let (out, cut) = (out.clone(), cut.clone());
                let page = Drawing::new("Page", |_, _| {})
                    .on_clipboard(|| Some((1, "page".into())), move |_| cut.set(cut.get() + 1))
                    .on_text_drag(
                        |_, _| DragText::new(1, "page".into(), DragOperation::Move, false),
                        |_| panic!("nothing was moved"),
                    )
                    .on_key(move |code, mods, repeat| {
                        let shown = code != TAB && code != MENU;
                        if shown {
                            let key = format!("page {code} {mods} {repeat}");
                            out.borrow_mut().push(key)
                        }
                        shown
                    });
                Some(page.key(5))
            });
            r.stays = true;
            (r, codes, cuts)
        };
        let (mut slow, codes, cuts) = window();
        let mut plain = Plain {
            board: "sumi".into(),
            ..Plain::default()
        };
        let mut desktop = Slow {
            hangs,
            ..Slow::default()
        };
        // The presses that waited, or were under way, when the window let them go.
        let mut left = vec![];
        for (step, time) in &steps {
            if matches!(step, Do::Focus | Do::Hide) && !slow.nothing_waits() {
                left.push((slow.desk().last, slow.serial))
            }
            step.run(&mut slow);
            count[2] += usize::from(!slow.nothing_waits());
            let until = slow.now + time;
            desktop.answers(&mut slow, until, &mut dice, &mut plain);
            slow.now = slow.now.max(until)
        }
        desktop.answers(&mut slow, u64::MAX, &mut dice, &mut plain);
        let Slow { late, drags, .. } = desktop;
        assert!(slow.nothing_waits(), "{seed}");
        let (mut quick, quick_codes, _) = window();
        count[6] += slow.clip.behind.iter().filter(|behind| **behind).count();
        plain.behind = std::mem::take(&mut slow.clip.behind).into();
        quick.plain = Some(plain);
        for (step, _) in &steps {
            step.run(&mut quick)
        }
        let plain = quick.plain.as_ref().unwrap();
        let sent: Vec<u64> = slow
            .desk()
            .asked
            .iter()
            .map(|(_, serial)| *serial)
            .collect();
        let mut expected = plain.asked.iter();
        for serial in &sent {
            assert!(expected.any(|s| s == serial), "{seed}: {serial}: {steps:?}")
        }
        for serial in plain.asked.iter().filter(|s| !sent.contains(s)) {
            // It waited when the window let it go, or for an answer that came too late.
            let mut reasons = left.iter().chain(&late);
            let known = reasons.any(|(last, all)| (last + 1..=*all).contains(serial));
            assert!(known, "{seed}: {serial} was lost: {steps:?}");
            count[4] += 1
        }
        count[0] += sent.len();
        count[1] += plain.told.len();
        count[3] += late.len();
        count[5] += drags;
        assert!(cuts.get() <= sent.len());
        // What the window lets go at once comes before the question about closing it, also what was
        // typed after the person closed it. Two wishes to close it are one then.
        let at_once = !left.is_empty();
        let state = |r: &mut Rig, codes: &Log, board: String| {
            let log = r.log.take().into_iter();
            let (closed, sent): (Vec<_>, Vec<_>) =
                log.partition(|s| at_once && s.starts_with("close"));
            let texts = r.texts.each_ref().map(State::get);
            let selected = r.scene.focused().and_then(|id| r.scene.selection(id));
            let selected = selected.map(str::to_owned);
            (
                texts,
                selected,
                (closed.is_empty(), sent),
                codes.take(),
                r.screen.typing,
                board,
            )
        };
        let (a, b) = (slow.desk().board.clone(), plain.board.clone());
        let (a, b) = (
            state(&mut slow, &codes, a),
            state(&mut quick, &quick_codes, b),
        );
        assert_eq!(a, b, "{seed}: {steps:?}");
        let pixels = |r: &mut Rig| {
            // How long this stays is a matter of time, and the quick one has another clock.
            r.scene.strip = Default::default();
            let mut pixels = vec![0; 300 * HIGH as usize];
            let format = sumi_gfx::Format::Opaque;
            let mut canvas = Canvas::new(&mut pixels, 300, HIGH, 300, 1, format).unwrap();
            r.scene.paint(&mut canvas, true).unwrap();
            pixels
        };
        assert!(pixels(&mut slow) == pixels(&mut quick), "{seed}: {steps:?}");
    }
    if std::env::var("KAMI_SEEDS").is_ok() {
        eprintln!("{count:?}")
    }
    let least = seeds as usize;
    assert!(count[1] > least && count[2] > least, "{count:?}");
    assert!(count[3..].iter().all(|n| *n > least / 10), "{count:?}")
}

/// The answer to a paste is still to come, and the assistant wants to know what is in the window.
#[test]
fn a_request_for_a_description_does_not_touch_what_waits() {
    use super::super::describing::{Asked, Describing, Shown, Target};
    use sumi_exchange::semantics::{Assembler, Surface};
    let mut r = Rig::new();
    let mut describing = Describing::default();
    let surface = Surface {
        session: 1,
        generation: 1,
        window: 4,
    };
    let mut describe = |r: &mut Rig, serial| {
        r.desk().say = Some(Say::Describe(serial));
        let message = r.clip.receive(&mut r.scene, false, r.now);
        assert_eq!(message, Some(wire::Message::Describe(serial, 4, 0)));
        let asked = Asked {
            serial,
            window: 4,
            part: 0,
        };
        let window = Target {
            scene: &mut r.scene,
            surface,
            shown: Shown {
                size: Some((300, HIGH, 1)),
                visible: true,
            },
        };
        let answer = describing.answer(asked, [window], false, r.now);
        let wire::Message::Described(_, part) = answer else {
            panic!("{answer:?}")
        };
        let snapshot = Assembler::new(surface).push(&part).unwrap().unwrap();
        let mut values = snapshot.nodes.into_iter().filter_map(|n| n.value);
        values.next().unwrap()
    };
    r.letters("a");
    r.desktop(PASTE);
    r.letters("b");
    r.key(RETURN, 0);
    let (asked, waits_until) = (r.asked(), r.clip.deadline());
    // The window as it is now: nothing of what waits is in it.
    assert_eq!(describe(&mut r, 1), "a");
    r.turns();
    assert_eq!((r.text(), r.log.borrow().len()), ("a".into(), 0));
    assert!(r.clip.holds());
    assert_eq!((r.asked(), r.clip.deadline()), (asked, waits_until));
    // The answer comes, and all goes on in its order.
    r.say(Say::Yes);
    assert_eq!(r.text(), "asumib");
    assert_eq!(*r.log.borrow(), ["send asumib"]);
    assert_eq!(describe(&mut r, 2), "asumib");
    assert!(r.nothing_waits());
}
#[test]
fn a_request_for_a_description_does_not_touch_a_drag() {
    // What is dragged can change and change back, and the desktop asks in between. So it does while the
    // app is ready to end, which can still be called off.
    for prepared in [false, true] {
        let (mut r, text) = page();
        r.press();
        r.motion();
        text.set("other".into());
        r.desk().say = Some(Say::Describe(1));
        let message = r.clip.receive(&mut r.scene, prepared, r.now);
        assert_eq!(message, Some(wire::Message::Describe(1, 4, 0)));
        text.set("text".into());
        r.release();
        r.say(Say::Else(Event::Moved));
        assert_eq!(r.told(), ["drag", "motion", "release"]);
        assert_eq!(r.log.take(), ["moved"]);
    }
}
/// The app reads a window, a paste is under way, and the desktop asks what is in the app's own window.
/// All three share a channel.
#[test]
fn a_reader_a_paste_and_a_description_leave_each_other_alone() {
    use super::super::describing::{Asked, Describing, Shown, Target};
    use sumi_exchange::semantics::{Assembler, Node, Role, Snapshot, Surface};
    use wire::Message::{Describe, Described, Read, ReadPart};
    let mut r = Rig::new();
    let (reader, asked, found) = (
        Reader::default(),
        RefCell::new(Vec::new()),
        Rc::new(Cell::new(0)),
    );
    let turns = |now| {
        let send = |m: &wire::Message| {
            asked.borrow_mut().push(m.clone());
            true
        };
        for _ in 0..3 {
            let desktop = reading::Desktop {
                session: 1,
                send: &send,
                unread: &|| false,
            };
            reader.turn(now, Some(desktop))
        }
    };
    let hears = |r: &mut Rig, answer: &wire::Message| {
        r.desk().say = Some(Say::Read(answer.clone()));
        let message = r.clip.receive(&mut r.scene, false, r.now);
        assert_eq!(message.as_ref(), Some(answer));
        reader.receive(message.unwrap());
        turns(r.now)
    };
    let own = Surface {
        session: 1,
        generation: 1,
        window: 4,
    };
    // It is read in two parts at least, and what the app says of itself is kept meanwhile.
    let mut other = Snapshot::new(Surface { window: 9, ..own }, 1);
    other.nodes = vec![Node::new(1, None, Role::Group)];
    other.nodes.extend((2..90).map(|id| Node {
        label: "x".repeat(1_000),
        ..Node::new(id, Some(1), Role::Row)
    }));
    let parts = other.parts().unwrap();
    assert_eq!(parts.len(), 2);
    let mut describing = Describing::default();
    let mut describe = |r: &mut Rig| {
        r.desk().say = Some(Say::Describe(1));
        let message = r.clip.receive(&mut r.scene, false, r.now);
        // The same serial as that of the reader's own request.
        assert_eq!(message, Some(Describe(1, 4, 0)));
        reader.receive(message.unwrap());
        let shown = Shown {
            size: Some((300, HIGH, 1)),
            visible: true,
        };
        let (window, serial, part) = (4, 1, 0);
        let own_window = Target::new(&mut r.scene, 1, (1, 4), shown);
        let question = Asked {
            serial,
            window,
            part,
        };
        let answer = describing.answer(question, [own_window], false, r.now);
        let Described(1, part) = answer else {
            panic!("{answer:?}")
        };
        let own = Assembler::new(own).push(&part).unwrap().unwrap();
        own.nodes.into_iter().find_map(|n| n.value).unwrap()
    };

    let row = WindowRow {
        window: 9,
        generation: 1,
        ..WindowRow::default()
    };
    let out = found.clone();
    reader.read(&row, move |window| out.set(window.unwrap().nodes.len()));
    turns(r.now);
    r.letters("a");
    r.desktop(PASTE);
    r.letters("b");
    let (keys, waits_until) = (r.asked(), r.clip.deadline());
    hears(&mut r, &ReadPart(1, parts[0].clone()));
    assert_eq!(describe(&mut r), "a");
    // Neither runs what waits for the paste.
    r.turns();
    assert_eq!(r.text(), "a");
    assert!(r.clip.holds());
    assert_eq!((r.asked(), r.clip.deadline()), (keys, waits_until));
    // Nor does the paste end the reading.
    let until = reader.deadline(false);
    r.say(Say::Yes);
    assert_eq!(r.text(), "asumib");
    assert_eq!((found.get(), reader.deadline(false)), (0, until));
    assert_eq!(describe(&mut r), "asumib");
    hears(&mut r, &ReadPart(1, parts[1].clone()));
    assert_eq!(found.get(), 89);
    assert_eq!(*asked.borrow(), [Read(1, 9, 0), Read(1, 9, 1)]);
    assert!(r.nothing_waits());
}
