//! Kokoro's window, used as a person does: by keys, by clicks, and by what is on the screen.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use kami::keys::{ESCAPE, HOME, MENU, RETURN, SHIFT, SPACE, TAB};
use kami::prelude::{Button, Row, Text};
use kami::{At, Canvas, Format, Rect, Scene, Sheet};
use sumi::lifecycle::Event;

use super::any_order::{Dice, change, twin};
use super::*;
use crate::view::{
    AGAIN as READ, ASK, BOXES, COUNT, FIELD, GOING, LABELED, LABELS, NEW, NOTICE, PARTS, SHOW,
    SMALL, STOP, TALK, TEXTS, TO, TOO_SMALL,
};
use crate::{Heard, Window, view};

type Change = fn(&mut Rig);
type End = fn(&mut Rig, Ticket);

/// The window with its desktop and a person. What the person does is on the screen at once, but for
/// the calls that say otherwise.
pub(super) struct Rig {
    pub window: Window,
    sheet: Sheet,
    /// The last picture.
    pub pixels: Vec<u32>,
    pub scene: Scene,
    /// Has what the windows and the models are. Its own Kokoro is not used.
    pub desk: Desk,
    looks: Rc<RefCell<VecDeque<Act>>>,
    /// Every act of a look so far.
    looked: Vec<String>,
    size: (u32, u32),
    pub now: Instant,
    /// Of the desktop. A [`key`](Rig::key) and a [`click`](Rig::click) come after the person has read
    /// what there is, and the others at once.
    clock: Duration,
}

/// What the window tells of itself.
pub fn nodes(rig: &mut Rig) -> Vec<Node> {
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    rig.scene.describe(window).unwrap().nodes
}

impl Rig {
    pub fn new(desk: Desk) -> Rig {
        Rig::with_sheet(desk, Sheet::default(), (640, 480))
    }

    /// Kokoro waits at the top of a desktop that is so wide.
    pub fn panel(desk: Desk, width: u32) -> Rig {
        Rig::with_sheet(desk, Sheet::without_desktop(), (width, 34))
    }

    fn with_sheet(desk: Desk, sheet: Sheet, size: (u32, u32)) -> Rig {
        let looks = Rc::<RefCell<VecDeque<Act>>>::default();
        let all = looks.clone();
        let window =
            Window::with_sheet(sheet.clone(), move |_, act| all.borrow_mut().push_back(act));
        window.draws(FIXED);
        let drawn = window.clone();
        let mut scene = Scene::new(move |env| view(&drawn, env));
        for command in crate::commands() {
            scene.register(command).unwrap();
        }
        let mut rig = Rig {
            window,
            sheet,
            pixels: Vec::new(),
            scene,
            desk,
            looks,
            looked: Vec::new(),
            size,
            now: Instant::now(),
            clock: Duration::ZERO,
        };
        let (width, height) = rig.size;
        rig.resize(width, height);
        rig
    }

    /// The edge moves here, and stands still.
    pub fn moves(&mut self, at: At) {
        self.slides(at);
        self.sheet.stands_still();
        self.draw();
    }

    /// The person chooses Kokoro in the launcher, and it comes down. Says where to.
    pub fn chosen(&mut self) -> Option<At> {
        self.sheet.is_chosen();
        let to = self.follows();
        self.opens();
        to
    }

    /// The edge moves here, and is still on its way.
    pub fn slides(&mut self, at: At) {
        self.sheet.moves_to(at);
        let high = match at {
            At::Closed => 34,
            At::Runner(high) | At::Conversation(high) => high,
            At::Window => 480,
        };
        self.resize(self.size.0, high);
    }

    /// It stands still, and there is no picture of that yet.
    pub fn stands(&mut self) {
        self.sheet.stands_still();
    }

    /// The `×` of the first label from this one on.
    pub fn click_cross(&mut self, from: u64) {
        self.after(500);
        let key = (from..).find(|key| self.there(*key)).unwrap();
        let r = self.place(key);
        let at = (r.x + r.w as i32 - 12, r.y + r.h as i32 / 2);
        self.mouse(at, true);
        self.mouse(at, false);
        self.draw();
    }

    /// Does what Kokoro asked of the desktop, and says what that was.
    pub fn follows(&mut self) -> Option<At> {
        let to = self.sheet.asked_for();
        if let Some(to) = to {
            self.moves(to);
        }
        to
    }

    pub fn at(&self) -> At {
        self.sheet.at()
    }

    pub fn asked_for(&self) -> Option<At> {
        self.sheet.asked_for()
    }

    pub fn says_started(&self) -> bool {
        self.sheet.says_started()
    }

    pub fn has_key(&self) -> bool {
        self.sheet.has_key()
    }

    pub fn presses_terminal_key(&self) {
        self.sheet.terminal_key();
    }

    /// The height that the runner needs.
    pub fn high(&self) -> u32 {
        self.sheet.runner_height()
    }

    /// A question is on its way.
    pub fn asks(&self) -> bool {
        self.window.face().runs
    }

    /// As [`key`](Rig::key) and [`click`](Rig::click), but at once: Enter in the field, or a click on
    /// **Ask**.
    pub fn press_now(&mut self, key: u64) {
        if key == FIELD {
            self.scene.key(RETURN, 0, false);
        } else {
            let at = self.middle(key);
            self.mouse(at, true);
            self.mouse(at, false);
        }
        self.draw();
    }

    pub fn place(&self, key: u64) -> Rect {
        place(self, key)
    }

    /// Whether this is there, and nothing of it is cut off.
    pub fn whole(&self, key: u64) -> bool {
        let id = self.scene.id(key);
        id.is_some_and(|id| self.scene.tree().saw_whole(id))
    }

    /// Kokoro has the keys now, and looks.
    pub fn opens(&mut self) {
        self.window.event(&Event::DidBecomeActive);
        self.run();
    }

    /// After Kokoro came to the front and has looked.
    fn opened() -> Rig {
        Rig::with(vec![])
    }

    /// The same, and the model answers with each of these.
    fn with(answers: Vec<Vec<sumi_ai::Result<Piece>>>) -> Rig {
        let mut rig = Rig::new(answers.into_iter().fold(Desk::new(), Desk::answers));
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        rig
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = (width, height);
        self.window.event(&Event::DidResize {
            serial: 2,
            width,
            height,
        });
        self.draw();
    }

    /// The next picture, and the texts in it.
    pub fn draw(&mut self) -> Vec<String> {
        self.window.turn(self.now);
        // Whatever says so holds the next Enter up until it can be read, and nobody says it twice.
        let face = self.window.face();
        let times = face.notice.matches("Press Enter").count();
        assert!(times <= 1, "{}", face.notice);
        assert!(times == 0 || face.consent, "{}", face.notice);
        let (w, h) = self.size;
        self.scene.set_time(self.clock);
        self.scene.update(w, h, 1).unwrap();
        self.pixels = vec![0; (w * h) as usize];
        let mut canvas =
            Canvas::new(&mut self.pixels, w, h, w as usize, 1, Format::Opaque).unwrap();
        self.scene.paint(&mut canvas, true).unwrap();
        self.scene.tree().drawn()
    }

    pub fn sees(&mut self, text: &str) -> bool {
        self.draw().iter().any(|line| line.contains(text))
    }

    /// Answers one act of a look.
    pub fn look(&mut self) -> bool {
        let Some(act) = self.looks.borrow_mut().pop_front() else {
            return false;
        };
        self.looked.push(format!("{act:?}"));
        match act {
            Act::ListWindows(ticket)
            | Act::Run {
                ticket,
                what: Wants::Windows,
            } => {
                self.window.windows(ticket, self.desk.rows.clone());
            }
            Act::Read(ticket, row)
            | Act::Run {
                ticket,
                what: Wants::Inside(row),
            } => {
                let mut all = self.desk.inside.iter();
                let inside = all.find(|(window, _)| *window == row.window);
                let inside = inside.unwrap().1.clone();
                self.window.read(ticket, inside.map(|i| i.snapshot(&row)));
            }
            Act::Run {
                ticket,
                what: Wants::Found(row, query),
            } => {
                let found = self.desk.finds(&row, &query);
                self.window.searched(ticket, found);
            }
            _ => panic!("a look is only for windows"),
        }
        true
    }

    /// Does what is to be done, until there is nothing. The picture comes after that.
    fn work(&mut self) {
        loop {
            while self.look() {}
            let Some(job) = self.window.job() else {
                break;
            };
            let ticket = job.ticket();
            let mut all = Vec::new();
            self.desk.fake = std::mem::take(&mut self.desk.fake).with_models(
                self.desk
                    .models
                    .as_ref()
                    .map_or(vec![], |l| l.models.clone()),
            );
            job.run(&self.desk.fake, |heard| {
                all.push(heard);
                true
            });
            for heard in all {
                self.window.heard(ticket, heard);
            }
            self.window.done(ticket);
        }
    }

    pub fn run(&mut self) {
        self.work();
        self.draw();
    }

    /// So much time goes by.
    pub fn after(&mut self, ms: u64) {
        self.clock += Duration::from_millis(ms);
        self.scene.set_time(self.clock);
    }

    /// Presses a key, and draws.
    pub fn key(&mut self, code: u16) {
        self.after(500);
        self.scene.key(code, 0, false);
        self.draw();
    }

    pub fn types(&mut self, words: &str) {
        self.scene.commit_text(words);
        self.draw();
    }

    /// Asks this, and has the answer.
    pub fn ask(&mut self, words: &str) {
        self.types(words);
        self.key(RETURN);
        self.run();
    }

    /// As [`ask`](Rig::ask), but the question is only taken by the thread, and has no answer yet.
    pub fn ask_only(&mut self, words: &str) -> crate::Job {
        self.types(words);
        self.key(RETURN);
        self.takes()
    }

    /// The rest of [`ask_only`](Rig::ask_only), after Enter.
    pub fn takes(&mut self) -> crate::Job {
        while self.look() {}
        let models = self.window.job().unwrap();
        let ticket = models.ticket();
        let mut heard = None;
        models.run(&self.desk.fake, |its| {
            heard = Some(its);
            true
        });
        self.window.heard(ticket, heard.unwrap());
        self.window.done(ticket);
        self.draw();
        self.window.job().unwrap()
    }

    pub fn hears(&mut self, ticket: Ticket, piece: sumi_ai::Result<Piece>) {
        self.window
            .heard(ticket, Heard(crate::work::What::Piece(piece)));
        self.draw();
    }

    /// The key of what has the focus, one of these.
    fn focus(&self) -> u64 {
        let all = [
            FIELD,
            ASK,
            STOP,
            SHOW,
            READ,
            NEW,
            TALK,
            LABELS,
            LABELS + 1,
            LABELS + 2,
        ];
        let focus = self.scene.focused().expect("nothing has the focus");
        let its = all
            .into_iter()
            .find(|key| self.scene.id(*key) == Some(focus));
        its.expect("something else has the focus")
    }

    pub fn go_to(&mut self, key: u64) {
        for _ in 0..20 {
            if self.scene.focused() == self.scene.id(key) {
                return;
            }
            self.key(TAB);
        }
        panic!("Tab does not get to {key}")
    }

    /// The first box that Tab comes to.
    fn go_to_box(&mut self) {
        for _ in 0..20 {
            let focus = self.scene.focused().unwrap();
            let role = nodes(self).iter().find(|n| n.focused).map(|n| n.role);
            if role == Some(Role::Checkbox) {
                return;
            }
            self.key(TAB);
            assert_ne!(self.scene.focused(), Some(focus));
        }
        panic!("Tab does not get to a box")
    }

    pub fn there(&self, key: u64) -> bool {
        self.scene.id(key).is_some()
    }

    /// To the beginning of an area that has a bar.
    fn scroll_to_top(&mut self, area: u64) {
        let area = self.scene.id(area).unwrap();
        self.scene.focus(area).unwrap();
        self.key(HOME)
    }

    fn middle(&self, key: u64) -> (i32, i32) {
        let r = self
            .scene
            .tree()
            .bounds(self.scene.id(key).unwrap())
            .unwrap();
        (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
    }

    pub fn mouse(&mut self, at: (i32, i32), down: bool) {
        self.scene.pointer(at.0, at.1, false, down).unwrap();
    }

    pub fn click(&mut self, key: u64) {
        self.after(500);
        let at = self.middle(key);
        self.mouse(at, true);
        self.mouse(at, false);
        self.draw();
    }

    /// Between a name and what was said. On a text the click would be for that text.
    fn click_beside_a_text(&mut self) {
        self.after(500);
        let answer = self.scene.id(TEXTS + 1).unwrap();
        let left = self.scene.tree().bounds(answer).unwrap().x;
        let at = (left - 2, self.middle(TALK).1);
        self.mouse(at, true);
        self.mouse(at, false);
        self.draw();
    }

    pub fn field(&self) -> String {
        self.window.field().get()
    }

    pub fn asked(&self) -> usize {
        self.desk.fake.asked().len()
    }

    pub fn labels(&self) -> Vec<String> {
        let face = self.window.face();
        face.labels.iter().map(|label| label.text.clone()).collect()
    }
}

#[test]
fn kokoro_works_by_keys_alone() {
    let mut rig = Rig::with(vec![vec![text("Two orders."), END]]);
    // The field first, then as extra point 9 has it.
    assert_eq!(rig.focus(), FIELD);
    let mut order = vec![];
    for _ in 0..7 {
        rig.key(TAB);
        order.push(rig.focus());
    }
    assert_eq!(
        order,
        [ASK, LABELS, LABELS + 1, SHOW, READ, NEW, FIELD],
        "{:?}",
        rig.labels()
    );
    rig.scene.key(TAB, SHIFT, false);
    assert_eq!(rig.focus(), NEW);
    // The labels and the buttons are in one row if there is room.
    let [label, show] = [LABELS, SHOW].map(|key| rig.middle(key).1);
    assert_eq!(label, show);

    // Take away the names of the other windows.
    rig.go_to(LABELS + 1);
    rig.key(RETURN);
    assert_eq!(rig.labels(), ["Print Shop – Orders, 2 selected ×"]);
    assert_eq!(rig.focus(), FIELD);

    // Show, and add a window with the box.
    rig.go_to(SHOW);
    rig.key(SPACE);
    assert!(rig.sees("Edit – notes.txt"));
    let first = rig.labels();
    rig.go_to_box();
    rig.key(SPACE);
    rig.run();
    assert_eq!(first.len(), 1);
    assert_eq!(rig.labels()[1], "Edit – notes.txt, text selected ×");

    // Ask with the button, and begin anew.
    rig.go_to(FIELD);
    rig.types("Which?");
    rig.key(TAB);
    rig.key(RETURN);
    rig.run();
    assert_eq!((rig.asked(), rig.field().as_str()), (1, ""));
    assert!(rig.sees("Two orders."));
    rig.go_to(NEW);
    rig.key(SPACE);
    rig.run();
    assert!(!rig.sees("Two orders."));
}

#[test]
fn show_opens_exactly_what_goes() {
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.resize(800, 2000);
    let going = rig.window.face().going.text.to_string();
    assert!(going.contains("1042"));
    assert!(!rig.there(GOING));
    rig.click(SHOW);
    let solid = |text: &str| text.split_whitespace().collect::<String>();
    let drawn = solid(&rig.draw().concat());
    assert!(drawn.contains(&solid(&going)));
    // The rules go too, so they are there to be read.
    assert!(drawn.contains(&solid(RULES.text())));
    rig.click(FIELD);
    rig.ask("Which?");
    assert_eq!(turns(&rig.desk.fake.asked()[0]), alone(&going, "Which?"));
    rig.click(SHOW);
    assert!(!rig.there(GOING));
}

#[test]
fn read_again_is_one_button() {
    let mut rig = Rig::opened();
    let named = |rig: &mut Rig| {
        let drawn = rig.draw();
        drawn.iter().filter(|text| *text == "Read again").count()
    };
    assert_eq!(named(&mut rig), 1);
    rig.looked.clear();
    rig.click(READ);
    rig.run();
    assert_eq!(rig.looked, ["ListWindows", "Read"]);
    assert_eq!((named(&mut rig), rig.asked()), (1, 0));
}

/// The question, a piece and the end, and where the two buttons are meanwhile.
#[test]
fn stop_has_a_row_of_its_own_from_the_question_to_the_end() {
    let mut rig = Rig::opened();
    assert!(!rig.there(STOP));
    let before = [ASK, FIELD, LABELS, SHOW, NEW].map(|key| place(&rig, key).y);
    rig.types("Which?");
    rig.key(RETURN);
    // Nothing went yet.
    assert!(rig.there(STOP) && rig.sees("Looking at the windows…"));
    rig.key(ESCAPE);
    rig.run();
    assert!(!rig.there(STOP));
    rig.window.field().set(String::new());
    let job = rig.ask_only("Which?");
    assert!(rig.there(STOP) && rig.sees("Waiting for the model: 0 s"));
    rig.hears(job.ticket(), text("Two"));
    assert!(rig.there(STOP) && rig.sees("Kokoro is answering."));
    let while_it_runs = [ASK, FIELD, LABELS, SHOW, NEW].map(|key| place(&rig, key).y);
    // A text is not as high as a button.
    let mut moved = before.iter().zip(while_it_runs);
    assert!(moved.all(|(a, b)| (a - b).abs() <= 1));
    assert!(place(&rig, STOP).y < place(&rig, LABELS).y);
    rig.hears(job.ticket(), END);
    assert!(!rig.there(STOP) && !rig.sees("Kokoro is answering."));
}

/// Everything that can be pressed is in the window, whole.
fn all_in_view(rig: &mut Rig) {
    rig.draw();
    for key in [FIELD, ASK, SHOW, READ, NEW] {
        in_the_window(rig, key);
    }
    if rig.window.face().runs {
        in_the_window(rig, STOP);
    }
}

#[test]
fn labels_from_hostile_titles_do_not_close_the_window() {
    let titles = [
        "W".repeat(5000),
        "漢".repeat(5000),
        "a, b, 9 selected × ".repeat(300),
        "line\nline\n\u{202e}evil ×".into(),
        "m".repeat(40),
        "i".repeat(5000),
        String::new(),
    ];
    for title in &titles {
        for (width, height) in [(320, 240), (640, 480), (800, 600)] {
            let mut desk = Desk::new();
            for row in desk.rows() {
                row.title.clone_from(title);
                row.app.clone_from(title);
            }
            let mut rig = Rig::new(desk);
            rig.resize(width, height);
            rig.window.event(&Event::DidBecomeActive);
            rig.run();
            all_in_view(&mut rig);
            let label = rig.scene.tree().bounds(rig.scene.id(LABELS).unwrap());
            let r = label.unwrap();
            assert!(r.x + r.w as i32 <= width as i32, "{r:?} in {width}");
            // It still says how much goes, and that it can be taken away.
            assert!(rig.sees(", 2 selected ×"));
            let drawn = rig.draw();
            assert!(drawn.iter().all(|line| !line.contains('\n')));
            // The whole name is in what Show opens, but that too leaves the rest where it is.
            rig.click(SHOW);
            all_in_view(&mut rig);
            rig.click(LABELS);
            assert_eq!(rig.labels(), ["2 window names ×"]);
        }
    }
}

/// The window is made before anything is measured, so the two are compared here.
#[test]
fn a_text_is_never_wider_than_the_window_reckons_with() {
    let others = "×…–—éßñÄŁжЩюж漢한あ👩�€“";
    for c in (' '..='~').chain(others.chars()) {
        let mut desk = Desk::new();
        desk.rows().truncate(1);
        desk.rows()[0].title = format!("a{}a", String::from(c).repeat(200));
        let mut rig = Rig::new(desk);
        for width in [200, 320, 640] {
            rig.resize(width, 480);
            rig.window.event(&Event::DidBecomeActive);
            rig.run();
            let drawn = rig.draw();
            let label = drawn.into_iter().find(|text| text.ends_with('×')).unwrap();
            // Alone in a row it is as wide as it wants to be.
            let mut alone = Scene::new(move |_| {
                Row::new((
                    Button::new(label.clone(), || {}).key(1),
                    Text::new("").grow(1),
                ))
            });
            alone.update(4000, 100, 1).unwrap();
            let wants = alone.tree().bounds(alone.id(1).unwrap()).unwrap().w;
            assert!(wants <= width - 12, "{c:?}: {wants} in {width}");
        }
    }
}

/// Also if there are many windows, and each has something to say.
#[test]
fn many_labels_and_a_long_notice_scroll_and_push_nothing_out() {
    // A list has no more.
    let many = sumi_proto::window::desktop::WINDOWS as u64;
    let long = "with a long name ".repeat(3);
    let mut desk = Desk::new();
    desk.rows = Ok((1..=many)
        .map(|n| row(n, &format!("A program {n} {long}"), "with a title"))
        .collect());
    desk.inside = (1..=many).map(|n| (n, Err(ReadError::NoAnswer))).collect();
    let mut rig = Rig::new(desk);
    for size in [(320, 240), (640, 480)] {
        rig.resize(size.0, size.1);
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        for window in 2..=many {
            rig.window.tick(window).unwrap().set(true);
            rig.window.turn(rig.now);
            rig.run();
        }
        assert_eq!(rig.labels().len() as u64, many);
        // The notice names each window that cannot be read, and that is too much for the low one.
        assert_eq!(rig.there(TOO_SMALL), size.1 == 240);
        if rig.there(TOO_SMALL) {
            in_the_window(&rig, FIELD);
            rig.go_to(NEW);
            rig.key(RETURN);
        } else {
            all_in_view(&mut rig);
            rig.click(SHOW);
            all_in_view(&mut rig);
            rig.click(SHOW);
            rig.click(NEW);
        }
        rig.run();
    }
}

/// With letters of this size, and this much room around them.
fn letters(rig: &mut Rig, ui: u8, mono: u8, spacing: u8) {
    let env = Rc::<RefCell<Option<kami::Environment>>>::default();
    let its = env.clone();
    let mut any = Scene::new(move |env| {
        its.replace(Some(env.clone()));
        Text::new("")
    });
    any.update(100, 100, 1).unwrap();
    let mut env = env.take().unwrap();
    env.theme.ui_size = ui;
    env.theme.mono_size = mono;
    env.theme.spacing = spacing;
    rig.scene.environment(Rc::new(env));
}

fn place(rig: &Rig, key: u64) -> Rect {
    let id = rig.scene.id(key).unwrap();
    rig.scene.tree().bounds(id).unwrap()
}

fn in_the_window(rig: &Rig, key: u64) {
    let (w, h) = (rig.size.0 as i32, rig.size.1 as i32);
    let r = place(rig, key);
    let whole = r.x >= 0 && r.y >= 0 && r.x + r.w as i32 <= w && r.y + r.h as i32 <= h;
    // Its place ends where it is cut off, so that alone does not tell.
    let id = rig.scene.id(key).unwrap();
    let whole = whole && rig.scene.tree().saw_whole(id);
    assert!(whole && r.w > 15 && r.h > 10, "{key}: {r:?} in {w} x {h}");
}

/// Many windows with something to say, a place with a long name, and **Show**.
fn full() -> Rig {
    let many = sumi_proto::window::desktop::WINDOWS as u64;
    let mut desk = Desk::new();
    desk.rows = Ok((1..=many)
        .map(|n| row(n, &format!("A program {n}"), "with a title that is long"))
        .collect());
    desk.inside = (1..=many).map(|n| (n, Err(ReadError::NoAnswer))).collect();
    let place = "a computer with a long name ".repeat(5);
    desk.models = Ok(listing(model("mac", Place::Another(place))));
    let mut rig = Rig::new(desk);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    for window in 2..=many {
        rig.window.tick(window).unwrap().set(true);
        rig.window.turn(rig.now);
        rig.run();
    }
    rig.window.show();
    rig
}

/// A window has at least 160 x 100 pixels.
#[test]
fn the_field_is_in_the_window_at_every_size_and_what_has_to_be_seen_before_enter() {
    let sizes = [160, 210, 230, 320, 640].into_iter().flat_map(|width| {
        let heights = (100..330).step_by(10).chain([400, 480, 600, 900]);
        heights.map(move |height| (width, height))
    });
    let sizes: Vec<_> = sizes.collect();
    let (mut asks, mut refuses, mut counts) = (0, 0, 0);
    for (ui, mono, spacing) in [
        (13, 13, 4),
        (10, 10, 2),
        (18, 18, 6),
        (10, 24, 2),
        (18, 10, 2),
        (18, 13, 10),
        (13, 22, 10),
    ] {
        for full in [false, true] {
            let mut rig = if full { self::full() } else { Rig::opened() };
            letters(&mut rig, ui, mono, spacing);
            for size in &sizes {
                rig.resize(size.0, size.1);
                in_the_window(&rig, FIELD);
                // If it has no room beside the field, there is no button, and nothing is cut off.
                if rig.there(ASK) {
                    in_the_window(&rig, ASK);
                } else {
                    assert!(size.0 <= 230 && (mono > 13 || ui > 13) && rig.there(TOO_SMALL));
                }
                rig.window.field().set("Which?".into());
                rig.draw();
                let small = rig.there(TOO_SMALL);
                if !small {
                    in_the_window(&rig, TO);
                    if rig.there(COUNT) {
                        in_the_window(&rig, COUNT);
                        let drawn = rig.draw();
                        let count = format!("{} things", rig.window.face().labels.len());
                        assert!(drawn.iter().any(|t| t.contains(&count)), "{size:?}");
                        counts += 1;
                    } else {
                        for label in &rig.window.face().labels {
                            in_the_window(&rig, LABELS + label.key);
                        }
                    }
                }
                rig.key(RETURN);
                assert_eq!(rig.window.face().runs, !small, "{size:?} {ui} {full}");
                if small {
                    assert!(rig.there(SMALL));
                    refuses += 1;
                    // Not by the button either.
                    if rig.there(ASK) {
                        rig.click(ASK);
                    }
                    assert!(!rig.window.face().runs);
                    continue;
                }
                asks += 1;
                // Escape gives the words back.
                in_the_window(&rig, FIELD);
                in_the_window(&rig, STOP);
                rig.key(ESCAPE);
                rig.run();
            }
        }
    }
    assert!(
        asks > 100 && refuses > 100 && counts > 10,
        "{asks} {refuses} {counts}"
    );
}

/// Where one pixel decides, and with a label that is wider than the window however short its name is.
#[test]
fn the_window_is_never_called_large_enough_too_early() {
    let mut rig = Rig::opened();
    letters(&mut rig, 10, 24, 2);
    rig.ask_only("Which?");
    let mut small = 0;
    for height in 100..200 {
        rig.resize(320, height);
        in_the_window(&rig, FIELD);
        in_the_window(&rig, STOP);
        small += usize::from(rig.there(SMALL));
    }
    assert!((1..100).contains(&small), "{small}");

    let mut desk = Desk::new();
    desk.set(1, Err(ReadError::NoAnswer));
    desk.rows().truncate(1);
    let mut rig = Rig::new(desk);
    letters(&mut rig, 18, 10, 2);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    rig.types("Which?");
    rig.resize(160, 900);
    assert!(rig.there(COUNT));
    in_the_window(&rig, COUNT);
    rig.key(RETURN);
    assert!(rig.window.face().runs);
}

/// **Stop** too, so it is in the area at the top if the letters are so large that only the field has
/// room.
#[test]
fn a_question_that_runs_can_be_stopped_in_every_window() {
    for (ui, spacing) in [(13, 4), (18, 6), (18, 10)] {
        let mut rig = Rig::opened();
        letters(&mut rig, ui, ui, spacing);
        rig.draw();
        rig.ask_only("Which?");
        rig.resize(160, 100);
        in_the_window(&rig, FIELD);
        let r = place(&rig, STOP);
        assert!(r.y + 10 < 100 && r.x >= 0, "{r:?}");
        rig.click(STOP);
        assert!(!rig.window.face().runs, "{ui} {spacing}");
    }
}

#[test]
fn a_small_window_asks_nothing_and_has_everything_in_one_area() {
    let mut rig = Rig::with(vec![vec![text("Two."), END], vec![text("Three."), END]]);
    rig.ask("Which?");
    rig.desk.models = Ok(listing(server()));
    rig.ask("And now?");
    assert_eq!(rig.asked(), 1);
    for size in [(160, 100), (320, 120), (640, 100), (160, 200)] {
        rig.resize(size.0, size.1);
        rig.key(RETURN);
        rig.click(ASK);
        rig.run();
        assert_eq!(
            (rig.asked(), rig.window.face().runs),
            (1, false),
            "{size:?}"
        );
        assert!(rig.sees("larger"), "{size:?}");
        // The notice begins where the area does, before the conversation.
        let top = place(&rig, SMALL).y;
        // A turn of the wheel passes no line of a text unseen, so it takes some.
        for _ in 0..50 {
            rig.scene.wheel(20, top + 5, -1000).unwrap();
            rig.draw();
        }
        let first = [TOO_SMALL, NOTICE].map(|key| place(&rig, key).y);
        assert!(first.contains(&top));
        let mut seen = String::new();
        for _ in 0..100 {
            seen += &rig.draw().join("|");
            rig.scene.wheel(20, top + 5, 1).unwrap();
        }
        for text in [
            "ask.",
            "Which?",
            "Two.",
            ", 2 selected ×",
            "Show",
            "Read again",
            "New",
            "mac",
        ] {
            assert!(seen.contains(text), "{text} in {size:?}");
        }
        assert!(seen.find("The model") < seen.find("Which?"), "{size:?}");
        // The buttons work by the keys too.
        rig.go_to(SHOW);
        rig.key(RETURN);
        assert!(rig.window.face().open);
        rig.key(RETURN);
        rig.go_to(FIELD);
    }
    // With room for all of it the same question goes.
    rig.resize(320, 240);
    assert!(!rig.there(TOO_SMALL));
    rig.click(FIELD);
    rig.key(RETURN);
    rig.run();
    assert_eq!(rig.asked(), 2);
}

#[test]
fn two_boxes_never_read_the_same() {
    let long = "a title that goes on for much longer than the window is wide ".repeat(3);
    let mut desk = Desk::new();
    desk.rows = Ok((1..=6)
        .map(|n| match n {
            1 => row(1, "Print Shop", "Orders"),
            2 | 3 => row(n, "Edit", "notes.txt"),
            _ => row(n, "Edit", &format!("{long}{n}")),
        })
        .collect());
    desk.inside = (1..=6).map(|n| (n, Err(ReadError::NoAnswer))).collect();
    let mut rig = Rig::new(desk);
    rig.resize(320, 600);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    rig.click(SHOW);
    let drawn = rig.draw();
    assert!(drawn.iter().any(|text| text == "Add all of a window:"));
    let names: Vec<_> = drawn.iter().filter(|t| t.starts_with("Edit – ")).collect();
    assert_eq!(names[..2], ["Edit – notes.txt", "Edit – notes.txt (2)"]);
    assert!(
        names[2].ends_with('…') && names[3].ends_with("… (2)"),
        "{names:?}"
    );
    assert!(names[4].ends_with("… (3)"));
    for n in 2..=6 {
        let r = place(&rig, BOXES + n);
        assert!(r.x + r.w as i32 <= 300, "{r:?}");
    }
}

#[test]
fn read_again_says_that_it_has_to_wait_for_the_answer() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    let looks = rig.looked.len();
    let said = "The windows can be read again when the answer is over.";
    rig.click(READ);
    assert!(rig.sees(said));
    rig.hears(job.ticket(), text("Two."));
    assert!(rig.sees(said) && rig.window.face().runs);
    rig.hears(job.ticket(), END);
    // It is over, so they can.
    assert!(!rig.sees(said));
    rig.click(READ);
    rig.run();
    assert!(!rig.sees(said) && rig.looked.len() > looks);
}

/// The names are in one column, and an answer is nearer to its question than to the next one.
#[test]
fn a_question_and_its_answer_stand_together() {
    let mut rig = Rig::with(vec![vec![text("Two."), END], vec![text("Three."), END]]);
    rig.ask("Which?");
    rig.ask("And now?");
    let all: Vec<_> = (0..4).map(|n| place(&rig, TEXTS + n)).collect();
    assert!(all.iter().all(|r| r.x == all[0].x), "{all:?}");
    let gap = |n: usize| all[n].y - (all[n - 1].y + all[n - 1].h as i32);
    assert_eq!(gap(1), gap(3), "{all:?}");
    assert!(gap(2) >= gap(1) + all[0].h as i32, "{all:?}");
    assert!(all[0].x > 40 && all[0].x < 100);
}

#[test]
fn labels_and_buttons_share_the_rows() {
    let mut rig = Rig::opened();
    rig.resize(320, 240);
    let row = |rig: &Rig, key| rig.middle(key).1;
    assert_eq!(row(&rig, LABELS), row(&rig, SHOW));
    assert_eq!(row(&rig, LABELS + 1), row(&rig, NEW));
    assert_eq!(rig.labels()[0], "Print Shop – Orders, 2 selected ×");
    assert!(rig.sees("Print Shop – Orders, 2 selected ×"));
    // A label is no wider than its text needs.
    assert!(place(&rig, LABELS).w < 250);
    all_in_view(&mut rig);
}

/// The place changes while the person has a finger on Enter.
#[test]
fn enter_and_ask_count_only_for_what_was_drawn() {
    for with_mouse in [false, true] {
        let mut rig = Rig::with(vec![vec![text("Two."), END]]);
        rig.types("Which?");
        let at = rig.middle(ASK);
        let press = |rig: &mut Rig| {
            if with_mouse {
                rig.mouse(at, true);
                rig.mouse(at, false);
            } else {
                rig.scene.key(RETURN, 0, false);
            }
        };
        rig.desk.models = Ok(listing(server()));
        rig.window.event(&Event::DidBecomeActive);
        // All is told, but there is no new picture yet.
        rig.work();
        assert!(rig.window.face().to.contains("A server"));
        press(&mut rig);
        rig.work();
        assert_eq!((rig.asked(), rig.field().as_str()), (0, "Which?"));
        rig.run();
        assert_eq!(rig.asked(), 0);
        assert!(rig.sees("to mac on another computer (A server)"));
        rig.after(500);
        press(&mut rig);
        rig.run();
        assert_eq!(rig.asked(), 1);
    }
}

/// Enter in the field and on **Ask**, and a click.
const PRESSES: [(&str, Change); 4] = [
    ("Enter in the field", |rig| rig.scene.key(RETURN, 0, false)),
    ("Enter on Ask", |rig| {
        let ask = rig.scene.id(ASK).unwrap();
        rig.scene.focus(ask).unwrap();
        rig.scene.key(RETURN, 0, false)
    }),
    ("Space on Ask", |rig| {
        let ask = rig.scene.id(ASK).unwrap();
        rig.scene.focus(ask).unwrap();
        rig.scene.key(SPACE, 0, false)
    }),
    ("a click", |rig| {
        let at = rig.middle(ASK);
        rig.mouse(at, true);
        rig.mouse(at, false)
    }),
];

/// All that says "Press Enter again to ask.", or that the next Enter agrees to.
const NOTICES: [(&str, Change); 5] = [
    ("the model moved between two clicks", |rig| {
        rig.desk.models = Ok(listing(server()));
        rig.click(ASK);
        assert!(rig.window.face().runs);
        rig.work()
    }),
    ("another selection", |rig| {
        rig.desk.set(1, Ok(Inside::orders(&[7])));
        rig.key(RETURN);
        rig.work()
    }),
    ("the model moved while Kokoro was away", |rig| {
        rig.desk.models = Ok(listing(server()));
        rig.window.event(&Event::DidBecomeActive);
        rig.work()
    }),
    ("Kokoro came to the front while it compared", |rig| {
        rig.key(RETURN);
        rig.window.event(&Event::DidBecomeActive);
        rig.work()
    }),
    ("after Stop", |rig| {
        rig.key(RETURN);
        rig.go_to(STOP);
        rig.key(RETURN);
        rig.run();
        rig.scene.key(RETURN, 0, false)
    }),
];

/// The second click of a double click, or a finger that is still tapping.
#[test]
fn a_press_agrees_only_to_a_notice_that_could_be_read() {
    for (notice, brings) in NOTICES {
        for (press, presses) in PRESSES {
            let what = format!("{notice}, {press}");
            let mut rig = Rig::with(vec![vec![text("Two."), END]]);
            rig.types("Which?");
            brings(&mut rig);
            let asked = rig.asked();
            let there = rig.window.face().notice.clone();
            assert!(!there.is_empty() && !rig.window.face().runs, "{what}");
            // The time counts from its first picture, not from when Kokoro found it.
            rig.after(3000);
            rig.draw();
            let version = rig.window.version();
            // Someone who taps on gets through all the same. Other pictures come meanwhile.
            for (ms, at) in [(0, 0), (1, 1), (299, 300), (199, 499)] {
                rig.after(ms);
                presses(&mut rig);
                assert!(!rig.window.face().runs, "{what} at {at}");
                rig.draw();
            }
            let now = (rig.window.version(), rig.field(), rig.asked());
            assert_eq!(now, (version, "Which?".into(), asked), "{what}");
            assert_eq!(rig.window.face().notice, there, "{what}");
            rig.after(1);
            // A key that is held down never does.
            rig.scene.key(RETURN, 0, true);
            assert!(!rig.window.face().runs, "{what}");
            presses(&mut rig);
            assert!(rig.window.face().runs, "{what}");
            rig.run();
            assert_eq!(rig.asked(), asked + 1, "{what}");
        }
    }
}

/// The notice says something else before the person could agree to the first one.
#[test]
fn a_notice_that_changes_has_a_time_of_its_own() {
    for (press, presses) in PRESSES {
        let mut rig = Rig::with(vec![vec![text("Two."), END]]);
        rig.types("Which?");
        NOTICES[1].1(&mut rig);
        rig.draw();
        let first = rig.window.face().notice.clone();
        rig.after(300);
        rig.desk.models = Ok(listing(server()));
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        assert_ne!(rig.window.face().notice, first);
        for (ms, counts) in [(200, false), (299, false), (1, true)] {
            rig.after(ms);
            presses(&mut rig);
            assert_eq!(rig.window.face().runs, counts, "{press} {ms}");
        }
    }
}

/// The person opens **Show** to see what the notice is about.
#[test]
fn another_change_of_the_window_does_not_begin_the_time_anew() {
    for (press, presses) in PRESSES {
        let mut rig = Rig::with(vec![vec![text("Two."), END]]);
        rig.types("Which?");
        NOTICES[1].1(&mut rig);
        rig.draw();
        let notice = rig.window.face().notice.clone();
        rig.after(300);
        rig.window.show();
        rig.draw();
        assert!(rig.window.face().open && rig.window.face().notice == notice);
        for (ms, counts) in [(199, false), (1, true)] {
            rig.after(ms);
            presses(&mut rig);
            assert_eq!(rig.window.face().runs, counts, "{press} {ms}");
        }
    }
}

/// Each of these makes a look that ends without a notice, and other labels than before.
const LOOKS: [(&str, Change); 3] = [
    ("the first look", |_| {}),
    ("another selection", |rig| {
        rig.desk.set(1, Ok(Inside::orders(&[7])));
        rig.window.again();
    }),
    ("another window in front", |rig| {
        rig.desk.rows().swap(0, 1);
        rig.window.again();
    }),
];

/// These bring a label while everything else stays as it was, and the reading of it takes time.
const NEW_LABELS: [(&str, Change); 2] = [
    ("a notice stands", |rig| {
        NOTICES[2].1(rig);
        rig.run();
        rig.draw();
        rig.after(3000);
        assert!(rig.window.face().consent);
    }),
    // Nothing goes then that did not go before, but it goes twice.
    ("another window looks the same", |rig| {
        let (app, title) = (
            rig.desk.rows()[0].app.clone(),
            rig.desk.rows()[0].title.clone(),
        );
        let twin = &mut rig.desk.rows()[1];
        (twin.app, twin.title) = (app, title);
        for window in [1, 2] {
            rig.desk.set(window, Ok(Inside::orders(&[7])));
        }
        rig.window.again();
        rig.run();
        // Without the names no other label changes.
        let names = rig.window.face().labels.last().unwrap().part;
        rig.window.remove(names);
        rig.after(3000);
    }),
];

#[test]
fn a_new_label_needs_its_time_whatever_else_stands_there() {
    for (what, before) in NEW_LABELS {
        for (press, presses) in PRESSES {
            let what = format!("{what}, {press}");
            let mut rig = Rig::with(vec![vec![text("Two."), END]]);
            rig.types("Which?");
            before(&mut rig);
            let (labels, notice) = (labels_of(&rig), rig.window.face().notice.clone());
            rig.window.tick(2).unwrap().set(true);
            rig.window.turn(rig.now);
            rig.run();
            rig.draw();
            let new = labels_of(&rig);
            let new: Vec<_> = new.iter().filter(|its| !labels.contains(its)).collect();
            assert!(!new.is_empty(), "{what}");
            if notice.is_empty() {
                let text = |its: &(u64, String)| its.1.clone();
                assert_eq!(new.len(), 1, "{what}");
                assert_eq!(text(new[0]), text(&labels[0]), "{what}");
            }
            assert_eq!(rig.window.face().notice, notice, "{what}");
            for ms in [0, 1, 498] {
                rig.after(ms);
                presses(&mut rig);
                assert!(!rig.window.face().runs, "{what} {ms}");
                rig.draw();
            }
            rig.after(1);
            presses(&mut rig);
            assert!(rig.window.face().runs, "{what}");
        }
    }
}

/// Nothing asks for another Enter here, so the labels alone say what would go.
#[test]
fn a_press_sends_only_labels_that_could_be_read() {
    for (look, looks) in LOOKS {
        for (press, presses) in PRESSES {
            for height in [480, 250, 190] {
                let what = format!("{look}, {press}, {height}");
                let mut rig = Rig::new(Desk::new().answers(vec![text("Two."), END]));
                letters(&mut rig, 13, 13, 4);
                rig.resize(330, height);
                rig.types("Which?");
                rig.window.event(&Event::DidBecomeActive);
                if look != "the first look" {
                    rig.run();
                    rig.after(3000);
                }
                looks(&mut rig);
                rig.work();
                assert!(rig.window.face().notice.is_empty(), "{what}");
                // The time counts from the picture.
                rig.after(3000);
                rig.draw();
                assert!(!rig.there(TOO_SMALL), "{what}");
                for ms in [0, 1, 298, 200] {
                    rig.after(ms);
                    presses(&mut rig);
                    assert!(!rig.window.face().runs, "{what} {ms}");
                    rig.draw();
                }
                rig.after(1);
                presses(&mut rig);
                assert!(rig.window.face().runs, "{what}");
            }
        }
    }
}

/// Each of these makes a look with other contents. No label says anything that it did not say before.
const SAME_LABELS: [(&str, Change); 3] = [
    ("two other rows", |rig| {
        rig.desk.set(1, Ok(Inside::orders(&[1050, 1051])));
    }),
    ("another title of another window", |rig| {
        rig.desk.rows()[1].title = "Payroll".into();
    }),
    ("two other rows, and the other windows are gone", |rig| {
        rig.desk.rows().truncate(1);
        rig.desk.set(1, Ok(Inside::orders(&[1050, 1051])));
    }),
];

/// "2 selected" can be two others. **Show** has them, and a press that comes at once cannot mean them.
#[test]
fn other_contents_behind_the_same_labels_need_the_same_time() {
    for (look, looks) in SAME_LABELS {
        for (press, presses) in PRESSES {
            let what = format!("{look}, {press}");
            let mut desk = Desk::new().answers(vec![text("Two."), END]);
            desk.set(1, Ok(Inside::orders(&[1042, 1043])));
            let mut rig = Rig::new(desk);
            rig.window.event(&Event::DidBecomeActive);
            rig.run();
            rig.types("Which?");
            rig.after(3000);
            let (before, going) = (labels_of(&rig), rig.window.face().going.clone());
            looks(&mut rig);
            rig.window.again();
            rig.run();
            assert!(labels_of(&rig).iter().all(|its| before.contains(its)));
            assert!(rig.window.face().going != going, "{what}");
            assert!(rig.window.face().notice.is_empty(), "{what}");
            for ms in [0, 1, 498] {
                rig.after(ms);
                presses(&mut rig);
                assert!(!rig.window.face().runs, "{what} {ms}");
                rig.draw();
            }
            rig.after(1);
            presses(&mut rig);
            assert!(rig.window.face().runs, "{what}");
        }
    }
}

/// A clock in the window, and a title with a progress in it. Only what the person does makes Kokoro
/// look, and a press that finds such a change sends what was shown.
#[test]
fn what_changes_by_itself_holds_nothing_up() {
    let mut rig = Rig::with(vec![vec![text("Two."), END]; 5]);
    rig.after(500);
    let (going, looked) = (rig.window.face().going.clone(), rig.looked.len());
    for n in 0..5 {
        let clock = format!("10:0{n}");
        rig.desk.set(
            1,
            Ok(Inside {
                clock,
                ..Inside::orders(&[7])
            }),
        );
        if n == 0 {
            rig.window.again();
            rig.run();
            rig.after(500);
        }
        rig.desk.rows()[1].title = format!("{n} %");
        // Nobody looks because of that, however long it takes.
        let looks = rig.looked.len();
        rig.after(5000);
        rig.run();
        assert_eq!(rig.looked.len(), looks);
        rig.types("Which?");
        rig.scene.key(RETURN, 0, false);
        rig.run();
        assert_eq!(rig.asked(), n + 1);
    }
    assert!(rig.looked.len() > looked && rig.window.face().going != going);
}

/// The labels have no room and scroll. The line says no more than how many there are, but what goes is
/// another window than before.
#[test]
fn a_press_waits_for_the_line_that_stands_for_other_labels() {
    for (press, presses) in PRESSES {
        let mut desk = Desk::new().answers(vec![text("Two."), END]);
        desk.set(1, Err(ReadError::NoAnswer));
        desk.rows().truncate(1);
        let mut rig = Rig::new(desk);
        letters(&mut rig, 18, 10, 2);
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        rig.types("Which?");
        rig.resize(180, 900);
        assert!(rig.there(COUNT) && rig.there(ASK), "{press}");
        rig.after(3000);
        let before = rig.window.face().labels[0].text.clone();
        rig.desk.rows()[0].title = "Invoices".into();
        rig.window.again();
        rig.run();
        assert_ne!(rig.window.face().labels[0].text, before);
        assert!(rig.there(COUNT) && !rig.window.face().consent, "{press}");
        rig.after(499);
        presses(&mut rig);
        assert!(!rig.window.face().runs, "{press}");
        rig.draw();
        rig.after(1);
        presses(&mut rig);
        assert!(rig.window.face().runs, "{press}");
    }
}

/// What the person takes away was read already, and the rest too. So Enter counts with the next picture.
#[test]
fn a_label_that_is_taken_away_holds_nothing_up() {
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.types("Which?");
    rig.after(500);
    let part = rig.window.face().labels[0].part;
    rig.window.remove(part);
    rig.draw();
    rig.scene.key(RETURN, 0, false);
    rig.run();
    assert_eq!(rig.asked(), 1);
}

/// Each of these takes away the label of Edit, and no other label is new.
const REMOVALS: [(&str, Change); 2] = [
    ("the label", |rig| {
        let part = rig.window.face().labels[1].part;
        rig.window.remove(part)
    }),
    ("the box", |rig| rig.window.tick(2).unwrap().set(false)),
];

/// The windows share 64 KiB. What one leaves goes to the other, and nobody has read that yet.
#[test]
fn what_a_removal_makes_room_for_needs_the_same_time() {
    for (removal, removes) in REMOVALS {
        for (press, presses) in PRESSES {
            for (long, more) in [(55, true), (3, false)] {
                let what = format!("{removal}, {press}, {long}");
                let mut desk = Desk::new().answers(vec![text("Two."), END]);
                let orders = Inside::orders(&[1042, 1043]);
                desk.set(1, Ok(Inside { long, ..orders }));
                desk.set(
                    2,
                    Ok(Inside {
                        long: long / 2 + 1,
                        ..Inside::new()
                    }),
                );
                let mut rig = Rig::new(desk);
                rig.window.event(&Event::DidBecomeActive);
                rig.run();
                rig.window.tick(2).unwrap().set(true);
                rig.window.turn(rig.now);
                rig.run();
                // Without the names no label says more when the box is cleared.
                let names = rig.window.face().labels.last().unwrap().part;
                rig.window.remove(names);
                rig.types("Which?");
                rig.after(3000);
                let before = labels_of(&rig);
                let shop = |rig: &Rig| rig.window.face().going.text.matches("xxx\"").count();
                let lines = shop(&rig);
                assert_eq!(before.len(), 2, "{what}");
                removes(&mut rig);
                rig.draw();
                assert_eq!(labels_of(&rig), before[..1], "{what}");
                assert!(rig.window.face().notice.is_empty(), "{what}");
                assert_eq!(shop(&rig) > lines, more, "{what}");
                if more {
                    for ms in [0, 1, 498] {
                        rig.after(ms);
                        presses(&mut rig);
                        assert!(!rig.window.face().runs, "{what} {ms}");
                        rig.draw();
                    }
                    rig.after(1);
                }
                presses(&mut rig);
                assert!(rig.window.face().runs, "{what}");
            }
        }
    }
}

/// The same look again brings the same labels. They have been read.
#[test]
fn a_look_that_changes_nothing_holds_nothing_up() {
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.types("Which?");
    rig.after(500);
    rig.window.again();
    rig.run();
    rig.scene.key(RETURN, 0, false);
    rig.run();
    assert_eq!(rig.asked(), 1);
}

/// In a window of any size and with letters of any size a question goes only if what tells of its
/// windows was whole in view for half a second before, also when it was cut off until then.
#[test]
fn at_every_size_the_labels_are_whole_for_half_a_second_before_a_question() {
    let (mut asks, mut counts, mut refuses) = (0, 0, 0);
    for (ui, mono, spacing) in [(13, 13, 4), (10, 10, 2), (18, 18, 6), (26, 26, 8)] {
        for full in [false, true] {
            let mut rig = if full { self::full() } else { Rig::opened() };
            letters(&mut rig, ui, mono, spacing);
            rig.types("Which?");
            for width in [210, 320, 640, 1280] {
                for height in (100..500).step_by(20).chain([700, 1000]) {
                    let what = format!("{width} x {height}, {ui}, {full}");
                    // Nothing has room here, so nothing was seen before the new size.
                    rig.resize(160, 100);
                    assert!(rig.there(TOO_SMALL), "{what}");
                    rig.after(5000);
                    rig.resize(width, height);
                    rig.after(499);
                    rig.scene.key(RETURN, 0, false);
                    assert!(!rig.window.face().runs, "{what}");
                    rig.draw();
                    rig.after(1);
                    rig.scene.key(RETURN, 0, false);
                    let runs = rig.window.face().runs;
                    assert_eq!(runs, !rig.there(TOO_SMALL), "{what}");
                    if !runs {
                        refuses += 1;
                        continue;
                    }
                    asks += 1;
                    if rig.there(COUNT) {
                        counts += 1;
                        in_the_window(&rig, COUNT);
                    } else {
                        for label in &rig.window.face().labels {
                            in_the_window(&rig, LABELS + label.key);
                        }
                    }
                    rig.draw();
                    rig.key(ESCAPE);
                    rig.run();
                }
            }
        }
    }
    assert!(
        asks > 50 && counts > 5 && refuses > 20,
        "{asks} {counts} {refuses}"
    );
}

/// These tell of what is over. Enter means the question, not them.
#[test]
fn a_notice_that_needs_no_enter_does_not_hold_it_up() {
    let mut rig = Rig::with(vec![vec![END], vec![text("Two."), END]]);
    rig.ask("Which?");
    assert!(rig.sees("The model gave no answer."));
    rig.scene.key(RETURN, 0, false);
    rig.run();
    assert!(rig.sees("Two."));
}

/// Each of these changes what goes, or what the person has to know before.
#[test]
fn a_press_before_the_picture_of_a_change_does_nothing() {
    let changes: [(&str, Change); 4] = [
        ("a label is taken away", |rig| {
            let part = rig.window.face().labels[0].part;
            rig.window.remove(part);
        }),
        ("another selection", |rig| {
            rig.desk.set(1, Ok(Inside::orders(&[7])));
            rig.window.again();
            rig.work();
        }),
        ("a notice", |rig| {
            rig.desk.rows = Err(ReadError::Denied);
            rig.window.again();
            rig.work();
        }),
        ("the words come back", |rig| {
            let window = rig.window.clone();
            window.ask();
            window.stop();
            assert!(!rig.window.face().runs);
        }),
    ];
    for ((what, change), click) in changes.iter().flat_map(|its| [(its, false), (its, true)]) {
        let mut rig = Rig::with(vec![vec![text("Two."), END]]);
        rig.types("Which?");
        let at = rig.middle(ASK);
        change(&mut rig);
        if click {
            rig.mouse(at, true);
            rig.mouse(at, false);
        } else {
            rig.scene.key(RETURN, 0, false);
        }
        rig.work();
        assert_eq!(rig.asked(), 0, "{what} {click}");
        rig.draw();
        if click {
            // It was for the Ask of the old picture, so the keys only came there.
            rig.key(RETURN);
            rig.run();
            assert_eq!(rig.asked(), 0, "{what}");
        }
        rig.key(RETURN);
        rig.run();
        assert_eq!(rig.asked(), 1, "{what} {click}");
    }
    // The person's own words are no such change, however fast they come.
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.after(500);
    rig.scene.commit_text("Which?");
    rig.scene.key(RETURN, 0, false);
    rig.run();
    assert_eq!(rig.asked(), 1);
}

/// A model answers in another thread, piece by piece, and the person presses between two of them.
#[test]
fn stop_works_at_the_first_press_while_pieces_come() {
    let ways: [Change; 3] = [
        |rig| rig.click(STOP),
        |rig| rig.key(ESCAPE),
        |rig| {
            rig.key(TAB);
            rig.key(SPACE)
        },
    ];
    for way in ways {
        let fake = Fake::new()
            .with_models(vec![mac()])
            .answers_then_waits((0..5).map(|n| text(&format!("part {n} "))).collect());
        let mut rig = Rig::new(Desk::new());
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        let job = rig.ask_only("Which?");
        let ticket = job.ticket();
        let (tell, hear): (_, Receiver<Heard>) = channel();
        let asks = thread::spawn(move || job.run(&fake, |heard| tell.send(heard).is_ok()));
        for _ in 0..3 {
            let heard = hear.recv().unwrap();
            rig.window.heard(ticket, heard);
            rig.draw();
        }
        assert!(rig.sees("part 0 part 1 part 2"));
        // The button goes down, a piece comes, and it goes up.
        way(&mut rig);
        assert!(rig.there(ASK));
        // The model waits for ever, so only the stop ends this.
        asks.join().unwrap();
        for heard in hear {
            rig.window.heard(ticket, heard);
        }
        rig.window.done(ticket);
        assert!(!rig.sees("part 3"));
        assert_eq!(rig.focus(), FIELD);
    }
}

/// The four moments at which a person can press **Stop**, or the answer ends by itself.
const MOMENTS: [(&str, End); 4] = [
    ("while Enter is compared", |_, _| {}),
    ("while waiting", |_, _| {}),
    ("while pieces come", |rig, ticket| {
        rig.hears(ticket, text("Two"))
    }),
    ("at the end", |rig, ticket| rig.hears(ticket, text("Two"))),
];

/// A question that is at this moment, and what it needs to end by itself.
fn at_moment(moment: usize) -> (Rig, Option<Ticket>) {
    let mut rig = Rig::with(vec![vec![text("Three."), END]]);
    if moment == 0 {
        rig.types("Which?");
        rig.key(RETURN);
        return (rig, None);
    }
    let ticket = rig.ask_only("Which?").ticket();
    MOMENTS[moment].1(&mut rig, ticket);
    (rig, Some(ticket))
}

/// Another click where the button was, with a picture between the two and without one.
#[test]
fn a_second_click_on_ask_or_stop_sends_nothing() {
    for (moment, (what, _)) in MOMENTS.iter().enumerate() {
        for picture in [false, true] {
            let (mut rig, ticket) = at_moment(moment);
            rig.types("And now?");
            let at = rig.middle(STOP);
            if moment == 3 {
                rig.hears(ticket.unwrap(), END);
            } else {
                rig.mouse(at, true);
                rig.mouse(at, false);
            }
            if picture {
                rig.run();
            }
            for _ in 0..3 {
                rig.mouse(at, true);
                rig.mouse(at, false);
                rig.run();
            }
            assert_eq!((rig.asked(), rig.window.face().runs), (0, false), "{what}");
            assert!(rig.field().ends_with("And now?"), "{what}");
        }
    }
    // The other way round: the second click on Ask stops nothing.
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.types("Which?");
    let at = rig.middle(ASK);
    rig.after(500);
    for _ in 0..3 {
        rig.mouse(at, true);
        rig.mouse(at, false);
        rig.draw();
        assert!(rig.window.face().runs);
    }
    rig.run();
    assert_eq!(rig.asked(), 1);
}

/// The key was for **Stop**, and lands in the field.
#[test]
fn the_first_enter_after_the_focus_fell_into_the_field_only_says_so() {
    for (moment, (what, _)) in MOMENTS.iter().enumerate() {
        for code in [RETURN, SPACE, ESCAPE] {
            let (mut rig, ticket) = at_moment(moment);
            rig.types("And now?");
            rig.go_to(STOP);
            if moment == 3 {
                rig.hears(ticket.unwrap(), END);
            } else {
                rig.key(code);
            }
            assert!(!rig.window.face().runs, "{what}");
            assert_eq!(rig.focus(), FIELD, "{what}");
            rig.run();
            // A key that is held down asks nothing, however long.
            for _ in 0..5 {
                rig.scene.key(RETURN, 0, true);
                rig.draw();
            }
            assert!(!rig.window.face().runs, "{what}");
            rig.key(RETURN);
            assert!(!rig.window.face().runs, "{what}");
            assert!(rig.sees("Press Enter again to ask."), "{what}");
            rig.key(RETURN);
            assert!(rig.window.face().runs, "{what}");
            rig.run();
            assert_eq!(rig.asked(), 1, "{what}");
            assert!(!rig.sees("Press Enter again to ask."), "{what}");
        }
    }
}

/// After that the person has shown that they mean the field, or never left it.
#[test]
fn typing_or_a_click_makes_the_next_enter_count() {
    let ways: [(&str, Change); 4] = [
        ("typing", |rig| {
            rig.go_to(STOP);
            rig.key(RETURN);
            rig.types("!")
        }),
        ("a click into the field", |rig| {
            rig.go_to(STOP);
            rig.key(RETURN);
            rig.click(FIELD)
        }),
        ("Escape in the field", |rig| rig.key(ESCAPE)),
        ("a click on Ask", |rig| {
            rig.go_to(STOP);
            rig.key(RETURN);
            rig.click(ASK);
            rig.key(ESCAPE)
        }),
    ];
    for (what, way) in ways {
        let mut rig = Rig::with(vec![vec![text("Three."), END]]);
        rig.types("Which?");
        rig.key(RETURN);
        way(&mut rig);
        rig.run();
        rig.key(RETURN);
        assert!(rig.window.face().runs, "{what}");
    }
}

/// The button goes down on **Stop** and up elsewhere. Then **Stop** has the focus, and the answer ends.
#[test]
fn a_press_on_stop_that_is_taken_back_leaves_the_focus_there() {
    let mut rig = Rig::with(vec![vec![text("Three."), END]]);
    let job = rig.ask_only("Which?");
    rig.types("And now?");
    let at = rig.middle(STOP);
    rig.mouse(at, true);
    rig.mouse((at.0, 5), false);
    rig.draw();
    assert!(rig.window.face().runs);
    assert_eq!(rig.focus(), STOP);
    rig.hears(job.ticket(), text("Two"));
    rig.hears(job.ticket(), END);
    rig.key(RETURN);
    assert!(!rig.window.face().runs);
    assert!(rig.sees("Press Enter again to ask."));
}

/// The window got narrower, and Kokoro has not heard of it yet. The field can still be seen, but the
/// second label is cut off.
#[test]
fn enter_does_nothing_while_a_label_is_cut_off() {
    let mut rig = Rig::opened();
    rig.types("Which?");
    rig.size = (300, 480);
    rig.draw();
    assert!(place(&rig, FIELD).x < 300 && !rig.there(TOO_SMALL));
    rig.key(RETURN);
    assert!(!rig.window.face().runs);
    rig.size = (640, 480);
    rig.draw();
    rig.key(RETURN);
    assert!(rig.window.face().runs);
}

/// The same for a click. There is only a strip of **Ask** in view then, but that is enough to hit it.
#[test]
fn ask_does_nothing_while_a_label_is_cut_off() {
    let mut met = 0;
    for width in 440..500 {
        let mut rig = Rig::opened();
        letters(&mut rig, 18, 13, 10);
        rig.types("Which?");
        rig.size = (width, 480);
        rig.draw();
        let whole = |key| rig.scene.tree().saw_whole(rig.scene.id(key).unwrap());
        let whole = whole(LABELS) && whole(LABELS + 1) && whole(TO);
        if place(&rig, ASK).w < 3 {
            continue;
        }
        rig.click(ASK);
        assert_eq!(rig.window.face().runs, whole, "{width}");
        met += usize::from(!whole);
    }
    assert!(met > 5, "{met}");
}

#[test]
fn a_label_says_how_to_take_it_away_also_in_a_narrow_window() {
    let mut rig = Rig::opened();
    rig.resize(160, 600);
    let drawn = rig.draw();
    let labels = drawn.iter().filter(|text| text.contains('…'));
    assert!(labels.clone().count() > 0, "{drawn:?}");
    assert!(labels.into_iter().all(|text| text.ends_with('×')));
}

/// The size of the window, and the letters: of texts, of the field, and the space between.
type Layout = ((u32, u32), (u8, u8, u8));

/// Where the rows are divided in different ways.
const LAYOUTS: [Layout; 8] = [
    ((640, 480), (13, 13, 4)),
    ((400, 700), (13, 13, 4)),
    ((320, 240), (13, 13, 4)),
    ((320, 210), (13, 13, 4)),
    ((230, 200), (13, 13, 4)),
    ((160, 100), (13, 13, 4)),
    ((640, 480), (24, 24, 8)),
    ((640, 900), (10, 10, 2)),
];

fn lay_out(rig: &mut Rig, ((width, height), (ui, mono, spacing)): Layout) {
    letters(rig, ui, mono, spacing);
    rig.resize(width, height);
}

/// Return for a label or a button, and the rows are divided anew before it. It is for the same thing
/// then, and never for the question.
#[test]
fn a_new_layout_never_turns_return_into_a_question() {
    let mut met = 0;
    for from in LAYOUTS {
        for to in LAYOUTS {
            for on in [LABELS, LABELS + 1, SHOW, READ, NEW] {
                let what = format!("{on} from {from:?} to {to:?}");
                let mut rig = Rig::with(vec![vec![text("Two."), END]]);
                lay_out(&mut rig, from);
                rig.types("Which?");
                rig.go_to(on);
                let (labels, open) = (rig.labels(), rig.window.face().open);
                let looks = rig.looked.len();
                lay_out(&mut rig, to);
                assert_eq!(rig.focus(), on, "{what}");
                {
                    // Its place can be scrolled away, but not from the one who has it.
                    assert!(place(&rig, on).h > 0, "{what}");
                }
                rig.after(5000);
                rig.draw();
                rig.key(RETURN);
                rig.run();
                assert!(!rig.window.face().runs && rig.asked() == 0, "{what}");
                let did = match on {
                    SHOW => rig.window.face().open != open,
                    READ => rig.looked.len() > looks,
                    NEW => true,
                    _ => rig.labels().len() + 1 == labels.len(),
                };
                assert!(did, "{what}");
                met += 1;
            }
        }
    }
    assert_eq!(met, 320);
}

/// The same for what can not keep the focus: an area, which can be another one or show all it has,
/// and **Ask**, which can have no room. The keys go to the field then.
#[test]
fn a_new_layout_never_loses_the_keys() {
    let mut fell = 0;
    for from in LAYOUTS {
        for to in LAYOUTS {
            for on in [TALK, SMALL, ASK] {
                let what = format!("{on} from {from:?} to {to:?}");
                let answer = vec![text(&"A line of it. ".repeat(40)), END];
                let mut rig = Rig::with(vec![answer, vec![text("Two."), END]]);
                rig.ask("Tell me.");
                lay_out(&mut rig, from);
                rig.types("Which?");
                let Some(id) = rig.scene.id(on) else { continue };
                // Not each of them takes the focus in each window.
                if !(0..20).any(|_| {
                    rig.key(TAB);
                    rig.scene.focused() == Some(id)
                }) {
                    continue;
                }
                lay_out(&mut rig, to);
                rig.after(5000);
                rig.draw();
                assert!(rig.scene.focused().is_some(), "{what}");
                if rig.scene.focused() == Some(id) {
                    continue;
                }
                assert_eq!(rig.focus(), FIELD, "{what}");
                fell += 1;
                rig.key(RETURN);
                assert!(!rig.window.face().runs, "{what}");
                if rig.there(TOO_SMALL) {
                    continue;
                }
                assert!(rig.sees("Press Enter again to ask."), "{what}");
                rig.key(RETURN);
                // The line above took room, and all has to be in view.
                assert!(rig.window.face().runs || rig.there(TOO_SMALL), "{what}");
            }
        }
    }
    assert!(fell > 20, "{fell}");
}

/// **Stop** keeps the focus too, and works.
#[test]
fn stop_works_after_a_new_layout() {
    for from in LAYOUTS {
        for to in LAYOUTS {
            let mut rig = Rig::opened();
            lay_out(&mut rig, from);
            if rig.there(TOO_SMALL) {
                rig.resize(640, 480);
            }
            let job = rig.ask_only("Which?");
            rig.go_to(STOP);
            lay_out(&mut rig, to);
            assert_eq!(rig.focus(), STOP, "from {from:?} to {to:?}");
            rig.key(RETURN);
            assert!(!rig.window.face().runs, "from {from:?} to {to:?}");
            drop(job);
        }
    }
}

/// The desktop has said the new size, or that the letters are others, and there is no picture yet.
#[test]
fn a_press_before_the_picture_of_a_new_size_does_not_ask() {
    let changes: [(&str, Change); 2] = [
        ("a new size", |rig| {
            rig.window.event(&Event::DidResize {
                serial: 2,
                width: 660,
                height: 500,
            })
        }),
        ("new letters", |rig| letters(rig, 14, 14, 4)),
    ];
    for (what, change) in changes {
        for (press, presses) in PRESSES {
            let mut rig = Rig::with(vec![vec![text("Two."), END]]);
            rig.types("Which?");
            rig.after(500);
            change(&mut rig);
            presses(&mut rig);
            assert!(!rig.window.face().runs, "{what}, {press}");
            rig.draw();
            rig.after(500);
            presses(&mut rig);
            assert!(rig.window.face().runs, "{what}, {press}");
        }
    }
}

/// What it says is so: the next Enter asks, wherever the last press was.
#[test]
fn press_enter_again_is_true() {
    let ways: [(&str, Change); 5] = [
        ("Enter in the field", |rig| rig.key(RETURN)),
        ("Enter on Ask", |rig| {
            rig.go_to(ASK);
            rig.key(RETURN)
        }),
        ("Space on Ask", |rig| {
            rig.go_to(ASK);
            rig.key(SPACE)
        }),
        ("a click on Ask", |rig| rig.click(ASK)),
        ("a click on Ask after Show", |rig| {
            rig.go_to(SHOW);
            rig.key(SPACE);
            rig.click(ASK)
        }),
    ];
    for (what, way) in ways {
        for resize in [false, true] {
            let mut rig = Rig::with(vec![vec![text("Two."), END]]);
            rig.types("Which?");
            rig.desk.models = Ok(listing(server()));
            way(&mut rig);
            rig.run();
            assert_eq!(rig.asked(), 0, "{what}");
            assert!(rig.sees("Press Enter again to ask."), "{what}");
            if resize {
                rig.resize(700, 500);
            }
            rig.key(RETURN);
            rig.run();
            assert_eq!(rig.asked(), 1, "{what}, {resize}");
        }
    }
}

/// What tells of the labels in the last picture, if all of it is in view. In another layout it can be
/// another element with the same key, and that has a time of its own.
fn told_in(rig: &Rig) -> Option<u64> {
    let id = [COUNT, LABELED]
        .into_iter()
        .find_map(|key| rig.scene.id(key))?;
    rig.scene.tree().saw_whole(id).then_some(id)
}

fn labels_of(rig: &Rig) -> Vec<(u64, String)> {
    let face = rig.window.face();
    let all = face.labels.iter();
    all.map(|label| (label.key, label.text.clone())).collect()
}

/// Presses in any order, in windows of any size, while things come and go. Three rules hold always.
/// Enter never asks when the keys were for something else and came to the field or to **Ask** by
/// themselves, or by a Tab that was for something else. Enter never agrees to a notice, and never sends
/// a label, before it was there for half a second. And Enter where the person can ask does so, or the
/// window says something new.
#[test]
fn any_presses_in_any_window_ask_only_what_was_meant() {
    let seeds = std::env::var("KOKORO_SEEDS").map_or(200, |seeds| seeds.parse().unwrap());
    let (mut asked, mut fell, mut said, mut early, mut quick) = (0, 0, 0, 0, 0);
    for seed in 0_u64..seeds {
        let mut dice = Dice(seed);
        let mut rig = Rig::with(vec![vec![text(&"Two. ".repeat(60)), END]; 20]);
        // Where the person has put the focus.
        let mut meant = rig.scene.focused();
        let mut can_ask = true;
        // What the last picture showed, and since when its notice was there.
        let mut drawn = rig.window.version();
        let notice_of = |rig: &Rig| (rig.window.face().notice.clone(), rig.scene.id(NOTICE));
        let mut read = (notice_of(&rig), rig.clock);
        // What told of the labels in it, and since when each of them could be read.
        let mut told = told_in(&rig);
        let mut labels = (labels_of(&rig), rig.window.labels(), rig.clock);
        // Whether **Ask** was a button in it, and since when.
        let mut button = (true, rig.clock);
        let mut menu = false;
        let mut log: Vec<(usize, u64)> = Vec::new();
        // What comes next, the last one first.
        let mut plan: Vec<(usize, Option<u64>)> = Vec::new();
        if seed % 2 == 0 {
            rig.window.show();
            rig.draw();
        }
        for _ in 0..40 {
            // A finger that is still tapping, and words for the next question.
            let again = matches!(log.last(), Some((4 | 5, _))) && dice.below(2) == 0;
            let next = plan.pop();
            let again = again && next.is_none();
            let types = !again && next.is_none() && rig.field().is_empty() && dice.below(2) == 0;
            rig.after(match next {
                _ if again => 1,
                Some(_) => [80, 500, 5000][dice.below(3)],
                None => [500, 5000][dice.below(2)],
            });
            let keys = [
                LABELS,
                LABELS + 1,
                SHOW,
                READ,
                NEW,
                ASK,
                FIELD,
                STOP,
                BOXES + 2,
                BOXES + 3,
                // A text in it is what the click is on, and the keys are for the area then.
                TALK,
                PARTS + 6,
            ];
            let on = keys[dice.below(keys.len())];
            let on = next.and_then(|its| its.1).unwrap_or(on);
            let there = rig.there(on) && place(&rig, on).h > 4 && place(&rig, on).w > 4;
            let act = match dice.below(14) {
                _ if next.is_some() => next.unwrap().0,
                _ if again => 4,
                _ if types => 3,
                act => act,
            };
            log.push((act, on));
            let mut moved = true;
            // Keys are for the menu as long as it is open.
            let in_menu = !rig.scene.menu_rows().is_empty();
            match act {
                0..=2 => {
                    let unseen = rig.window.version() != drawn;
                    let mods = if act == 2 { SHIFT } else { 0 };
                    rig.scene.key(TAB, mods, false);
                    let now = rig.scene.focused();
                    if unseen && [FIELD, ASK].iter().any(|key| rig.scene.id(*key) == now) {
                        moved = false;
                        (meant, can_ask) = (None, false);
                    }
                    moved &= !in_menu;
                }
                3 => {
                    rig.scene.commit_text("a");
                    moved = !in_menu;
                }
                4 | 5 => {
                    let focus = rig.scene.focused();
                    let ends = [FIELD, ASK].map(|key| rig.scene.id(key));
                    let asks = |id| ends.contains(&id);
                    let came = focus != meant && !can_ask;
                    let may = asks(focus) && !rig.there(TOO_SMALL) && !rig.field().is_empty();
                    // Nothing happens then, as the person has not seen what there is now, or could not
                    // read it.
                    let seen = rig.window.version() == drawn;
                    let long = rig.clock - read.1 >= Duration::from_millis(500);
                    let half = Duration::from_millis(500);
                    let none = rig.window.face().labels.is_empty();
                    let labels_long = none || told.is_some() && rig.clock - labels.2 >= half;
                    // Until then a press can be for Stop.
                    let soon = rig.clock - button.1 < Duration::from_millis(500);
                    let soon = soon && focus == rig.scene.id(ASK);
                    let agrees = rig.window.face().consent;
                    let (ran, notice) = {
                        let face = rig.window.face();
                        (face.runs, face.notice.clone())
                    };
                    let words = rig.field();
                    let role = nodes(&mut rig).iter().find(|n| n.focused).map(|n| n.role);
                    let reads = role.is_some_and(|role| matches!(role, Role::Text | Role::Scroll));
                    rig.scene.key(RETURN, 0, false);
                    // Undo in the menu is as good as typing.
                    let changed = in_menu && rig.field() != words;
                    let face = rig.window.face();
                    let begins = !ran && face.runs;
                    asked += usize::from(begins);
                    if came {
                        assert!(!begins, "{seed}: {log:?}");
                        fell += 1;
                    }
                    if notice.contains(AGAIN) && !(seen && long) {
                        assert!(!begins, "{seed}: {log:?}");
                        early += 1;
                    }
                    if seen && !ran && !labels_long {
                        assert!(!begins, "{seed}: {log:?}");
                        quick += 1;
                    }
                    let read_all = labels_long && (long || !agrees);
                    if soon {
                        assert!(!begins && face.notice == notice, "{seed}: {log:?}");
                    } else if may && !ran && !in_menu && seen && read_all {
                        assert!(begins || face.notice != notice, "{seed}: {log:?}");
                        said += usize::from(!begins);
                        if !begins && dice.below(2) == 0 {
                            // The menu, another size, and Enter: the keys come back once more.
                            plan = vec![(4, None), (6, None), (10, None)];
                        }
                    }
                    // What had it can be gone by this very key.
                    let now = rig.scene.focused();
                    moved = asks(focus) || focus == now || !asks(now);
                    // From a text Enter only goes to the field, and says so by that.
                    let there = rig.scene.tree().bounds(focus.unwrap()).is_some();
                    moved |= reads && there && !in_menu;
                    moved = moved && !in_menu || changed;
                }
                6 | 7 => {
                    lay_out(&mut rig, LAYOUTS[dice.below(LAYOUTS.len())]);
                    moved = false;
                }
                8 => {
                    change(&mut rig.desk, &mut dice);
                    rig.window.event(&Event::DidBecomeActive);
                    rig.work();
                    moved = false;
                }
                9 => {
                    rig.work();
                    moved = false;
                }
                10 => {
                    rig.scene.key(MENU, 0, false);
                    moved = false;
                }
                11 if there => {
                    let at = rig.middle(on);
                    let unseen = rig.window.version() != drawn;
                    let before = rig.scene.focused();
                    rig.mouse(at, true);
                    let now = rig.scene.focused();
                    // If the click got nowhere, the keys are where they were.
                    let got = now != before || now == rig.scene.id(on);
                    if unseen && got && [FIELD, ASK].iter().any(|key| rig.scene.id(*key) == now) {
                        moved = false;
                        (meant, can_ask) = (None, false);
                    }
                    // Some let go elsewhere, so that it is no click.
                    let up = [at, at, (0, 0)][dice.below(3)];
                    rig.mouse(up, false);
                    // The click closed the menu, and was for nothing else.
                    moved &= !in_menu && got;
                }
                12 => {
                    // Another window has the keys for a moment.
                    rig.scene.cancel();
                    moved = false;
                }
                _ => {
                    rig.scene.key(ESCAPE, 0, false);
                    moved = false;
                }
            }
            // What seldom comes by chance, with an Enter at the end: a click on a text after one on a
            // button, a menu that goes away, a click by an old picture, and Tab for Stop.
            if next.is_none() && !again && plan.is_empty() && dice.below(2) == 0 {
                plan = match act {
                    11 if there => vec![(4, None), (6, None), (11, Some(TALK))],
                    10 => vec![(4, None), (12, None)],
                    8 => vec![(4, None), (11, Some([ASK, FIELD][dice.below(2)]))],
                    9 => vec![(4, None), (0, None)],
                    _ => vec![],
                }
            }
            // After a look the next press can come before the picture.
            if !matches!(act, 8 | 9) || dice.below(2) == 0 {
                rig.draw();
                drawn = rig.window.version();
                let now = notice_of(&rig);
                if now != read.0 {
                    read = (now, rig.clock);
                }
                let now = told_in(&rig);
                let texts = labels_of(&rig);
                let new = texts.iter().any(|label| !labels.0.contains(label));
                // They can also have changed and come back before this picture.
                let since = match now == told && !new && labels.1 == rig.window.labels() {
                    true => labels.2,
                    false => rig.clock,
                };
                labels = (texts, rig.window.labels(), since);
                told = now;
                let asks = !rig.window.face().runs && !rig.there(TOO_SMALL) && rig.there(ASK);
                if asks != button.0 {
                    button = (asks, rig.clock);
                }
            }
            assert!(rig.scene.focused().is_some(), "{seed}: {log:?}");
            // The menu had the keys, and closed though the person did nothing to it.
            let open = !rig.scene.menu_rows().is_empty();
            if menu && !open && matches!(act, 6..=9 | 12) {
                (meant, can_ask, moved) = (None, false, false);
            }
            menu = open;
            if moved {
                meant = rig.scene.focused();
                can_ask = [FIELD, ASK].iter().any(|key| rig.scene.id(*key) == meant);
            }
        }
    }
    let met = [asked, fell, said, early, quick];
    assert!(met.iter().all(|met| *met as u64 > seeds / 10), "{met:?}");
}

/// The button goes down on a label or a box and up elsewhere, so it has the focus and stays. Then the
/// program closes its window.
#[test]
fn what_was_only_pressed_and_goes_away_asks_nothing() {
    for (what, on) in [("a label", LABELS), ("a box", BOXES + 2)] {
        for click in [false, true] {
            let mut rig = Rig::with(vec![vec![text("Two."), END]]);
            rig.window.show();
            rig.draw();
            rig.types("Which?");
            let at = rig.middle(on);
            rig.mouse(at, true);
            rig.mouse(if click { at } else { (0, 0) }, false);
            rig.run();
            rig.desk.rows = Ok(vec![]);
            rig.window.event(&Event::DidBecomeActive);
            rig.run();
            assert!(!rig.there(on), "{what}");
            assert_eq!(rig.focus(), FIELD, "{what}");
            let notice = rig.window.face().notice.clone();
            rig.key(RETURN);
            // Who has clicked the label has seen it go, and means the question.
            let asks = click && on == LABELS;
            assert_eq!(rig.window.face().runs, asks, "{what} {click}");
            assert!(asks || rig.window.face().notice != notice, "{what} {click}");
        }
    }
}

/// The label has the focus from the mouse button, and goes away by a key. The second press of that key
/// is not for the question.
#[test]
fn a_key_after_a_press_of_the_mouse_is_a_key() {
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.types("Which?");
    let at = rig.middle(LABELS);
    rig.mouse(at, true);
    rig.mouse((0, 0), false);
    rig.draw();
    assert_eq!(rig.focus(), LABELS);
    rig.key(RETURN);
    assert!(!rig.there(LABELS) && rig.focus() == FIELD);
    // Escape works from everywhere, so it does not tell where the person thinks they are.
    rig.key(ESCAPE);
    rig.key(RETURN);
    assert!(!rig.window.face().runs);
    assert!(rig.sees("Press Enter again to ask."));
    rig.key(RETURN);
    assert!(rig.window.face().runs);
}

/// An area that has the focus, and shows all it has in a larger window.
fn from_the_area_to_the_field(rig: &mut Rig) {
    lay_out(rig, ((320, 330), (13, 13, 4)));
    rig.go_to(TALK);
    lay_out(rig, LAYOUTS[0]);
    assert_eq!(rig.focus(), FIELD);
}

/// The question runs meanwhile, and Escape stops it.
#[test]
fn escape_after_a_new_layout_does_not_mean_the_field() {
    let answer = vec![text(&"A line of it. ".repeat(40)), END];
    let mut rig = Rig::with(vec![answer, vec![END]]);
    rig.ask("Tell me.");
    let _job = rig.ask_only("Which?");
    from_the_area_to_the_field(&mut rig);
    rig.key(ESCAPE);
    assert_eq!(rig.field(), "Which?");
    rig.key(RETURN);
    assert!(!rig.window.face().runs);
    assert!(rig.sees("Press Enter again to ask."));
}

/// However often the keys come back by themselves, each Enter changes what the window says.
#[test]
fn each_enter_that_does_not_ask_says_something_new() {
    let answer = vec![text(&"A line of it. ".repeat(40)), END];
    // Kokoro says it too, or only the window.
    for both in [true, false] {
        let mut rig = Rig::with(vec![answer.clone(), vec![text("Two."), END]]);
        rig.ask("Tell me.");
        rig.types("Which?");
        if both {
            rig.desk.models = Ok(listing(server()));
        } else {
            from_the_area_to_the_field(&mut rig);
        }
        rig.key(RETURN);
        rig.run();
        for _ in 0..4 {
            let notice = rig.window.face().notice.clone();
            assert!(notice.ends_with("Press Enter again to ask."), "{notice}");
            from_the_area_to_the_field(&mut rig);
            rig.key(RETURN);
            let new = rig.window.face().notice.clone();
            assert!(!rig.window.face().runs && new != notice, "{new}");
            // Whatever it says, nobody has read it yet.
            for ms in [1, 498] {
                rig.after(ms);
                rig.scene.key(RETURN, 0, false);
                assert!(!rig.window.face().runs, "{both}, {ms}: {new}");
            }
        }
        rig.after(1);
        rig.scene.key(RETURN, 0, false);
        assert!(rig.window.face().runs);
    }
}

/// Kokoro looks, and the picture comes later.
fn looks_again(rig: &mut Rig) {
    rig.window.event(&Event::DidBecomeActive);
    rig.work();
}

/// Kokoro looks, and all windows but the first are closed.
fn others_close(rig: &mut Rig) {
    rig.desk.rows().truncate(1);
    looks_again(rig);
}

/// The first height at which this area scrolls now, and does not after the change.
fn low_enough(opens: fn() -> Rig, area: u64, change: Change) -> Rig {
    for high in (200..3000).step_by(5) {
        let mut rig = opens();
        rig.resize(640, high);
        let scrolls = |rig: &mut Rig| {
            let id = rig.scene.id(area).unwrap();
            rig.scene.focus(id).is_ok()
        };
        if !scrolls(&mut rig) {
            continue;
        }
        change(&mut rig);
        rig.draw();
        if rig.scene.focused() != rig.scene.id(area) {
            return rig;
        }
    }
    panic!("{area} always scrolls, or never");
}

fn after_an_answer() -> Rig {
    let answer = vec![text(&"A line of it. ".repeat(100)), END];
    let mut rig = Rig::with(vec![answer, vec![text("Two."), END]]);
    rig.ask("Tell me.");
    rig.types("Which?");
    rig
}

/// What such a click does to the focus is over long before the conversation has room.
fn clicks_then_the_conversation(key: u64) -> Rig {
    let mut rig = after_an_answer();
    lay_out(&mut rig, ((320, 330), (13, 13, 4)));
    rig.click(key);
    rig.run();
    rig.click_beside_a_text();
    assert_eq!(rig.focus(), TALK);
    lay_out(&mut rig, ((640, 900), (13, 13, 4)));
    rig
}

type Way = (&'static str, fn() -> Rig);

/// Each way in which the keys come to the field or to **Ask**, and the person has not put them there.
/// Kokoro does not know them one by one: Kami tells it, see `Window::came`.
const WAYS: [Way; 29] = [
    ("Stop, and Return on it", || {
        let (mut rig, _) = at_moment(1);
        rig.types("Which?");
        rig.go_to(STOP);
        rig.key(RETURN);
        rig
    }),
    ("Stop, and Escape", || {
        let (mut rig, _) = at_moment(2);
        rig.types("Which?");
        rig.go_to(STOP);
        rig.key(ESCAPE);
        rig
    }),
    ("Stop, and the answer ends", || {
        let (mut rig, ticket) = at_moment(3);
        rig.types("Which?");
        rig.go_to(STOP);
        rig.hears(ticket.unwrap(), END);
        rig
    }),
    ("Stop, and the words come back", || {
        let mut rig = Rig::with(vec![vec![text("Two."), END]]);
        rig.types("Which?");
        rig.key(RETURN);
        rig.go_to(STOP);
        let job = rig.takes();
        assert_eq!(rig.field(), "");
        rig.hears(job.ticket(), END);
        rig
    }),
    (
        "an area while the question runs, and the words come back",
        || {
            let mut rig = after_an_answer();
            lay_out(&mut rig, ((320, 330), (13, 13, 4)));
            rig.key(RETURN);
            let job = rig.takes();
            rig.go_to(TALK);
            lay_out(&mut rig, ((640, 900), (13, 13, 4)));
            assert_eq!(rig.focus(), FIELD);
            rig.hears(job.ticket(), END);
            rig
        },
    ),
    ("the same, with an Enter while it runs", || {
        let mut rig = after_an_answer();
        lay_out(&mut rig, ((320, 330), (13, 13, 4)));
        rig.key(RETURN);
        let job = rig.takes();
        rig.go_to(TALK);
        lay_out(&mut rig, ((640, 900), (13, 13, 4)));
        rig.key(RETURN);
        rig.hears(job.ticket(), END);
        rig
    }),
    ("a label, and Return on it", || {
        let mut rig = typed();
        rig.go_to(LABELS);
        rig.key(RETURN);
        rig
    }),
    ("a label, and its window closes", || {
        let mut rig = typed();
        rig.go_to(LABELS + 1);
        others_close(&mut rig);
        rig.draw();
        rig
    }),
    ("a label where the button only went down", || {
        let mut rig = typed();
        let at = rig.middle(LABELS + 1);
        rig.mouse(at, true);
        rig.mouse((0, 0), false);
        others_close(&mut rig);
        rig.draw();
        rig
    }),
    ("a box, and its window closes", || {
        let mut rig = typed();
        rig.window.show();
        rig.go_to(BOXES + 3);
        others_close(&mut rig);
        rig.draw();
        rig
    }),
    (
        "a box, and another window takes the place of its own",
        || {
            let mut rig = typed();
            rig.window.show();
            rig.go_to(BOXES + 3);
            let labels = rig.labels();
            twin(&mut rig.desk, 2);
            looks_again(&mut rig);
            rig.draw();
            assert_eq!(rig.labels(), labels);
            rig
        },
    ),
    ("the conversation, and it has room now", || {
        let mut rig = after_an_answer();
        lay_out(&mut rig, ((320, 330), (13, 13, 4)));
        rig.go_to(TALK);
        lay_out(&mut rig, ((640, 900), (13, 13, 4)));
        rig
    }),
    (
        "the conversation, and no line says any more that Kokoro looks",
        || {
            let looks = || {
                let rig = after_an_answer();
                rig.window.event(&Event::DidBecomeActive);
                rig
            };
            low_enough(looks, TALK, Rig::work)
        },
    ),
    (
        "Read again by a click, then one in the conversation",
        || clicks_then_the_conversation(READ),
    ),
    ("Show by a click, then one in the conversation", || {
        clicks_then_the_conversation(SHOW)
    }),
    ("Stop by a click, then one in the conversation", || {
        let mut rig = after_an_answer();
        lay_out(&mut rig, ((320, 330), (13, 13, 4)));
        rig.key(RETURN);
        rig.takes();
        rig.click(STOP);
        rig.click_beside_a_text();
        assert_eq!(rig.focus(), TALK);
        lay_out(&mut rig, ((640, 900), (13, 13, 4)));
        rig
    }),
    ("what Show opens, and less of it goes along", || {
        let long = || {
            let mut rig = Rig::new(Desk::new().answers(vec![text("Two."), END]));
            rig.desk.set(1, Ok(Inside::text(&"a line\n".repeat(20))));
            looks_again(&mut rig);
            rig.types("Which?");
            rig.window.show();
            rig
        };
        low_enough(long, PARTS + 6, |rig| {
            let labels = rig.labels();
            rig.desk.set(1, Ok(Inside::text("a line")));
            looks_again(rig);
            assert_eq!(rig.labels(), labels);
        })
    }),
    ("the labels that scroll, and they have room now", || {
        let mut rig = full();
        rig.desk.fake = Fake::new().answers(vec![text("Two."), END]);
        rig.window.show();
        rig.types("Which?");
        rig.resize(640, 400);
        rig.go_to(PARTS + 1);
        rig.resize(1600, 1200);
        rig
    }),
    ("all of a small window, and it is large now", || {
        let mut rig = typed();
        rig.resize(160, 100);
        rig.go_to(SMALL);
        rig.resize(640, 480);
        rig
    }),
    ("Ask, and it had no room for a while", || {
        let mut rig = typed();
        rig.go_to(ASK);
        lay_out(&mut rig, ((160, 100), (24, 24, 8)));
        lay_out(&mut rig, LAYOUTS[0]);
        rig
    }),
    (
        "Ask, which only said something, and then had no room",
        || {
            let mut rig = typed();
            rig.go_to(LABELS + 1);
            others_close(&mut rig);
            rig.draw();
            rig.key(TAB);
            rig.key(RETURN);
            assert_eq!((rig.focus(), rig.window.face().runs), (ASK, false));
            lay_out(&mut rig, ((160, 100), (24, 24, 8)));
            lay_out(&mut rig, LAYOUTS[0]);
            assert_eq!(rig.focus(), FIELD);
            rig
        },
    ),
    ("a label, and then Tab, as if it were there", || {
        let mut rig = typed();
        rig.go_to(LABELS + 1);
        others_close(&mut rig);
        rig.draw();
        rig.key(TAB);
        assert_eq!(rig.focus(), ASK);
        rig
    }),
    ("Tab to Stop, but the answer has just ended", || {
        let (mut rig, ticket) = at_moment(3);
        rig.types("Which?");
        rig.draw();
        let end = Heard(crate::work::What::Piece(END));
        rig.window.heard(ticket.unwrap(), end);
        rig.scene.key(TAB, 0, false);
        rig.draw();
        assert_eq!(rig.focus(), ASK);
        rig
    }),
    ("a click for New, but Ask has just come there", || {
        let mut rig = typed();
        let new = rig.middle(NEW);
        rig.size = (640, 430);
        let size = Event::DidResize {
            serial: 2,
            width: 640,
            height: 430,
        };
        rig.window.event(&size);
        rig.scene.update(640, 430, 1).unwrap();
        for down in [true, false] {
            rig.mouse(new, down);
        }
        rig.draw();
        assert_eq!(rig.focus(), ASK);
        rig
    }),
    (
        "the menu of the field, and the desktop takes the keys",
        || {
            let mut rig = typed();
            rig.scene.key(MENU, 0, false);
            rig.draw();
            assert!(!rig.scene.menu_rows().is_empty());
            rig.scene.cancel();
            rig.draw();
            rig
        },
    ),
    ("the same, after a click on Show", || {
        let mut rig = typed();
        rig.click(SHOW);
        rig.go_to(FIELD);
        rig.scene.key(MENU, 0, false);
        rig.draw();
        rig.scene.cancel();
        rig.draw();
        rig
    }),
    ("Shift+Tab to a label that has just gone", || {
        let mut rig = typed();
        rig.go_to(SHOW);
        rig.desk.rows = Ok(vec![]);
        looks_again(&mut rig);
        rig.scene.key(TAB, SHIFT, false);
        rig.draw();
        assert_eq!(rig.focus(), ASK);
        rig
    }),
    ("the menu of the field, and Kokoro looks", || {
        let mut rig = typed();
        rig.scene.key(MENU, 0, false);
        rig.draw();
        assert!(!rig.scene.menu_rows().is_empty());
        looks_again(&mut rig);
        rig.draw();
        rig
    }),
    (
        "the menu by the other button, after a click on Show",
        || {
            let mut rig = typed();
            rig.click(SHOW);
            let (x, y) = rig.middle(FIELD);
            for down in [true, false] {
                rig.scene.pointer(x, y, true, down).unwrap();
            }
            rig.draw();
            assert!(!rig.scene.menu_rows().is_empty());
            rig.resize(700, 500);
            rig
        },
    ),
];

/// The words are there, and Kokoro has one answer.
fn typed() -> Rig {
    let mut rig = Rig::with(vec![vec![text("Two."), END]]);
    rig.types("Which?");
    rig
}

/// Return was for what had the keys before. So the first one only says where they are, and the next one
/// counts as soon as that could be read.
#[test]
fn enter_asks_nothing_where_the_person_has_not_put_the_keys() {
    let mut wrong = Vec::new();
    for (what, comes) in WAYS {
        let mut rig = comes();
        assert!(!rig.there(STOP) && !rig.there(TOO_SMALL), "{what}");
        assert!(rig.scene.menu_rows().is_empty(), "{what}");
        assert!([FIELD, ASK].contains(&rig.focus()), "{what}");
        assert!(!rig.field().is_empty(), "{what}");
        // Long after it came there.
        rig.after(5000);
        rig.draw();
        let (asked, notice) = (rig.asked(), rig.window.face().notice.clone());
        let presses = |rig: &mut Rig| {
            rig.scene.key(RETURN, 0, false);
            rig.window.face().runs
        };
        if presses(&mut rig) {
            wrong.push(what);
            continue;
        }
        let now = rig.window.face().notice.clone();
        assert!(now != notice && now.ends_with(AGAIN), "{what}: {now}");
        rig.draw();
        for (ms, asks) in [(1, false), (498, false), (1, true)] {
            rig.after(ms);
            assert_eq!(presses(&mut rig), asks, "{what}: {ms}");
            rig.draw();
        }
        rig.run();
        assert!(rig.asked() <= asked + 1, "{what}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Each text in the window, where a press goes to it, with what it says.
fn texts_in_view(rig: &mut Rig) -> Vec<(u64, String, (i32, i32))> {
    let texts = nodes(rig).into_iter().filter(|n| n.role == Role::Text);
    let texts = texts.filter_map(|n| {
        let at = n.bounds.filter(|its| its.w > 0 && its.h > 0)?;
        let says = n.value.unwrap_or(n.label);
        Some((n.id, says, (at.x as i32 + 1, (at.y + at.h / 2) as i32)))
    });
    texts.collect()
}

/// A click on a text takes the keys there, as the person can copy it. What the page says of Escape and
/// Tab stays true, also where the conversation has no bar and so takes no key itself.
#[test]
fn escape_stops_after_a_click_on_any_text() {
    let mut clicked = String::new();
    let looks: [(&str, Change); 7] = [
        ("as it opens", |_| {}),
        ("a notice", |rig| rig.click(READ)),
        ("all of Show", |rig| {
            rig.resize(700, 2000);
            rig.click(SHOW);
        }),
        ("Show without a label", |rig| {
            rig.resize(700, 2000);
            rig.click(LABELS + 1);
            rig.click(LABELS);
            rig.click(SHOW);
        }),
        ("the labels counted", |rig| {
            lay_out(rig, ((160, 900), (18, 10, 2)))
        }),
        ("a small window", |rig| rig.resize(320, 180)),
        ("large letters", |rig| {
            lay_out(rig, ((230, 700), (24, 24, 8)))
        }),
    ];
    for (what, look) in looks {
        for answers in [false, true] {
            let mut at = 0;
            loop {
                let mut rig = Rig::with(vec![vec![text("Two."), END]; 2]);
                let job = rig.ask_only("Which?");
                if answers {
                    rig.hears(job.ticket(), text("Three."));
                }
                look(&mut rig);
                assert!(rig.window.face().runs, "{what}");
                let Some((id, says, point)) = texts_in_view(&mut rig).get(at).cloned() else {
                    break;
                };
                at += 1;
                rig.after(500);
                rig.mouse(point, true);
                rig.mouse(point, false);
                rig.draw();
                if nodes(&mut rig).iter().any(|n| n.id == id && n.focused) {
                    clicked += &format!("{says}\n");
                }
                rig.key(ESCAPE);
                assert!(!rig.window.face().runs, "{what}: {says}");
                rig.key(TAB);
                let on = nodes(&mut rig).into_iter().find(|n| n.focused);
                assert_ne!(on.expect("nothing has the focus").id, id, "{what}: {says}");
            }
        }
    }
    let all = [
        "You",
        "Which?",
        "Kokoro",
        "Three.",
        "Waiting for the model",
        "Kokoro is answering.",
        "can be read again when",
        "things go along.",
        "to mac",
        "Another window can be added",
        "This goes along with your question:",
        "Print Shop",
        "Nothing of your windows goes along.",
        "So do these rules",
        "You are Kokoro",
    ];
    for says in all {
        assert!(clicked.contains(says), "no click on {says}");
    }
}

/// Who clicks a text of the conversation wants to copy it. The keys stay there, also when the
/// conversation has room. Enter puts them back into the field and asks nothing, and the next one asks.
#[test]
fn enter_after_a_selection_goes_to_the_field_and_asks_nothing() {
    let mut rig = after_an_answer();
    lay_out(&mut rig, ((320, 330), (13, 13, 4)));
    rig.click(TALK);
    let answer = rig.scene.id(TEXTS + 1);
    assert_eq!(rig.scene.focused(), answer);
    lay_out(&mut rig, ((640, 900), (13, 13, 4)));
    assert_eq!(rig.scene.focused(), answer);
    rig.after(5000);
    rig.key(RETURN);
    assert!(!rig.window.face().runs);
    assert_eq!(rig.focus(), FIELD);
    rig.after(5000);
    rig.key(RETURN);
    assert!(rig.window.face().runs);
}

/// The field has to say **Press Enter again to ask.**, and a click on a text does not change that.
#[test]
fn a_text_between_two_enters_does_not_ask() {
    let mut rig = after_an_answer();
    rig.go_to(LABELS + 1);
    others_close(&mut rig);
    rig.draw();
    assert_eq!(rig.focus(), FIELD);
    for says in [false, true] {
        rig.click(TALK);
        rig.after(5000);
        rig.key(RETURN);
        assert!(!rig.window.face().runs);
        assert_eq!(rig.focus(), FIELD);
        rig.after(5000);
        rig.key(RETURN);
        assert_eq!(rig.window.face().runs, says);
        assert!(says || rig.sees("Press Enter again to ask."));
    }
}

#[test]
fn a_letter_after_a_selection_goes_to_the_field() {
    let mut rig = after_an_answer();
    let words = rig.field();
    rig.click(TALK);
    assert_eq!(rig.scene.focused(), rig.scene.id(TEXTS + 1));
    rig.types("x");
    assert_eq!(rig.focus(), FIELD);
    assert_eq!(rig.field(), words + "x");
    assert!(!rig.window.face().runs);
}

/// The person sees Stop and goes there by Tab, but by the time of the press it is Ask.
#[test]
fn return_that_was_for_stop_does_not_ask() {
    for code in [RETURN, SPACE] {
        let (mut rig, ticket) = at_moment(3);
        rig.types("Which?");
        rig.after(5000);
        rig.hears(ticket.unwrap(), END);
        rig.after(1);
        rig.scene.key(TAB, 0, false);
        rig.draw();
        assert_eq!(rig.focus(), ASK);
        for ms in [80, 418] {
            rig.after(ms);
            let notice = rig.window.face().notice.clone();
            rig.scene.key(code, 0, false);
            rig.draw();
            let face = rig.window.face();
            assert!(!face.runs && face.notice == notice, "{ms}");
        }
        rig.after(1);
        rig.scene.key(code, 0, false);
        assert!(rig.window.face().runs);
    }
}

/// The other side of it: who goes to the field or to **Ask** by themselves asks at once, whatever has
/// changed meanwhile. That is so if the keys were elsewhere until then. If they had come to the field by
/// themselves, going round by Tab and back does not take the word away.
#[test]
fn who_goes_to_the_field_themselves_asks_at_once() {
    let ways: [(&str, Change); 7] = [
        ("another size while Show has the keys", |rig| {
            rig.go_to(SHOW);
            rig.resize(400, 700)
        }),
        ("Show", |rig| {
            rig.go_to(SHOW);
            rig.key(RETURN)
        }),
        ("Read again", |rig| {
            rig.go_to(READ);
            rig.key(RETURN);
            rig.run()
        }),
        ("the others close while New has the keys", |rig| {
            rig.go_to(NEW);
            others_close(rig);
            rig.draw();
        }),
        ("a label is gone by a click", |rig| rig.click(LABELS)),
        ("a menu that the person closes", |rig| {
            rig.key(MENU);
            rig.key(ESCAPE)
        }),
        ("a click into the field after a label has gone", |rig| {
            rig.go_to(LABELS);
            rig.key(RETURN);
            rig.click(FIELD)
        }),
    ];
    for (what, way) in ways {
        for key in [FIELD, ASK] {
            let mut rig = typed();
            way(&mut rig);
            rig.go_to(key);
            rig.key(RETURN);
            assert!(rig.window.face().runs, "{what}, {key}");
        }
    }
}

/// There is nothing to ask, so nothing says how to.
#[test]
fn enter_in_an_empty_field_promises_nothing() {
    let (mut rig, ticket) = at_moment(3);
    rig.go_to(STOP);
    rig.hears(ticket.unwrap(), END);
    assert_eq!((rig.focus(), rig.field().as_str()), (FIELD, ""));
    let notice = rig.window.face().notice.clone();
    rig.key(RETURN);
    assert_eq!(rig.window.face().notice, notice);
}

/// The notice of Kokoro asks for Enter, and has more to say after it.
#[test]
fn the_window_says_once_that_enter_asks() {
    let mut rig = after_an_answer();
    rig.desk.set(1, Err(ReadError::Denied));
    rig.key(RETURN);
    rig.run();
    let first = rig.window.face().notice.clone();
    assert!(first.contains(AGAIN), "{first}");
    for _ in 0..4 {
        let notice = rig.window.face().notice.clone();
        from_the_area_to_the_field(&mut rig);
        rig.key(RETURN);
        assert!(!rig.window.face().runs);
        // `draw` looks how often it is there.
        let now = rig.window.face().notice.clone();
        assert!(now != notice && now.ends_with(AGAIN), "{now}");
    }
}

/// The same for a label, which is gone after the first key.
#[test]
fn enter_twice_on_a_label_asks_nothing() {
    let mut rig = Rig::with(vec![vec![text("Three."), END]]);
    rig.types("Which?");
    rig.go_to(LABELS);
    rig.key(RETURN);
    rig.key(RETURN);
    rig.run();
    assert_eq!((rig.asked(), rig.labels().len()), (0, 1));
    assert!(rig.sees("Press Enter again to ask."));
}

#[test]
fn a_click_on_stop_counts_if_a_piece_comes_before_the_release() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    let at = rig.middle(STOP);
    rig.mouse(at, true);
    rig.hears(job.ticket(), text("Two orders"));
    rig.mouse(at, false);
    rig.draw();
    assert!(rig.there(ASK));
    // The answer ends while the button is down: this click is for nothing, and asks nothing.
    let job = rig.ask_only("Which?");
    rig.types("next");
    rig.hears(job.ticket(), text("Two"));
    let at = rig.middle(STOP);
    rig.mouse(at, true);
    rig.hears(job.ticket(), END);
    rig.mouse(at, false);
    rig.run();
    assert_eq!((rig.asked(), rig.field().as_str()), (0, "next"));
    assert!(!rig.window.face().runs);
}

#[test]
fn escape_stops_an_answer_and_nothing_else() {
    let mut rig = Rig::opened();
    rig.types("Which?");
    let before = rig.draw();
    for key in [FIELD, ASK, LABELS, SHOW, READ, NEW] {
        rig.go_to(key);
        rig.key(ESCAPE);
        assert_eq!((rig.focus(), rig.field().as_str()), (key, "Which?"));
    }
    assert_eq!(rig.draw(), before);
    // From wherever the focus is.
    for key in [FIELD, STOP, LABELS, SHOW, READ, NEW] {
        let mut rig = Rig::opened();
        rig.ask_only("Which?");
        rig.go_to(key);
        rig.key(ESCAPE);
        assert!(!rig.window.face().runs, "{key}");
        assert_eq!(rig.field(), "Which?");
    }
}

/// Otherwise nothing has it, and keys do nothing.
#[test]
fn the_focus_goes_to_the_field_when_stop_is_gone() {
    let ends: [(&str, End); 5] = [
        ("a key on Stop", |rig, _| rig.key(RETURN)),
        ("a click on Stop", |rig, _| rig.click(STOP)),
        ("the end", |rig, ticket| rig.hears(ticket, END)),
        ("an error", |rig, ticket| {
            rig.hears(ticket, Err(Error::Gone))
        }),
        ("the thread is gone", |rig, ticket| {
            rig.window.done(ticket);
            rig.draw();
        }),
    ];
    for (what, end) in ends {
        let mut rig = Rig::opened();
        let job = rig.ask_only("Which?");
        rig.hears(job.ticket(), text("Two"));
        rig.go_to(STOP);
        end(&mut rig, job.ticket());
        assert_eq!(rig.focus(), FIELD, "{what}");
        rig.types("next");
        assert_eq!(rig.field(), "next", "{what}");
    }
    // The person went elsewhere, so it stays there.
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    rig.go_to(SHOW);
    rig.hears(job.ticket(), text("Two"));
    rig.hears(job.ticket(), END);
    assert_eq!(rig.focus(), SHOW);
}

/// Return was meant for Stop, but the answer has just ended. The field gets the focus, and the words
/// in it are the next question. They must not go by that key.
#[test]
fn return_on_a_stop_that_is_gone_asks_nothing() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    rig.hears(job.ticket(), text("Two"));
    rig.types("next");
    rig.go_to(STOP);
    rig.window
        .heard(job.ticket(), Heard(crate::work::What::Piece(END)));
    rig.scene.key(RETURN, 0, false);
    rig.scene.key(SPACE, 0, false);
    rig.run();
    assert_eq!((rig.asked(), rig.window.face().runs), (0, false));
    assert_eq!(rig.field(), "next");
}

#[test]
fn letters_that_come_while_kokoro_opens_are_not_lost() {
    let mut rig = Rig::new(Desk::new().answers(vec![text("Two."), END]));
    rig.scene.commit_text("W");
    rig.window.event(&Event::DidBecomeActive);
    rig.scene.commit_text("hi");
    assert!(rig.look());
    rig.scene.commit_text("ch");
    rig.work();
    rig.scene.commit_text("?");
    rig.draw();
    assert_eq!(rig.field(), "Which?");
    rig.key(RETURN);
    rig.run();
    assert_eq!(rig.asked(), 1);
    assert_eq!(rig.last(), "Which?");
}

impl Rig {
    /// The words of the last question.
    fn last(&self) -> String {
        let last = turns(self.desk.fake.asked().last().unwrap());
        let (_, text) = last.last().unwrap();
        text.lines().last().unwrap().into()
    }
}

/// The question fails, and Kokoro looks where the model is now. Both change the field and the acts.
#[test]
fn words_that_come_back_stay_while_kokoro_looks() {
    let mut rig = Rig::with(vec![vec![Err(Error::PlaceChanged)]]);
    // As the program does it today: the answer to a look comes at once.
    let looks = rig.looks.clone();
    rig.ask("Which?");
    assert!(looks.borrow().is_empty());
    assert_eq!((rig.asked(), rig.field().as_str()), (1, "Which?"));
    assert!(rig.sees("Press Enter again to ask."));

    let window = Window::new(|window, act| match act {
        Act::ListWindows(ticket) => window.windows(ticket, Err(ReadError::Denied)),
        _ => panic!("there is nothing to read"),
    });
    let fake = Fake::new().answers(vec![Err(Error::PlaceChanged)]);
    let work = |window: &Window| {
        while let Some(job) = window.job() {
            let ticket = job.ticket();
            job.run(&fake, |heard| {
                window.heard(ticket, heard);
                true
            });
            window.done(ticket);
        }
    };
    window.event(&Event::DidBecomeActive);
    work(&window);
    window.field().set("Which?".into());
    window.ask();
    work(&window);
    assert_eq!(
        (fake.asked().len(), window.field().get().as_str()),
        (1, "Which?")
    );
}

#[test]
fn what_no_longer_goes_along_is_said_in_words() {
    let long = "word ".repeat(120_000);
    let mut rig = Rig::with(vec![
        vec![text(&long), END],
        vec![text(&long), END],
        vec![text(&long), END],
    ]);
    rig.resize(640, 480);
    rig.ask("First");
    // More came than is shown, and the end is in view.
    assert!(rig.sees("Only the first 256 KiB of this text are shown."));
    assert!(!rig.window.face().turns.iter().any(|turn| !turn.goes));
    rig.ask("Second");
    rig.ask("Third");
    let face = rig.window.face();
    let goes: Vec<_> = face.turns.iter().map(|turn| turn.goes).collect();
    assert!(!goes[0] && goes[2], "{goes:?}");
    let shown = face.turns[0].answer.text.len();
    assert!(shown <= 256 * 1024 && shown > 255 * 1024);
    rig.scroll_to_top(TALK);
    assert!(rig.sees("This part no longer goes along:"));
    assert!(rig.sees("First"));
}

#[test]
fn an_answer_stays_in_view_and_the_buttons_too() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    for n in 0..200 {
        rig.hears(job.ticket(), text(&format!("line {n}\n")));
    }
    assert!(rig.sees("line 199") && !rig.sees("line 100"));
    all_in_view(&mut rig);
    rig.scroll_to_top(TALK);
    rig.hears(job.ticket(), text("line 200\n"));
    assert!(rig.sees("line 0") && !rig.sees("line 200"));
    all_in_view(&mut rig);
}

#[test]
fn the_seconds_count_while_the_model_says_nothing() {
    let mut rig = Rig::opened();
    assert_eq!(rig.window.turn(rig.now), None);
    let job = rig.ask_only("Which?");
    rig.now += Duration::from_millis(1_700);
    assert!(rig.sees("Waiting for the model: 1 s"));
    assert_eq!(
        rig.window.turn(rig.now),
        Some(Duration::from_millis(300)),
        "at the next full second"
    );
    // Enter still counts for the same as before.
    let version = rig.window.version();
    rig.now += Duration::from_secs(9);
    assert!(rig.sees("Waiting for the model: 10 s"));
    assert_eq!(rig.window.version(), version);
    rig.hears(job.ticket(), text("Two"));
    assert_eq!(rig.window.turn(rig.now), None);
    assert!(!rig.sees("Waiting for the model"));
    // The next one begins at 0.
    rig.hears(job.ticket(), END);
    rig.now += Duration::from_secs(5);
    rig.ask_only("And now?");
    assert!(rig.sees("Waiting for the model: 0 s"));
}

/// The model thought until it had no room left. The question is there to be asked again, and Enter
/// does that.
#[test]
fn an_answer_that_ends_before_it_begins_says_why() {
    let cut = vec![Ok(Piece::Thinking), Ok(Piece::End { cut_short: true })];
    let mut rig = Rig::with(vec![cut, vec![text("Two."), END]]);
    rig.ask("Which?");
    let drawn = rig.draw().join(" ");
    let said = "The model used up its room before it began to answer. Ask in other words, or ask for less.";
    assert!(drawn.contains(said), "{drawn}");
    assert_eq!((rig.asked(), rig.field().as_str()), (1, "Which?"));
    assert!(!rig.window.face().runs && rig.window.face().turns.is_empty());
    rig.key(RETURN);
    rig.run();
    assert!(rig.sees("Two.") && !rig.sees("used up"));
}

/// The first word can take most of a minute, with much to read.
#[test]
fn a_long_wait_says_that_it_can_be_long() {
    let mut rig = Rig::opened();
    rig.ask_only("Which?");
    for (after, words) in [
        (9, "Waiting for the model: 9 s"),
        (1, "Waiting for the model: 10 s. This can take a minute."),
        (42, "Waiting for the model: 52 s. This can take a minute."),
        (
            9,
            "Waiting for the model: 61 s. This takes longer than usual.",
        ),
    ] {
        rig.now += Duration::from_secs(after);
        assert!(rig.draw().iter().any(|text| text == words), "{words}");
        in_the_window(&rig, STOP);
    }
}

/// The model thinks before it answers. That is a sign of life, and nothing of it is shown.
#[test]
fn the_window_says_that_the_model_thinks() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    rig.now += Duration::from_secs(8);
    assert!(rig.sees("Waiting for the model: 8 s"));
    rig.hears(job.ticket(), Ok(Piece::Thinking));
    let version = rig.window.version();
    // The seconds go on, as the person has waited since the question.
    for (after, words) in [
        (0, "The model is thinking: 8 s"),
        (15, "The model is thinking: 23 s. This can take a minute."),
        (
            38,
            "The model is thinking: 61 s. This takes longer than usual.",
        ),
    ] {
        rig.now += Duration::from_secs(after);
        assert!(rig.window.turn(rig.now).is_some());
        rig.hears(job.ticket(), Ok(Piece::Thinking));
        assert!(rig.draw().iter().any(|text| text == words), "{words}");
    }
    assert_eq!(rig.window.version(), version);
    // The windows cannot be read again, as before.
    rig.click(READ);
    assert!(rig.sees("The windows can be read again when the answer is over."));
    rig.hears(job.ticket(), text("Two"));
    assert!(rig.sees("Kokoro is answering.") && !rig.sees("thinking"));
    rig.hears(job.ticket(), Ok(Piece::Thinking));
    assert!(!rig.sees("thinking"));
}

/// The person may be about to press **Stop** when the words get longer, or when the model begins to
/// think.
#[test]
fn nothing_moves_when_a_wait_becomes_long() {
    let widths = (160..400).step_by(3).chain([640]);
    for size in widths.flat_map(|wide| [(wide, 200), (wide, 240), (wide, 480)]) {
        let mut rig = Rig::opened();
        rig.resize(size.0, size.1);
        rig.types("Which?");
        rig.resize(640, 480);
        rig.key(RETURN);
        rig.resize(size.0, size.1);
        // In a small window the rest scrolls.
        let its = |rig: &Rig| {
            let to = (!rig.there(SMALL)).then(|| place(rig, TO));
            (place(rig, STOP), place(rig, FIELD), to)
        };
        let mut places = vec![its(&rig)];
        rig.resize(640, 480);
        let job = rig.takes();
        rig.resize(size.0, size.1);
        for (after, thinks) in [
            (0, false),
            (9, false),
            (0, true),
            (1, true),
            (51, true),
            (39, true),
        ] {
            rig.now += Duration::from_secs(after);
            if thinks {
                rig.hears(job.ticket(), Ok(Piece::Thinking));
            }
            let drawn = rig.draw().join(" ");
            assert!(
                drawn.contains(" the model") || drawn.contains("thinking"),
                "{drawn}"
            );
            in_the_window(&rig, STOP);
            in_the_window(&rig, FIELD);
            places.push(its(&rig));
        }
        rig.hears(job.ticket(), text("Two"));
        places.push(its(&rig));
        let first = places[0];
        assert!(
            places.iter().all(|its| *its == first),
            "{size:?} {places:?}"
        );
    }
}

#[test]
fn asking_for_the_models_says_that_it_waits_for_the_last_answer() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    rig.click(NEW);
    while rig.look() {}
    let waits = "The last answer is still ending.";
    assert!(rig.sees(waits));
    // It was stopped, so the thread is done soon.
    let ticket = job.ticket();
    let mut heard = 0;
    job.run(&rig.desk.fake, |its| {
        heard += 1;
        rig.window.heard(ticket, its);
        true
    });
    assert_eq!((heard, rig.asked()), (1, 0));
    rig.window.done(ticket);
    assert!(!rig.sees(waits));
    rig.run();
    assert_eq!(rig.window.waiting(), "");
    assert!(rig.sees("to mac on another computer (My Mac)"));
}

#[test]
fn a_thread_that_cannot_start_is_an_error_too() {
    let mut rig = Rig::new(Desk::new());
    rig.window.event(&Event::DidBecomeActive);
    while rig.look() {}
    let job = rig.window.job().unwrap();
    rig.window.done(job.ticket());
    // Without a model the windows are read all the same.
    while rig.look() {}
    assert_eq!(rig.window.waiting(), "");
    assert!(rig.there(NOTICE) || rig.sees("The model service"));
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    rig.window.done(job.ticket());
    rig.draw();
    assert_eq!(
        (rig.window.face().runs, rig.field()),
        (false, "Which?".into())
    );
}

#[test]
fn a_closed_window_stops_the_question_and_begins_nothing() {
    for closes in [Event::WillClose, Event::DesktopLost, Event::WillTerminate] {
        let mut rig = Rig::opened();
        let job = rig.ask_only("Which?");
        rig.window.event(&closes);
        let mut all = Vec::new();
        job.run(&rig.desk.fake, |heard| {
            all.push(heard);
            true
        });
        assert_eq!((all.len(), rig.asked()), (1, 0));
        rig.window.event(&Event::DidBecomeActive);
        rig.window.ask();
        assert!(rig.window.job().is_none() && !rig.look());
        assert_eq!(rig.window.turn(rig.now), None);
    }
}

/// If nobody listens any more, the model must not go on.
#[test]
fn a_job_that_nobody_hears_stops_its_question() {
    let mut rig = Rig::opened();
    let job = rig.ask_only("Which?");
    let crate::work::Work::Ask { stop, .. } = &job.work else {
        panic!("this is no question");
    };
    let stop = stop.clone();
    let fake = Fake::new()
        .with_models(vec![mac()])
        .answers_then_waits(vec![text("Two")]);
    job.run(&fake, |_| false);
    assert!(stop.stopped());
}

#[test]
fn an_answer_without_an_end_is_a_service_that_went_away() {
    let mut rig = Rig::with(vec![vec![text("Two")]]);
    rig.ask("Which?");
    assert!(!rig.window.face().runs);
    assert!(rig.sees("Two"));
    assert!(rig.there(NOTICE));
}

/// The rows of labels are made anew, and another label is where this one was.
#[test]
fn a_click_on_a_label_is_for_that_label_only() {
    let mut rig = Rig::opened();
    let (front, names) = (rig.middle(LABELS), rig.middle(LABELS + 1));
    rig.mouse(front, true);
    // Edit is in front now, so the first label is another one.
    rig.desk.rows().remove(0);
    rig.window.again();
    rig.run();
    rig.mouse(front, false);
    rig.draw();
    assert_eq!(rig.labels().len(), 2, "{:?}", rig.labels());
    // The names are the same thing, also with another number.
    rig.mouse(names, true);
    rig.mouse(names, false);
    rig.draw();
    assert_eq!(rig.labels().len(), 1);
}

#[test]
fn a_box_stays_as_it_was_clicked_while_kokoro_looks() {
    let mut rig = Rig::opened();
    rig.click(SHOW);
    let tick = rig.window.tick(2).unwrap();
    tick.set(true);
    rig.window.turn(rig.now);
    // A look is under way, and what is shown is of before.
    assert!(rig.looks.borrow().len() == 1 && tick.get());
    rig.run();
    assert!(tick.get());
    assert_eq!(rig.labels()[1], "Edit – notes.txt, text selected ×");
    // The label takes it away again, and the same box says so.
    let part = rig.window.face().labels[1].part;
    rig.window.remove(part);
    assert!(!tick.get());
    // Not while an answer runs, as nothing can be read then.
    rig.click(FIELD);
    let job = rig.ask_only("Which?");
    assert!(rig.sees("Another window can be added when the answer is over."));
    tick.set(true);
    rig.draw();
    assert!(!tick.get());
    rig.hears(job.ticket(), text("Two"));
    rig.hears(job.ticket(), END);
    // Enter sends nothing that a box has changed since the last picture.
    rig.types("Which?");
    tick.set(true);
    rig.scene.key(RETURN, 0, false);
    rig.run();
    assert_eq!(rig.asked(), 0);
}

const MAIN: &str = include_str!("../main.rs");
const SOURCES: [&str; 11] = [
    MAIN,
    include_str!("../lib.rs"),
    include_str!("../shown.rs"),
    include_str!("../state.rs"),
    include_str!("../view.rs"),
    include_str!("../window.rs"),
    include_str!("../work.rs"),
    include_str!("../steps.rs"),
    include_str!("../finding.rs"),
    include_str!("../trail.rs"),
    include_str!("../slip.rs"),
];

/// A source without its comments.
fn code(text: &str) -> String {
    let lines = text.lines().filter(|l| !l.trim_start().starts_with("//"));
    lines.collect::<Vec<_>>().join("\n")
}

/// The program itself sends nothing. It runs a [`Job`](crate::Job), and only one of those for
/// [`Act::Ask`] asks, and that only the model that was announced.
#[test]
fn ask_is_the_only_act_that_sends() {
    let main = code(MAIN);
    assert_eq!(main.matches("Act::Ask").count(), 1);
    assert!(main.contains("Act::ListModels(_) | Act::Ask { .. } => {}"));
    assert_eq!(main.matches("Service").count(), 2);
    assert_eq!(main.matches("job.run(&Service, ").count(), 1);
    let all = SOURCES.map(code).concat();
    let count = |what: &str| all.matches(what).count();
    assert_eq!((count(".ask(To::"), count("To::")), (1, 1));
    assert_eq!(
        count("models.ask(To::Announced(&to), &conversation, &stop)"),
        1
    );
    // A job to ask is made from the act and from nothing else.
    assert_eq!(count("Work::Ask {"), 3);
    let window = code(include_str!("../window.rs"));
    let act = window.find("Act::Ask {").unwrap();
    assert!(window[act..].contains("work: Work::Ask {"));
    // One thread, for one job after the other. In it a job waits for a service that is busy.
    assert_eq!((count("Background::pieces("), count("thread::")), (1, 1));
    assert!(code(include_str!("../work.rs")).contains("use std::thread::sleep;"));
    // The Kokoro of `kokoro-check` sends what it shows too, and only that one.
    let lines: Vec<_> = main.lines().collect();
    let checks = |line: &&[&str]| line[1].contains("guest_check");
    let found = lines.windows(2).filter(checks);
    let found: Vec<_> = found.map(|line| line[0].trim()).collect();
    let [module, others @ ..] = &found[..] else {
        panic!("no guest_check")
    };
    assert_eq!(*module, "#[cfg(any(test, feature = \"guest-check\"))]");
    assert!(others.len() >= 3);
    assert!(
        others
            .iter()
            .all(|cfg| *cfg == "#[cfg(feature = \"guest-check\")]")
    );
}

/// The desktop answers, and Kokoro makes no answer of its own.
#[test]
fn only_the_desktop_says_what_the_windows_are() {
    let main = code(MAIN);
    for act in [
        "Act::ListWindows(ticket) => reader.windows(move |rows| window.windows(ticket, rows)),",
        "Act::Read(ticket, row) => reader.read(&row, move |inside| window.read(ticket, inside)),",
        "Wants::Windows => look(reader, &window, Act::ListWindows(ticket)),",
        "Wants::Inside(row) => look(reader, &window, Act::Read(ticket, row)),",
        "reader.find(&row, query, move |found| window.searched(ticket, found));",
    ] {
        assert_eq!(main.matches(act).count(), 1, "{act}");
    }
    assert!(!main.contains("ReadError") && !main.contains("Err("));
    let all = SOURCES.map(code).concat();
    assert_eq!(all.matches("reader.").count(), 3);
}

/// The log, a panic and a `Debug` output are for others than the person.
#[test]
fn nothing_writes_words_anywhere_else() {
    for source in SOURCES.map(code) {
        for word in [
            "print!",
            "println!",
            "dbg!",
            "log::",
            "panic!",
            ".unwrap()",
            ".expect(",
            "std::fs",
        ] {
            assert!(!source.contains(word), "{word}");
        }
    }
    for source in [
        MAIN,
        SOURCES[4],
        SOURCES[5],
        SOURCES[6],
        SOURCES[8],
        SOURCES[10],
    ] {
        assert!(!code(source).contains("Debug"));
    }
}

#[test]
fn the_manifest_is_right() {
    let manifest = sumi::bundle::Manifest::parse(include_bytes!("../../Kokoro.app/app.toml"));
    let manifest = manifest.unwrap();
    let its = &manifest.application;
    assert_eq!(
        (its.id.as_str(), its.name.as_str(), its.executable.as_str()),
        ("org.sumi.kokoro", "Kokoro", "bin/kokoro")
    );
    assert!(manifest.lifecycle.single_instance);
}

/// `kokoro-check` reads this in a guest, after the title of the window. It looks for the model, the title
/// of the terminal and `cannot`, in this order.
#[test]
fn what_is_shown_is_told_in_one_line() {
    let mut desk = Desk::new();
    let title = |folder: &str| format!("Suzuri — {folder}");
    desk.rows = Ok(vec![row(3, "Suzuri", &title("~"))]);
    desk.set(3, Ok(Inside::new()));
    let mut rig = Rig::new(desk);
    assert_eq!(rig.window.shown(), " | ");
    let mut comes = |change: fn(&mut Desk)| {
        change(&mut rig.desk);
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        rig.window.shown()
    };
    let label = |folder| {
        format!(
            "mac on another computer (My Mac) | {}, nothing selected × | ",
            title(folder)
        )
    };
    assert_eq!(comes(|_| ()), label("~"));
    let moved = comes(|desk| desk.rows()[0].title = "Suzuri — /tmp".into());
    assert_eq!(moved, label("/tmp"));
    // The words stand beside the labels, or in their place.
    let refused = comes(|desk| desk.rows = Err(ReadError::NotNow));
    assert!(
        refused.ends_with("Kokoro cannot look at the windows now."),
        "{refused}"
    );
    let looked = ["ListWindows", "Read", "ListWindows", "Read", "ListWindows"];
    assert_eq!(rig.looked, looked);
}

const NOT_NOW: &str = "Kokoro cannot look at the windows now.";
const LIST: &str = "ListWindows";

/// So much time goes by, and the loop comes round once. It says when it wants to come back.
fn waits(rig: &mut Rig, ms: u64) -> Option<Duration> {
    rig.now += Duration::from_millis(ms);
    let again = rig.window.turn(rig.now);
    rig.run();
    again
}

/// Kokoro came to the front, and this is why there is no list.
fn comes(why: ReadError) -> Rig {
    let mut desk = Desk::new();
    desk.rows = Err(why);
    let mut rig = Rig::new(desk);
    rig.window.event(&Event::DidBecomeActive);
    // The clock starts with the first turn after the answer.
    rig.run();
    rig
}

/// `windowd` can be slow, and then there is no list just now. So Kokoro asks once more after a second.
#[test]
fn a_list_that_is_refused_for_now_is_asked_for_once_more() {
    // The words are there at once. The loop is told when to come back.
    let mut rig = comes(ReadError::NotNow);
    assert!(rig.sees(NOT_NOW));
    assert_eq!(waits(&mut rig, 400), Some(Duration::from_millis(600)));
    assert_eq!(rig.looked, [LIST]);
    // Now there is a list, and the words go.
    rig.desk.rows = Desk::new().rows;
    waits(&mut rig, 600);
    assert!(!rig.sees(NOT_NOW));
    assert_eq!(rig.looked[..3], [LIST, LIST, "Read"]);
    let all = rig.looked.len();
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked.len(), all);

    // It is refused again: the words stay, and nothing more is asked until the next time in front.
    let mut rig = comes(ReadError::NotNow);
    for _ in 0..9 {
        waits(&mut rig, 1000);
    }
    assert!(rig.sees(NOT_NOW));
    assert_eq!(rig.looked, [LIST; 2]);
    rig.window.again();
    rig.run();
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked, [LIST; 3]);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    waits(&mut rig, 1000);
    assert_eq!(rig.looked, [LIST; 5]);

    // Another reason does not change in a second.
    for why in [ReadError::Denied, ReadError::Busy, ReadError::NoAnswer] {
        let mut rig = comes(why);
        assert_eq!(waits(&mut rig, 5000), None);
        assert_eq!(rig.looked, [LIST], "{why:?}");
    }

    // Not from behind another window.
    let mut rig = comes(ReadError::NotNow);
    rig.window.event(&Event::DidResignActive);
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked, [LIST]);

    // Enter has looked before the second is over, and there is a list again.
    let mut rig = comes(ReadError::NotNow);
    rig.desk.rows = Desk::new().rows;
    rig.ask("Which?");
    let all = rig.looked.len();
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked.len(), all);

    // After Enter the notice says that nothing was sent. That is for the person to read.
    let mut rig = comes(ReadError::NotNow);
    rig.ask("Which?");
    let sent = rig.window.shown();
    assert!(sent.contains(NOT_NOW), "{sent}");
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked, [LIST; 2]);
    assert_eq!(rig.window.shown(), sent);
}

/// The second begins with the last answer.
#[test]
fn the_time_until_the_second_look_begins_anew() {
    // There is a list before it is over. Later in the same time in front there is none again.
    let mut rig = comes(ReadError::NotNow);
    let rows = std::mem::replace(&mut rig.desk.rows, Desk::new().rows);
    waits(&mut rig, 500);
    rig.window.again();
    rig.run();
    assert!(!rig.sees(NOT_NOW));
    assert_eq!(waits(&mut rig, 5000), None);
    rig.desk.rows = rows;
    rig.window.again();
    rig.run();
    let all = rig.looked.len();
    assert_eq!(waits(&mut rig, 400), Some(Duration::from_millis(600)));
    assert_eq!(rig.looked.len(), all);
    waits(&mut rig, 600);
    assert_eq!(rig.looked.len(), all + 1);
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked.len(), all + 1);

    // The person was faster, and there is none.
    let mut rig = comes(ReadError::NotNow);
    waits(&mut rig, 900);
    rig.window.again();
    rig.run();
    assert_eq!(waits(&mut rig, 900), Some(Duration::from_millis(100)));
    assert_eq!(rig.looked, [LIST; 2]);

    // Behind another window and in front again, all within the first second.
    let mut rig = comes(ReadError::NotNow);
    waits(&mut rig, 300);
    rig.window.event(&Event::DidResignActive);
    assert_eq!(waits(&mut rig, 300), None);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    assert_eq!(waits(&mut rig, 900), Some(Duration::from_millis(100)));
    assert_eq!(rig.looked, [LIST; 2]);
    waits(&mut rig, 100);
    assert_eq!(rig.looked, [LIST; 3]);
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked, [LIST; 3]);
}

/// The model service can take longer than the second.
#[test]
fn the_second_look_waits_for_the_end_of_the_first() {
    let mut desk = Desk::new();
    desk.rows = Err(ReadError::NotNow);
    let mut rig = Rig::new(desk);
    rig.window.event(&Event::DidBecomeActive);
    // The list is refused, and nobody has asked for the models yet.
    while rig.look() {}
    rig.draw();
    for _ in 0..3 {
        rig.now += Duration::from_secs(1);
        rig.draw();
        assert!(rig.looks.borrow().is_empty());
    }
    assert_eq!(rig.looked, [LIST]);
    // The models come, and in the same turn the second look is due.
    rig.run();
    assert_eq!(rig.looks.borrow().len(), 1);
    rig.run();
    assert_eq!(rig.looked, [LIST; 2]);
    assert_eq!(waits(&mut rig, 5000), None);
    assert_eq!(rig.looked, [LIST; 2]);
}

/// What came of a question is not taken away by a look that the person did not ask for.
#[test]
fn no_second_look_takes_away_what_came_of_a_question() {
    let stays = |rig: &mut Rig, said: &str| {
        let shown = rig.window.shown();
        assert!(shown.contains(said) && shown.contains(NOT_NOW), "{shown}");
        let all = rig.looked.len();
        assert_eq!(waits(rig, 5000), None);
        assert_eq!((rig.window.shown(), rig.looked.len()), (shown, all));
    };
    // The question went, and there is no such model any more. The look after that has no list.
    for (why, said) in [
        (Error::UnknownModel("mac".into()), "mac"),
        (Error::NoModel, "model"),
    ] {
        let mut rig = Rig::opened();
        let before = rig.window.shown();
        assert!(!before.contains(NOT_NOW));
        let ticket = rig.ask_only("Which?").ticket();
        rig.desk.rows = Err(ReadError::NotNow);
        rig.hears(ticket, Err(why));
        rig.window.done(ticket);
        rig.run();
        let notice = rig.window.face().notice.clone();
        // More is there than the words about the list.
        let own = notice.replace(NOT_NOW, "");
        assert!(own.contains(said), "{notice}");
        stays(&mut rig, own.trim());
    }
    // Stop, before the comparison was over.
    let compares = || {
        let mut rig = Rig::opened();
        rig.types("Which?");
        rig.key(RETURN);
        rig.desk.rows = Err(ReadError::NotNow);
        rig
    };
    let mut rig = compares();
    rig.window.stop();
    rig.run();
    stays(&mut rig, "Nothing was sent.");
    // Kokoro was behind another window and is in front again, before it was over.
    let mut rig = compares();
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    stays(&mut rig, crate::state::AGAIN);
}

const HIDDEN: &str = "Kokoro cannot see Print Shop – Orders now, so only its name goes along. Choose \
                      Read again to try once more.";
const READS: &str = "Read";

/// Kokoro came to the front and has the list, but the window before it could not be read just then.
fn comes_without_the_window(answers: Vec<sumi_ai::Result<Piece>>) -> Rig {
    let mut desk = Desk::new().answers(answers);
    desk.set(1, Err(ReadError::NotNow));
    let mut rig = Rig::new(desk);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    assert_eq!(&*rig.window.face().notice, HIDDEN);
    assert_eq!(first_label(&rig), "Print Shop – Orders, only its name ×");
    assert_eq!(rig.looked, [LIST, READS]);
    rig
}

fn first_label(rig: &Rig) -> String {
    rig.window.face().labels[0].text.clone()
}

/// The window can be read from now on.
fn in_view(rig: &mut Rig) {
    rig.desk.set(1, Ok(Inside::orders(&[1042, 1043])));
}

fn is_read(rig: &Rig) {
    assert_eq!(&*rig.window.face().notice, "");
    assert_eq!(first_label(rig), "Print Shop – Orders, 2 selected ×");
}

/// Nothing more is looked at by itself, and what is shown stays.
fn rests(rig: &mut Rig) {
    let (shown, all) = (rig.window.shown(), rig.looked.len());
    for _ in 0..5 {
        assert_eq!(waits(rig, 1000), None);
    }
    assert_eq!((rig.window.shown(), rig.looked.len()), (shown, all));
}

/// `windowd` can also be slow between the list and the window.
#[test]
fn a_window_that_is_refused_for_now_is_read_once_more() {
    let mut rig = comes_without_the_window(vec![]);
    in_view(&mut rig);
    assert_eq!(waits(&mut rig, 400), Some(Duration::from_millis(600)));
    assert_eq!(rig.looked.len(), 2);
    waits(&mut rig, 600);
    is_read(&rig);
    assert_eq!(rig.looked, [LIST, READS, LIST, READS]);
    rests(&mut rig);

    // It is out of view, or `windowd` is slow twice: the words stay until the next time in front.
    let mut rig = comes_without_the_window(vec![]);
    waits(&mut rig, 1000);
    assert_eq!(&*rig.window.face().notice, HIDDEN);
    assert_eq!(rig.looked.len(), 4);
    rests(&mut rig);
    rig.window.again();
    rig.run();
    assert_eq!(rig.looked.len(), 6);
    rests(&mut rig);
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    waits(&mut rig, 1000);
    assert_eq!(rig.looked.len(), 10);
    rests(&mut rig);

    // Not from behind another window.
    let mut rig = comes_without_the_window(vec![]);
    rig.window.event(&Event::DidResignActive);
    rests(&mut rig);

    // Another reason does not change in a second.
    for why in [
        ReadError::Denied,
        ReadError::NotDescribed,
        ReadError::NoAnswer,
        ReadError::Bad,
        ReadError::Busy,
    ] {
        let mut rig = Rig::opened();
        rig.desk.set(1, Err(why));
        rig.window.event(&Event::DidBecomeActive);
        rig.run();
        rests(&mut rig);
    }

    // A window that the person adds is read once more too.
    let mut rig = Rig::opened();
    let inside = rig.desk.inside[1].1.clone();
    rig.desk.set(2, Err(ReadError::NotNow));
    rig.window.tick(2).unwrap().set(true);
    waits(&mut rig, 0);
    assert!(rig.window.face().notice.contains("cannot see Edit"));
    rig.desk.set(2, inside);
    waits(&mut rig, 0);
    waits(&mut rig, 1000);
    assert_eq!(&*rig.window.face().notice, "");
    let label = rig.window.face().labels[1].text.clone();
    assert_eq!(label, "Edit – notes.txt, text selected ×");
    rests(&mut rig);

    // What was new in the look before is still said.
    let mut rig = Rig::opened();
    rig.desk.set(2, Err(ReadError::NotNow));
    rig.desk.rows().truncate(2);
    rig.window.tick(2).unwrap().set(true);
    waits(&mut rig, 0);
    in_view(&mut rig);
    rig.desk.set(2, Ok(Inside::text("a line")));
    waits(&mut rig, 0);
    waits(&mut rig, 1000);
    assert_eq!(rig.looked.len(), 8);
    let notice = rig.window.face().notice.clone();
    assert_eq!(&*notice, "The other windows have changed.");
}

/// So it was in a guest: no list at first, and in the look after that the window could not be read.
#[test]
fn the_list_and_the_window_each_have_one_more_look() {
    let slow = |rig: &mut Rig, list: bool, window: bool| {
        rig.desk.rows = if list {
            Err(ReadError::NotNow)
        } else {
            Desk::new().rows
        };
        in_view(rig);
        if window {
            rig.desk.set(1, Err(ReadError::NotNow));
        }
    };
    let mut rig = comes(ReadError::NotNow);
    slow(&mut rig, false, true);
    waits(&mut rig, 1000);
    assert_eq!(&*rig.window.face().notice, HIDDEN);
    slow(&mut rig, false, false);
    assert_eq!(waits(&mut rig, 400), Some(Duration::from_millis(600)));
    waits(&mut rig, 600);
    is_read(&rig);
    assert_eq!(rig.looked, [LIST, LIST, READS, LIST, READS]);
    rests(&mut rig);

    // Each only once, in whatever order, so there are three looks at most.
    for order in [
        [true, false, true],
        [true, false, false],
        [false, true, false],
        [false, true, true],
    ] {
        let mut rig = Rig::new(Desk::new());
        for (n, list) in order.into_iter().enumerate() {
            slow(&mut rig, list, true);
            if n == 0 {
                rig.window.event(&Event::DidBecomeActive);
                rig.run();
            } else {
                waits(&mut rig, 0);
                waits(&mut rig, 1000);
            }
            let lists = rig.looked.iter().filter(|act| *act == LIST).count();
            assert_eq!(lists, n + 1, "{order:?}");
        }
        rests(&mut rig);
    }
}

/// What the person does within the second counts, and not the look that was still to come.
#[test]
fn the_person_can_be_faster_than_the_second_look_at_a_window() {
    // They ask, and the window can be read by now. That is new, so nothing goes, and the notice stays.
    let mut rig = comes_without_the_window(vec![text("Two."), END]);
    waits(&mut rig, 300);
    in_view(&mut rig);
    rig.ask("Which?");
    let notice = rig.window.face().notice.clone();
    assert!(notice.contains(crate::state::AGAIN), "{notice}");
    assert_eq!(first_label(&rig), "Print Shop – Orders, 2 selected ×");
    assert_eq!(rig.asked(), 0);
    rests(&mut rig);

    // They ask, and it still cannot be read. Its name goes, as it is shown, and nothing changes behind
    // the answer.
    let mut rig = comes_without_the_window(vec![text("Two."), END]);
    waits(&mut rig, 300);
    rig.ask("Which?");
    assert_eq!(rig.asked(), 1);
    in_view(&mut rig);
    rests(&mut rig);

    // They ask, and now there is no list. That nothing was sent is for them to read.
    for (list, inside) in [
        (Err(ReadError::NotNow), Ok(Inside::new())),
        (Desk::new().rows, Err(ReadError::Busy)),
    ] {
        let mut rig = comes_without_the_window(vec![]);
        waits(&mut rig, 300);
        rig.desk.rows = list;
        rig.desk.set(1, inside);
        rig.ask("Which?");
        let notice = rig.window.face().notice.clone();
        assert!(notice.contains("Nothing was sent."), "{notice}");
        rests(&mut rig);
    }

    // They choose **Read again**. The second begins with that answer.
    let mut rig = comes_without_the_window(vec![]);
    waits(&mut rig, 900);
    rig.window.again();
    rig.run();
    assert_eq!(waits(&mut rig, 900), Some(Duration::from_millis(100)));
    assert_eq!(rig.looked.len(), 4);
    waits(&mut rig, 100);
    assert_eq!(rig.looked.len(), 6);
    rests(&mut rig);

    // They take the label away. Then there is nothing to read, and it does not come back.
    let mut rig = comes_without_the_window(vec![]);
    waits(&mut rig, 300);
    let part = rig.window.face().labels[0].part;
    rig.window.remove(part);
    rig.draw();
    in_view(&mut rig);
    rests(&mut rig);
    assert_eq!(rig.looked.len(), 2);
    assert_eq!(rig.labels(), ["2 window names ×"]);

    // What is left never says what is in it, so another look brings nothing.
    let mut rig = Rig::opened();
    rig.window.tick(3).unwrap().set(true);
    waits(&mut rig, 0);
    rig.desk.set(1, Err(ReadError::NotNow));
    rig.window.again();
    rig.run();
    assert_eq!(first_label(&rig), "Print Shop – Orders, only its name ×");
    let part = rig.window.face().labels[0].part;
    rig.window.remove(part);
    rig.draw();
    assert_eq!(first_label(&rig), "Suzuri – ~, only its name ×");
    rests(&mut rig);
}

/// The person saw "only its name", and then more goes along without anything that they did.
#[test]
fn a_label_that_changes_by_itself_needs_its_time() {
    for (press, presses) in PRESSES {
        let mut rig = comes_without_the_window(vec![text("Two."), END]);
        rig.types("Which?");
        rig.after(3000);
        rig.draw();
        in_view(&mut rig);
        waits(&mut rig, 1000);
        is_read(&rig);
        for ms in [0, 1, 498] {
            rig.after(ms);
            presses(&mut rig);
            assert!(!rig.window.face().runs, "{press} {ms}");
            rig.draw();
        }
        rig.after(1);
        presses(&mut rig);
        assert!(rig.window.face().runs, "{press}");
    }
}

/// As with the list: this is for the person to read.
#[test]
fn no_second_look_at_a_window_takes_away_what_came_of_a_question() {
    let mut rig = Rig::opened();
    let ticket = rig.ask_only("Which?").ticket();
    rig.desk.set(1, Err(ReadError::NotNow));
    rig.hears(ticket, Err(Error::UnknownModel("mac".into())));
    rig.window.done(ticket);
    rig.run();
    let shown = rig.window.shown();
    assert!(
        shown.contains("no model") && shown.contains(HIDDEN),
        "{shown}"
    );
    rests(&mut rig);

    // Called off before the comparison was over.
    let ends: [Change; 2] = [
        |rig| rig.window.stop(),
        |rig| rig.window.event(&Event::DidBecomeActive),
    ];
    for end in ends {
        let mut rig = Rig::opened();
        rig.types("Which?");
        rig.key(RETURN);
        rig.desk.set(1, Err(ReadError::NotNow));
        end(&mut rig);
        rig.run();
        let shown = rig.window.shown();
        assert!(shown.contains(HIDDEN), "{shown}");
        rests(&mut rig);
    }
}

/// A new place has to be read too, and it stays through the second look.
#[test]
fn the_second_look_keeps_the_news_of_another_model() {
    let mut rig = Rig::opened();
    let models = rig.desk.models.as_mut().unwrap();
    models.models[0] = sumi_ai::fake::another_server(&models.models[0]);
    let rows = std::mem::replace(&mut rig.desk.rows, Err(ReadError::NotNow));
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    let news = "The model may have changed or moved.";
    let shown = rig.window.shown();
    assert!(shown.contains(news) && shown.contains(NOT_NOW), "{shown}");
    rig.desk.rows = rows;
    waits(&mut rig, 1000);
    let shown = rig.window.shown();
    assert!(shown.contains(news) && !shown.contains(NOT_NOW), "{shown}");
}

/// It starts with the desktop, closed at the top of the screen. There it draws once, and waits for the
/// person without a look at the windows, a question to the model service or a clock.
#[test]
fn before_it_is_opened_it_draws_and_does_nothing_else() {
    let mut rig = Rig::new(Desk::new());
    for size in [(640, 34), (1280, 34), (1920, 34), (640, 480)] {
        rig.resize(size.0, size.1);
        assert!(rig.looks.borrow().is_empty() && rig.window.job().is_none());
        assert_eq!(rig.window.turn(rig.now), None);
    }
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    assert_eq!(rig.window.shown(), Rig::opened().window.shown());
}
