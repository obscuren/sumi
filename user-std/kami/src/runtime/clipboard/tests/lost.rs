//! What becomes of the input behind a paste that got no text.
use super::*;
use crate::keys::{BACKSPACE, DELETE, S, UP};
use sumi_window::hold::LOOK_NS;

type Do = fn(&mut Rig);
/// Why there is no text.
const ENDS: [(&str, Do); 8] = [
    ("refused", |r| r.say(Say::No)),
    ("no answer", |r| {
        r.now += LIMIT_NS;
        r.turns()
    }),
    ("too late", |r| {
        r.now += LIMIT_NS;
        r.turns();
        r.say(Say::Yes)
    }),
    ("no desktop", |r| r.say(Say::Gone)),
    ("another focus", |r| r.focus(true)),
    ("hidden", |r| r.hide()),
    ("a log-out that was called off", |r| {
        r.session(1, Step::Prepare(Reason::Logout));
        r.answer(Vote::Defer);
        r.session(1, Step::Abort)
    }),
    ("too much input", |r| {
        for _ in 0..1024 {
            r.input(vec![event(MOTION, 0, 0, (5, 5))])
        }
    }),
];
/// What would send the form or save it.
const ACTS: [(&str, Do); 9] = [
    ("Return", |r| r.key(RETURN, 0)),
    ("Return that is held", |r| {
        r.input(vec![held(RETURN, 0, 1)]);
        r.input(vec![held(RETURN, 0, 2)])
    }),
    ("Super+S", |r| r.desktop(SAVE)),
    ("Super+O", |r| r.desktop(OPEN)),
    ("Ctrl+S", |r| r.key(S, mods::CTRL)),
    ("a click", |r| r.click(r.at(3))),
    ("Space on a button", |r| {
        r.key(TAB, 0);
        r.key(SPACE, 0)
    }),
    ("Return on a button", |r| {
        r.key(TAB, 0);
        r.key(RETURN, 0)
    }),
    ("the menu", |r| {
        r.key(MENU, 0);
        r.key(DOWN, 0);
        r.key(RETURN, 0)
    }),
];

#[test]
fn behind_a_lost_paste_nothing_acts() {
    for (why, end) in ENDS {
        for (what, act) in ACTS {
            let mut r = Rig::new();
            r.desktop(PASTE);
            r.letters("a");
            act(&mut r);
            assert_eq!((r.text(), r.log.borrow().len()), ("".into(), 0), "{what}");
            end(&mut r);
            let what = format!("{what}, {why}");
            assert_eq!((r.text(), r.log.take()), ("a".into(), vec![]), "{what}");
            assert!(r.scene.popup.is_none(), "{what}");
            assert!(r.nothing_waits(), "{what}");
            // The person has seen the field now, and does it again.
            r.now += LOOK_NS;
            r.click(r.at(1));
            act(&mut r);
            let done = !r.log.take().is_empty() || r.scene.popup.is_some();
            assert!(done || what.starts_with("the menu"), "{what}");
        }
    }
}
/// A label in a field is no text, though the letters after it go into one.
#[test]
fn behind_a_lost_paste_no_label_is_pressed_or_removed() {
    for code in [BACKSPACE, DELETE, SPACE, RETURN] {
        let log = Log::default();
        let says = log.clone();
        let mut r = Rig::with(move |_| {
            let say = |what: &'static str| -> Option<Rc<dyn Fn()>> {
                let log = says.clone();
                Some(Rc::new(move || log.borrow_mut().push(what.into())))
            };
            let chip = Chip {
                key: 8,
                label: "Order 1042".into(),
                remove: say("removed"),
                press: say("pressed"),
            };
            let text = State::new(String::new());
            Some(TextEditor::new(text.binding()).key(7).chips(vec![chip]))
        });
        let label = r.scene.id(8).unwrap();
        r.scene.focus(label).unwrap();
        r.desktop(PASTE);
        r.key(code, 0);
        r.say(Say::No);
        assert_eq!((r.scene.focused(), log.take()), (Some(label), vec![]));
        r.now += LOOK_NS;
        r.key(code, 0);
        assert_eq!(log.take().len(), 1, "{code}");
    }
}
/// Whoever has clicked on a text presses keys there that the app has a use for.
#[test]
fn behind_a_lost_paste_the_app_hears_no_key_of_a_text() {
    const TEXT: u64 = 7;
    let log = Log::default();
    let says = log.clone();
    let mut r = Rig::with(move |_| {
        let log = says.clone();
        let area = Scroll::new(Paragraph::new("One line.\n".repeat(60)).key(TEXT));
        Some(area.on_key(move |code, _, _| {
            log.borrow_mut().push(format!("key {code}"));
            true
        }))
    });
    let text = r.scene.id(TEXT).unwrap();
    let keys: [Do; 4] = [
        |r| r.letters("n"),
        |r| r.key(DELETE, 0),
        |r| r.key(BACKSPACE, 0),
        |r| r.key(UP, 0),
    ];
    for key in keys {
        r.scene.focus(text).unwrap();
        r.desktop(PASTE);
        // The paste itself, which nobody has lost yet.
        log.take();
        key(&mut r);
        r.say(Say::No);
        assert_eq!(log.take(), [""; 0]);
        // Another time, once the person has seen it.
        r.now += LOOK_NS;
        r.scene.focus(text).unwrap();
        key(&mut r);
        assert_eq!(log.take().len(), 1);
        r.now += LOOK_NS;
        r.turns();
    }
}
/// With the text all of it is done.
#[test]
fn behind_a_paste_that_got_its_text_all_acts() {
    for (what, act) in &ACTS[..8] {
        let mut r = Rig::new();
        r.desktop(PASTE);
        act(&mut r);
        r.now += LIMIT_NS - 1;
        r.say(Say::Yes);
        assert_eq!(
            (r.text(), r.log.borrow().len()),
            ("sumi".into(), 1),
            "{what}"
        );
    }
    // A copy or a cut leaves no text out.
    for key in [COPY, CUT] {
        let mut r = Rig::new();
        r.letters("a");
        r.key(HOME, mods::SHIFT);
        r.desktop(key);
        r.key(RETURN, 0);
        r.say(Say::No);
        assert_eq!(*r.log.borrow(), ["send a"]);
    }
}
#[test]
fn a_paste_that_is_never_asked_for_is_lost_too() {
    // The proof is too old, the channel is full, there is no desktop, or nobody takes a text.
    let reasons: [Do; 4] = [
        |r| {
            let proof = r.proof();
            let paste = r.arriving(vec![held(PASTE, mods::SUPER, 1)]);
            let enter = r.arriving(vec![held(RETURN, 0, 1)]);
            r.now += LIMIT_NS;
            r.clip.batch(paste, &r.scene);
            r.clip.push(Turn::Proof(proof));
            r.clip.batch(enter, &r.scene);
            r.turns()
        },
        |r| {
            r.desk().full = true;
            r.desktop(PASTE);
            r.key(RETURN, 0)
        },
        |r| {
            r.clip.lost(&mut r.scene, r.now);
            r.desktop(PASTE);
            r.key(RETURN, 0)
        },
        |r| {
            r.key(TAB, 0);
            r.desktop(PASTE);
            r.key(RETURN, 0)
        },
    ];
    for (i, reason) in reasons.into_iter().enumerate() {
        let mut r = Rig::new();
        reason(&mut r);
        assert_eq!(r.asked_or_none(), [], "{i}");
        assert_eq!(r.log.take(), Vec::<String>::new(), "{i}");
        r.now += LOOK_NS;
        r.key(RETURN, 0);
        assert_eq!(r.log.take(), ["send "], "{i}");
    }
    // The proof never came. A copy leaves nothing out then.
    for (key, sent) in [(PASTE, 0), (COPY, 1)] {
        let mut r = Rig::new();
        let press = r.arriving(vec![held(key, mods::SUPER, 1)]);
        r.clip.batch(press, &r.scene);
        r.turns();
        r.key(RETURN, 0);
        assert_eq!(r.log.borrow().len(), sent);
    }
    let mut r = Rig::new();
    let paste = r.arriving(vec![held(PASTE, mods::SUPER, 1)]);
    r.clip.batch(paste, &r.scene);
    r.turns();
    r.key(RETURN, 0);
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send "]);
}
/// `windowd` gives one proof for a batch, for its last press.
#[test]
fn a_paste_in_the_middle_of_a_batch_is_lost() {
    let down = |code, mods| held(code, mods, 1);
    let paste = || down(PASTE, mods::SUPER);
    let mut r = Rig::new();
    r.input(vec![down(4, 0), paste(), down(5, 0), down(RETURN, 0)]);
    assert_eq!((r.text(), r.log.borrow().len()), ("ab".into(), 0));
    assert_eq!(r.asked(), []);
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send ab"]);
    // One at the end has its proof, also if a modifier comes after it.
    let mut r = Rig::new();
    r.input(vec![down(RETURN, 0), paste(), down(0xe1, 0)]);
    assert_eq!(
        (r.log.take(), r.asked()),
        (vec!["send ".into()], vec![PASTE])
    );
    r.say(Say::Yes);
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send sumi"]);
    // In a menu it is no paste.
    let mut r = Rig::new();
    r.key(MENU, 0);
    r.input(vec![paste(), down(ESCAPE, 0)]);
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send "]);
}
#[test]
fn what_is_only_typed_goes_on_behind_a_lost_paste() {
    // Everything has its place, as without the paste.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.letters("abc");
    r.key(BACKSPACE, 0);
    r.key(LEFT, 0);
    r.letters("x");
    r.key(HOME, 0);
    r.key(DELETE, 0);
    r.key(END, mods::SHIFT);
    r.desktop(COPY);
    r.key(END, 0);
    r.key(TAB, 0);
    r.key(TAB, 0);
    r.letters("d e");
    let first = r.at(1);
    r.click(first);
    r.key(END, 0);
    r.letters("y");
    r.say(Say::No);
    assert_eq!(r.asked(), [PASTE, COPY]);
    r.say(Say::Yes);
    assert_eq!(r.desk().board, "xb");
    let texts = r.texts.each_ref().map(State::get);
    assert_eq!(texts, ["xby", "d e"]);
    assert_eq!(r.log.borrow().len(), 0);
    // Another paste is typed too. If that one is lost, what is behind it stays there.
    for (say, text, sent) in [(Say::Yes, "asumib", 0), (Say::No, "ab", 0)] {
        let mut r = Rig::new();
        r.desktop(PASTE);
        r.letters("a");
        r.desktop(PASTE);
        r.letters("b");
        r.key(RETURN, 0);
        r.say(Say::No);
        r.now += LOOK_NS;
        r.say(say);
        assert_eq!((r.text(), r.log.borrow().len()), (text.into(), sent));
    }
    // Also right behind a key that does nothing.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.input(vec![held(RETURN, 0, 1), held(PASTE, mods::SUPER, 1)]);
    r.say(Say::No);
    r.say(Say::Yes);
    assert_eq!((r.text(), r.log.borrow().len()), ("sumi".into(), 0));
    // Where no text is typed the same keys can be an action.
    let keys = Rc::new(RefCell::new(vec![]));
    let log = keys.clone();
    let mut r = Rig::with(move |_| {
        let log = log.clone();
        let page = Drawing::new("Page", |_, _| {}).on_key(move |code, _, _| {
            log.borrow_mut().push(code);
            true
        });
        Some(page.key(5))
    });
    r.desktop(PASTE);
    r.key(TAB, 0);
    r.key(TAB, 0);
    for code in [DELETE, BACKSPACE, DOWN, 4] {
        r.key(code, 0)
    }
    r.say(Say::No);
    assert_eq!(r.scene.focused(), r.scene.id(5));
    assert_eq!(*keys.borrow(), []);
    r.now += LOOK_NS;
    r.key(DELETE, 0);
    assert_eq!(*keys.borrow(), [DELETE]);
}
/// Only a picture tells the person, and it can take its time.
#[test]
fn it_ends_when_the_person_has_seen_it() {
    let enter = |r: &mut Rig| {
        r.now += LOOK_NS;
        r.key(RETURN, 0);
        r.log.take().len()
    };
    let mut r = Rig::new();
    r.screen.slow = true;
    r.letters("a");
    r.turns();
    assert!(r.screen.sent);
    r.desktop(PASTE);
    r.say(Say::No);
    r.now += LIMIT_NS;
    assert_eq!(enter(&mut r), 0, "it was sent before the loss");
    r.shown(true);
    assert_eq!(enter(&mut r), 0);
    r.turns();
    assert!(r.screen.sent, "one more, also if it looks the same");
    assert_eq!(enter(&mut r), 0);
    r.shown(false);
    assert_eq!(enter(&mut r), 0, "nobody knows whether it was seen");
    r.turns();
    // It was pressed before the picture and comes after it.
    r.now += 1;
    let early = r.arriving(vec![held(RETURN, 0, 1)]);
    r.now += 1;
    let same = r.arriving(vec![held(RETURN, 0, 1)]);
    r.shown(true);
    for batch in [early, same] {
        r.clip.batch(batch, &r.scene);
        r.turns();
        assert_eq!(r.log.borrow().len(), 0)
    }
    assert_eq!(enter(&mut r), 1);
    // An app that is busy draws nothing.
    let mut r = Rig::new();
    r.late = true;
    r.desktop(PASTE);
    r.say(Say::No);
    assert_eq!(enter(&mut r), 0);
    r.late = false;
    r.turns();
    assert_eq!(enter(&mut r), 1);
}
/// Return on a form whose paste is refused after 5 ms. The picture without the text comes soon, but
/// nobody has looked at it yet.
#[test]
fn a_return_that_was_pressed_blind_sends_nothing() {
    let start = || {
        let mut r = Rig::new();
        r.screen.slow = true;
        let start = r.now;
        r.desktop(PASTE);
        r.now = start + 5 * MS;
        r.say(Say::No);
        r.now = start + 20 * MS;
        r.shown(true);
        (r, start + 20 * MS)
    };
    let (mut r, picture) = start();
    for ms in [80, 400, 499] {
        r.now = picture + ms * MS;
        r.key(RETURN, 0);
        r.click(r.at(3));
        r.click(r.at(1));
        r.letters("a");
        assert_eq!(r.log.borrow().len(), 0, "{ms}");
    }
    // Not counted from the last press, as nothing of what is typed is lost here.
    r.now = picture + LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send aaa"]);
    // One more paste works at once. The text of the first is still missing where it belongs.
    let (mut r, picture) = start();
    r.now = picture + 80 * MS;
    r.key(TAB, 0);
    r.key(TAB, 0);
    r.desktop(PASTE);
    r.say(Say::Yes);
    r.key(RETURN, 0);
    assert_eq!(r.texts.each_ref().map(State::get), ["", "sumi"]);
    assert_eq!(r.log.borrow().len(), 0);
    // With its text there is nothing to wait for.
    let mut r = Rig::new();
    r.screen.slow = true;
    r.desktop(PASTE);
    r.now += 5 * MS;
    r.say(Say::Yes);
    r.now += MS;
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send sumi"]);
}
/// A keyboard begins to repeat about 500 ms after the press, so just when the time to look is over.
#[test]
fn a_held_key_that_was_left_out_does_nothing_until_it_is_pressed_anew() {
    let start = || {
        let log = Rc::new(RefCell::new(String::new()));
        let page = log.clone();
        let mut r = Rig::with(move |_| {
            let (typed, pressed) = (page.clone(), page.clone());
            let page = Drawing::new("Page", |_, _| {})
                .on_text(move |text| typed.borrow_mut().push_str(text))
                .on_key(move |code, _, _| {
                    let name = match code {
                        RETURN => "<return>",
                        ESCAPE => "<escape>",
                        _ => return false,
                    };
                    pressed.borrow_mut().push_str(name);
                    true
                });
            Some(page.key(5))
        });
        r.key(TAB, 0);
        r.key(TAB, 0);
        r.desktop(PASTE);
        (r, log)
    };
    // Its press comes after the loss, or waited for the text.
    for (waited, key) in [(false, RETURN), (true, RETURN), (false, ESCAPE)] {
        for first in [499, 500, 600, 1000] {
            let (mut r, log) = start();
            assert_eq!(r.scene.focused(), r.scene.id(5));
            if waited {
                r.input(vec![held(key, 0, 1)]);
            }
            r.say(Say::No);
            if !waited {
                r.now += 100 * MS;
                r.input(vec![held(key, 0, 1)]);
            }
            r.now += first * MS;
            for _ in 0..50 {
                r.input(vec![held(key, 0, 2)]);
                r.now += 33 * MS;
            }
            assert_eq!(*log.borrow(), "", "{first} ms, {waited}");
            r.input(vec![held(key, 0, 0)]);
            r.input(vec![held(key, 0, 1), held(key, 0, 2)]);
            let twice = if key == RETURN {
                "<return>"
            } else {
                "<escape>"
            }
            .repeat(2);
            assert_eq!(*log.borrow(), twice, "{first} ms, {waited}");
        }
    }
    // A key that types goes on, and another key does not change what is left out.
    let (mut r, log) = start();
    r.say(Say::No);
    r.input(vec![held(4, 0, 1)]);
    r.input(vec![held(RETURN, 0, 1)]);
    r.now += LOOK_NS;
    r.input(vec![held(4, 0, 2), held(RETURN, 0, 2), held(5, 0, 1)]);
    r.input(vec![held(RETURN, 0, 2)]);
    assert_eq!(*log.borrow(), "aab");
    // The new focus has no part in what was pressed before it.
    r.focus(true);
    r.input(vec![held(RETURN, 0, 2)]);
    assert_eq!(*log.borrow(), "aab<return>");
}
/// Nobody presses anything, and the loss has its picture all the same. What is pressed long after it was
/// not pressed blind.
#[test]
fn a_loss_counts_from_its_own_time() {
    // The proof does not come.
    let mut r = Rig::new();
    let mut paste = r.arriving(vec![held(4, 0, 0), held(PASTE, mods::SUPER, 1)]);
    paste.events[0].time_ns = 0;
    r.clip.batch(paste, &r.scene);
    r.turns();
    let (ends, pictures) = (r.now + LIMIT_NS, r.screen.pictures);
    assert_eq!(r.clip.deadline(), ends);
    r.now = ends - 1;
    r.turns();
    assert_eq!(r.screen.pictures, pictures);
    r.now = ends;
    r.turns();
    assert_eq!(r.screen.pictures, pictures + 1);
    assert_eq!(r.clip.deadline(), u64::MAX, "no turn that does nothing");
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send "]);
    // The desktop does not answer, and nothing else happens.
    let mut r = Rig::new();
    r.desktop(PASTE);
    let pictures = r.screen.pictures;
    r.now = r.clip.deadline();
    r.turns();
    assert_eq!(r.screen.pictures, pictures + 1);
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send "]);
    // The second paste waited for the answer to the first, and that comes long after both were lost.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.now += 100 * MS;
    r.desktop(PASTE);
    r.now += LIMIT_NS - 100 * MS;
    r.turns();
    r.now += 100 * MS;
    r.turns();
    r.now += 5_000 * MS;
    r.say(Say::No);
    r.key(RETURN, 0);
    assert_eq!(
        (r.log.take(), r.asked()),
        (vec!["send ".into()], vec![PASTE])
    );
    // Just at the end of the wait it was not lost before.
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.desktop(PASTE);
    r.now += LIMIT_NS;
    r.say(Say::No);
    r.key(RETURN, 0);
    assert_eq!(r.log.borrow().len(), 0);
}
/// The app is ready to end, so it takes no paste. If the log-out is called off, the text is missing.
#[test]
fn a_paste_that_an_app_did_not_take_is_lost() {
    let ready = |r: &mut Rig| {
        r.session(1, Step::Prepare(Reason::Logout));
        r.answer(Vote::Allow);
        assert!(r.app.prepared());
    };
    let mut r = Rig::new();
    ready(&mut r);
    r.desktop(PASTE);
    r.input(vec![held(RETURN, 0, 1)]);
    r.session(1, Step::Abort);
    r.key(S, mods::CTRL);
    r.key(RETURN, 0);
    r.input(vec![held(RETURN, 0, 2)]);
    assert_eq!((r.asked(), r.log.take()), (vec![], vec![]));
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send "]);
    // A key that was pressed then and is still held.
    let keys = Rc::new(Cell::new(0));
    let count = keys.clone();
    let mut r = Rig::with(move |_| {
        let count = count.clone();
        let page = Drawing::new("Page", |_, _| {}).on_key(move |code, _, _| {
            let counts = code == RETURN;
            count.set(count.get() + u32::from(counts));
            counts
        });
        Some(page.key(5))
    });
    r.key(TAB, 0);
    r.key(TAB, 0);
    ready(&mut r);
    r.input(vec![held(RETURN, 0, 1)]);
    r.session(1, Step::Abort);
    r.now += LOOK_NS;
    r.input(vec![held(RETURN, 0, 2)]);
    assert_eq!(keys.get(), 0);
    r.input(vec![held(RETURN, 0, 1), held(RETURN, 0, 2)]);
    assert_eq!(keys.get(), 2);
    // In a menu it is no paste, and other keys lose nothing.
    let mut r = Rig::new();
    r.key(MENU, 0);
    ready(&mut r);
    r.desktop(PASTE);
    r.letters("v");
    r.session(1, Step::Abort);
    r.key(ESCAPE, 0);
    r.key(RETURN, 0);
    assert_eq!(r.log.take(), ["send "]);
}
/// The loss is not first seen at the next press, or that one would be left out.
#[test]
fn a_press_long_after_the_wait_counts() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.now += LIMIT_NS;
    r.turns();
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send "]);
}
/// The button was let go where the window did not hear of it. The next press has no part in that click.
#[test]
fn a_press_that_does_nothing_ends_an_older_one() {
    let mut r = Rig::new();
    let send = r.at(3);
    // The button has the focus then, so nobody takes a text and the paste is lost at once.
    r.input(vec![event(BUTTON, 1, 1, send)]);
    r.desktop(PASTE);
    r.click(send);
    assert_eq!(r.log.borrow().len(), 0);
    // The one that was let go in time is a click.
    let mut r = Rig::new();
    r.input(vec![event(BUTTON, 1, 1, send)]);
    r.desktop(PASTE);
    r.input(vec![event(BUTTON, 1, 0, send)]);
    assert_eq!(*r.log.borrow(), ["send "]);
}
#[test]
fn a_late_text_is_there_when_the_next_return_sends_it() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.now += LIMIT_NS;
    r.turns();
    r.now += LOOK_NS;
    r.say(Say::Yes);
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send sumi"]);
}
/// A press that does nothing starts nothing either.
#[test]
fn nothing_is_dragged_behind_a_lost_paste() {
    for later in [false, true] {
        let mut r = Rig::with(|_| {
            let page = Drawing::new("Page", |_, _| {}).on_text_drag(
                |_, _| DragText::new(1, "page".into(), DragOperation::Move, false),
                |_| {},
            );
            Some(page.key(5))
        });
        let page = r.at(5);
        r.desktop(PASTE);
        if later {
            r.say(Say::No);
            r.now += LOOK_NS;
        }
        r.input(vec![event(BUTTON, 1, 1, page)]);
        if !later {
            r.say(Say::No)
        }
        let told: &[&str] = if later { &["drag"] } else { &[] };
        assert_eq!(r.told(), told);
    }
}
impl Rig {
    fn asked_or_none(&mut self) -> Vec<u16> {
        match self.clip.desktop {
            Some(_) => self.asked(),
            None => Vec::new(),
        }
    }
}

/// The same for a window that is not the main one.
#[test]
fn another_window_does_not_take_a_paste_while_the_app_is_ready_to_end() {
    let sent = Rc::new(Cell::new(0));
    let count = sent.clone();
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        let sends = move |code, _, _: bool| {
            let sends = code == RETURN;
            count.set(count.get() + u32::from(sends));
            sends
        };
        TextEditor::new(State::new(String::new()).binding())
            .key(1)
            .autofocus(true)
            .on_key(sends)
    });
    let mut now = 1;
    let key = |scene: &mut Scene, now: u64, key: LocalInput, prepared: bool| {
        let events = vec![LocalInput {
            time_ns: now,
            ..key
        }];
        scene.take_input(events, vec![], prepared).unwrap();
        scene.update(300, 200, 1).unwrap();
    };
    scene.update(300, 200, 1).unwrap();
    key(&mut scene, now, held(RETURN, 0, 1), false);
    assert_eq!(sent.take(), 1);
    // A key that is pressed then and is still held when the end is called off.
    key(&mut scene, now, held(RETURN, 0, 1), true);
    key(&mut scene, now, held(RETURN, 0, 2), false);
    assert_eq!(sent.take(), 0);
    key(&mut scene, now, held(PASTE, mods::SUPER, 1), true);
    now += LIMIT_NS;
    key(&mut scene, now, held(RETURN, 0, 1), false);
    assert_eq!(sent.take(), 0, "nobody has seen that the text is missing");
    scene.picture_sent();
    scene.picture_ended(true, now);
    key(&mut scene, now + LOOK_NS - 1, held(RETURN, 0, 1), false);
    assert_eq!(sent.take(), 0);
    key(&mut scene, now + LOOK_NS, held(RETURN, 0, 1), false);
    assert_eq!(sent.take(), 1);
}
/// The loops of the windows are only built for Sumi, so this reads them.
#[test]
fn the_loops_tell_of_pictures_and_of_what_they_do_not_take() {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (main, other) = (
        one_line(include_str!("../../../runtime.rs")),
        one_line(include_str!("../../auxiliary.rs")),
    );
    let lines = [
        // Without these Return and clicks would stay dead behind a lost paste.
        (
            &other,
            "Wire::FrameDone(_) => scene.picture_ended(true, now),",
        ),
        (
            &other,
            "Wire::Discarded(_) => scene.picture_ended(false, now),",
        ),
        (
            &other,
            "picture(&mut self.scene, &event, clock_get()); match event {",
        ),
        (
            &main,
            "auxiliary::picture(&mut scene, wire, sumi_rt::clock_get()) } match event {",
        ),
        // What comes while the app is ready to end is told as not taken.
        (
            &other,
            "event @ (Wire::Input(_) | Wire::Ordered(_)) => { input(&mut self.scene, event, prepared)?;",
        ),
        (
            &main,
            "Ok(event @ (Wire::Input(_) | Wire::Ordered(_))) => { \
             auxiliary::input(&mut scene, event, app.prepared())?",
        ),
        // Nothing opens a window with a press from before another focus, or from before it was hidden.
        (
            &main,
            "Wire::Focus(f) => { self.views.forget(); self.leave(scene, app)?;",
        ),
        (
            &main,
            "if a.main_visibility != sumi_proto::window::VISIBLE => { self.views.forget(); \
             self.leave(scene, app)?",
        ),
    ];
    for (text, line) in lines {
        assert_eq!(text.matches(line).count(), 1, "{line}")
    }
}
