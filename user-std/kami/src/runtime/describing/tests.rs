//! `appd` asks here as it will: part 0, then the others one after the other.
use super::*;
use sumi_exchange::semantics::{Assembler, PART, Snapshot, TOTAL};
use sumi_proto::window::NORMAL;

const S: u64 = 1_000_000_000;
const SHOWN: Shown = Shown {
    size: Some((400, 300, 1)),
    visible: true,
};
fn surface(window: u64) -> Surface {
    Surface {
        session: 1,
        generation: window + 100,
        window,
    }
}
fn target(scene: &mut Scene, window: u64) -> Target<'_> {
    Target::new(scene, 1, (window + 100, window), SHOWN)
}
fn asked(serial: u64, window: u64, part: u16) -> Asked {
    Asked {
        serial,
        window,
        part,
    }
}
fn part(answer: Message) -> Vec<u8> {
    match answer {
        Message::Described(_, part) => part,
        other => panic!("{other:?}"),
    }
}
/// All parts of window 4, as the reader puts them together. `between` runs after each part.
fn read(
    app: &mut Describing,
    scene: &mut Scene,
    serial: u64,
    mut between: impl FnMut(),
) -> (Snapshot, u16) {
    let mut set = Assembler::new(surface(4));
    for n in 0.. {
        let answer = app.answer(asked(serial, 4, n), [target(scene, 4)], false, S);
        // As it goes over the channel.
        let answer = Message::decode(&answer.encode().unwrap()).unwrap();
        assert!(matches!(answer, Message::Described(s, _) if s == serial));
        if let Some(snapshot) = set.push(&part(answer)).unwrap() {
            return (snapshot, n + 1);
        }
        between()
    }
    unreachable!()
}
fn labels(s: &Snapshot) -> Vec<&str> {
    let labels = s.nodes.iter().map(|n| n.label.as_str());
    labels.filter(|label| !label.is_empty()).collect()
}
fn says(text: &'static str) -> Scene {
    Scene::new(move |_| Text::new(text))
}
/// More than fits in one part. The first line is `first`.
fn long(first: &State<String>) -> Scene {
    let first = first.clone();
    Scene::new(move |_| {
        let line = |n| Button::new(format!("{n} {}", "x".repeat(200)), || {});
        let top = Text::new(first.get());
        Column::new(
            [top]
                .into_iter()
                .chain((0..600).map(line))
                .collect::<Vec<_>>(),
        )
    })
}

#[test]
fn a_request_gets_the_window_it_names() {
    let mut app = Describing::default();
    let (mut main, mut extra) = (says("Orders"), says("Customers"));
    for (window, text) in [(4, "Orders"), (9, "Customers"), (4, "Orders")] {
        let windows = [target(&mut main, 4), target(&mut extra, 9)];
        let answer = app.answer(asked(7, window, 0), windows, false, S);
        let mut set = Assembler::new(surface(window));
        let snapshot = set.push(&part(answer)).unwrap().unwrap();
        assert_eq!(snapshot.surface, surface(window));
        assert_eq!(labels(&snapshot), [text]);
    }
}
#[test]
fn an_unknown_window_is_gone() {
    let mut app = Describing::default();
    let mut main = says("Orders");
    for n in [0, 1] {
        let answer = app.answer(asked(7, 5, n), [target(&mut main, 4)], false, S);
        assert_eq!(answer, Message::ReadFailed(7, ReadError::Gone));
    }
}
#[test]
fn later_parts_are_of_the_same_description() {
    let mut app = Describing::default();
    let first = State::new("before".to_owned());
    let mut scene = long(&first);
    let change = first.clone();
    let (snapshot, parts) = read(&mut app, &mut scene, 7, || change.set("after".into()));
    assert!(parts > 2);
    assert_eq!(labels(&snapshot)[0], "before");
    // The next request sees the change, and nothing of the old one is left.
    let (snapshot, _) = read(&mut app, &mut scene, 8, || ());
    assert_eq!(labels(&snapshot)[0], "after");
    // A part belongs to its request and window, and there are no more than there are.
    for wrong in [asked(8, 4, 1), asked(9, 5, 1), asked(9, 4, u16::MAX)] {
        app.answer(asked(9, 4, 0), [target(&mut scene, 4)], false, S);
        let mut other = says("Customers");
        let windows = [target(&mut scene, 4), target(&mut other, 5)];
        let answer = app.answer(wrong, windows, false, S);
        assert_eq!(
            answer,
            Message::ReadFailed(wrong.serial, ReadError::NoAnswer)
        );
    }
}
#[test]
fn an_app_that_was_never_asked_describes_nothing() {
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        Drawing::new("Chart", |_, _| {}).shows(move || {
            count.set(count.get() + 1);
            vec![]
        })
    });
    scene.update(400, 300, 1).unwrap();
    let mut app = Describing::default();
    app.expire(S);
    assert_eq!((calls.get(), app.deadline()), (0, u64::MAX));
    // Nor does a question that is refused.
    app.answer(asked(1, 5, 0), [target(&mut scene, 4)], false, S);
    app.answer(asked(1, 4, 1), [target(&mut scene, 4)], false, S);
    assert_eq!(calls.get(), 0);
    app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S);
    assert_eq!(calls.get(), 1);
}
#[test]
fn a_closing_app_answers_gone() {
    let mut app = Describing::default();
    let first = State::new(String::new());
    let mut scene = long(&first);
    let gone = |serial| Message::ReadFailed(serial, ReadError::Gone);
    // It is ready to end, also in the middle of a description.
    part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S));
    for n in [1, 0] {
        let answer = app.answer(asked(1, 4, n), [target(&mut scene, 4)], true, S);
        assert_eq!(answer, gone(1));
    }
    assert_eq!(app.deadline(), u64::MAX);
    // The session goes on after all.
    part(app.answer(asked(2, 4, 0), [target(&mut scene, 4)], false, S));
    scene.close();
    for n in [1, 0] {
        let answer = app.answer(asked(2, 4, n), [target(&mut scene, 4)], false, S);
        assert_eq!(answer, gone(2));
    }
}
#[test]
fn a_request_before_the_first_layout_is_answered() {
    let mut app = Describing::default();
    let mut scene = says("Orders");
    let (snapshot, _) = read(&mut app, &mut scene, 1, || ());
    assert_eq!(labels(&snapshot), ["Orders"]);
    let bounds = snapshot.nodes[0].bounds.unwrap();
    assert_eq!((bounds.w, bounds.h), (400, 300));
    // What was made for it is still to be painted, once.
    assert!(scene.update(400, 300, 1).unwrap());
    assert!(!scene.update(400, 300, 1).unwrap());
    // Asking alone is no reason to paint. A new size is.
    read(&mut app, &mut scene, 2, || ());
    assert!(!scene.update(400, 300, 1).unwrap());
    let mut wide = target(&mut scene, 4);
    wide.shown.size = Some((500, 300, 1));
    let answer = part(app.answer(asked(3, 4, 0), [wide], false, S));
    let snapshot = Assembler::new(surface(4)).push(&answer).unwrap().unwrap();
    assert_eq!(snapshot.nodes[0].bounds.unwrap().w, 500);
}
#[test]
fn a_request_keeps_the_scale_of_the_screen() {
    let mut app = Describing::default();
    let mut scene = says("Orders");
    assert!(scene.update(400, 300, 2).unwrap());
    let mut fine = target(&mut scene, 4);
    fine.shown.size = Some((400, 300, 2));
    part(app.answer(asked(1, 4, 0), [fine], false, S));
    assert!(!scene.update(400, 300, 2).unwrap());
}
#[test]
fn the_parts_are_forgotten_after_two_seconds() {
    let mut app = Describing::default();
    let first = State::new(String::new());
    let mut scene = long(&first);
    part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S));
    assert_eq!(app.deadline(), 3 * S);
    // Fetching one does not make it longer.
    part(app.answer(asked(1, 4, 1), [target(&mut scene, 4)], false, 3 * S - 1));
    app.expire(3 * S - 1);
    assert_eq!(app.deadline(), 3 * S);
    app.expire(3 * S);
    assert_eq!(app.deadline(), u64::MAX);
    let late = Message::ReadFailed(1, ReadError::NoAnswer);
    let answer = app.answer(asked(1, 4, 2), [target(&mut scene, 4)], false, 3 * S);
    assert_eq!(answer, late);
    // The same if the request comes before the loop has let them go.
    part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, 4 * S));
    let answer = app.answer(asked(1, 4, 1), [target(&mut scene, 4)], false, 6 * S);
    assert_eq!(answer, late);
    // The app goes on, and answers the next one.
    read(&mut app, &mut scene, 2, || ());
}
#[test]
fn an_app_without_a_deadline_still_waits_for_ever() {
    let mut app = Describing::default();
    assert_eq!(app.deadline(), u64::MAX);
    let first = State::new(String::new());
    let (mut short, mut long) = (says("Orders"), long(&first));
    // One part is all of it, so nothing is kept.
    part(app.answer(asked(1, 4, 0), [target(&mut short, 4)], false, S));
    assert_eq!(app.deadline(), u64::MAX);
    // Nor after the last one of several, or after a refusal.
    read(&mut app, &mut long, 2, || ());
    assert_eq!(app.deadline(), u64::MAX);
    part(app.answer(asked(3, 4, 0), [target(&mut long, 4)], false, S));
    assert_ne!(app.deadline(), u64::MAX);
    app.answer(asked(3, 5, 1), [target(&mut long, 4)], false, S);
    assert_eq!(app.deadline(), u64::MAX);
}
#[test]
fn nothing_is_told_of_a_window_that_nobody_can_see() {
    let mut app = Describing::default();
    let first = State::new(String::new());
    let mut scene = long(&first);
    let not_now = |serial| Message::ReadFailed(serial, ReadError::NotNow);
    let hidden = Shown {
        visible: false,
        ..SHOWN
    };
    let new = Shown {
        size: None,
        ..SHOWN
    };
    for shown in [hidden, new, Shown::default()] {
        // Also not the rest, if it was hidden after the first part.
        part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S));
        for n in [1, 0] {
            let mut target = target(&mut scene, 4);
            target.shown = shown;
            let answer = app.answer(asked(1, 4, n), [target], false, S);
            assert_eq!(answer, not_now(1));
        }
        assert_eq!(app.deadline(), u64::MAX);
    }
    // Another window of the app says nothing about this one.
    let mut other = says("Customers");
    let mut back = target(&mut other, 9);
    back.shown = hidden;
    let windows = [back, target(&mut scene, 4)];
    part(app.answer(asked(2, 4, 0), windows, false, S));
}
#[test]
fn a_window_that_was_hidden_is_not_told_any_further() {
    let mut app = Describing::default();
    let first = State::new(String::new());
    let mut scene = long(&first);
    part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S));
    // Another window of the app.
    app.hidden(9);
    part(app.answer(asked(1, 4, 1), [target(&mut scene, 4)], false, S));
    // The screen was locked for a moment, and nobody asked meanwhile.
    app.hidden(4);
    assert_eq!(app.deadline(), u64::MAX);
    let answer = app.answer(asked(1, 4, 2), [target(&mut scene, 4)], false, S);
    assert_eq!(answer, Message::ReadFailed(1, ReadError::NoAnswer));
    read(&mut app, &mut scene, 2, || ());
}
#[test]
fn a_window_with_unread_events_does_not_count_as_visible() {
    // One of them can say that it is hidden now, or closed.
    let config = Configure {
        serial: 1,
        width: 400,
        height: 300,
        scale: 2,
        state: NORMAL,
    };
    for (visible, unread) in [(true, false), (true, true), (false, false), (false, true)] {
        let shown = Shown::new(Some(&config), visible, unread);
        assert_eq!(shown.size, Some((400, 300, 2)));
        assert_eq!(shown.visible, visible && !unread);
    }
    assert_eq!(Shown::new(None, true, false).size, None);
}
#[test]
fn a_window_that_is_too_large_is_cut_and_stays_within_the_limits() {
    let mut app = Describing::default();
    let mut scene = Scene::new(|_| {
        let line = |n| Button::new(format!("{n} {}", "x".repeat(250)), || {});
        Column::new((0..6_000).map(line).collect::<Vec<_>>())
    });
    let (snapshot, parts) = read(&mut app, &mut scene, 1, || ());
    assert!(snapshot.cut_short && parts <= 32);
    assert_eq!(app.deadline(), u64::MAX);
    part(app.answer(asked(2, 4, 0), [target(&mut scene, 4)], false, S));
    let kept = &app.0.as_ref().unwrap().parts;
    assert!(kept.iter().all(|part| part.len() <= PART));
    assert!(kept.iter().map(Vec::len).sum::<usize>() <= TOTAL);
}
#[test]
fn a_window_that_cannot_be_laid_out_is_not_described() {
    let mut app = Describing::default();
    let deep = State::new(true);
    let nested = deep.clone();
    let mut scene = Scene::new(move |_| {
        let levels = if nested.get() { 100 } else { 60 };
        (0..levels).fold(Text::new("Orders"), |inner, _| Column::new((inner,)))
    });
    let answer = app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S);
    assert_eq!(answer, Message::ReadFailed(1, ReadError::NotDescribed));
    assert_eq!(app.deadline(), u64::MAX);
    // As deep as a window can be.
    deep.set(false);
    let (snapshot, _) = read(&mut app, &mut scene, 2, || ());
    assert_eq!(labels(&snapshot), ["Orders"]);
}
/// Only the desktop asks, and one at a time. Still, an app must not grow from it.
#[test]
fn a_thousand_requests_leave_one_description() {
    let mut app = Describing::default();
    let first = State::new(String::new());
    let mut scene = long(&first);
    let size = |app: &Describing| {
        let kept = app.0.as_ref().unwrap();
        kept.parts.iter().map(Vec::capacity).sum::<usize>()
    };
    part(app.answer(asked(1, 4, 0), [target(&mut scene, 4)], false, S));
    let once = size(&app);
    for serial in 2..1_000 {
        part(app.answer(asked(serial, 4, 0), [target(&mut scene, 4)], false, S));
    }
    assert_eq!(size(&app), once);
    // The window did not change, so there was nothing to say but the same.
    let (snapshot, _) = read(&mut app, &mut scene, 1_000, || ());
    assert_eq!(snapshot.revision, 1);
}
