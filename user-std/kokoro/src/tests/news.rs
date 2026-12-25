//! What was not there before is said, whatever became of the Enter that found it.

use super::*;

const WINDOW: &str = "The window has changed.";
const SELECTION: &str = "The selection has changed.";
const OTHERS: &str = "The other windows have changed.";
const NOT_SENT: &str = "Nothing was sent.";

type Change = (fn(&mut Desk), &'static str);

/// Presses Enter, answers so many acts, does `then`, and answers the rest.
fn enter_and(desk: &mut Desk, steps: usize, then: fn(&mut Kokoro) -> Vec<Act>) {
    desk.kokoro.typed("Which?");
    let mut acts = VecDeque::from(desk.kokoro.enter());
    for _ in 0..steps {
        let act = acts.pop_front().unwrap();
        acts.extend(desk.answer(act));
    }
    acts.extend(then(&mut desk.kokoro));
    desk.run(acts.into());
}

/// Every way in which an Enter ends without a question.
#[test]
fn a_new_place_is_said_whatever_ends_the_enter() {
    type End = (&'static str, fn(&mut Desk), fn(&mut Kokoro) -> Vec<Act>);
    let nothing: fn(&mut Kokoro) -> Vec<Act> = |_| vec![];
    let ends: [End; 9] = [
        ("busy", |d| d.set(1, Err(ReadError::Busy)), nothing),
        ("no list now", |d| d.rows = Err(ReadError::NotNow), nothing),
        ("list busy", |d| d.rows = Err(ReadError::Busy), nothing),
        ("front", |_| {}, Kokoro::front),
        ("again", |_| {}, Kokoro::again),
        ("add", |_| {}, |k| k.whole(2, true)),
        ("only a name", |_| {}, |k| k.whole(2, false)),
        (
            "remove",
            |_| {},
            |k| {
                k.remove(1);
                vec![]
            },
        ),
        (
            "stop",
            |_| {},
            |k| {
                k.stop();
                vec![]
            },
        ),
    ];
    for (what, change, then) in ends {
        for steps in 0..3 {
            let mut desk = Desk::opened();
            change(&mut desk);
            desk.models = Ok(listing(server()));
            enter_and(&mut desk, steps, then);
            assert_eq!(desk.asked(), 0, "{what}");
            assert_eq!(desk.kokoro.place(), Some(&server()), "{what}");
            let notice = desk.kokoro.notice();
            assert!(notice.starts_with(PLACE), "{what}: {notice}");
            assert!(!notice.contains(WINDOW), "{what}: {notice}");
            assert!(!notice.contains(OTHERS), "{what}: {notice}");
            // It is said until an Enter, also if Kokoro looks again before that.
            desk.front();
            assert!(desk.kokoro.notice().starts_with(PLACE), "{what}");
            // Once read, it holds up nothing.
            let fresh = Desk::new();
            (desk.rows, desk.inside) = (fresh.rows, fresh.inside);
            desk.front();
            desk.enter();
            assert_eq!(desk.asked(), 1, "{what}");
            assert_eq!(desk.kokoro.notice().find(PLACE), None, "{what}");
        }
    }
}

/// The exact words, the place first.
#[test]
fn a_busy_window_does_not_hide_a_new_place() {
    let mut desk = Desk::new();
    desk.models = Ok(listing(model("local", Place::ThisComputer("Sumi".into()))));
    desk.front();
    desk.set(1, Err(ReadError::Busy));
    desk.models = Ok(listing(server()));
    desk.ask("Hello");
    let busy = "Print Shop – Orders could not be read, as too much was being read just then. Try \
                again in a moment.";
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {busy} {NOT_SENT}"));
}

#[test]
fn what_changed_is_said_when_the_enter_was_called_off() {
    let changes: [Change; 3] = [
        (|d| d.rows().swap(0, 1), WINDOW),
        (|d| d.set(1, Ok(Inside::new())), SELECTION),
        (|d| drop(d.rows().pop()), OTHERS),
    ];
    for (change, said) in changes {
        let mut desk = Desk::opened();
        change(&mut desk);
        enter_and(&mut desk, 0, |k| {
            k.stop();
            vec![]
        });
        assert_eq!(desk.kokoro.notice(), format!("{said} {NOT_SENT}"));
        let mut desk = Desk::opened();
        change(&mut desk);
        enter_and(&mut desk, 1, Kokoro::front);
        assert_eq!(desk.kokoro.notice(), format!("{said} {AGAIN}"));
        desk.enter();
        assert_eq!(desk.asked(), 1);
    }
}

/// What the person asked for is no news to them.
#[test]
fn what_the_person_did_is_not_said() {
    let mut desk = Desk::opened();
    desk.whole(2, true);
    assert_eq!(desk.kokoro.notice(), "");
    enter_and(&mut desk, 1, |k| k.whole(3, true));
    let inside = "Kokoro cannot see inside Suzuri.";
    assert_eq!(desk.kokoro.notice(), format!("{AGAIN} {inside}"));
    // They opened Kokoro to see what there is.
    let mut desk = Desk::opened();
    desk.rows().swap(0, 1);
    desk.front();
    assert_eq!(desk.kokoro.notice(), "");
}

/// A person who comes back does not read again where the question goes.
#[test]
fn a_new_place_is_said_whatever_begins_the_look() {
    type Begin = (&'static str, fn(&mut Kokoro) -> Vec<Act>);
    let begins: [Begin; 3] = [
        ("front", Kokoro::front),
        ("again", Kokoro::again),
        ("new", Kokoro::new_conversation),
    ];
    for (what, begin) in begins {
        let look = |desk: &mut Desk| {
            let acts = begin(&mut desk.kokoro);
            desk.run(acts);
            desk.kokoro.notice()
        };
        let mut desk = Desk::new();
        assert_eq!(look(&mut desk), "", "{what}");
        assert_eq!(look(&mut desk), "", "{what}");
        desk.rows().swap(0, 1);
        desk.models = Ok(listing(server()));
        assert_eq!(look(&mut desk), PLACE, "{what}");
        // The same place twice is no news, but nobody has pressed Enter since.
        assert_eq!(look(&mut desk), PLACE, "{what}");
        desk.ask("Hello");
        assert_eq!(desk.asked(), 1, "{what}");
        desk.kokoro.stop();
        assert_eq!(look(&mut desk), "", "{what}");

        // For a while nobody knows the place.
        let gone = "There is no model service here.";
        desk.models = Err(Error::NoService);
        assert_eq!(look(&mut desk), gone, "{what}");
        desk.models = Ok(listing(server()));
        assert_eq!(look(&mut desk), "", "{what}");
        desk.models = Err(Error::NoService);
        assert_eq!(look(&mut desk), gone, "{what}");
        desk.models = Ok(listing(mac()));
        assert_eq!(look(&mut desk), PLACE, "{what}");
    }
}

/// The administrator gave "My Mac" another address. What the person reads is the same, but it is not
/// what they saw, so they have to know before anything goes there.
#[test]
fn another_server_behind_the_same_words_is_said() {
    type Find = (&'static str, bool, fn(&mut Desk));
    let finds: [Find; 6] = [
        ("front", false, Desk::front),
        ("again", false, |d| {
            let acts = d.kokoro.again();
            d.run(acts);
        }),
        ("add", false, |d| d.whole(2, true)),
        ("enter", true, Desk::enter),
        ("enter, called off", false, |d| {
            enter_and(d, 1, |k| {
                k.stop();
                vec![]
            });
        }),
        ("new", false, |d| {
            let acts = d.kokoro.new_conversation();
            d.run(acts);
        }),
    ];
    let told = "The earlier part of this conversation will go to another computer (My Mac) too.";
    for (what, asks, find) in finds {
        for earlier in [false, true] {
            let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
            if earlier {
                desk.ask("One?");
            }
            desk.kokoro.typed("Which?");
            let new = another_server(&mac());
            desk.models = Ok(listing(new.clone()));
            let asked = desk.asked();
            find(&mut desk);
            assert_eq!(desk.asked(), asked, "{what}");
            assert_eq!(desk.kokoro.to(), "mac on another computer (My Mac)");
            assert_eq!(desk.kokoro.place(), Some(&new), "{what}");
            let notice = desk.kokoro.notice();
            assert!(notice.starts_with(PLACE), "{what}: {notice}");
            // New has no earlier part any more.
            let goes = earlier && what != "new";
            assert_eq!(notice.contains(told), goes, "{what}: {notice}");
            assert_eq!(notice.contains(AGAIN), asks, "{what}: {notice}");
            // One Enter is enough, and it goes to the one that is shown.
            let question = desk.ask_only("Which?");
            assert_eq!(question.to, new, "{what}");
        }
    }
}

/// `llmd` was started again, or has another address: it refuses the model that was shown.
#[test]
fn a_refused_model_with_the_same_words_is_said() {
    let told = "The earlier part of this conversation will go to another computer (My Mac) too.";
    for earlier in [false, true] {
        let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
        if earlier {
            desk.ask("One?");
        }
        let question = desk.ask_only("Which?");
        // The list was new before the question went, but the person saw the old one.
        assert_eq!(question.to, mac());
        let new = another_server(&mac());
        desk.models = Ok(listing(new.clone()));
        let acts = desk.kokoro.piece(question.ticket, Err(Error::PlaceChanged));
        desk.run(acts);
        let notice = if earlier {
            format!("{PLACE} {told} {AGAIN}")
        } else {
            format!("{PLACE} {AGAIN}")
        };
        assert_eq!(desk.kokoro.notice(), notice);
        assert_eq!(desk.kokoro.words(), "Which?");
        assert_eq!(desk.ask_only("Which?").to, new);
    }
}

/// Told of one server, the person has not agreed to another, also if it is called the same.
#[test]
fn a_server_that_changes_again_is_said_again() {
    let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
    desk.ask("One?");
    let mut server = mac();
    for _ in 0..3 {
        server = another_server(&server);
        desk.models = Ok(listing(server.clone()));
        desk.ask("Two?");
        assert_eq!(desk.asked(), 1);
        assert!(desk.kokoro.notice().starts_with(PLACE));
    }
    assert_eq!(desk.ask_only("Two?").to, server);
}

/// A model that was away and comes back as another one is not only there again.
#[test]
fn another_server_after_none_is_a_new_one() {
    let mut desk = Desk::opened();
    desk.models = Err(Error::NoService);
    desk.front();
    desk.models = Ok(listing(another_server(&mac())));
    desk.ask("Hello");
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {AGAIN}"));
}

/// A new conversation forgets what was said in the old one, but not that nobody has read this.
#[test]
fn new_does_not_hide_a_new_place() {
    let mut desk = Desk::opened();
    desk.set(1, Ok(Inside::new()));
    desk.models = Ok(listing(server()));
    desk.whole(2, true);
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {SELECTION}"));
    let acts = desk.kokoro.new_conversation();
    assert_eq!(desk.kokoro.notice(), PLACE);
    desk.run(acts);
    assert_eq!(desk.kokoro.notice(), PLACE);
    // Enter comes before the first look of the new conversation is over.
    desk.models = Ok(listing(mac()));
    drop(desk.kokoro.new_conversation());
    desk.ask("Hello");
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {AGAIN}"));
}

const THERE: &str = "There is a model now, on another computer (My Mac).";

/// When Enter was pressed, no place was on the screen. It is the old one, so it has not changed.
#[test]
fn a_place_that_comes_back_is_shown_before_anything_goes() {
    let mut desk = Desk::opened();
    desk.models = Err(Error::NoService);
    desk.ask("Hello");
    desk.models = Ok(listing(mac()));
    desk.enter();
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{THERE} {AGAIN}"));
    desk.enter();
    assert_eq!(desk.asked(), 1);
    desk.kokoro.stop();
    // An addition finds it too. It stands there before Enter, so there is nothing to say.
    desk.models = Err(Error::NoService);
    desk.front();
    desk.models = Ok(listing(mac()));
    desk.whole(2, true);
    assert_eq!(desk.kokoro.notice(), "");
    assert_eq!(desk.kokoro.notice().find(THERE), None);
}

#[test]
fn a_model_that_is_there_again_is_said_with_its_computer() {
    let gone = "There is no model service here.";
    for (place, on) in [
        (server().place, "another computer (A server)"),
        (Place::ThisComputer("Sumi".into()), "this computer"),
    ] {
        // A new place is said, the model goes away, and Enter finds the same place.
        let mut desk = Desk::opened();
        let new = Ok(listing(model("mac", place)));
        desk.models = new.clone();
        desk.front();
        assert_eq!(desk.kokoro.notice(), PLACE);
        desk.models = Err(Error::NoService);
        desk.front();
        assert_eq!(desk.kokoro.notice(), format!("{PLACE} {gone}"));
        desk.models = new;
        desk.ask("Hello");
        assert_eq!(desk.asked(), 0);
        let back = format!("There is a model now, on {on}.");
        assert_eq!(desk.kokoro.notice(), format!("{back} {AGAIN}"));
        // It is said until an Enter, but not while it is gone again.
        let there = std::mem::replace(&mut desk.models, Err(Error::NoService));
        desk.front();
        assert_eq!(desk.kokoro.notice(), gone);
        desk.models = there;
        desk.front();
        assert_eq!(desk.kokoro.notice(), back);
        desk.enter();
        assert_eq!(desk.asked(), 1);
    }
}

/// The service was not there yet when Kokoro came to the front for the first time.
#[test]
fn the_first_model_is_said_with_its_computer() {
    let here = Place::ThisComputer("Sumi".into());
    for (place, on) in [
        (mac().place, "another computer (My Mac)"),
        (here, "this computer"),
    ] {
        let there = format!("There is a model now, on {on}.");
        // An Enter finds it, or an addition.
        for (add, notice) in [(false, format!("{there} {AGAIN}")), (true, there)] {
            let mut desk = Desk::new();
            desk.models = Err(Error::NoService);
            desk.front();
            desk.models = Ok(listing(model("mac", place.clone())));
            desk.kokoro.typed("Hello");
            if add {
                desk.whole(2, true);
            } else {
                desk.enter();
            }
            assert_eq!(desk.kokoro.notice(), notice);
            assert_eq!(desk.asked(), 0);
            desk.enter();
            assert_eq!(desk.asked(), 1);
        }
    }
}

#[test]
fn a_model_that_is_there_again_does_not_hide_other_news() {
    let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
    desk.models = Err(Error::NoService);
    desk.front();
    desk.models = Ok(listing(mac()));
    desk.set(1, Ok(Inside::new()));
    desk.rows().pop();
    desk.ask("Hello");
    let notice = format!("{THERE} {SELECTION} {OTHERS} {AGAIN}");
    assert_eq!(desk.kokoro.notice(), notice);
    desk.enter();
    assert_eq!(desk.asked(), 1);

    // The earlier part goes there for the first time.
    desk.models = Ok(listing(server()));
    desk.front();
    desk.models = Err(Error::NoService);
    desk.front();
    desk.models = Ok(listing(server()));
    desk.ask("And now?");
    let back = "There is a model now, on another computer (A server).";
    let told = "The earlier part of this conversation will go to another computer (A server) too.";
    assert_eq!(desk.kokoro.notice(), format!("{back} {told} {AGAIN}"));
    // Another place than that is a new one.
    desk.models = Ok(listing(model("mac", Place::Another("B".into()))));
    desk.front();
    assert!(desk.kokoro.notice().starts_with(PLACE));
    assert_eq!(desk.kokoro.notice().find(back), None);
    desk.enter();
    assert_eq!(desk.asked(), 2);
}

/// Adding a window is not a look at everything.
#[test]
fn a_change_that_an_addition_finds_is_said() {
    let mut desk = Desk::opened();
    desk.models = Ok(listing(server()));
    desk.set(1, Ok(Inside::new()));
    desk.whole(2, true);
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {SELECTION}"));
    // Coming to the front in the middle of it does not hide it.
    let mut desk = Desk::opened();
    desk.models = Ok(listing(server()));
    drop(desk.kokoro.whole(2, true));
    desk.front();
    assert_eq!(desk.kokoro.notice(), PLACE);
}

#[test]
fn a_change_is_said_also_without_a_model() {
    let gone = "There is no model service here.";
    let changes: [Change; 2] = [
        (|d| d.rows().swap(0, 1), WINDOW),
        (|d| d.set(1, Ok(Inside::new())), SELECTION),
    ];
    for (change, said) in changes {
        let mut desk = Desk::opened();
        change(&mut desk);
        desk.models = Err(Error::NoService);
        desk.ask("Hello");
        assert_eq!(desk.kokoro.notice(), format!("{said} {NOT_SENT} {gone}"));
        assert_eq!(desk.asked(), 0);
    }
}

/// The service no longer knows the model that was shown, so Kokoro looks where the next one is.
#[test]
fn an_unknown_model_brings_a_new_look() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("Which?");
    desk.models = Ok(listing(server()));
    let unknown = Err(Error::UnknownModel("mac".into()));
    let acts = desk.kokoro.piece(question.ticket, unknown);
    assert_eq!(format!("{acts:?}"), "[ListWindows, ListModels]");
    desk.run(acts);
    assert_eq!(desk.kokoro.place(), Some(&server()));
    let notice = format!("{PLACE} There is no model called \"mac\".");
    assert_eq!(desk.kokoro.notice(), notice);
}

/// The added window was not on the screen yet when Enter was pressed.
#[test]
fn an_addition_is_shown_before_it_goes() {
    let mut desk = Desk::opened();
    drop(desk.kokoro.whole(2, true));
    desk.ask("Which?");
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{OTHERS} {AGAIN}"));
    assert!(desk.kokoro.going().contains("a line"));
    desk.enter();
    assert_eq!(desk.asked(), 1);
}

/// The choice held for the window in front. Without it the names go again, and that is said.
#[test]
fn a_choice_that_is_over_is_said() {
    let mut desk = Desk::opened();
    desk.kokoro.remove(1);
    desk.kokoro.remove(0);
    desk.rows().remove(0);
    desk.rows().iter_mut().for_each(|row| row.here = false);
    enter_and(&mut desk, 0, |k| {
        k.stop();
        vec![]
    });
    assert_eq!(desk.kokoro.labels(), ["2 window names ×"]);
    assert_eq!(desk.kokoro.notice(), format!("{OTHERS} {NOT_SENT}"));
}

/// The notice of the last Enter says nothing of this one.
#[test]
fn an_enter_takes_the_old_notice_away() {
    let mut desk = Desk::opened();
    enter_and(&mut desk, 0, |k| {
        k.stop();
        vec![]
    });
    assert_eq!(desk.kokoro.notice(), NOT_SENT);
    let acts = desk.kokoro.enter();
    assert_eq!(desk.kokoro.notice(), "");
    desk.run(acts);
    assert_eq!(desk.asked(), 1);
}

/// Nothing of what goes is another, so there is nothing to look at again.
#[test]
fn a_window_that_does_not_go_can_close() {
    let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
    desk.rows().truncate(1);
    desk.front();
    desk.kokoro.remove(0);
    desk.rows().clear();
    desk.ask("Hello?");
    assert_eq!(desk.last(), alone("", "Hello?"));
}
