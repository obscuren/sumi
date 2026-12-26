//! What Enter compares, and what goes.

use super::*;

/// A change on the desk while the person reads the labels, and what Kokoro says to it.
type Change = (&'static str, fn(&mut Desk), &'static str);

const WINDOW: &str = "The window has changed.";
const SELECTION: &str = "The selection has changed.";
const OTHERS: &str = "The other windows have changed.";

const CHANGES: &[Change] = &[
    ("another window", |d| d.rows().swap(0, 1), WINDOW),
    ("the same id again", |d| d.rows()[0].generation = 8, WINDOW),
    (
        "its title",
        |d| d.rows()[0].title = "Customers".into(),
        WINDOW,
    ),
    ("closed", |d| drop(d.rows().remove(0)), WINDOW),
    ("closed later", |d| d.set(1, Err(ReadError::Gone)), WINDOW),
    ("no answer", |d| d.set(1, Err(ReadError::NoAnswer)), WINDOW),
    ("no windows", |d| d.rows = Err(ReadError::Denied), WINDOW),
    (
        "fewer",
        |d| d.set(1, Ok(Inside::orders(&[1042]))),
        SELECTION,
    ),
    (
        "others",
        |d| d.set(1, Ok(Inside::orders(&[1042, 9]))),
        SELECTION,
    ),
    ("nothing", |d| d.set(1, Ok(Inside::new())), SELECTION),
    ("a text", |d| d.set(1, Ok(Inside::text("x"))), SELECTION),
    (
        "another table",
        |d| {
            let subject = items(4, &[1042, 1043], "5");
            d.set(
                1,
                Ok(Inside {
                    subject,
                    ..Inside::new()
                }),
            );
        },
        SELECTION,
    ),
    (
        "the open thing",
        |d| {
            let open = Some(thing("folder", "May"));
            d.set(
                1,
                Ok(Inside {
                    open,
                    ..Inside::orders(&[1042, 1043])
                }),
            );
        },
        SELECTION,
    ),
    ("covered", |d| d.set(1, Err(ReadError::NotNow)), WINDOW),
    (
        "another in its place",
        |d| d.rows()[1] = row(5, "Edit", "notes.txt"),
        OTHERS,
    ),
    (
        "another app with its number",
        |d| d.rows()[1].app = "Suzuri".into(),
        OTHERS,
    ),
    ("one more", |d| d.rows().push(row(4, "Edit", "new")), OTHERS),
    ("one less", |d| drop(d.rows().pop()), OTHERS),
    (
        "the model",
        |d| {
            d.models = Ok(listing(model("pc", Place::Another("My Mac".into()))));
        },
        PLACE,
    ),
    (
        "the computer",
        |d| {
            d.models = Ok(listing(model("mac", Place::Another("A server".into()))));
        },
        PLACE,
    ),
    (
        "another server with the same words",
        |d| d.models = Ok(listing(another_server(&mac()))),
        PLACE,
    ),
    (
        "here",
        |d| {
            d.models = Ok(listing(model("mac", Place::ThisComputer("My Mac".into()))));
        },
        PLACE,
    ),
];

/// What a person sees of what goes.
fn seen(desk: &Desk) -> (Vec<String>, String, String) {
    let kokoro = &desk.kokoro;
    (
        kokoro.labels().to_vec(),
        kokoro.going().into(),
        kokoro.to().into(),
    )
}

#[test]
fn each_compared_thing_waits_for_another_enter() {
    for (what, change, said) in CHANGES {
        let mut desk = Desk::opened().answers(vec![text("Two."), END]);
        let before = seen(&desk);
        change(&mut desk);
        desk.ask("What is selected?");
        assert_eq!(desk.asked(), 0, "{what}");
        let notice = desk.kokoro.notice();
        assert!(
            notice.starts_with(&format!("{said} {AGAIN}")),
            "{what}: {notice}"
        );
        assert_eq!(desk.kokoro.words(), "What is selected?", "{what}");
        // What is shown now is what a fresh look shows.
        let now = seen(&desk);
        // What took the place of another can look the same.
        let same = [
            "the same id again",
            "another in its place",
            "another server with the same words",
        ];
        assert!(now != before || same.contains(what), "{what}");
        let mut fresh = Desk::new();
        change(&mut fresh);
        fresh.front();
        assert_eq!(now, seen(&fresh), "{what}");
        // And that is what goes.
        desk.enter();
        assert_eq!(desk.last(), alone(&now.1, "What is selected?"), "{what}");
        assert_eq!(desk.asked(), 1, "{what}");
    }
}

#[test]
fn a_changed_selection_waits_for_another_enter() {
    let mut desk = Desk::opened().answers(vec![text("One."), END]);
    desk.set(1, Ok(Inside::orders(&[1044])));
    desk.ask("Which?");
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{SELECTION} {AGAIN}"));
    assert_eq!(desk.kokoro.labels()[0], "Print Shop – Orders, 1 selected ×");
    // Changed once more: again nothing goes.
    desk.set(1, Ok(Inside::orders(&[1045])));
    desk.enter();
    assert_eq!(desk.asked(), 0);
    desk.enter();
    assert_eq!(desk.asked(), 1);
    assert!(desk.last()[1].1.contains("1045"));
    assert_eq!(desk.kokoro.notice(), "");
}

/// The label of a selected text only says that there is one, but another text is another selection.
#[test]
fn another_text_is_another_selection() {
    let mut desk = Desk::new();
    desk.set(1, Ok(Inside::text("delete")));
    desk.front();
    desk.set(1, Ok(Inside::text("insert")));
    desk.ask("What does this do?");
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{SELECTION} {AGAIN}"));
    assert!(desk.kokoro.going().contains("insert"));
}

#[test]
fn a_window_added_in_full_is_compared_too() {
    let changes: [Change; 5] = [
        (
            "selection",
            |d| d.set(2, Ok(Inside::text("other"))),
            SELECTION,
        ),
        (
            "readable",
            |d| d.set(2, Err(ReadError::NotDescribed)),
            WINDOW,
        ),
        ("title", |d| d.rows()[1].title = "b.txt".into(), OTHERS),
        ("closed", |d| drop(d.rows().remove(1)), OTHERS),
        ("names", |d| drop(d.rows().pop()), OTHERS),
    ];
    for (what, change, said) in changes {
        let mut desk = Desk::opened();
        desk.whole(2, true);
        change(&mut desk);
        desk.ask("And this?");
        assert_eq!(desk.asked(), 0, "{what}");
        assert!(
            desk.kokoro.notice().starts_with(&format!("{said} {AGAIN}")),
            "{what}"
        );
        desk.enter();
        assert_eq!(desk.asked(), 1, "{what}");
    }
}

/// A person who reads only the first sentence must still not miss the last.
#[test]
fn all_that_changed_is_said() {
    let mut desk = Desk::opened();
    desk.set(1, Ok(Inside::new()));
    desk.rows().pop();
    let server = model("mac", Place::Another("A server".into()));
    desk.models = Ok(listing(server));
    desk.ask("Hello");
    assert_eq!(
        desk.kokoro.notice(),
        format!("{PLACE} {SELECTION} {OTHERS} {AGAIN}")
    );
}

#[test]
fn an_unchanged_window_is_asked_at_once() {
    let mut desk = Desk::opened().answers(vec![text("Two orders."), END]);
    desk.acts.clear();
    desk.ask("What is selected here?");
    assert_eq!(desk.acts, ["ListWindows", "ListModels", "Read", "Ask"]);
    assert_eq!(desk.kokoro.answer(), "Two orders.");
    assert_eq!(desk.kokoro.words(), "");
    assert_eq!(desk.kokoro.notice(), "");
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
}

#[test]
fn a_moving_clock_does_not_hold_up_a_question() {
    let mut desk = Desk::opened().answers(vec![text("Two."), END]);
    let going = desk.kokoro.going().to_owned();
    let mut later = Inside::orders(&[1042, 1043]);
    later.clock = "10:01".into();
    desk.set(1, Ok(later));
    desk.ask("What time is it?");
    assert_eq!(desk.asked(), 1);
    assert_eq!(desk.kokoro.going(), going);
    assert_eq!(desk.last(), alone(&going, "What time is it?"));
    assert!(going.contains("10:00") && !going.contains("10:01"));
}

/// Nobody means these by "this", so the question goes, and with the text that is shown.
#[test]
fn what_nobody_means_does_not_hold_up_a_question() {
    type Same = (&'static str, fn(&mut Desk));
    let changes: [Same; 5] = [
        ("price", |d| {
            let subject = items(2, &[1042, 1043], "6");
            d.set(
                1,
                Ok(Inside {
                    subject,
                    ..Inside::new()
                }),
            );
        }),
        ("sorted", |d| d.set(1, Ok(Inside::orders(&[1043, 1042])))),
        ("behind", |d| d.rows().swap(1, 2)),
        ("minimized", |d| d.rows()[2].minimized = true),
        ("default", |d| {
            let other = Model::new("pc", mac().place, false);
            d.models.as_mut().unwrap().models.insert(0, other);
        }),
    ];
    for (what, change) in changes {
        let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
        let before = seen(&desk);
        change(&mut desk);
        desk.ask("Well?");
        assert_eq!(desk.asked(), 1, "{what}");
        assert_eq!(seen(&desk), before, "{what}");
        assert_eq!(desk.last(), alone(&before.1, "Well?"), "{what}");
    }
}

/// How many of the selected items are given depends on how long they are.
#[test]
fn a_selection_that_is_not_given_whole_is_compared_by_what_is() {
    let some = |given: std::ops::Range<u64>, total: u64| {
        let keys: Vec<_> = given.collect();
        let Subject::Items { node, items, .. } = items(2, &keys, "5") else {
            panic!("no items")
        };
        let subject = Subject::Items { node, total, items };
        Ok(Inside {
            subject,
            ..Inside::new()
        })
    };
    for (now, asked) in [
        (some(1..60, 5000), 1),
        (some(1..64, 5000), 1),
        (some(1..60, 4999), 0),
        (some(2..61, 5000), 0),
        (some(1..1, 5000), 0),
    ] {
        let mut desk = Desk::new();
        desk.set(1, some(1..61, 5000));
        desk.front();
        assert_eq!(
            desk.kokoro.labels()[0],
            "Print Shop – Orders, 5000 selected ×"
        );
        desk.set(1, now);
        desk.ask("How many?");
        assert_eq!(desk.asked(), asked);
    }
}

#[test]
fn going_is_exactly_what_the_model_gets() {
    for open in [false, true] {
        let mut desk = Desk::opened().answers(vec![text("Two."), END]);
        desk.whole(2, true);
        desk.kokoro.show(open);
        assert_eq!(desk.kokoro.is_open(), open);
        let going = desk.kokoro.going().to_owned();
        assert!(going.contains("1042") && going.contains("a line"));
        let words = "  What is \"this\"?\n";
        desk.ask(words);
        assert_eq!(desk.last(), alone(&going, words));
        assert_eq!(desk.fake.asked_places(), [Some(mac().place)]);
        assert_eq!(desk.fake.asked_models(), [Some("mac".to_owned())]);
    }
}

#[test]
fn a_model_on_this_computer_is_asked() {
    let mut desk = Desk::new().answers(vec![text("Hi."), END]);
    let here = model("fake", Place::ThisComputer("Sumi".into()));
    desk.models = Ok(listing(here.clone()));
    desk.front();
    assert_eq!(desk.kokoro.to(), "fake on this computer");
    desk.ask("Hello");
    assert_eq!(desk.fake.asked_places(), [Some(here.place)]);
}

/// The first look was not over, so the person has seen nothing of what would go.
#[test]
fn enter_before_the_first_look_shows_first() {
    let mut desk = Desk::new();
    drop(desk.kokoro.front());
    desk.ask("What is this?");
    assert_eq!(desk.asked(), 0);
    let notice = format!("This is what goes along. {AGAIN}");
    assert_eq!(desk.kokoro.notice(), notice);
    assert_eq!(desk.kokoro.labels().len(), 2);
    desk.enter();
    assert_eq!(desk.asked(), 1);
}

#[test]
fn not_now_sends_nothing_and_changes_nothing() {
    let cases: [Change; 3] = [
        (
            "list",
            |d| d.rows = Err(ReadError::NotNow),
            "Kokoro cannot look at the windows now. Nothing was sent.",
        ),
        (
            "list busy",
            |d| d.rows = Err(ReadError::Busy),
            "The windows are being looked at already. Try again in a moment. Nothing was sent.",
        ),
        (
            "window busy",
            |d| d.set(1, Err(ReadError::Busy)),
            "Print Shop – Orders could not be read, as too much was being read just then. Try again \
             in a moment. Nothing was sent.",
        ),
    ];
    for (what, change, notice) in cases {
        let mut desk = Desk::opened().answers(vec![text("Two."), END]);
        let before = seen(&desk);
        let (rows, inside) = (desk.rows.clone(), desk.inside.clone());
        change(&mut desk);
        for _ in 0..2 {
            desk.ask("What is selected?");
            assert_eq!(desk.asked(), 0, "{what}");
            assert_eq!(desk.kokoro.notice(), notice, "{what}");
            assert_eq!(seen(&desk), before, "{what}");
            assert_eq!(desk.kokoro.doing(), Doing::Nothing, "{what}");
        }
        // It was only for now.
        (desk.rows, desk.inside) = (rows, inside);
        desk.enter();
        assert_eq!(desk.last(), alone(&before.1, "What is selected?"), "{what}");
    }
}

/// Kokoro's own window can cover the other one for as long as the person asks.
#[test]
fn a_covered_window_does_not_hold_up_a_question() {
    let mut desk = Desk::new()
        .answers(vec![text("Hi."), END])
        .answers(vec![text("Two."), END]);
    desk.set(1, Err(ReadError::NotNow));
    desk.front();
    let before = seen(&desk);
    desk.ask("Hello");
    assert_eq!(desk.last(), alone(&before.1, "Hello"));
    assert_eq!(seen(&desk), before);
    // In view again, it is something else that would go.
    desk.set(1, Ok(Inside::orders(&[1042])));
    desk.ask("And now?");
    assert_eq!(desk.asked(), 1);
    assert_eq!(desk.kokoro.notice(), format!("{WINDOW} {AGAIN}"));
    assert_eq!(desk.kokoro.labels()[0], "Print Shop – Orders, 1 selected ×");
    desk.enter();
    assert_eq!(desk.asked(), 2);
}

/// Why nothing is known of what is in a window does not change what goes.
#[test]
fn another_reason_for_not_seeing_inside_is_no_change() {
    let mut desk = Desk::new().answers(vec![text("Hi."), END]);
    desk.set(1, Err(ReadError::NoAnswer));
    desk.front();
    desk.set(1, Err(ReadError::NotNow));
    desk.ask("Hello");
    assert_eq!(desk.asked(), 1);
}

/// A terminal with a progress in its title has another one at each look.
#[test]
fn a_title_that_keeps_changing_does_not_hold_up_a_question() {
    type Title = (&'static str, usize, fn(&mut Desk));
    let titles: [Title; 4] = [
        ("in front", 0, |d| d.rows().swap(0, 2)),
        ("in front, and known to say nothing", 0, |d| {
            d.rows().swap(0, 2);
            d.rows()[0].describes = false;
        }),
        ("behind", 2, |_| {}),
        ("behind, with something in it", 1, |_| {}),
    ];
    for (what, place, begin) in titles {
        let mut desk = Desk::new().answers(vec![text("Yes."), END]);
        begin(&mut desk);
        desk.rows()[place].title = "building: 10 %".into();
        desk.front();
        let before = seen(&desk);
        desk.rows()[place].title = "building: 11 %".into();
        desk.ask("How far is it?");
        assert_eq!(desk.asked(), 1, "{what}");
        // The shown title goes, and no other.
        assert_eq!(seen(&desk), before, "{what}");
        assert_eq!(desk.last(), alone(&before.1, "How far is it?"), "{what}");
        assert!(before.1.contains("building: 10 %"), "{what}");
    }
}

/// Added in full, but without a description or without room: only its name goes, so its title and
/// its selection count for nothing.
#[test]
fn what_is_added_but_goes_as_a_name_is_compared_as_one() {
    let mut desk = Desk::opened();
    desk.whole(3, true);
    desk.rows()[2].title = "11 %".into();
    desk.ask("Well?");
    assert_eq!(desk.asked(), 1);

    let long = "\u{1}".repeat(2000);
    let mut desk = Desk::new();
    desk.rows = Ok((1..=8)
        .map(|n| row(n, "Edit", &format!("{n}.txt")))
        .collect());
    desk.inside = (1..=8).map(|n| (n, Ok(Inside::text(&long)))).collect();
    desk.front();
    for window in 2..=8 {
        desk.whole(window, true);
    }
    assert_eq!(desk.kokoro.labels()[7], "Edit – 8.txt, only its name ×");
    desk.rows()[7].title = "new.txt".into();
    desk.set(8, Ok(Inside::text(&"\u{2}".repeat(2000))));
    desk.ask("Well?");
    assert_eq!(desk.asked(), 1);
    // The first one has room.
    let mut first = Inside::text(&long);
    first.open = Some(thing("file", "1.txt"));
    desk.set(1, Ok(first));
    desk.ask("Well?");
    assert_eq!(desk.asked(), 1);
}

/// A window without a description has no generation, so another app can get its number.
#[test]
fn another_app_with_the_number_of_a_window_is_another_window() {
    let mut desk = Desk::new();
    desk.set(1, Err(ReadError::NotDescribed));
    desk.front();
    desk.rows()[0].app = "Suzuri".into();
    desk.ask("What is this?");
    assert_eq!(desk.asked(), 0);
    assert!(desk.kokoro.notice().starts_with(WINDOW));
}

/// What was taken away beside one window was not taken away beside another.
#[test]
fn another_window_in_front_waits_also_without_labels() {
    let mut desk = Desk::opened();
    desk.kokoro.remove(0);
    desk.kokoro.remove(0);
    desk.rows().swap(0, 1);
    desk.ask("What is this?");
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{WINDOW} {AGAIN}"));
    assert_eq!(desk.kokoro.labels().len(), 2);
}

/// Only the program in front may look, so a refusal from behind another window says nothing about the windows.
#[test]
fn what_is_refused_behind_another_window_is_never_said() {
    let refuses: [Change; 2] = [
        ("list", |d| d.rows = Err(ReadError::NotNow), ""),
        ("window", |d| d.set(1, Err(ReadError::NotNow)), ""),
    ];
    for (what, change, _) in refuses {
        for asks in [false, true] {
            let mut desk = Desk::opened().answers(vec![text("Two."), END]);
            let before = seen(&desk);
            let (rows, inside) = (desk.rows.clone(), desk.inside.clone());
            desk.kokoro.typed("What is selected?");
            let acts = match asks {
                true => desk.kokoro.enter(),
                false => desk.kokoro.front(),
            };
            desk.kokoro.behind();
            change(&mut desk);
            desk.run(acts);
            let said = if asks { AGAIN } else { "" };
            assert_eq!(desk.kokoro.notice(), said, "{what}");
            assert_eq!((desk.asked(), seen(&desk)), (0, before.clone()), "{what}");
            (desk.rows, desk.inside) = (rows, inside);
            desk.front();
            desk.enter();
            assert_eq!(desk.last(), alone(&before.1, "What is selected?"), "{what}");
        }
    }
}

/// Why the answer failed is kept for the next opening. That there was no list then is not.
#[test]
fn a_list_that_was_refused_is_not_kept_with_a_failure() {
    let mut desk = Desk::opened().answers(vec![Err(Error::PlaceChanged)]);
    desk.kokoro.typed("Which?");
    let acts = desk.kokoro.enter();
    let mut acts = VecDeque::from(acts);
    while desk.asked() == 0 {
        let act = acts.pop_front().unwrap();
        acts.extend(desk.answer(act));
    }
    desk.rows = Err(ReadError::NotNow);
    desk.run(acts.into());
    assert!(desk.kokoro.notice().contains("cannot look"));
    desk.kokoro.put_away(true);
    let _ = desk.kokoro.front();
    let notice = desk.kokoro.notice();
    assert!(
        !notice.contains("cannot look") && notice.contains(AGAIN),
        "{notice}"
    );
}

/// These hold wherever Kokoro is, so they stay when it closes, and until the next look is over.
#[test]
fn a_refusal_that_still_holds_stays() {
    for why in [
        ReadError::Denied,
        ReadError::NotDescribed,
        ReadError::NoAnswer,
        ReadError::Bad,
        ReadError::Busy,
    ] {
        for before in [false, true] {
            let mut desk = Desk::opened();
            desk.set(1, Err(why));
            let acts = desk.kokoro.front();
            if before {
                desk.run(acts);
                desk.kokoro.put_away(false);
            } else {
                desk.kokoro.put_away(false);
                desk.run(acts);
            }
            let _ = desk.kokoro.front();
            assert_ne!(desk.kokoro.notice(), "", "{why:?}");
        }
    }
}
