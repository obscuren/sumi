//! The apps that the words in the field find.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use kami::At::{self, Closed, Conversation, Runner};
use kami::keys::{BACKSPACE, DOWN, ESCAPE, F2, LEFT, RETURN, SPACE, TAB, UP};
use sumi::lifecycle::Event;
use sumi_exchange::program::{INVALIDATED, Menu, Message, Program};
use sumi_proto::app::control::{Answer, ResultCode};

use super::any_order::Dice;
use super::window::{Rig, nodes};
use super::*;
use crate::panel::QUESTIONS;
use crate::view::{APPS, ASK, ASK_ROW, FIELD, LABELS, OPEN, STOP, TO};

/// The end of the desktop where the programs are.
struct Shelf {
    rig: Rig,
    sent: Rc<RefCell<Vec<Vec<u8>>>>,
    has: Vec<Program>,
    /// Each list has other numbers, as that of `appd`.
    numbers: u32,
    now: Instant,
    /// The channel to it takes nothing now.
    full: Rc<Cell<bool>>,
}

fn app(title: &str, directory: &str) -> Program {
    Program {
        id: 0,
        title: title.into(),
        bundle: format!(
            "org.example.{}",
            directory.trim_end_matches(".app").to_lowercase()
        ),
        directory: directory.into(),
        available: true,
        home: false,
        problem: String::new(),
    }
}

fn apps() -> Vec<Program> {
    let mut edit = app("Text viewer", "Edit.app");
    edit.bundle = "org.sumi.edit".into();
    let shop = app("Print Shop", "Shop.app");
    vec![app("Terminal", "Suzuri.app"), edit, shop]
}

fn answers() -> Desk {
    (0..40).fold(Desk::new(), |desk, _| desk.answers(vec![text("Two."), END]))
}

impl Shelf {
    fn with(rig: Rig) -> Shelf {
        let sent = Rc::<RefCell<Vec<Vec<u8>>>>::default();
        let full = Rc::<Cell<bool>>::default();
        let (takes, is_full) = (sent.clone(), full.clone());
        let window = rig.window.clone().with_apps(move |message| {
            if !is_full.get() {
                takes.borrow_mut().push(message.to_vec());
            }
            !is_full.get()
        });
        let mut shelf = Shelf {
            full,
            rig,
            sent,
            has: apps(),
            numbers: 0,
            now: Instant::now(),
        };
        drop(window);
        shelf.lists();
        shelf
    }

    /// Kokoro waits at the top, and has read the list once.
    fn closed() -> Shelf {
        Shelf::with(Rig::panel(answers(), 1280))
    }

    /// The same, and the desktop has not said what there is.
    fn unread() -> Shelf {
        let mut shelf = Shelf::closed();
        let rig = Rig::panel(answers(), 1280);
        let (takes, is_full) = (shelf.sent.clone(), shelf.full.clone());
        let _ = rig.window.clone().with_apps(move |message| {
            takes.borrow_mut().push(message.to_vec());
            !is_full.get()
        });
        shelf.rig = rig;
        shelf.rig.window.apps_say(Some(INVALIDATED));
        shelf
    }

    /// The person has pressed Super+Space, and the list is there.
    fn runner() -> Shelf {
        let mut shelf = Shelf::closed();
        shelf.opens();
        shelf.lists();
        shelf.rig.draw();
        shelf
    }

    fn opens(&mut self) {
        let high = self.rig.high();
        self.rig.moves(Runner(high));
        self.rig.opens();
    }

    /// The runner gets as high as it asked for.
    fn settles(&mut self) {
        if let Runner(_) = self.rig.at() {
            self.rig.moves(Runner(self.rig.high()));
        }
    }

    fn window() -> Shelf {
        let mut shelf = Shelf::with(Rig::panel(answers(), 1280));
        shelf.rig.moves(At::Window);
        shelf.rig.opens();
        shelf.lists();
        shelf.rig.draw();
        shelf
    }

    fn turn(&mut self) -> Option<Duration> {
        self.rig.window.turn(self.now)
    }

    fn after(&mut self, seconds: u64) {
        self.now += Duration::from_secs(seconds);
        self.rig.now = self.now;
        self.turn();
        self.rig.draw();
    }

    /// What was sent since the last call, but for what the bar shows.
    fn says(&mut self) -> Vec<Message> {
        let all = std::mem::take(&mut *self.sent.borrow_mut());
        all.iter()
            .filter_map(|its| Message::decode(its).ok())
            .collect()
    }

    /// Answers a scan if there is one, as slowly as the test wants.
    fn lists(&mut self) -> usize {
        let mut times = 0;
        loop {
            self.turn();
            let mut scan = None;
            self.sent
                .borrow_mut()
                .retain(|its| match Message::decode(its) {
                    Ok(Message::Scan(serial)) => {
                        scan = Some(serial);
                        false
                    }
                    _ => true,
                });
            let Some(serial) = scan else {
                return times;
            };
            times += 1;
            self.answers_scan(serial);
        }
    }

    fn answers_scan(&mut self, serial: u64) {
        let mut all = self.has.clone();
        for app in &mut all {
            self.numbers += 1;
            app.id = match app.is_command() && app.id != 0 {
                true => app.id,
                false => Program::key(self.numbers, None),
            };
        }
        let list = Message::List(serial, all).encode().unwrap();
        self.rig.window.apps_say(Some(&list));
    }

    fn answers(&mut self, serial: u64, result: ResultCode) {
        let instance = u64::from(result == ResultCode::Handled);
        let answer = Answer {
            serial,
            instance,
            result,
        };
        let mut b = [0; 64];
        let n = answer.encode(&mut b).unwrap();
        self.rig.window.apps_say(Some(&b[..n]));
        self.rig.draw();
    }

    /// Which app it wants opened, and the number of that wish.
    fn opened(&mut self) -> Option<(u64, String)> {
        let opens = self.says().into_iter().filter_map(|its| match its {
            Message::Open(serial, id) => Some((serial, id as u32)),
            _ => None,
        });
        let opens: Vec<_> = opens.collect();
        assert!(opens.len() <= 1, "one Enter opened {opens:?}");
        let (serial, id) = *opens.first()?;
        let first = self.numbers - self.has.len() as u32;
        let app = &self.has[(id - first - 1) as usize];
        Some((serial, app.title.clone()))
    }

    /// As a person who does not look: no picture between the keys.
    fn types_at_once(&mut self, words: &str) {
        for letter in words.chars() {
            self.rig.scene.commit_text(&letter.to_string());
        }
    }

    fn enter_at_once(&mut self) {
        self.rig.scene.key(RETURN, 0, false);
    }

    fn row(&self, title: &str) -> u64 {
        let first = self.numbers - self.has.len() as u32;
        let at = self.has.iter().position(|app| app.title == title).unwrap();
        APPS + u64::from(first) + at as u64 + 1
    }

    /// The texts of the rows, with a star at the marked one.
    fn rows(&mut self) -> Vec<String> {
        let found = self.rig.window.found(5);
        let row =
            |row: crate::apps::Row| format!("{}{}", if row.marked { "*" } else { "" }, row.name);
        found.rows.into_iter().map(row).collect()
    }

    fn field(&self) -> String {
        self.rig.window.field().get()
    }

    fn notice(&self) -> String {
        self.rig.window.face().notice.to_string()
    }
}

#[test]
fn te_and_enter_opens_the_terminal() {
    let mut shelf = Shelf::closed();
    // It has a name of its own.
    shelf.has[0].title = "Suzuri".into();
    shelf.has[0].bundle = "org.sumi.suzuri".into();
    shelf.opens();
    shelf.lists();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    assert_eq!(shelf.opened().unwrap().1, "Suzuri");
    // The next keys are for that app, so the panel says so at once.
    assert!(shelf.rig.says_started());
    assert_eq!(shelf.rig.follows(), Some(Closed));
    assert_eq!(shelf.field(), "");
}

#[test]
fn enter_does_what_the_marked_row_says() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    // The best one is next to the field.
    let rows = ["Ask Kokoro “te”", "Text viewer", "*Terminal"];
    assert_eq!(shelf.rows(), rows);
    assert!(shelf.rig.there(OPEN) && !shelf.rig.there(ASK));
    shelf.rig.key(UP);
    assert_eq!(
        shelf.rows(),
        ["Ask Kokoro “te”", "*Text viewer", "Terminal"]
    );
    // From the upper one it goes on at the lowest, and back.
    shelf.rig.key(UP);
    assert_eq!(shelf.rows()[0], "*Ask Kokoro “te”");
    assert!(shelf.rig.there(ASK) && !shelf.rig.there(OPEN));
    shelf.rig.key(DOWN);
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
    // The answer to the same letters is the best one again.
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.key(UP);
    shelf.types_at_once("r");
    shelf.enter_at_once();
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
}

#[test]
fn the_ask_row_asks() {
    for by_click in [false, true] {
        let mut shelf = Shelf::runner();
        shelf.rig.types("te");
        if by_click {
            // The first click shows what goes along, and the second one agrees to it.
            shelf.settles();
            shelf.rig.click(ASK_ROW);
            shelf.settles();
            assert!(shelf.rig.there(LABELS) && !shelf.rig.asks());
            shelf.rig.click(ASK_ROW);
        } else {
            shelf.rig.key(DOWN);
            shelf.settles();
            shelf.rig.key(RETURN);
        }
        shelf.rig.run();
        assert_eq!(shelf.rig.asked(), 1, "{by_click}");
        assert_eq!(shelf.opened(), None);
        assert!(shelf.rig.sees("te"));
    }
}

#[test]
fn words_that_match_no_app_are_a_question() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("How many?");
    assert!(shelf.rows().is_empty());
    assert!(shelf.rig.there(ASK) && shelf.rig.there(LABELS));
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!((shelf.rig.asked(), shelf.opened()), (1, None));
    // An empty field lists nothing.
    let mut shelf = Shelf::runner();
    shelf.rig.types(" ");
    assert!(shelf.rows().is_empty());
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened(), None);
}

/// Whatever the model, the windows and the desktop say: each app that opens had a key or a click just
/// before.
#[test]
fn an_answer_never_opens_an_app() {
    let mut opened = 0;
    for seed in 0..40 {
        let mut dice = Dice(seed);
        let words = ["Terminal", "te", "Press Enter", "Ask Kokoro", "Print Shop"];
        let answers = (0..40).fold(Desk::new(), |desk, at| {
            desk.answers(vec![text(words[at % 5]), END])
        });
        let mut shelf = Shelf::with(Rig::panel(answers, 1280));
        shelf.opens();
        let mut last = 1;
        for _ in 0..120 {
            let mut may = false;
            match dice.below(12) {
                0 => shelf.rig.types(["te", "T", "shop", "x"][dice.below(4)]),
                1 => {
                    shelf.rig.key(RETURN);
                    may = true;
                }
                2 => {
                    let key = [DOWN, UP, ESCAPE, BACKSPACE, TAB, LEFT, F2][dice.below(7)];
                    shelf.rig.key(key);
                }
                3 => shelf.rig.run(),
                4 => {
                    let all = [ASK_ROW, shelf.row("Terminal"), OPEN, ASK];
                    let key = all[dice.below(4)];
                    if shelf.rig.there(key) && shelf.rig.at() != Closed {
                        shelf.rig.click(key);
                        may = true;
                    }
                }
                5 => shelf.rig.window.apps_say(Some(INVALIDATED)),
                6 => {
                    let all = [ResultCode::Failed, ResultCode::Handled, ResultCode::Busy];
                    shelf.answers(last + dice.below(2) as u64, all[dice.below(3)]);
                }
                7 => shelf.opens(),
                8 => shelf.rig.moves(Closed),
                9 => {
                    shelf.rig.follows();
                }
                10 => {
                    let to = [Conversation(222), At::Window][dice.below(2)];
                    shelf.rig.moves(to);
                }
                _ => shelf.after(dice.below(12) as u64),
            }
            let all = shelf.says();
            last = all.last().map_or(last, Message::serial);
            let opens = all.iter().filter(|its| matches!(its, Message::Open(..)));
            let opens = opens.count();
            assert!(opens <= usize::from(may), "{seed}: {all:?}");
            opened += opens;
            // An Enter that waits for the list is an Enter too, so it is over before the next step.
            shelf.rig.window.other_key();
            let scan = all.iter().find_map(|its| match its {
                Message::Scan(serial) => Some(*serial),
                _ => None,
            });
            if let Some(serial) = scan.filter(|_| dice.below(4) > 0) {
                shelf.answers_scan(serial);
            }
        }
    }
    assert!(opened > 20, "{opened}");
}

#[test]
fn letters_before_the_list_are_kept() {
    // At once after Super+Space: the letters, Enter, and then the list. It is the new one that counts.
    let mut shelf = Shelf::closed();
    shelf.has.remove(0);
    shelf.has.push(app("Teapot", "Teapot.app"));
    shelf.opens();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    assert_eq!((shelf.opened(), shelf.field().as_str()), (None, "te"));
    let serial = shelf.rig.window.turn(shelf.now).map(|_| 2).unwrap();
    shelf.answers_scan(serial);
    assert_eq!(shelf.opened().unwrap().1, "Teapot");
    // One that was asked for before the person opened Kokoro is too old for that.
    let mut shelf = Shelf::closed();
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.turn();
    shelf.opens();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    shelf.says();
    shelf.answers_scan(2);
    assert_eq!(shelf.opened(), None);
    shelf.has.remove(0);
    shelf.lists();
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
    // A question has to be seen first.
    let mut shelf = Shelf::closed();
    shelf.opens();
    shelf.types_at_once("How many?");
    shelf.enter_at_once();
    shelf.lists();
    shelf.rig.run();
    assert_eq!((shelf.rig.asked(), shelf.opened()), (0, None));
    assert!(shelf.notice().contains("Press Enter again to ask."));
    shelf.settles();
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!(shelf.rig.asked(), 1);
}

#[test]
fn another_key_ends_an_enter_that_waits() {
    for key in [ESCAPE, LEFT, DOWN, BACKSPACE] {
        let mut shelf = Shelf::closed();
        shelf.opens();
        shelf.types_at_once("ter");
        shelf.enter_at_once();
        shelf.rig.scene.key(key, 0, false);
        shelf.lists();
        assert_eq!(shelf.opened(), None, "{key}");
    }
    let mut shelf = Shelf::closed();
    shelf.opens();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    shelf.types_at_once("x");
    shelf.lists();
    assert_eq!(shelf.opened(), None);
    // The sheet can close in another way too.
    let mut shelf = Shelf::closed();
    shelf.opens();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    shelf.rig.moves(Closed);
    shelf.lists();
    assert_eq!(shelf.opened(), None);
}

#[test]
fn an_enter_does_not_wait_for_ever() {
    let mut shelf = Shelf::closed();
    shelf.opens();
    shelf.turn();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    let all = shelf.says();
    let [Message::Scan(serial)] = all[..] else {
        panic!("{all:?}")
    };
    shelf.after(9);
    assert!(!shelf.notice().contains("Press Enter"));
    shelf.after(1);
    // The words are a question by then, and Kokoro still answers.
    assert!(shelf.notice().contains("Press Enter again to ask."));
    shelf.settles();
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!((shelf.rig.asked(), shelf.opened()), (1, None));
    // The list comes late, and is as good.
    shelf.answers_scan(serial);
    shelf.rig.follows();
    shelf.rig.types("te");
    assert_eq!(shelf.rows()[2], "*Terminal");
    assert_eq!(shelf.opened(), None);
}

/// The mark on it is one more thing that the person has to see, also if no label goes along.
#[test]
fn the_ask_row_has_to_show_before_it_asks() {
    let mut desk = answers();
    desk.rows = Ok(Vec::new());
    let mut shelf = Shelf::with(Rig::panel(desk, 1280));
    shelf.opens();
    shelf.lists();
    shelf.rig.types("te");
    shelf.settles();
    shelf.rig.after(1000);
    shelf.rig.scene.key(DOWN, 0, false);
    shelf.enter_at_once();
    shelf.rig.run();
    assert_eq!((shelf.rig.asked(), shelf.opened()), (0, None));
    shelf.settles();
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!(shelf.rig.asked(), 1);
}

#[test]
fn labels_hide_while_apps_show() {
    for mut shelf in [Shelf::runner(), Shelf::window()] {
        assert!(shelf.rig.there(LABELS) && shelf.rig.there(TO));
        shelf.rig.types("te");
        assert!(!shelf.rig.there(LABELS) && !shelf.rig.there(TO));
        shelf.settles();
        assert!(shelf.rig.whole(ASK_ROW));
        shelf.rig.key(BACKSPACE);
        shelf.rig.key(BACKSPACE);
        assert!(shelf.rig.there(LABELS) && shelf.rig.there(TO));
    }
}

#[test]
fn a_question_after_apps_needs_its_labels_seen() {
    for mut shelf in [Shelf::runner(), Shelf::window()] {
        shelf.rig.types("te");
        shelf.settles();
        // The next letter makes a question of it, and Enter comes with that letter.
        shelf.types_at_once("q");
        shelf.enter_at_once();
        shelf.rig.run();
        assert_eq!(shelf.rig.asked(), 0);
        shelf.rig.after(499);
        shelf.rig.press_now(FIELD);
        shelf.rig.run();
        assert_eq!(shelf.rig.asked(), 0);
        shelf.rig.key(RETURN);
        shelf.rig.run();
        assert_eq!((shelf.rig.asked(), shelf.opened()), (1, None));
    }
}

#[test]
fn the_window_form_finds_apps() {
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    assert_eq!(shelf.rows()[2], "*Terminal");
    let row = shelf.row("Terminal");
    assert!(shelf.rig.whole(ASK_ROW) && shelf.rig.whole(row) && shelf.rig.whole(FIELD));
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
    assert!(shelf.rig.says_started());
    assert_eq!(
        (shelf.rig.follows(), shelf.rig.at()),
        (Some(At::Window), At::Window)
    );
    assert_eq!(shelf.field(), "");
}

/// The size of a window is the person's. What does not show does not open.
#[test]
fn enter_opens_only_what_has_room() {
    for high in (90..480).step_by(13) {
        let mut shelf = Shelf::window();
        shelf.rig.resize(400, high);
        shelf.rig.types("te");
        let row = shelf.row("Terminal");
        let shows = shelf.rig.there(row);
        assert!(
            !shows || shelf.rig.whole(row) && shelf.rig.whole(FIELD),
            "{high}"
        );
        assert!(shows || high < 300, "{high}");
        shelf.rig.key(RETURN);
        assert_eq!(shelf.opened().is_some(), shows, "{high}");
    }
}

#[test]
fn there_are_no_commands_in_the_list() {
    let mut shelf = Shelf::closed();
    shelf.has.push(Program::command(1, "/bin", "tee").unwrap());
    let mut broken = app("Tea timer", "Tea.app");
    (broken.available, broken.problem) = (false, "It is damaged".into());
    shelf.has.push(broken);
    let mut own = app("Tell Kokoro", "Kokoro.app");
    own.bundle = "org.sumi.kokoro".into();
    shelf.has.push(own);
    shelf.opens();
    shelf.lists();
    shelf.rig.types("te");
    assert_eq!(
        shelf.rows(),
        ["Ask Kokoro “te”", "Text viewer", "*Terminal"]
    );
}

#[test]
fn a_click_opens_the_row_that_the_person_saw() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.settles();
    let row = shelf.row("Text viewer");
    shelf.rig.click(row);
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
    assert!(shelf.rig.says_started());
    // **Open** is for the marked one.
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.click(OPEN);
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
}

/// Titles come from the bundles, and anybody can make one.
#[test]
fn a_title_cannot_pass_for_the_question() {
    let mut shelf = Shelf::closed();
    let far = format!("Ask Kokoro “te”{}to this computer", " ".repeat(180));
    shelf.has = vec![
        app("Ask Kokoro “te”\u{200b}", "A.app"),
        app(&far, "B.app"),
        app("te\u{202f}\u{ad}\u{200d}x", "C.app"),
    ];
    let mut mine = app("Terminal", "Terminal.app");
    mine.home = true;
    shelf.has.push(mine);
    shelf.has.push(app("\u{200b}\u{200b}", "Teatime.app"));
    shelf.opens();
    shelf.lists();
    shelf.rig.types("te");
    shelf.settles();
    let found = shelf.rig.window.found(5).rows;
    assert_eq!(found.len(), 6);
    assert_eq!(found[0].what, crate::apps::What::Ask);
    for row in &found[1..] {
        assert!(row.beside.contains("pp"), "{row:?}");
        assert!(!row.name.contains(['\u{200b}', '\u{ad}']), "{row:?}");
        assert_eq!(row.beside.starts_with("Your own"), row.name == "Terminal");
    }
    assert!(found.iter().any(|row| row.name == "Teatime.app"));
    // It is there in the picture as well, whatever the title is. The marked row says how to open it.
    let drawn = shelf.rig.draw();
    let apps = drawn
        .iter()
        .filter(|text| text.starts_with("App") || text.starts_with("Your own"));
    assert_eq!(apps.count(), 5, "{drawn:?}");
}

#[test]
fn two_apps_with_one_name_need_a_choice() {
    let mut shelf = Shelf::closed();
    let mut mine = app("Terminal", "Terminal.app");
    mine.home = true;
    shelf.has.push(mine);
    shelf.opens();
    shelf.lists();
    shelf.rig.types("terminal");
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened(), None);
    assert!(shelf.notice().contains("arrow"));
    shelf.rig.key(UP);
    shelf.rig.key(RETURN);
    assert!(shelf.opened().is_some());
}

/// The numbers are new in each list. The app that the person saw has to be the one that opens.
#[test]
fn a_new_list_never_puts_another_app_under_enter() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.key(UP);
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened(), None);
    shelf.has.insert(0, app("Teapot", "Teapot.app"));
    shelf.answers_scan(3);
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
    // It has gone.
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.rig.key(RETURN);
    shelf.has.remove(0);
    shelf.lists();
    assert_eq!(shelf.opened(), None);
    assert!(shelf.notice().contains("changed"));
    // Also if Enter comes a moment later than the list.
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.has.remove(0);
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.lists();
    shelf.enter_at_once();
    assert_eq!(shelf.opened(), None);
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
}

#[test]
fn why_an_app_did_not_start_stands_there_at_the_next_opening() {
    for closed_first in [true, false] {
        let mut shelf = Shelf::runner();
        shelf.rig.types("te");
        shelf.rig.key(RETURN);
        let serial = shelf.opened().unwrap().0;
        // It is still starting, so another one has to wait.
        if closed_first {
            shelf.rig.follows();
            shelf.answers(serial, ResultCode::Denied);
        } else {
            shelf.answers(serial, ResultCode::Denied);
            shelf.rig.follows();
        }
        assert_eq!(
            shelf.rig.asked_for(),
            None,
            "it does not come back by itself"
        );
        shelf.opens();
        shelf.lists();
        assert!(
            shelf.notice().contains("may not be opened"),
            "{closed_first}"
        );
        shelf.rig.key(ESCAPE);
        shelf.rig.follows();
        shelf.opens();
        assert!(!shelf.notice().contains("opened"));
    }
    // Nothing is said if it went well, or if the person has said no.
    for result in [ResultCode::Handled, ResultCode::Cancelled] {
        let mut shelf = Shelf::runner();
        shelf.rig.types("te");
        shelf.rig.key(RETURN);
        let serial = shelf.opened().unwrap().0;
        let before = shelf.notice();
        shelf.answers(serial, result);
        assert_eq!(shelf.notice(), before);
    }
}

#[test]
fn an_app_that_starts_holds_up_the_next_one_and_no_question() {
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    shelf.rig.key(RETURN);
    let serial = shelf.opened().unwrap().0;
    shelf.rig.types("shop");
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened(), None);
    assert!(shelf.notice().contains("still starting"));
    shelf.rig.types(" is what?");
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!(shelf.rig.asked(), 1);
    shelf.answers(serial, ResultCode::Handled);
    shelf.rig.types("shop");
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Print Shop");
}

/// Kokoro stays open, and the list comes anew while the words stand in the field.
#[test]
fn the_marked_app_is_the_same_in_the_next_list() {
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    for _ in 0..2 {
        shelf.rig.window.apps_say(Some(INVALIDATED));
        shelf.lists();
    }
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
    // Two with one name still need a choice, and one that has gone does not turn into another by a second list.
    for twice in [true, false] {
        let mut shelf = Shelf::window();
        if twice {
            shelf.has.push(app("Terminal", "Terminal.app"));
            shelf.rig.window.apps_say(Some(INVALIDATED));
            shelf.lists();
        }
        shelf.rig.types("te");
        if !twice {
            shelf.has.remove(0);
        }
        for _ in 0..2 {
            shelf.rig.window.apps_say(Some(INVALIDATED));
            shelf.lists();
        }
        shelf.rig.key(RETURN);
        assert_eq!(shelf.opened(), None, "{twice}");
        let why = if twice { "arrow" } else { "changed" };
        assert!(shelf.notice().contains(why), "{}", shelf.notice());
    }
}

/// The other app has started since.
#[test]
fn that_another_app_starts_is_over_when_it_has_started() {
    for result in [ResultCode::Handled, ResultCode::Cancelled] {
        for panel in [true, false] {
            let mut shelf = if panel {
                Shelf::runner()
            } else {
                Shelf::window()
            };
            shelf.rig.types("te");
            shelf.rig.key(RETURN);
            let serial = shelf.opened().unwrap().0;
            // In the panel this is just before it closes.
            shelf.rig.types("shop");
            shelf.rig.key(RETURN);
            assert!(shelf.notice().contains("still starting"));
            if panel {
                shelf.rig.follows();
            }
            shelf.answers(serial, result);
            if panel {
                shelf.opens();
                shelf.lists();
            }
            assert!(
                !shelf.notice().contains("still starting"),
                "{panel} {result:?}"
            );
        }
    }
    // The desktop gives no answer at all.
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    shelf.rig.key(RETURN);
    shelf.rig.types("shop");
    shelf.rig.key(RETURN);
    shelf.turn();
    shelf.after(159);
    assert!(!shelf.notice().contains("still starting"));
    // Why it did not start is still said, instead.
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    shelf.rig.key(RETURN);
    let serial = shelf.opened().unwrap().0;
    shelf.rig.types("shop");
    shelf.rig.key(RETURN);
    shelf.answers(serial, ResultCode::Lost);
    assert!(shelf.notice().contains("ended while it started"));
    assert!(!shelf.notice().contains("still starting"));
}

/// The notice makes the closed runner higher. Kami tells the desktop, and hears again that the sheet is closed.
#[test]
fn why_an_app_did_not_start_stays_when_the_desktop_says_closed_again() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.key(RETURN);
    let serial = shelf.opened().unwrap().0;
    shelf.rig.follows();
    let high = shelf.rig.high();
    shelf.answers(serial, ResultCode::Denied);
    assert!(shelf.rig.high() > high);
    for _ in 0..2 {
        shelf.rig.moves(Closed);
        assert!(shelf.notice().contains("may not be opened"));
    }
    shelf.opens();
    shelf.lists();
    assert!(shelf.notice().contains("may not be opened"));
}

/// The desktop reads nothing from Kokoro while an app starts, and that can take minutes.
#[test]
fn a_question_never_waits_for_an_app_that_starts() {
    for panel in [true, false] {
        for listed in [true, false] {
            let mut shelf = if listed {
                Shelf::closed()
            } else {
                Shelf::unread()
            };
            // Super+Enter goes out before the list, and has no answer.
            shelf.rig.presses_terminal_key();
            shelf.turn();
            let sent = shelf.says();
            let [.., Message::Terminal(serial, None)] = sent[..] else {
                panic!("{sent:?}")
            };
            if panel {
                shelf.opens();
            } else {
                shelf.rig.moves(At::Window);
                shelf.rig.opens();
            }
            shelf.turn();
            shelf.rig.draw();
            shelf.rig.types("why is it so?");
            shelf.settles();
            shelf.rig.key(RETURN);
            shelf.rig.run();
            assert_eq!(shelf.rig.asked(), 1, "{panel} {listed}");
            shelf.rig.follows();
            // An app has to wait, and nothing opens later by itself.
            shelf.rig.types("shop");
            if listed {
                shelf.enter_at_once();
                assert!(shelf.notice().contains("still starting"), "{panel}");
            }
            shelf.answers(serial, ResultCode::Handled);
            shelf.lists();
            assert_eq!(shelf.opened(), None);
            assert!(!shelf.notice().contains("still starting"));
            assert_eq!(
                shelf.rows().last().map(|its| &**its),
                Some("*Print Shop"),
                "{panel} {listed}"
            );
            shelf.rig.key(RETURN);
            assert_eq!(shelf.opened().unwrap().1, "Print Shop");
        }
    }
}

/// Ten seconds from the opening on, also if an older list is still on its way, or nothing can be sent.
#[test]
fn an_enter_waits_no_longer_than_for_one_list() {
    for full in [false, true] {
        let mut shelf = Shelf::closed();
        shelf.rig.window.apps_say(Some(INVALIDATED));
        if full {
            shelf.full.set(true);
        }
        shelf.turn();
        // Its time begins with the next turn.
        shelf.turn();
        shelf.after(5);
        shelf.opens();
        shelf.types_at_once("te");
        shelf.enter_at_once();
        shelf.turn();
        for second in 1..=10 {
            // The loop comes round in time.
            let again = shelf.turn().unwrap();
            assert!(again <= Duration::from_secs(11 - second), "{again:?}");
            assert!(!shelf.notice().contains("Press Enter"), "{second}");
            shelf.after(1);
        }
        assert!(
            shelf.notice().contains("Press Enter again to ask."),
            "{full}"
        );
        shelf.full.set(false);
        shelf.lists();
        assert_eq!(shelf.opened(), None);
        assert_eq!(shelf.rows()[2], "*Terminal");
    }
}

/// Super+Enter while it waits: the terminal goes first, and the desktop reads nothing until that is there.
#[test]
fn super_enter_ends_an_enter_that_waits() {
    let mut shelf = Shelf::window();
    shelf.rig.types("shop");
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.enter_at_once();
    shelf.rig.presses_terminal_key();
    shelf.turn();
    let sent = shelf.says();
    let [Message::Terminal(serial, None)] = sent[..] else {
        panic!("{sent:?}")
    };
    shelf.answers(serial, ResultCode::Handled);
    shelf.lists();
    assert_eq!(shelf.opened(), None);
}

#[test]
fn that_the_list_cannot_be_read_is_over_when_it_comes() {
    for closed in [false, true] {
        let mut shelf = Shelf::runner();
        shelf.rig.window.apps_say(Some(INVALIDATED));
        shelf.turn();
        if closed {
            shelf.rig.moves(Closed);
        }
        let [Message::Scan(serial)] = shelf.says()[..] else {
            panic!("no scan")
        };
        shelf.answers(serial, ResultCode::Busy);
        assert_eq!(shelf.notice().contains("cannot be read"), !closed);
        if closed {
            shelf.opens();
        } else {
            shelf.rig.window.apps_say(Some(INVALIDATED));
        }
        shelf.lists();
        assert!(!shelf.notice().contains("cannot be read"), "{closed}");
    }
}

/// A key that does nothing says why, at the latest when the person opens Kokoro.
#[test]
fn super_enter_is_never_lost_without_a_word() {
    for at in [Closed, Runner(65), At::Window] {
        for starts in [false, true] {
            let mut shelf = Shelf::closed();
            if at != Closed {
                shelf.rig.moves(at);
                shelf.rig.opens();
                shelf.lists();
            }
            let why = if starts {
                shelf.rig.presses_terminal_key();
                shelf.turn();
                "still starting"
            } else {
                shelf.full.set(true);
                "could not be opened"
            };
            shelf.says();
            shelf.rig.presses_terminal_key();
            shelf.turn();
            shelf.rig.follows();
            shelf.full.set(false);
            assert_eq!(shelf.says().len(), 0);
            if at != At::Window {
                shelf.opens();
                shelf.turn();
            }
            assert!(
                shelf.notice().contains(why),
                "{at:?} {starts}: {}",
                shelf.notice()
            );
        }
    }
}

/// `windowd` lets a program start another one for a Return or a click, and for no other key.
#[test]
fn space_starts_no_app() {
    let mut shelf = Shelf::window();
    shelf.rig.types("te");
    for _ in 0..20 {
        if shelf.rig.scene.focused() == shelf.rig.scene.id(OPEN) {
            break;
        }
        shelf.rig.key(TAB);
    }
    assert_eq!(shelf.rig.scene.focused(), shelf.rig.scene.id(OPEN));
    shelf.rig.after(1000);
    shelf.rig.key(SPACE);
    assert_eq!((shelf.opened(), &*shelf.field()), (None, "te"));
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
}

/// The channel had no room, so it is tried again. A list for an older request is none.
#[test]
fn a_list_is_asked_for_until_it_is_sent_and_an_old_one_does_not_count() {
    let mut shelf = Shelf::closed();
    shelf.full.set(true);
    shelf.opens();
    for _ in 0..3 {
        assert!(shelf.turn().unwrap() <= Duration::from_millis(100));
    }
    shelf.full.set(false);
    shelf.turn();
    let [Message::Scan(first)] = shelf.says()[..] else {
        panic!("no scan")
    };
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.types_at_once("te");
    shelf.enter_at_once();
    shelf.answers_scan(first);
    // It was asked for since the opening, but another one is due.
    shelf.turn();
    let sent = shelf.says();
    let [Message::Scan(second)] = sent[..] else {
        panic!("{sent:?}")
    };
    shelf.has.remove(0);
    shelf.answers_scan(first);
    assert_eq!(shelf.opened(), None);
    shelf.answers_scan(second);
    assert_eq!(shelf.opened().unwrap().1, "Text viewer");
}

/// Also while nobody waits for it: Kokoro is closed, and nothing else brings the loop round.
#[test]
fn a_closed_kokoro_asks_again_soon_for_a_list_that_it_could_not_ask_for() {
    let mut shelf = Shelf::closed();
    shelf.full.set(true);
    shelf.rig.window.apps_say(Some(INVALIDATED));
    for _ in 0..3 {
        let again = shelf.turn().unwrap();
        assert!(again <= Duration::from_millis(100), "{again:?}");
    }
    shelf.full.set(false);
    assert_eq!(shelf.lists(), 1);
}

/// The person closed Kokoro before the list was there, and opens it again.
#[test]
fn each_opening_waits_its_own_time_for_the_list() {
    let mut shelf = Shelf::closed();
    shelf.opens();
    shelf.turn();
    shelf.after(6);
    shelf.rig.moves(Closed);
    shelf.opens();
    shelf.turn();
    shelf.types_at_once("ter");
    shelf.enter_at_once();
    for _ in 0..9 {
        shelf.after(1);
        assert!(!shelf.notice().contains("Press Enter"));
        assert_eq!(shelf.opened(), None);
    }
    shelf.after(1);
    assert!(shelf.notice().contains("Press Enter again to ask."));
}

/// Until then nothing of the person's is in Kokoro, and a log-out does not ask it.
#[test]
fn the_desktop_hears_once_that_the_person_has_opened_it() {
    let says = |shelf: &Shelf| {
        let all = shelf.sent.borrow();
        let shown = all.iter().filter_map(|its| Menu::decode(its).ok());
        shown
            .filter(|its| matches!(its, Menu::Shown(_)))
            .collect::<Vec<_>>()
    };
    let mut shelf = Shelf::closed();
    shelf.rig.window.apps_say(Some(INVALIDATED));
    shelf.lists();
    shelf.rig.presses_terminal_key();
    shelf.turn();
    assert_eq!(says(&shelf), []);
    // Also while the desktop still owes an answer, which can take minutes.
    shelf.opens();
    shelf.turn();
    assert_eq!(says(&shelf), [Menu::Shown(true)]);
    shelf.rig.key(ESCAPE);
    shelf.rig.follows();
    shelf.opens();
    shelf.turn();
    assert_eq!(says(&shelf), [Menu::Shown(true)]);
}

/// The channel is full for a moment.
#[test]
fn that_it_was_opened_is_said_until_it_is_sent() {
    let (full, sent) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(0)));
    let (is_full, counts) = (full.clone(), sent.clone());
    let mut rig = Rig::panel(answers(), 1280);
    let _ = rig.window.clone().with_apps(move |message| {
        let shown = Menu::decode(message) == Ok(Menu::Shown(true));
        if !is_full.get() && shown {
            counts.set(counts.get() + 1);
        }
        !(is_full.get() && shown)
    });
    rig.moves(Runner(65));
    rig.opens();
    for _ in 0..3 {
        let again = rig.window.turn(Instant::now()).unwrap();
        assert!(again <= Duration::from_millis(100), "{again:?}");
    }
    full.set(false);
    rig.window.turn(Instant::now());
    rig.window.turn(Instant::now());
    assert_eq!(sent.get(), 1);
}

#[test]
fn super_enter_opens_a_terminal_from_everywhere() {
    // Closed, open, and while the list is still to come.
    for at in [Closed, Runner(65)] {
        for listed in [true, false] {
            let mut shelf = Shelf::closed();
            if at != Closed {
                shelf.opens();
            } else if !listed {
                shelf.rig.window.apps_say(Some(INVALIDATED));
            }
            if listed {
                shelf.lists();
            } else {
                shelf.turn();
            }
            shelf.says();
            shelf.rig.presses_terminal_key();
            assert_eq!(shelf.rig.follows(), (at != Closed).then_some(Closed));
            if !listed {
                shelf.answers_scan(2);
            }
            shelf.turn();
            let sent = shelf.says();
            assert!(matches!(sent[..], [Message::Terminal(_, None)]), "{sent:?}");
        }
    }
    let shelf = Shelf::window();
    shelf.rig.presses_terminal_key();
    assert_eq!(shelf.rig.asked_for(), None);
}

/// Kokoro binds the key only when somebody reads what it says of the apps.
#[test]
fn it_takes_the_key_when_the_desktop_listens() {
    let rig = Rig::panel(answers(), 1280);
    let window = rig.window.clone().with_apps(|_| true);
    window.turn(Instant::now());
    assert!(!rig.has_key());
    window.apps_say(Some(INVALIDATED));
    assert!(rig.has_key());
    // One without the channel has no apps, never the key, and asks as ever.
    let mut rig = Rig::panel(answers(), 1280);
    let window = rig.window.clone().with_apps(|_| false);
    window.apps_say(None);
    assert!(!rig.has_key());
    rig.moves(Runner(65));
    rig.opens();
    rig.ask("te");
    assert_eq!(rig.asked(), 1);
}

#[test]
fn without_a_model_apps_still_open() {
    let mut desk = Desk::new();
    desk.models = Err(Error::NoService);
    let mut shelf = Shelf::with(Rig::panel(desk, 1280));
    shelf.opens();
    shelf.lists();
    shelf.types_at_once("te");
    shelf.enter_at_once();
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
}

/// `editor-check` waits for this height, on a disk without a model: it says that an app was found.
#[test]
fn one_app_and_no_model_have_this_height() {
    let mut desk = Desk::new();
    desk.models = Ok(Listing::default());
    let mut shelf = Shelf::with(Rig::panel(desk, 1280));
    shelf.opens();
    shelf.lists();
    assert_eq!(shelf.rig.high(), 87);
    // No other app has a "v", so no letter on the way finds more.
    for letter in ["v", "i", "e", "w"] {
        shelf.rig.types(letter);
        assert_eq!(shelf.rows().len(), 2, "{:?}", shelf.rows());
        assert_eq!(shelf.rig.high(), 161);
    }
}

/// The bar shows them whether Kokoro is open or not. A click there counts for what it showed.
#[test]
fn favourites_go_to_the_bar() {
    let bar = |shelf: &Shelf| {
        let all = shelf.sent.borrow();
        let pins = all.iter().filter_map(|its| match Menu::decode(its) {
            Ok(Menu::Pins(revision, names)) => Some((revision, names)),
            _ => None,
        });
        // They come in order.
        pins.max()
    };
    let sent = Rc::<RefCell<Vec<Vec<u8>>>>::default();
    let takes = sent.clone();
    let rig = Rig::panel(answers(), 1280);
    let _ = rig.window.clone().with_apps(move |message| {
        takes.borrow_mut().push(message.to_vec());
        true
    });
    let mut shelf = Shelf {
        full: Rc::default(),
        rig,
        sent,
        has: apps(),
        numbers: 0,
        now: Instant::now(),
    };
    shelf.turn();
    shelf.answers_scan(1);
    shelf.turn();
    let (revision, names) = bar(&shelf).unwrap();
    assert_eq!(names, ["Text viewer"]);
    let choose = |shelf: &Shelf, revision, remove| {
        let choose = Menu::Choose(revision, 0, remove).encode().unwrap();
        shelf.rig.window.apps_say(Some(&choose));
    };
    shelf.says();
    choose(&shelf, revision + 1, false);
    assert_eq!(shelf.opened(), None);
    choose(&shelf, revision, false);
    let (serial, title) = shelf.opened().unwrap();
    assert_eq!((&*title, shelf.rig.asked_for()), ("Text viewer", None));
    shelf.answers(serial, ResultCode::Handled);
    choose(&shelf, revision, true);
    shelf.turn();
    assert_eq!(bar(&shelf).unwrap().1, [""; 0]);
    // F2 makes one of the marked app, and takes it away again.
    shelf.opens();
    shelf.turn();
    shelf.answers_scan(3);
    shelf.rig.types("te");
    for names in [&["Terminal"][..], &[]] {
        shelf.says();
        shelf.rig.key(F2);
        shelf.turn();
        assert_eq!(bar(&shelf).unwrap().1, names);
        assert_eq!(shelf.rows()[2], "*Terminal");
    }
}

/// What was typed for an app is over when the panel closes. A question stays, and the next letters take its
/// place, so that they find an app again.
#[test]
fn old_words_are_not_in_the_way_of_new_ones() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.rig.key(ESCAPE);
    assert_eq!(shelf.rig.follows(), Some(Closed));
    assert_eq!(shelf.field(), "");
    shelf.opens();
    shelf.lists();
    shelf.rig.types("How many?");
    shelf.rig.key(ESCAPE);
    shelf.rig.follows();
    assert_eq!(shelf.field(), "How many?");
    shelf.opens();
    shelf.types_at_once("te");
    assert_eq!(shelf.field(), "te");
    shelf.enter_at_once();
    shelf.lists();
    assert!(shelf.rig.says_started());
}

/// Its edge would move at each letter otherwise.
#[test]
fn the_field_moves_once_while_the_person_types() {
    let mut shelf = Shelf::runner();
    let low = shelf.rig.high();
    shelf.rig.types("t");
    let high = shelf.rig.high();
    assert!(high >= low + 3 * 32, "{low} {high}");
    // Until the panel is as high, the field shows and the apps do not.
    assert!(shelf.rig.whole(FIELD) && !shelf.rig.there(ASK_ROW));
    shelf.rig.moves(Runner(high));
    let field = shelf.rig.place(FIELD);
    for letter in ["e", "r"] {
        shelf.rig.types(letter);
        assert_eq!(shelf.rig.high(), high);
        // The field stays where it is.
        assert_eq!(shelf.rig.place(FIELD).y, field.y);
    }
    let row = shelf.row("Terminal");
    assert!(shelf.rig.whole(row));
    // It is just above the field, and the edge of the panel is just below that. One dot is for the
    // rounding of the name's width.
    let place = shelf.rig.place(row);
    assert!(place.x.abs_diff(field.x) <= 1);
    assert!((0..16).contains(&(field.y - place.y - place.h as i32)));
    assert!(high as i32 - field.y - (field.h as i32) < 24);
    // It is a question after all, then nothing, and then an app again.
    shelf.rig.types("x?");
    assert!(shelf.rows().is_empty());
    let stays = |shelf: &Shelf| (shelf.rig.high(), shelf.rig.place(FIELD).y) == (high, field.y);
    assert!(stays(&shelf));
    for _ in 0..5 {
        shelf.rig.key(BACKSPACE);
        assert!(stays(&shelf));
    }
    shelf.rig.types("t");
    assert!(stays(&shelf));
    // The next opening begins low.
    shelf.rig.moves(Closed);
    shelf.rig.key(BACKSPACE);
    assert_eq!(shelf.rig.high(), low);
}
/// The rows take their room from the answer, and give it back.
#[test]
fn the_field_stands_still_in_a_conversation() {
    let mut shelf = Shelf::runner();
    shelf.rig.moves(Conversation(400));
    let field = shelf.rig.place(FIELD);
    let lower = |shelf: &Shelf| {
        let place = shelf.rig.place(QUESTIONS);
        place.y + place.h as i32
    };
    let whole = lower(&shelf);
    let mut answer = Vec::new();
    for (letter, rows) in [("t", 4), ("e", 3), ("r", 2), ("?", 0)] {
        shelf.rig.types(letter);
        assert_eq!(shelf.rows().len(), rows, "{letter}");
        assert_eq!(shelf.rig.place(FIELD).y, field.y, "{letter}");
        assert!(rows == 0 || shelf.rig.whole(shelf.row("Terminal")));
        answer.push(lower(&shelf));
    }
    // What is to be read moves once too, and then back.
    assert!(answer[0] <= whole - 4 * 32);
    assert_eq!(answer, [answer[0], answer[0], answer[0], whole]);
}
/// The room of apps that the first letters found is not kept for the answer.
#[test]
fn a_question_opens_the_conversation_at_its_usual_height() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("t");
    shelf.settles();
    shelf.rig.types("ell me?");
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!(shelf.rig.asked(), 1);
    assert_eq!(shelf.rig.follows(), Some(Conversation(222)));
}

#[test]
fn apps_open_while_a_question_runs() {
    let mut shelf = Shelf::runner();
    let asked = shelf.rig.ask_only("How many?");
    shelf.rig.follows();
    shelf.rig.types("te");
    assert!(shelf.rig.there(STOP) && shelf.rig.there(OPEN));
    shelf.rig.key(RETURN);
    assert_eq!(shelf.opened().unwrap().1, "Terminal");
    shelf.rig.follows();
    shelf.rig.hears(asked.ticket(), text("Two"));
    assert!(shelf.rig.asks());
}

#[test]
fn the_rows_are_told_to_who_reads_the_window() {
    let mut shelf = Shelf::runner();
    shelf.rig.types("te");
    shelf.settles();
    let all = nodes(&mut shelf.rig);
    let row = all.iter().find(|node| node.label == "Terminal").unwrap();
    assert_eq!(row.value.as_deref(), Some("App, press Enter"));
}

/// Whether windows may be read depends on the model, so that look waits for the models. The apps do not.
#[test]
fn an_app_opens_before_the_models_are_known() {
    let mut shelf = Shelf::closed();
    let high = shelf.rig.high();
    shelf.rig.moves(Runner(high));
    shelf
        .rig
        .window
        .event(&sumi::lifecycle::Event::DidBecomeActive);
    while shelf.rig.look() {}
    shelf.lists();
    // Nobody has answered for the models, and no window was read.
    shelf.rig.draw();
    assert!(shelf.rig.desk.read.is_empty());
    shelf.types_at_once("te");
    assert!(!shelf.rows().is_empty());
    shelf.enter_at_once();
    assert!(shelf.opened().is_some());
}

/// Kokoro was open before. Now it opens for an app and closes at once, while it reads the window in front.
/// `appd` lets only the program in front read, so that is refused.
fn opens_an_app(refused_before_it_closes: bool) -> Shelf {
    let mut shelf = Shelf::runner();
    shelf.rig.moves(Closed);
    shelf.rig.moves(Runner(shelf.rig.high()));
    begins_to_look(&mut shelf);
    shelf.types_at_once("te");
    shelf.enter_at_once();
    assert!(shelf.opened().is_some());
    let shop = std::mem::replace(&mut shelf.rig.desk.inside[0].1, Err(ReadError::NotNow));
    if refused_before_it_closes {
        shelf.rig.run();
        assert!(shelf.notice().contains("cannot see Print Shop"));
    }
    assert_eq!(shelf.rig.follows(), Some(Closed));
    shelf.rig.window.event(&Event::DidResignActive);
    shelf.rig.run();
    shelf.rig.desk.inside[0].1 = shop;
    shelf.rig.moves(Runner(shelf.rig.high()));
    shelf
}

/// It has the list, and waits for what is in the first window.
fn begins_to_look(shelf: &mut Shelf) {
    shelf.rig.window.event(&Event::DidBecomeActive);
    assert!(shelf.rig.look());
    shelf.lists();
    shelf.rig.draw();
}

/// That Kokoro had gone is no news of the window.
#[test]
fn an_app_that_opens_during_the_look_leaves_no_notice() {
    for before in [false, true] {
        let mut shelf = opens_an_app(before);
        shelf.rig.window.event(&Event::DidBecomeActive);
        shelf.rig.draw();
        // This is what the person sees before the new look is over.
        assert_eq!((&*shelf.notice(), shelf.rig.high()), ("", 65), "{before}");
        shelf.rig.run();
        assert_eq!((&*shelf.notice(), shelf.rig.high()), ("", 65), "{before}");
        let label = shelf.rig.window.face().labels[0].text.clone();
        assert_eq!(label, "Print Shop – Orders, 2 selected ×", "{before}");
    }
}

#[test]
fn a_question_goes_after_an_app_that_opened_during_the_look() {
    let mut shelf = opens_an_app(false);
    begins_to_look(&mut shelf);
    shelf.rig.types("How many?");
    shelf.rig.after(1_000);
    shelf.rig.key(RETURN);
    shelf.rig.run();
    assert_eq!((shelf.rig.asked(), &*shelf.notice()), (1, ""));
}

/// Then it had never shown a window, so it cannot say that one has changed.
#[test]
fn the_first_look_of_all_can_be_refused_too() {
    let mut desk = Desk::new();
    let acts = desk.kokoro.front();
    desk.kokoro.put_away(false);
    desk.set(1, Err(ReadError::NotNow));
    desk.run(acts);
    assert_eq!(desk.kokoro.notice(), "");
    desk.set(1, Ok(Inside::orders(&[1042, 1043])));
    let acts = desk.kokoro.front();
    drop(acts);
    desk.ask("How many?");
    assert_eq!(desk.asked(), 0);
    let notice = "This is what goes along. Press Enter again to ask.";
    assert_eq!(desk.kokoro.notice(), notice);
}

/// Kokoro hears that it may not read the window, and closes before it hears which models there are.
#[test]
fn a_look_that_ends_after_the_close_tells_no_refusal() {
    let mut desk = Desk::opened();
    desk.set(1, Err(ReadError::NotNow));
    let mut acts = VecDeque::from(desk.kokoro.front());
    let list = acts.pop_front().unwrap();
    for act in desk.answer(list) {
        assert!(desk.answer(act).is_empty());
    }
    desk.kokoro.put_away(false);
    desk.run(acts.into());
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    let _ = desk.kokoro.front();
    assert_eq!(desk.kokoro.notice(), "");
}

/// The look of the next opening finds nothing either, so what is shown stays, and with it that the refusal is old.
#[test]
fn an_old_refusal_stays_old_after_a_look_that_finds_nothing() {
    // It closes again before the look is over, or it gets no list.
    for closes in [true, false] {
        let mut shelf = opens_an_app(true);
        shelf.rig.window.event(&Event::DidBecomeActive);
        let rows = std::mem::replace(&mut shelf.rig.desk.rows, Err(ReadError::NotNow));
        if closes {
            shelf.rig.moves(Closed);
            shelf.rig.window.event(&Event::DidResignActive);
        }
        shelf.rig.run();
        let says = if closes {
            ""
        } else {
            "Kokoro cannot look at the windows now."
        };
        assert_eq!(shelf.notice(), says);
        shelf.rig.desk.rows = rows;
        if closes {
            shelf.rig.moves(Runner(shelf.rig.high()));
            shelf.rig.window.event(&Event::DidBecomeActive);
            shelf.rig.draw();
            assert_eq!((&*shelf.notice(), shelf.rig.high()), ("", 65));
        }
        shelf.rig.run();
        shelf.rig.window.event(&Event::DidBecomeActive);
        shelf.rig.run();
        let label = shelf.rig.window.face().labels[0].text.clone();
        assert_eq!(label, "Print Shop – Orders, 2 selected ×");
    }
}
