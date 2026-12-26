//! When a button saves a file, with the same window and the same turns.
use super::*;
use crate::{App, Export, ExportRequest};

/// What each offered file came to, in the order in which the app heard of it.
#[derive(Clone, Default)]
pub(super) struct Told(Rc<RefCell<Vec<(String, bool)>>>);
impl Told {
    pub fn export(&self, name: &str) -> Export {
        let (told, name) = (self.clone(), name.to_string());
        Export {
            name: name.clone(),
            bytes: name.clone().into_bytes(),
            completed: Box::new(move |saved| told.0.borrow_mut().push((name, saved))),
        }
    }
    fn all(&self) -> Vec<(String, bool)> {
        self.0.borrow().clone()
    }
}
fn no(name: &str) -> (String, bool) {
    (name.into(), false)
}
fn yes(name: &str) -> (String, bool) {
    (name.into(), true)
}

/// "Save" offers `1`, then `2` and so on.
fn saves() -> (Opens, Told) {
    let (mut o, told) = in_the_first_field();
    o.keys(&[TAB; 5]);
    (o, told)
}
/// The same, with the focus where a paste can go.
fn in_the_first_field() -> (Opens, Told) {
    let o = Opens::new();
    let (told, count, saves) = (Told::default(), Cell::new(0), o.saves());
    let offers = told.clone();
    *o.save.borrow_mut() = Some(Box::new(move || {
        count.set(count.get() + 1);
        saves.ask(offers.export(&count.get().to_string()))
    }));
    (o, told)
}

#[test]
fn a_press_saves_once() {
    let (mut o, told) = saves();
    let at = o.rig.at(SAVES);
    o.key(RETURN);
    assert_eq!(
        (o.sent.len(), told.all()),
        (1, vec![]),
        "it waits for the desktop"
    );
    assert_eq!(o.sent[0].0, "1");
    assert_eq!(o.sent.last().map(|s| &s.1), o.proofs.last());
    o.desktop_answers();
    assert_eq!(told.all(), [yes("1")]);
    // The pointer moves.
    o.offers(&told, "x", event(MOTION, 0, 0, (5, 5)));
    assert_eq!(o.sent.len(), 1);
    assert_eq!(told.all(), [yes("1"), no("x")]);
    // A click saves at the release, when its proof is there already.
    o.input(vec![event(BUTTON, 1, 1, at)]);
    assert_eq!(o.sent.len(), 1);
    o.input(vec![event(BUTTON, 1, 0, at)]);
    assert_eq!(o.sent.len(), 2);
    o.desktop_answers();
    assert_eq!(told.all()[2..], [yes("2")]);
}
/// Also one that offers two files at once.
#[test]
fn a_press_that_offers_two_files_saves_the_first() {
    let (mut o, told) = saves();
    let (both, saves) = (told.clone(), o.saves());
    *o.save.borrow_mut() = Some(Box::new(move || {
        saves.ask(both.export("a"));
        saves.ask(both.export("b"));
        assert_eq!(both.all(), [], "not before it returns");
    }));
    o.key(RETURN);
    o.desktop_answers();
    assert_eq!(told.all(), [no("b"), yes("a")]);
    assert_eq!(o.sent.len(), 1);
}
#[test]
fn a_job_that_ends_saves_nothing() {
    let (mut o, told) = saves();
    let saves = o.saves();
    // Without a press, with a proof that nothing has used, and between a press and its proof.
    saves.ask(told.export("a"));
    assert!(
        told.all().is_empty() && o.offers.waits(),
        "the loop wakes for it"
    );
    o.turns();
    assert_eq!(told.all(), [no("a")]);
    assert!(!o.offers.waits());
    o.press(DOWN);
    saves.ask(told.export("b"));
    o.turns();
    assert_eq!(told.all().last(), Some(&no("b")));
    o.slow = true;
    o.press(DOWN);
    saves.ask(told.export("c"));
    o.turns();
    assert_eq!(told.all().last(), Some(&no("c")));
    o.prove();
    o.turns();
    // The window that is made after a lost paste.
    let (lost, offers) = (o.saves(), told.clone());
    o.lost(|| lost.ask(offers.export("d")));
    assert_eq!(told.all().last(), Some(&no("d")));
    o.slow = false;
    o.key(TAB);
    assert_eq!((o.sent.len(), told.all().len()), (0, 4));
}
#[test]
fn a_press_behind_a_lost_paste_saves_nothing() {
    for code in [RETURN, SPACE] {
        let (mut o, told) = in_the_first_field();
        o.input(vec![held(PASTE, mods::SUPER, 1)]);
        o.refuse();
        o.keys(&[TAB; 5]);
        o.key(code);
        assert!(
            o.sent.is_empty() && told.all().is_empty(),
            "the button did nothing"
        );
        // Its proof is for nothing else either.
        o.offers(&told, "x", event(MOTION, 0, 0, (5, 5)));
        o.rig.now += LOOK_NS;
        o.offers(&told, "y", event(MOTION, 0, 0, (5, 5)));
        assert!(o.sent.is_empty());
        assert_eq!(told.all(), [no("x"), no("y")]);
        o.key(RETURN);
        assert_eq!(o.sent.len(), 1);
    }
}
/// It asked before the proof came, and that is the proof of a press that did nothing.
#[test]
fn the_proof_of_a_blind_press_saves_nothing() {
    let (mut o, told) = in_the_first_field();
    let at = o.rig.at(SAVES);
    o.input(vec![event(BUTTON, 1, 1, at)]);
    o.input(vec![held(PASTE, mods::SUPER, 1)]);
    let release = event(BUTTON, 1, 0, at);
    o.input(vec![held(RETURN, 0, 1), release]);
    assert!(o.sent.is_empty());
    assert_eq!(told.all(), [no("1")]);
}
/// The desktop has a proof of it, but none that is for a file.
#[test]
fn space_proves_nothing_and_is_told() {
    let (mut o, told) = saves();
    o.key(SPACE);
    o.desktop_answers();
    assert_eq!(told.all(), [no("1")]);
    // It is over then, and the next one can save.
    o.key(RETURN);
    o.desktop_answers();
    assert_eq!(told.all(), [no("1"), yes("2")]);
}
#[test]
fn a_key_that_is_held_saves_nothing() {
    let (mut o, told) = saves();
    o.press(RETURN);
    for i in 0..3 {
        // Something in the window does its work at each repeat.
        o.offers(&told, &format!("x{i}"), held(RETURN, 0, 2));
        assert_eq!(told.all().len(), i + 1);
    }
    assert_eq!(o.sent.len(), 1, "that of the press");
    // The proof of the press comes after the repeat.
    let (mut o, told) = saves();
    o.slow = true;
    o.press(DOWN);
    o.offers(&told, "x", held(DOWN, 0, 2));
    o.prove();
    assert!(o.sent.is_empty());
    assert_eq!(told.all(), [no("x")]);
}
#[test]
fn one_press_opens_a_window_or_saves() {
    // Both at once, in either order.
    for first in [true, false] {
        let (mut o, told) = saves();
        let (saves, request, offers) = (o.saves(), o.request.clone(), told.clone());
        *o.save.borrow_mut() = Some(Box::new(move || {
            if first {
                request.open()
            }
            saves.ask(offers.export("a"));
            request.open()
        }));
        o.key(RETURN);
        assert_eq!((o.opened.len(), o.sent.len()), (1, 0));
        assert_eq!(told.all(), [no("a")]);
    }
    // One after the other, before the proof is there and after it was used.
    let (mut o, told) = saves();
    o.slow = true;
    o.press(RETURN);
    o.asks(Left::Nothing);
    o.offers(&told, "x", event(MOTION, 0, 0, (5, 5)));
    o.prove();
    o.asks(Left::Nothing);
    assert_eq!((o.opened.len(), o.sent.len()), (0, 1));
    assert_eq!(told.all(), [no("x")]);
    let (mut o, told) = saves();
    let at = o.rig.at(VIEW);
    o.click(at);
    o.offers(&told, "x", event(MOTION, 0, 0, (5, 5)));
    assert_eq!((o.opened.len(), o.sent.len()), (1, 0));
    assert_eq!(told.all(), [no("x")]);
}
/// The proof does not come, and the app hears that when it could not count any more.
#[test]
fn a_press_without_a_proof_saves_nothing_and_is_told() {
    let (mut o, told) = saves();
    o.slow = true;
    o.press(RETURN);
    let ends = o.rig.now + LIMIT_NS;
    assert_eq!(o.views.deadline(), ends);
    o.rig.now = ends - 1;
    o.turns();
    assert_eq!(told.all(), []);
    o.rig.now = ends;
    o.turns();
    assert_eq!(told.all(), [no("1")]);
    assert_eq!(o.views.deadline(), u64::MAX);
    o.prove();
    assert!(o.sent.is_empty());
    // One that comes in the last moment counts.
    let (mut o, _) = saves();
    o.slow = true;
    o.press(RETURN);
    o.rig.now += LIMIT_NS - 1;
    o.prove();
    assert_eq!(o.sent.len(), 1);
}
/// The next press, another focus, the wish to close, a drag and the end of the session.
#[test]
fn what_ends_a_press_ends_its_file() {
    type End = fn(&mut Opens);
    let ends: [End; 5] = [
        |o| o.press(TAB),
        |o| o.views.forget(),
        |o| {
            o.rig.clip.push(Turn::Close);
            o.turns()
        },
        |o| o.asks(Left::Dragged),
        |o| o.prepared = true,
    ];
    for (i, end) in ends.into_iter().enumerate() {
        let (mut o, told) = saves();
        o.slow = true;
        o.press(RETURN);
        assert_eq!(told.all(), []);
        let proof = o.proofs.last().unwrap().clone();
        end(&mut o);
        o.rig.clip.push(Turn::Proof(proof));
        o.turns();
        assert!(o.sent.is_empty(), "{i}");
        assert_eq!(told.all(), [no("1")], "{i}");
    }
}
/// Something offers a second file in the very turn of the proof, or a file when the session is about to end.
#[test]
fn only_what_the_press_did_is_for_its_proof() {
    let (mut o, told) = saves();
    o.slow = true;
    o.press(RETURN);
    let (saves, proof) = (o.saves(), o.proofs.last().unwrap().clone());
    let offer = |name: &str| {
        saves.ask(told.export(name));
        Ok(Left::Nothing)
    };
    o.views
        .turn(Turn::Proof(proof), false, |_| offer("x"))
        .unwrap();
    o.turns();
    assert_eq!(told.all(), [no("x")]);
    assert_eq!(o.sent[0].0, "1");

    let batch = o.rig.arriving(vec![held(RETURN, 0, 1)]);
    o.rig.clip.batch(batch, &o.rig.scene);
    let turn = o.rig.clip.next(&mut o.rig.scene, o.rig.now).unwrap();
    o.views.turn(turn, true, |_| offer("y")).unwrap();
    o.turns();
    assert_eq!(told.all(), [no("x"), no("y")]);
}
/// The input that waited goes on at once when another document comes. That is no turn of its own.
#[test]
fn a_press_that_had_to_go_on_at_once_saves_nothing() {
    let (mut o, told) = in_the_first_field();
    // This copy waits for an answer, and a press behind it does its work all the same.
    o.press(4);
    o.input(vec![held(HOME, mods::SHIFT, 1)]);
    o.input(vec![held(COPY, mods::SUPER, 1)]);
    o.keys(&[TAB; 5]);
    o.slow = true;
    o.press(RETURN);
    assert_eq!(told.all(), []);
    o.rig.leave();
    o.turns();
    assert_eq!(told.all(), [no("1")]);
    o.prove();
    assert!(o.sent.is_empty());
}
/// The desktop owes an answer for the first one.
#[test]
fn one_file_is_saved_at_a_time() {
    let (mut o, told) = saves();
    o.key(RETURN);
    o.key(RETURN);
    assert_eq!(o.sent.len(), 1);
    assert_eq!(told.all(), [no("2")], "at once");
    o.desktop_answers();
    o.key(RETURN);
    o.desktop_answers();
    assert_eq!(told.all(), [no("2"), yes("1"), yes("3")]);
}
/// A command with Super+S can offer a file. If the app has one for Super+S already, that is the one.
#[test]
fn super_s_saves_one_file_too() {
    let press = |o: &mut Opens, told: &Told| {
        o.offers_with(told, "x", held(clipboard::SAVE, mods::SUPER, 1));
    };
    let (mut o, told) = saves();
    press(&mut o, &told);
    o.desktop_answers();
    assert_eq!(told.all(), [yes("x")]);

    let (mut o, told) = saves();
    let offers = told.clone();
    o.export = Some(Box::new(move || Some(offers.export("s"))));
    press(&mut o, &told);
    assert_eq!(told.all(), [no("x")]);
    o.desktop_answers();
    assert_eq!(told.all(), [no("x"), yes("s")]);
    // The proof of Super+S is used up, also if nothing else was offered with it.
    o.input(vec![held(clipboard::SAVE, mods::SUPER, 1)]);
    o.desktop_answers();
    o.offers(&told, "y", event(MOTION, 0, 0, (5, 5)));
    assert_eq!(told.all()[2..], [yes("s"), no("y")]);
    assert_eq!(o.sent.len(), 2);
}
/// The app ends while the desktop asks, or before the proof is there.
#[test]
fn the_end_of_the_app_is_a_no() {
    for slow in [false, true] {
        let (mut o, told) = saves();
        o.slow = slow;
        o.press(RETURN);
        assert_eq!(told.all(), []);
        drop(o);
        assert_eq!(told.all(), [no("1")], "{slow}");
    }
}
/// The handler has borrowed what `completed` borrows too, whatever the reason for the no.
#[test]
fn an_offer_in_a_borrow_does_no_harm() {
    let model = Rc::new(RefCell::new(Vec::new()));
    let offer = |saves: &ExportRequest, name: &'static str| {
        let (saves, model) = (saves.clone(), model.clone());
        move || {
            let borrowed = model.borrow_mut();
            let told = model.clone();
            saves.ask(Export {
                name: name.into(),
                bytes: name.into(),
                completed: Box::new(move |saved| told.borrow_mut().push((name, saved))),
            });
            drop(borrowed)
        }
    };
    let (mut o, told) = in_the_first_field();
    let saves = o.saves();
    offer(&saves, "job")();
    o.lost(offer(&saves, "lost paste"));
    let repeat = offer(&saves, "held key");
    o.in_a_turn(held(DOWN, 0, 2), repeat);
    // A document arrives while the press waits behind a copy.
    *o.save.borrow_mut() = Some(Box::new(offer(&saves, "document")));
    o.press(4);
    o.input(vec![held(HOME, mods::SHIFT, 1)]);
    o.input(vec![held(COPY, mods::SUPER, 1)]);
    o.keys(&[TAB; 5]);
    o.press(RETURN);
    o.rig.leave();
    o.turns();
    // The first of two is under way with the desktop, and the third comes meanwhile.
    let (first, second) = (offer(&saves, "first"), offer(&saves, "second"));
    *o.save.borrow_mut() = Some(Box::new(move || {
        first();
        second()
    }));
    o.key(RETURN);
    *o.save.borrow_mut() = Some(Box::new(offer(&saves, "third")));
    o.key(RETURN);
    let refused = [
        "job",
        "lost paste",
        "held key",
        "document",
        "second",
        "third",
    ];
    assert_eq!(*model.borrow(), refused.map(|name| (name, false)));
    o.desktop_answers();
    assert_eq!(model.borrow().last(), Some(&("first", true)));
    assert_eq!(model.borrow().len(), 7, "each once");
    assert!(told.all().is_empty());
}
/// The app hears it also if the loop has no other turn. What `completed` holds can hold the request again, so
/// nobody would drop it.
#[test]
fn an_offer_that_was_refused_last_is_told_at_the_end() {
    let told = Told::default();
    let saves = ExportRequest::default();
    let app = App::new("Orders").exports(saves.clone());
    let export = |name| {
        let (all, circle) = (told.clone(), saves.clone());
        Export {
            name: String::new(),
            bytes: Vec::new(),
            completed: Box::new(move |saved| {
                let _ = &circle;
                all.0.borrow_mut().push((name, saved))
            }),
        }
    };
    saves.ask(export("a".to_string()));
    assert_eq!(told.all(), []);
    // The same request again is no end.
    let app = app.exports(saves.clone());
    assert_eq!(told.all(), []);
    saves.ask(export("b".into()));
    drop(app);
    assert_eq!(told.all(), [no("a"), no("b")]);
    // Nobody else could tell it now.
    saves.ask(export("c".into()));
    assert_eq!(told.all()[2..], [no("c")]);
    // Another request takes its place in the app.
    let app = App::new("Orders").exports(saves.clone());
    saves.ask(export("d".into()));
    let _app = app.exports(ExportRequest::default());
    assert_eq!(told.all()[3..], [no("d")]);
}
/// The proof is that of the last press, so the time is too.
#[test]
fn the_time_of_a_batch_is_that_of_its_last_press() {
    let (mut o, _) = saves();
    let mut batch = o
        .rig
        .arriving([RETURN, DOWN].map(|code| held(code, 0, 1)).into());
    let last = o.rig.now;
    batch.events[0].time_ns = last - 5 * MS;
    o.rig.clip.batch(batch, &o.rig.scene);
    o.turns();
    assert_eq!(o.views.deadline(), last + LIMIT_NS);
}
/// What the app does when it hears of it can offer the file again. That is no press either, and it is told in
/// a turn of its own.
#[test]
fn a_no_that_offers_it_again_waits_for_the_next_turn() {
    let (o, told) = saves();
    let (saves, second) = (o.saves(), told.export("again"));
    let again = saves.clone();
    saves.ask(Export {
        name: "first".into(),
        bytes: Vec::new(),
        completed: Box::new(move |_| again.ask(second)),
    });
    o.offers.tell();
    assert!(told.all().is_empty() && o.offers.waits());
    o.offers.tell();
    assert_eq!(told.all(), [no("again")]);
}
