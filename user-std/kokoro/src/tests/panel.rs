//! Kokoro at the top of the desktop. What must hold in every shape is in [`window`](super::window).

use kami::At::{self, Closed, Conversation, Runner};
use kami::Rect;
use kami::keys::{BACKSPACE, DOWN, ESCAPE, LEFT, RETURN, TAB, UP};
use kami::prelude::{Command, MenuKey};

use super::any_order::Dice;
use super::window::{Rig, nodes};
use super::*;
use crate::panel::{QUESTIONS, WHO};
use crate::view::{AGAIN, ASK, FIELD, LABELED, LABELS, NOTICE, SHOW, STOP, TO};

const READING: At = Conversation(222);

/// Closed, with a model that answers with each of these.
fn waiting(answers: Vec<Vec<sumi_ai::Result<Piece>>>) -> Rig {
    Rig::panel(answers.into_iter().fold(Desk::new(), Desk::answers), 1280)
}

/// The person has pulled it down.
fn runner(answers: Vec<Vec<sumi_ai::Result<Piece>>>) -> Rig {
    let mut rig = waiting(answers);
    rig.moves(Runner(65));
    rig.opens();
    rig
}

/// After two questions with their answers.
fn talked() -> Rig {
    let all = ["Two orders.", "Paper."];
    let mut rig = runner(all.map(|its| vec![text(its), END]).into());
    rig.ask("How many?");
    rig.follows();
    rig.ask("What is in them?");
    rig
}

#[test]
fn it_opens_only_when_asked_to() {
    for seed in 0..60 {
        let mut dice = Dice(seed);
        let mut rig = waiting(vec![vec![text("Two orders."), END]; 40]);
        let mut open = false;
        for _ in 0..40 {
            // Whether the person does something by which it may open or get higher.
            // An answer that it has not seen is a reason too.
            let mut asks = rig.window.unseen().is_some();
            match dice.below(9) {
                0 => rig.moves(Closed),
                1 => rig.moves(Runner(65)),
                2 => rig.opens(),
                3 if open => rig.types("a"),
                4 if open => {
                    rig.key(RETURN);
                    asks = true;
                }
                5 if open => rig.key(ESCAPE),
                6 if open && rig.there(LABELS) => {
                    rig.click(LABELS);
                    asks = true;
                }
                7 => rig.run(),
                _ => {
                    rig.window.turn(std::time::Instant::now());
                }
            }
            open = rig.at() != Closed;
            let to = rig.asked_for();
            let fits = match to {
                None | Some(Closed) => true,
                // The runner only gets another height.
                Some(Runner(_)) => matches!(rig.at(), Runner(_)),
                Some(Conversation(_)) => asks && open,
                Some(At::Window) => false,
            };
            assert!(fits, "{seed}: {:?} to {to:?}", rig.at());
        }
    }
}

#[test]
fn asking_opens_the_conversation() {
    let mut rig = runner(vec![vec![text("Two orders."), END]]);
    rig.types("How many?");
    assert_eq!(rig.asked_for(), None);
    rig.key(RETURN);
    assert_eq!(rig.follows(), Some(READING));
    rig.run();
    assert_eq!(rig.asked(), 1);
    assert!(rig.sees("How many?") && rig.sees("Two orders."));
    // It stays as high as the person makes it, also the next time.
    rig.moves(Conversation(300));
    rig.key(ESCAPE);
    assert_eq!(rig.follows(), Some(Closed));
    rig.moves(Runner(65));
    rig.opens();
    rig.types("And now?");
    rig.key(RETURN);
    assert_eq!(rig.asked_for(), Some(Conversation(300)));
}

#[test]
fn escape_stops_first_and_closes_then() {
    let mut rig = runner(vec![]);
    let asked = rig.ask_only("How many?");
    rig.follows();
    rig.hears(asked.ticket(), text("Two"));
    // The first one is for the answer, whatever has the keys.
    rig.key(TAB);
    rig.key(ESCAPE);
    assert_eq!(rig.asked_for(), None);
    assert!(!rig.there(STOP) && rig.sees("Two"));
    rig.key(ESCAPE);
    assert_eq!(rig.asked_for(), Some(Closed));
    // From everywhere.
    let mut rig = talked();
    for key in [FIELD, ASK, WHO, QUESTIONS, LABELS] {
        rig.go_to(if key == LABELS { FIELD } else { key });
        if key == LABELS {
            rig.key(LEFT);
        }
        rig.key(ESCAPE);
        assert_eq!(rig.asked_for(), Some(Closed), "{key}");
    }
}

#[test]
fn escape_never_closes_the_window_form() {
    let mut rig = talked();
    rig.moves(At::Window);
    rig.resize(640, 480);
    rig.types("a");
    for _ in 0..3 {
        rig.key(ESCAPE);
        assert_eq!((rig.asked_for(), rig.field()), (None, "a".into()));
    }
}

#[test]
fn a_running_answer_goes_on_when_closed() {
    let mut rig = runner(vec![]);
    let asked = rig.ask_only("How many?");
    let ticket = asked.ticket();
    rig.follows();
    rig.moves(Closed);
    rig.hears(ticket, text("Two orders."));
    rig.hears(ticket, END);
    rig.window.done(ticket);
    assert_eq!(rig.asked_for(), None);
    rig.draw();
    assert_eq!(rig.chosen(), Some(READING));
    assert!(rig.sees("How many?") && rig.sees("Two orders.") && !rig.there(NOTICE));
    // The person has seen it now. The next opening has nothing new.
    rig.moves(Closed);
    assert_eq!(rig.chosen(), Some(Runner(65)));
    assert_eq!(rig.asked_for(), None);
}

/// It runs at the opening, or the person pulls the edge down only a little.
#[test]
fn an_answer_that_nobody_has_seen_opens_the_conversation() {
    for (ends, pulls) in [(false, false), (false, true), (true, true)] {
        let mut rig = runner(vec![]);
        let asked = rig.ask_only("How many?");
        rig.follows();
        rig.moves(Conversation(300));
        rig.moves(Closed);
        rig.hears(asked.ticket(), text("Two"));
        if ends {
            rig.hears(asked.ticket(), END);
            rig.window.done(asked.ticket());
        }
        rig.draw();
        if pulls {
            rig.moves(Runner(65));
            assert_eq!(rig.follows(), Some(Conversation(300)));
            rig.opens();
        } else {
            assert_eq!(rig.chosen(), Some(Conversation(300)));
        }
        assert!(rig.sees("Two") && rig.there(STOP) != ends);
        assert_eq!(rig.asked_for(), None);
    }
}

/// Why it failed is news until the person does something, and not only until Kokoro has looked again.
#[test]
fn a_failure_while_closed_shows_at_the_next_opening() {
    for (why, says) in [
        (Error::Gone, "The model service"),
        (Error::PlaceChanged, "The model may have changed"),
    ] {
        let mut rig = runner(vec![]);
        let asked = rig.ask_only("How many?");
        rig.follows();
        rig.moves(Closed);
        rig.hears(asked.ticket(), Err(why));
        rig.window.done(asked.ticket());
        // Closed it does not look.
        assert!(!rig.look());
        rig.draw();
        assert_eq!(rig.chosen(), Some(READING));
        for _ in 0..2 {
            assert!(
                rig.there(NOTICE) && rig.window.face().notice.contains(says),
                "{}",
                rig.window.face().notice
            );
            assert_eq!(rig.field(), "How many?");
            // As after a second, or when another window was in front.
            rig.opens();
        }
        rig.moves(Closed);
        assert_eq!(rig.chosen(), Some(Runner(rig.high())));
        assert!(!rig.window.face().notice.contains("Press Enter"));
        if says.starts_with("The model service") {
            assert!(!rig.there(NOTICE));
        }
    }
}

/// Escape or a lock closes it again before the person could read why.
#[test]
fn a_failure_that_nobody_could_read_stays() {
    // It fails while closed, during the opening, or in the slide after Enter.
    for when in 0..3 {
        let mut rig = runner(vec![]);
        let asked = rig.ask_only("How many?");
        let fails = |rig: &mut Rig| {
            rig.hears(asked.ticket(), Err(Error::Gone));
            rig.window.done(asked.ticket());
        };
        if when < 2 {
            rig.follows();
            rig.moves(Closed);
        }
        if when == 0 {
            fails(&mut rig);
        }
        for _ in 0..2 {
            rig.slides(READING);
            rig.opens();
            if rig.asks() {
                fails(&mut rig);
            }
            rig.moves(Closed);
        }
        assert_eq!(rig.chosen(), Some(READING), "{when}");
        assert!(rig.window.face().notice.contains("The model service"));
        // Now they could.
        rig.moves(Closed);
        assert_eq!(rig.chosen(), Some(Runner(65)), "{when}");
        assert!(!rig.there(NOTICE));
    }
}

/// A long notice above the box takes the room that the answer needs.
#[test]
fn it_opens_high_enough_for_the_answer_too() {
    let desk = Desk::new().answers(vec![text("Two orders."), END]);
    let mut rig = Rig::panel(desk, 480);
    rig.moves(Runner(65));
    rig.opens();
    rig.moves(Runner(rig.high()));
    rig.ask("How many?");
    rig.follows();
    // So low the person has made it, which is enough without a notice.
    let low = rig.high() + 60;
    rig.moves(Conversation(low));
    assert!(rig.sees("Two orders."));
    let asked = rig.ask_only("And now?");
    rig.moves(Closed);
    rig.hears(asked.ticket(), Err(Error::Gone));
    rig.window.done(asked.ticket());
    rig.draw();
    let to = rig.chosen();
    assert!(rig.there(NOTICE) && rig.sees("Two orders."), "{to:?}");
    assert!(
        matches!(to, Some(Conversation(high)) if high > 180),
        "{to:?}"
    );
}

#[test]
fn a_new_conversation_leaves_nothing_unseen() {
    let mut rig = runner(vec![]);
    rig.ask_only("How many?");
    rig.follows();
    rig.moves(Closed);
    rig.window.new_conversation();
    rig.run();
    assert_eq!(rig.chosen(), Some(Runner(65)));
}

/// Dragging it shut goes through every height, and none of them is one that the person chose.
#[test]
fn only_a_height_at_rest_is_kept() {
    let mut rig = runner(vec![vec![text("Two orders."), END]; 2]);
    rig.ask("How many?");
    rig.follows();
    for high in [200, 171] {
        rig.slides(Conversation(high));
        rig.draw();
    }
    rig.slides(Runner(100));
    rig.moves(Closed);
    rig.chosen();
    rig.types("And now?");
    rig.key(RETURN);
    assert_eq!(rig.asked_for(), Some(READING));
}

/// What has to be read before a press is new each time that the edge comes to rest.
#[test]
fn each_rest_begins_the_time_to_read() {
    let mut rig = runner(vec![]);
    let all = |rig: &Rig| {
        [
            rig.window.version(),
            rig.window.notices(),
            rig.window.labels(),
        ]
    };
    let before = all(&rig);
    rig.moves(READING);
    let after = all(&rig);
    assert!(before.iter().zip(after).all(|(old, new)| *old < new));
}

#[test]
fn too_low_it_says_so_and_asks_nothing() {
    let mut rig = runner(vec![]);
    rig.types("How many?");
    for (less, low) in [(1, true), (0, false)] {
        rig.moves(Runner(rig.high() - less));
        rig.after(1000);
        assert_eq!(rig.sees("Make this higher to ask"), low);
        rig.press_now(FIELD);
        assert_eq!(rig.asks(), !low);
    }
}

/// Behind the labels the text needs a little room too, or it gets a line of its own.
#[test]
fn the_runner_has_room_for_each_line_of_the_field() {
    let mut lines = std::collections::BTreeSet::new();
    for width in (560..1000).step_by(4) {
        let mut rig = Rig::panel(Desk::new(), width);
        rig.moves(Runner(65));
        rig.opens();
        rig.moves(Runner(rig.high()));
        lines.insert(rig.high());
        assert!(rig.whole(FIELD) && rig.whole(ASK), "{width}");
        let field = rig.place(FIELD);
        let below = rig.high() as i32 - (field.y + field.h as i32);
        assert!((0..=17).contains(&below) && field.y >= 0, "{width}");
    }
    assert!(lines.len() > 1, "{lines:?}");
}

/// What the notice said when it closed is over, and what it was looking at too.
#[test]
fn closing_ends_what_the_notice_says() {
    for looks in [false, true] {
        let mut rig = runner(vec![]);
        rig.desk.rows = Ok(vec![row(1, "Print Shop", "Customers")]);
        rig.types("How many?");
        rig.key(RETURN);
        if !looks {
            rig.run();
            assert!(rig.there(NOTICE) && !rig.asks());
        }
        rig.moves(Closed);
        rig.run();
        rig.chosen();
        assert!(!rig.there(NOTICE), "{}", rig.window.face().notice);
        assert!(rig.sees("Print Shop – Customers"));
    }
}

/// The person clicks an earlier question, and types the next one at once.
#[test]
fn a_click_on_a_question_leaves_the_keys_in_the_field() {
    let mut rig = talked();
    let list = rig.place(QUESTIONS);
    // Two rows of 28 at the lower end.
    let at = (list.x + 20, list.y + list.h as i32 - 42);
    rig.mouse(at, true);
    rig.mouse(at, false);
    rig.draw();
    assert!(rig.sees("Two orders.") && !rig.sees("Paper."));
    assert_eq!(rig.scene.focused(), rig.scene.id(FIELD));
    let asked = rig.ask_only("And now?");
    rig.hears(asked.ticket(), text("Three."));
    assert!(rig.sees("Three."));
}

/// What has not gone when it closes does not go behind the person's back.
#[test]
fn closing_calls_off_a_question_that_is_still_compared() {
    let mut rig = runner(vec![vec![text("Two orders."), END]]);
    rig.types("How many?");
    rig.key(RETURN);
    rig.moves(Closed);
    rig.run();
    rig.opens();
    assert_eq!(rig.asked(), 0);
}

#[test]
fn moving_to_a_window_loses_nothing() {
    let mut rig = talked();
    let asked = rig.ask_only("Which one is due?");
    rig.hears(asked.ticket(), text("The first"));
    rig.types("typed on");
    let labels = rig.labels();
    let there = |rig: &mut Rig| {
        assert_eq!(
            (rig.field(), rig.labels()),
            ("typed on".into(), labels.clone())
        );
        assert!(rig.there(STOP) && rig.sees("Which one is due?") && rig.sees("The first"));
    };
    there(&mut rig);
    rig.moves(At::Window);
    rig.resize(640, 480);
    there(&mut rig);
    assert!(rig.sees("Two orders."));
    rig.resize(1280, 480);
    rig.moves(READING);
    there(&mut rig);
    rig.hears(asked.ticket(), text(" is."));
    assert!(rig.sees("The first is."));
}

/// The code can begin with the last letters of a piece, here `T7QD` with the "t". They come with the next
/// piece or at the end, wherever the window is by then.
#[test]
fn letters_that_wait_for_the_next_piece_come_after_a_move_too() {
    for ends in [false, true] {
        let mut rig = runner(vec![]);
        rig.window.draws(Source(|| Some([24, 5, 21, 11])));
        let asked = rig.ask_only("Which one is due?");
        rig.follows();
        rig.hears(asked.ticket(), text("The first"));
        assert!(rig.sees("The firs") && !rig.sees("The first"));
        rig.moves(At::Window);
        rig.hears(asked.ticket(), if ends { END } else { text(" is.") });
        assert!(rig.sees(if ends { "The first" } else { "The first is." }));
    }
}

#[test]
fn the_menu_of_the_name_moves_it_out_and_back() {
    let mut rig = talked();
    let chooses = |rig: &mut Rig, name: &str| {
        rig.click(WHO);
        let rows = rig.scene.menu_rows();
        let at = rows.iter().position(|row| row.label == name);
        for _ in 0..at.unwrap_or_else(|| panic!("no {name}")) {
            rig.scene.menu_key(MenuKey::Down).unwrap();
        }
        rig.scene.menu_key(MenuKey::Enter).unwrap();
        rig.run();
    };
    chooses(&mut rig, "Move to a window");
    assert_eq!(rig.asked_for(), Some(At::Window));
    rig.moves(At::Window);
    rig.resize(640, 480);
    chooses(&mut rig, "Move to the top");
    assert_eq!(rig.asked_for(), Some(READING));
    rig.resize(1280, 480);
    rig.moves(READING);
    chooses(&mut rig, "What goes along");
    assert!(rig.sees("It goes to mac on another computer (My Mac)."));
    chooses(&mut rig, "New conversation");
    assert!(!rig.sees("Two orders."));
}

#[test]
fn the_label_is_the_window_that_was_in_front() {
    let mut rig = runner(vec![]);
    assert!(rig.sees("Print Shop – Orders, 2 selected"));
    rig.moves(Closed);
    rig.desk.rows = Ok(vec![
        row(2, "Edit", "notes.txt"),
        row(1, "Print Shop", "Orders"),
    ]);
    rig.moves(Runner(65));
    rig.opens();
    assert!(rig.sees("Edit – notes.txt") && !rig.sees("Orders, 2 selected"));
}

#[test]
fn nothing_is_asked_while_the_sheet_moves() {
    for ask in [false, true] {
        let mut rig = runner(vec![vec![text("Two orders."), END]]);
        rig.types("How many?");
        let press = |rig: &mut Rig| match ask {
            true => rig.click(ASK),
            false => rig.key(RETURN),
        };
        for high in [200, 210, 210] {
            rig.slides(Conversation(high));
            press(&mut rig);
            press(&mut rig);
        }
        assert_eq!((rig.asks(), rig.field()), (false, "How many?".into()));
        // The time to read begins with the first picture after that.
        rig.moves(READING);
        rig.after(400);
        rig.press_now(if ask { ASK } else { FIELD });
        assert!(!rig.asks());
        rig.after(100);
        rig.press_now(if ask { ASK } else { FIELD });
        assert!(rig.asks());
    }
}

#[test]
fn the_next_opening_has_the_words_and_nothing_else() {
    let mut rig = runner(vec![]);
    rig.types("not sent");
    rig.click(LABELS);
    rig.follows();
    assert!(rig.sees("What goes along"));
    rig.moves(Closed);
    // Nobody else is told of them.
    assert!(!format!("{:?}", nodes(&mut rig)).contains("not sent"));
    rig.moves(READING);
    rig.opens();
    assert_eq!(rig.field(), "not sent");
    assert!(!rig.there(NOTICE) && !rig.sees("What goes along"));
    // A question that was called off left a notice.
    let mut rig = runner(vec![]);
    rig.types("How many?");
    rig.key(RETURN);
    rig.follows();
    rig.key(ESCAPE);
    assert!(rig.there(NOTICE));
    rig.moves(Closed);
    rig.moves(Runner(65));
    assert_eq!(
        (rig.there(NOTICE), rig.field()),
        (false, "How many?".into())
    );
}

/// An app says its own name in many a title, and nobody needs it twice.
#[test]
fn the_name_of_an_app_stands_once_in_a_label() {
    for (app, title, says) in [
        ("Suzuri", "Suzuri — /tmp", "Suzuri — /tmp"),
        ("Edit", "Edit - a.txt", "Edit - a.txt"),
        ("Edit", "Edit", "Edit – Edit"),
        ("Edit", "Editor — a", "Edit – Editor — a"),
        // This one calls itself like another.
        ("Evil", "Suzuri — /tmp", "Evil – Suzuri — /tmp"),
    ] {
        assert_eq!(crate::shown::both_names(&row(1, app, title)), says);
    }
}

/// Kami draws at each opening. What the person sees then is the window as it is now.
#[test]
fn every_opening_draws_a_new_picture() {
    let mut rig = talked();
    for _ in 0..3 {
        rig.moves(Closed);
        let before = rig.pixels.clone();
        rig.moves(READING);
        assert_ne!(rig.pixels, before);
        rig.opens();
        assert!(rig.sees("Print Shop – Orders, 2 selected") && rig.sees("Paper."));
    }
}

#[test]
fn the_answer_belongs_to_the_question_that_is_picked() {
    let mut rig = talked();
    assert!(rig.sees("Paper.") && !rig.sees("Two orders."));
    rig.go_to(QUESTIONS);
    rig.key(UP);
    assert!(rig.sees("Two orders.") && !rig.sees("Paper."));
    rig.key(DOWN);
    assert!(rig.sees("Paper.") && !rig.sees("Two orders."));
}

#[test]
fn a_new_question_shows_its_own_answer() {
    let mut rig = talked();
    rig.go_to(QUESTIONS);
    rig.key(UP);
    rig.go_to(FIELD);
    let asked = rig.ask_only("Which one is due?");
    assert!(!rig.sees("Two orders.") && rig.sees("Waiting for the model"));
    rig.hears(asked.ticket(), text("The first."));
    assert!(rig.sees("The first."));
    // One that the person picks meanwhile stays, and says nothing about the other.
    rig.go_to(QUESTIONS);
    rig.key(UP);
    rig.hears(asked.ticket(), text(" And more."));
    assert!(rig.sees("Paper.") && !rig.sees("And more.") && rig.there(STOP));
    let mut rig = talked();
    rig.ask_only("Which one is due?");
    rig.go_to(QUESTIONS);
    rig.key(UP);
    assert!(rig.sees("Paper.") && !rig.sees("Waiting for the model"));
}

#[test]
fn a_label_opens_what_goes() {
    let mut rig = runner(vec![]);
    rig.click(LABELS);
    assert_eq!(rig.follows(), Some(READING));
    assert!(rig.sees("It goes to mac on another computer (My Mac)."));
    assert!(rig.sees("window \"Orders\" of app \"Print Shop\""));
    assert!(rig.there(AGAIN));
    // A press on it again, or on Back, shows the answers.
    rig.click(SHOW);
    assert!(!rig.there(AGAIN));
    rig.click(LABELS + 1);
    assert!(rig.there(AGAIN));
    rig.click(LABELS + 1);
    assert!(!rig.there(AGAIN));
}

#[test]
fn new_conversation_clears_everything() {
    let mut rig = talked();
    rig.desk.fake = std::mem::take(&mut rig.desk.fake).answers(vec![text("Ink."), END]);
    rig.scene
        .invoke(Command::Custom("kokoro.new".into()))
        .unwrap();
    rig.run();
    for old in ["How many?", "Two orders.", "What is in them?", "Paper."] {
        assert!(!rig.sees(old), "{old}");
    }
    assert_eq!(rig.labels().len(), 2);
    rig.ask("What is in them?");
    let last = rig.desk.fake.asked().len();
    assert_eq!((last, rig.window.picked().get()), (3, vec![1]));
}

#[test]
fn it_works_by_keys_alone() {
    let mut rig = runner(vec![vec![text("Two orders."), END]]);
    assert_eq!(rig.scene.focused(), rig.scene.id(FIELD));
    rig.types("How many?");
    rig.key(RETURN);
    rig.follows();
    rig.run();
    assert!(rig.sees("Two orders."));
    // From the empty field to the last label, what goes along, and back.
    rig.key(LEFT);
    assert_eq!(rig.scene.focused(), rig.scene.id(LABELS + 1));
    rig.key(RETURN);
    assert!(rig.there(AGAIN));
    rig.key(RETURN);
    assert!(!rig.there(AGAIN));
    rig.key(BACKSPACE);
    assert_eq!(rig.labels().len(), 1);
    for key in [QUESTIONS, WHO, ASK, FIELD] {
        rig.go_to(key);
    }
    rig.key(ESCAPE);
    assert_eq!(rig.asked_for(), Some(Closed));
}

#[test]
fn the_window_describes_itself() {
    let mut rig = talked();
    let all = nodes(&mut rig);
    for (role, name) in [
        (Role::Button, "Kokoro"),
        (Role::List, "Your questions"),
        (Role::Field, "Question"),
        (Role::Button, "Print Shop – Orders, 2 selected"),
        (Role::Button, "2 window names"),
        (Role::Text, "to My Mac"),
        (Role::Button, "Ask"),
    ] {
        let there = all.iter().any(|its| its.role == role && its.label == name);
        assert!(there, "{name}: {all:#?}");
    }
}

/// The short name says whether it leaves the computer, whatever an administrator calls another one.
#[test]
fn the_place_is_never_mistaken() {
    for (place, says) in [
        (Place::Another("My Mac".into()), "to My Mac"),
        (Place::ThisComputer("mine".into()), "to this computer"),
        (
            Place::Another("This computer".into()),
            "to mac on another computer (This computer)",
        ),
    ] {
        let mut desk = Desk::new();
        desk.models = Ok(listing(model("mac", place)));
        let mut rig = Rig::panel(desk, 1280);
        rig.moves(Runner(65));
        rig.opens();
        rig.moves(Runner(rig.high()));
        assert!(rig.sees(says), "{says}");
        rig.types("How many?");
        rig.key(RETURN);
        assert!(rig.asks() && rig.there(TO), "{says}");
    }
}

/// Also without a label to read, a press from before the first picture at rest is for nothing.
#[test]
fn a_press_before_the_picture_at_rest_asks_nothing() {
    let mut rig = runner(vec![]);
    for _ in 0..2 {
        rig.click_cross(LABELS);
    }
    assert!(rig.labels().is_empty());
    rig.types("How many?");
    rig.slides(Conversation(210));
    rig.after(1000);
    rig.stands();
    rig.press_now(FIELD);
    assert!(!rig.asks());
    rig.press_now(FIELD);
    assert!(rig.asks());
}

/// The person can pull the edge to any height, and the box stays whole at the end.
#[test]
fn the_box_is_whole_at_every_height() {
    for width in [640, 1024, 1920] {
        for shows in [false, true] {
            let mut rig = Rig::panel(Desk::new().answers(vec![text("Two orders."), END]), width);
            rig.moves(Conversation(300));
            rig.opens();
            for _ in 0..4 {
                rig.ask("How many?");
            }
            if shows {
                rig.click(LABELS);
            }
            let least = rig.high();
            for high in (least..least + 260).step_by(3) {
                rig.moves(Conversation(high));
                for key in [FIELD, ASK, LABELS, LABELS + 1, TO, WHO] {
                    assert!(rig.whole(key), "{key} at {width}x{high}");
                }
                let field = rig.place(FIELD);
                assert!(
                    high as i32 - (field.y + field.h as i32) <= 17,
                    "{width}x{high}"
                );
            }
        }
    }
}

/// More labels than the field has room for cannot all be read, so nothing is asked.
#[test]
fn labels_without_room_turn_ask_off() {
    let mut rig = runner(vec![]);
    let mut rows = vec![row(1, "Print Shop", "Orders")];
    for window in 2..20 {
        rows.push(row(
            window,
            "Edit",
            &format!("a long name of a file {window}"),
        ));
        rig.desk.inside.push((window, Ok(Inside::text("a line"))));
    }
    rig.desk.rows = Ok(rows);
    rig.opens();
    for window in 2..20 {
        let Some(on) = rig.window.tick(window) else {
            break;
        };
        on.set(true);
        rig.run();
        // The runner gets as high as it has to be.
        rig.moves(Runner(rig.high()));
        rig.types("a");
        rig.after(500);
        let whole = rig.labels().len();
        let in_view = (0..40).filter(|label| rig.whole(LABELS + label)).count();
        rig.press_now(FIELD);
        let asks = rig.asks();
        assert!(!asks || in_view == whole, "{in_view} of {whole}");
        assert_eq!(asks, !rig.sees("There are too many labels to ask."));
        if asks {
            rig.key(ESCAPE);
            rig.run();
        }
    }
    assert!(rig.sees("There are too many labels to ask."));
}

/// Stop comes at a place where nothing was, and Ask never at that of Stop.
#[test]
fn ask_and_stop_never_share_a_place() {
    for width in [640, 1280, 1920] {
        let mut rig = Rig::panel(Desk::new(), width);
        rig.moves(READING);
        rig.opens();
        let wide = |r: Rect| (r.x, r.w);
        let (ask, field) = (rig.place(ASK), rig.place(FIELD));
        rig.ask_only("How many?");
        let stop = rig.place(STOP);
        assert!(stop.x + stop.w as i32 <= ask.x, "{width}");
        assert_eq!(rig.place(FIELD), field, "{width}");
        assert_eq!(wide(rig.place(ASK)), wide(ask), "{width}");
        assert!(rig.there(LABELED));
    }
}

/// `starter-check` waits for this height, on a disk without a model.
#[test]
fn what_is_missing_without_a_model_takes_one_line() {
    let mut desk = Desk::new();
    desk.models = Ok(Listing::default());
    let mut rig = Rig::panel(desk, 1280);
    rig.moves(Runner(65));
    rig.opens();
    assert!(
        rig.sees("There is no default model. An administrator can set one in /etc/models.toml.")
    );
    assert_eq!(rig.high(), 87);
}
