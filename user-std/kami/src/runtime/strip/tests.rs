use super::*;
use crate::runtime::pointer_input::{event, receive};
use crate::semantics::{Role, Snapshot, Surface};
use sumi_proto::window::{BUTTON, LocalInput};
use sumi_window::{
    hold::LOOK_NS,
    strip::{Seen, TELL_NS},
};

const NOTHING: Rect = Rect::new(0, 0, 0, 0);
const BOTH: [Nothing; 2] = [Nothing::Pasted, Nothing::Copied];

fn picture(scene: &mut Scene, (w, h, scale): (u32, u32, u8)) -> Vec<u32> {
    scene.update(w, h, scale).unwrap();
    let (w, h) = (w * u32::from(scale), h * u32::from(scale));
    let mut pixels = vec![0; (w * h) as usize];
    let format = sumi_gfx::Format::Opaque;
    let mut canvas = Canvas::new(&mut pixels, w, h, w as usize, scale, format).unwrap();
    scene.paint(&mut canvas, true).unwrap();
    pixels
}
/// A picture that is on the screen from this time on.
fn show(scene: &mut Scene, now: u64) {
    picture(scene, (320, 240, 1));
    scene.picture_sent();
    scene.picture_ended(true, now)
}
/// Where it is in the next picture.
fn place(scene: &Scene) -> Rect {
    scene.lay_strip().map_or(NOTHING, |laid| laid.place)
}
fn says(scene: &Scene, what: Nothing) -> bool {
    scene.strip.says() == Some(what)
}
fn lose(scene: &mut Scene, what: Nothing) {
    match what {
        Nothing::Pasted => scene.paste_lost(),
        Nothing::Copied => scene.copy_lost(u64::MAX),
    }
}
fn letters(size: u8) -> Rc<Environment> {
    let mut env = Environment::clone(&Appearance::new(1).snapshot());
    env.theme.ui_size = size;
    env.theme.spacing = env.theme.spacing.max(size / 3);
    Rc::new(env)
}
fn field() -> View {
    TextEditor::new(State::new(String::new()).binding())
}
#[test]
fn it_is_whole_or_loses_its_last_sentence_at_any_size() {
    for says in BOTH {
        for size in 8..=40 {
            for (w, h, scale) in [(320, 200, 1), (320, 200, 2), (321, 480, 1), (1600, 900, 2)] {
                let mut scene =
                    Scene::new(|_| Column::new((Text::new("Notes"), Text::new("12 words"))));
                scene.environment(letters(size));
                lose(&mut scene, says);
                picture(&mut scene, (w, h, scale));
                let what = format!("{says:?} {size} {w} {scale}");
                let laid = scene.lay_strip().unwrap();
                let lines = laid.lines.join(" ");
                assert!(
                    lines == text(says) || lines == first(says),
                    "{what}: {lines}"
                );
                // With all the room there is, nothing is left out.
                assert!(w < 1600 || lines == text(says), "{what}: {lines}");
                let high = laid.lines.len() as u32 * laid.line_height;
                assert!(high <= laid.place.h && laid.place.h < h, "{what}");
                for line in laid.lines {
                    let line = layout(line, Face::Ui, size, scale).unwrap();
                    let room = (w - MARK) * u32::from(scale);
                    assert!(line.width() < room, "{what}")
                }
                assert_eq!((laid.place.x, laid.place.w), (0, w), "{what}");
            }
        }
    }
    assert!(
        BOTH.iter()
            .all(|says| first(*says).starts_with("Nothing was "))
    );
    // A window that is too small for the letters still has a picture.
    let mut scene = Scene::new(|_| Text::new("Notes"));
    scene.environment(letters(40));
    lose(&mut scene, Nothing::Pasted);
    for (w, h) in [(1, 1), (30, 20), (2, 300)] {
        picture(&mut scene, (w, h, 1));
        assert!(place(&scene).h <= h)
    }
}
#[test]
fn it_covers_no_field_with_the_caret_if_there_is_another_place() {
    let writes = || Drawing::new("Page", |_, _| {}).on_text(|_| {});
    // What the window has, what has the focus, and where the strip is.
    type Build = fn() -> View;
    let fields: Build = || {
        let space = Drawing::new("", |_, _| {}).grow(1);
        let secret = Password::new(3, "Password");
        Column::new((
            field().key(1),
            space,
            Button::new("OK", || {}).key(2),
            secret,
        ))
    };
    for (key, top) in [(1, false), (2, false), (3, true)] {
        let mut scene = Scene::new(move |_| fields());
        picture(&mut scene, (320, 240, 1));
        scene.focus(scene.id(key).unwrap()).unwrap();
        let without = picture(&mut scene, (320, 240, 1));
        lose(&mut scene, Nothing::Pasted);
        let with = picture(&mut scene, (320, 240, 1));
        let r = place(&scene);
        assert_eq!((r.y == 0, r.y as u32 + r.h == 240), (top, !top), "{key}");
        // It changes nothing else.
        let changed = |at: usize| with[at] != without[at];
        for at in (0..with.len()).filter(|at| changed(*at)) {
            assert!((r.y..r.y + r.h as i32).contains(&(at as i32 / 320)))
        }
        assert!((0..with.len()).any(changed));
        // It makes room when the focus moves.
        let (next, top) = if top { (1, false) } else { (3, true) };
        scene.focus(scene.id(next).unwrap()).unwrap();
        picture(&mut scene, (320, 240, 1));
        assert_eq!(place(&scene).y == 0, top, "{key}")
    }
    // There is room for one line beside the page, and for two only over it.
    let env = letters(24);
    let mut scene = Scene::new(move |_| {
        let words = || Button::new("12 words", || {});
        Column::new((words(), writes().key(1).grow(1), words()))
    });
    scene.environment(env);
    picture(&mut scene, (320, 240, 1));
    scene.focus(scene.id(1).unwrap()).unwrap();
    lose(&mut scene, Nothing::Pasted);
    picture(&mut scene, (320, 240, 1));
    let area = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
    let r = place(&scene);
    let lines = scene.lay_strip().unwrap().lines;
    assert_eq!(lines, [first(Nothing::Pasted)], "{r:?} {area:?}");
    assert!(r.y >= area.y + area.h as i32 && r.y as u32 + r.h == 240);
    let mut scene = Scene::new(move |_| writes().key(1));
    picture(&mut scene, (320, 240, 1));
    scene.focus(scene.id(1).unwrap()).unwrap();
    lose(&mut scene, Nothing::Pasted);
    picture(&mut scene, (320, 240, 1));
    // There is no other place, so it stays away, and is not described either.
    show(&mut scene, 1);
    assert_eq!((place(&scene), scene.strip_told()), (NOTHING, None));
    assert!(scene.lay_strip().is_none() && says(&scene, Nothing::Pasted));
    // It comes when there is one, for the rest of its time.
    assert_eq!(scene.wake_at(), 1 + TELL_NS);
}
/// A text with the focus is only read. So it is covered if there is no other place, and only then.
#[test]
fn it_covers_a_text_with_the_focus_only_without_another_place() {
    use std::time::Duration;
    let words = || Paragraph::new("Order 1042 is not paid. ".repeat(400)).key(1);
    let line = || Text::new("Goes to a program on this computer.").key(3);
    let ask = || {
        let waits = Duration::from_millis(500);
        Button::new("Ask", || {}).only_after_seeing(3, waits)
    };
    type Build = Box<dyn Fn() -> View>;
    let menu = |m: Menu| (0..5).fold(m, |m, _| m.command(Command::Save));
    // What the window is like, where the second button opens a menu, and where the strip is.
    let windows: [(&str, Build, Option<i32>, Option<bool>); 7] = [
        (
            "the top is free",
            Box::new(move || Column::new((field(), Scroll::new(words()).grow(1)))),
            None,
            Some(true),
        ),
        (
            "the bottom is free",
            Box::new(move || Column::new((Scroll::new(words()).grow(1), field()))),
            None,
            Some(false),
        ),
        (
            "the text is all there is",
            Box::new(move || Scroll::new(words())),
            None,
            Some(false),
        ),
        (
            "a press waits for the top",
            Box::new(move || Column::new((line(), ask(), Scroll::new(words()).grow(1)))),
            None,
            Some(false),
        ),
        (
            "a press waits for the bottom",
            Box::new(move || Column::new((Scroll::new(words()).grow(1), ask(), line()))),
            None,
            Some(true),
        ),
        (
            "a menu is at the top",
            Box::new(move || Scroll::new(words().context_menu(menu))),
            Some(20),
            Some(false),
        ),
        (
            "a dialog is all there is",
            Box::new(move || {
                let all = Dialog::new(Scroll::new(words()).grow(1)).key(9).grow(1);
                Column::new(all).padding(0)
            }),
            None,
            None,
        ),
    ];
    for (what, build, menu, top) in windows {
        let mut scene = Scene::new(move |_| build());
        picture(&mut scene, (320, 240, 1));
        let text = scene.id(1).unwrap();
        scene.focus(text).unwrap();
        if let Some(y) = menu {
            for down in [1, 0] {
                receive(&mut scene, vec![event(BUTTON, 2, down, (20, y))]);
            }
            assert!(scene.popup.is_some(), "{what}");
        }
        lose(&mut scene, Nothing::Copied);
        picture(&mut scene, (320, 240, 1));
        assert_eq!(scene.focused(), Some(text), "{what}");
        let strip = place(&scene);
        let at_top = (strip != NOTHING).then_some(strip.y == 0);
        assert_eq!(at_top, top, "{what}");
        if let Some(menu) = &scene.popup {
            assert!(!crosses(menu.geometry(), strip), "{what}")
        }
    }
}
#[test]
fn it_leaves_the_open_menu_in_sight() {
    let many = |m: Menu| (0..5).fold(m, |m, _| m.command(Command::Save));
    for (at, top) in [(20, false), (230, true)] {
        let mut scene = Scene::new(move |_| {
            Drawing::new("Page", |_, _| {})
                .on_command(Command::Save, |_| true, |_| {})
                .context_menu(many)
        });
        picture(&mut scene, (320, 240, 1));
        for down in [1, 0] {
            let click = vec![event(BUTTON, 2, down, (20, at))];
            receive(&mut scene, click);
        }
        assert!(scene.popup.is_some());
        lose(&mut scene, Nothing::Copied);
        picture(&mut scene, (320, 240, 1));
        let menu = scene.popup.as_ref().unwrap().geometry();
        assert!(!crosses(menu, place(&scene)));
        assert_eq!(place(&scene).y == 0, top)
    }
}
/// Nobody sees what is under it.
#[test]
fn a_press_on_it_is_for_nothing_below() {
    let (points, sent) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let counts = (points.clone(), sent.clone());
    let mut scene = Scene::new(move |_| {
        let (points, sent) = counts.clone();
        let text = || DragText {
            text: "page".into(),
            revision: 1,
            operation: DragOperation::Copy,
        };
        let page = Drawing::new("Page", |_, _| {})
            .on_point(move |_, _| points.set(points.get() + 1))
            .on_text_drag(move |_, _| Some(text()), |_| {});
        let send = Button::new("Send", move || sent.set(sent.get() + 1));
        Column::new((page.grow(1), field().key(2), send.key(1)))
    });
    show(&mut scene, 1);
    let button = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
    let on_button = (button.x + 5, button.y + 5);
    let press = |scene: &mut Scene, at, time_ns| {
        let down = LocalInput {
            time_ns,
            ..event(BUTTON, 1, 1, at)
        };
        let drags = receive(scene, vec![down]).is_some();
        receive(scene, vec![event(BUTTON, 1, 0, at)]);
        drags
    };
    let field = scene.id(2).unwrap();
    scene.focus(field).unwrap();
    lose(&mut scene, Nothing::Copied);
    // The person has not seen it yet, and means the button.
    picture(&mut scene, (320, 240, 1));
    assert!(crosses(place(&scene), button));
    press(&mut scene, on_button, 2);
    assert_eq!((sent.take(), says(&scene, Nothing::Copied)), (1, true));
    scene.focus(field).unwrap();
    show(&mut scene, 10);
    // A click elsewhere is for what is there.
    assert!(press(&mut scene, (20, 60), 11));
    assert_eq!((points.take(), says(&scene, Nothing::Copied)), (1, true));
    press(&mut scene, on_button, 12);
    // That has taken it away, and the next picture shows the button again.
    assert_eq!((sent.get(), says(&scene, Nothing::Copied)), (0, false));
    show(&mut scene, 20);
    press(&mut scene, on_button, 21);
    assert_eq!(sent.take(), 1);
    // The button has the focus now, so it is at the top edge, over text that can be dragged.
    lose(&mut scene, Nothing::Copied);
    show(&mut scene, 30);
    assert_eq!(place(&scene).y, 0);
    assert!(!press(&mut scene, (20, 2), 31));
    assert_eq!((points.get(), says(&scene, Nothing::Copied)), (0, false));
    show(&mut scene, 40);
    assert!(press(&mut scene, (20, 2), 41));
    assert_eq!(points.take(), 1)
}
/// The button went down on something else, before the strip came over that.
#[test]
fn a_release_on_it_ends_what_was_pressed_before() {
    for covered in [false, true] {
        let mut scene = Scene::new(|_| {
            let page = Drawing::new("Page", |_, _| {})
                .on_command(Command::Save, |_| true, |_| {})
                .context_menu(|m| m.command(Command::Save));
            Column::new((field().key(1), page.grow(1)))
        });
        picture(&mut scene, (320, 240, 1));
        scene.focus(scene.id(1).unwrap()).unwrap();
        lose(&mut scene, Nothing::Copied);
        if covered {
            show(&mut scene, 1)
        }
        receive(&mut scene, vec![event(BUTTON, 2, 1, (20, 230))]);
        show(&mut scene, 1);
        receive(&mut scene, vec![event(BUTTON, 2, 0, (20, 230))]);
        assert_eq!(scene.popup.is_some(), !covered)
    }
}
const WINDOW: Surface = Surface {
    session: 1,
    generation: 1,
    window: 1,
};
#[test]
fn a_description_has_it_with_all_of_its_text() {
    let secret = State::new(false);
    let private = secret.clone();
    let mut scene = Scene::new(move |_| {
        let all = Column::new((Text::new("Notes"), field().key(1)));
        if private.get() { all.private() } else { all }
    });
    let told = |scene: &mut Scene| -> Snapshot {
        scene.update(320, 240, 1).unwrap();
        scene.describe(WINDOW).unwrap()
    };
    scene.environment(letters(40));
    for hidden in [false, true] {
        secret.set(hidden);
        let before = told(&mut scene);
        lose(&mut scene, Nothing::Pasted);
        let with = told(&mut scene);
        let strip = &with.nodes[1];
        let said = (&*strip.label, strip.value.as_deref(), strip.role);
        let all = "Nothing was pasted. Press Super+V again.";
        assert_eq!(said, (all, Some("warning"), Role::Text));
        assert_eq!((strip.parent, strip.actions, strip.more), (Some(1), 0, 0));
        let r = scene.lay_strip().unwrap().place;
        let bounds = strip.bounds.unwrap();
        assert_eq!((bounds.y, bounds.h), (r.y as u32, r.h));
        // All else is as it was. It is news once when it comes, and once when it goes.
        let mut others = with.nodes.clone();
        others.remove(1);
        let ids = |nodes: &[crate::semantics::Node]| -> Vec<u64> {
            nodes.iter().map(|node| node.id).collect()
        };
        assert_eq!(ids(&others), ids(&before.nodes));
        assert_eq!(with.revision, before.revision + 1);
        assert_eq!(told(&mut scene).revision, with.revision);
        scene.not_nothing(Nothing::Pasted);
        assert_eq!(told(&mut scene).revision, with.revision + 1);
        lose(&mut scene, Nothing::Copied);
        assert_eq!(told(&mut scene).nodes[1].label, "Nothing was copied.");
        assert_eq!(told(&mut scene).nodes[1].id, strip.id);
        scene.not_nothing(Nothing::Copied);
        assert!(
            told(&mut scene)
                .nodes
                .iter()
                .all(|node| node.id != strip.id)
        )
    }
}
/// A click is for what the person sees, and that is the picture on the screen.
#[test]
fn a_press_where_it_is_still_seen_is_for_nothing_below() {
    type End = fn(&mut Scene, u64);
    let ends: [(&str, End); 4] = [
        ("a double click on it", |scene, now| {
            let at = middle(place(scene));
            click(scene, at, now)
        }),
        ("just after its time", |scene, _| scene.tick(10 + TELL_NS)),
        ("another copy is refused", |scene, _| {
            lose(scene, Nothing::Copied)
        }),
        ("the next one went through", |scene, _| {
            scene.not_nothing(Nothing::Copied)
        }),
    ];
    for (why, end) in ends {
        let sent = Rc::new(Cell::new(0));
        let count = sent.clone();
        let mut scene = Scene::new(move |_| {
            let count = count.clone();
            let send = Button::new("Send", move || count.set(count.get() + 1));
            Column::new((Text::new("Notes").grow(1), send.key(1)))
        });
        show(&mut scene, 1);
        let button = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
        lose(&mut scene, Nothing::Copied);
        show(&mut scene, 10);
        let at = middle(place(&scene));
        assert!(crosses(button, Rect::new(at.0, at.1, 1, 1)));
        let now = 10 + LOOK_NS;
        end(&mut scene, now);
        click(&mut scene, at, now + 1);
        assert_eq!(sent.get(), 0, "{why}");
        // The same when the next picture is on its way, and then it is over.
        picture(&mut scene, (320, 240, 1));
        scene.picture_sent();
        click(&mut scene, at, now + 2);
        assert_eq!(sent.get(), 0, "{why}");
        scene.picture_ended(true, now + 3);
        if says(&scene, Nothing::Copied) {
            click(&mut scene, at, now + 4);
            assert_eq!(sent.get(), 0, "{why}");
            show(&mut scene, now + 5)
        }
        click(&mut scene, at, now + 6);
        assert_eq!(sent.get(), 1, "{why}")
    }
}
fn middle(r: Rect) -> (i32, i32) {
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}
fn click(scene: &mut Scene, at: (i32, i32), time_ns: u64) {
    for down in [1, 0] {
        let event = LocalInput {
            time_ns,
            ..event(BUTTON, 1, down, at)
        };
        receive(scene, vec![event]);
    }
}
/// Return presses what has the focus, so the person must see that, and what a dialog asks.
#[test]
fn it_leaves_the_dialog_and_what_has_the_focus_in_sight() {
    let (mut without, mut with) = (0, 0);
    for size in [12, 14, 24] {
        for lines in 0..12 {
            for (dialog, key) in [(0, 1), (0, 2), (1, 1), (1, 2), (2, 1), (2, 2)] {
                let mut scene = Scene::new(move |_| {
                    let text = (0..lines).map(|n| Text::new(format!("line {n}")));
                    let mut all: Vec<_> = text.collect();
                    all.insert(0, Button::new("Discard", || {}).key(1));
                    all.push(Button::new("Keep", || {}).key(2));
                    match dialog {
                        0 => Column::new(all),
                        1 => Column::new((Text::new("Notes"), Dialog::new(all).key(9))),
                        _ => Column::new(Dialog::new(all).key(9).grow(1)),
                    }
                });
                scene.environment(letters(size));
                picture(&mut scene, (320, 240, 1));
                let before = picture(&mut scene, (320, 240, 1));
                assert!(scene.focus(scene.id(key).unwrap()).is_ok());
                let before = if key == 1 {
                    before
                } else {
                    picture(&mut scene, (320, 240, 1))
                };
                lose(&mut scene, Nothing::Pasted);
                show(&mut scene, 7);
                let what = format!("{size} {lines} {dialog} {key}");
                let id = scene.id(if dialog > 0 { 9 } else { key }).unwrap();
                let kept = scene.tree.bounds(id).unwrap();
                let strip = place(&scene);
                assert!(!crosses(strip, kept), "{what}: {strip:?} {kept:?}");
                // Without a place there is no strip at all, and a Return works again soon.
                if strip == NOTHING {
                    let now = picture(&mut scene, (320, 240, 1));
                    assert!(now == before, "{what}");
                    without += 1
                } else {
                    with += 1
                }
                assert_eq!(scene.lost.and_then(Seen::since), Some(7), "{what}")
            }
        }
    }
    assert!(without > 0 && with > 0, "{without} {with}")
}
/// The person reads that before they press, wherever it is and whatever has the focus.
#[test]
fn it_leaves_in_sight_what_a_press_waits_for() {
    use std::time::Duration;
    type Line = fn(View) -> View;
    // What Ask waits for, and what the line is like that this is about.
    let ways: [(&str, Line, Line); 4] = [
        ("nothing", |ask| ask, |line| line.key(3)),
        (
            "in view",
            |ask| ask.only_with_in_view([3]),
            |line| line.key(3),
        ),
        (
            "for a while",
            |ask| ask.only_after_seeing(3, Duration::from_millis(500)),
            |line| line.key(3),
        ),
        ("as shown", |ask| ask, |line| line.only_as_shown(1)),
    ];
    for (what, waits, reads) in ways {
        for (first, last) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut scene = Scene::new(move |_| {
                let line = |its: bool| {
                    let text = Text::new("Goes to a program on this computer.");
                    if its { reads(text) } else { text }
                };
                let ask = waits(Button::new("Ask", || {}).key(1).autofocus(true));
                let space = || Scroll::new(Text::new("Notes")).grow(1);
                Column::new((
                    Row::new(line(first)).grow(0),
                    space(),
                    ask,
                    space(),
                    Row::new(line(last)).grow(0),
                ))
            });
            picture(&mut scene, (320, 240, 1));
            lose(&mut scene, Nothing::Pasted);
            show(&mut scene, 7);
            let strip = place(&scene);
            let waits = what != "nothing";
            let expected = match (waits && first, waits && last) {
                (_, false) => 240 - strip.h as i32,
                (false, true) => 0,
                (true, true) => {
                    assert_eq!(strip, NOTHING, "{what}");
                    continue;
                }
            };
            let its = (strip != NOTHING, strip.y);
            assert_eq!(its, (true, expected), "{what} {first} {last}");
        }
    }
}
/// What is scrolled out of view is not there to be read, so it takes no edge.
#[test]
fn it_may_be_over_an_area_whose_lines_are_out_of_view() {
    for at in [0, 39] {
        let mut scene = Scene::new(move |_| {
            let lines = (0..40).map(|n| {
                let line = Text::new(format!("line {n}"));
                if n == at { line.only_as_shown(1) } else { line }
            });
            let area = Scroll::new(Column::new(lines.collect::<Vec<_>>()).grow(0));
            Column::new((
                area.grow(1),
                Button::new("Ask", || {}).key(1).autofocus(true),
            ))
        });
        picture(&mut scene, (320, 240, 1));
        lose(&mut scene, Nothing::Copied);
        show(&mut scene, 7);
        let strip = place(&scene);
        assert_eq!((strip != NOTHING, strip.y), (at == 39, 0), "{at}");
    }
}
/// Somebody who only hears of changes must not learn of the keys in a private field.
#[test]
fn no_key_changes_it() {
    use sumi_proto::window::KEY;
    let mut scene = Scene::new(|_| Column::new((Text::new("Notes"), field().key(1))).private());
    picture(&mut scene, (320, 240, 1));
    scene.focus(scene.id(1).unwrap()).unwrap();
    lose(&mut scene, Nothing::Pasted);
    show(&mut scene, 1);
    let before = scene.describe(WINDOW).unwrap().revision;
    for (code, time_ns) in [
        (4, 2),
        (4, LOOK_NS),
        (0x28, LOOK_NS + 1),
        (0x50, TELL_NS - 1),
    ] {
        let key = LocalInput {
            time_ns,
            position: None,
            ..event(KEY, code, 1, (0, 0))
        };
        receive(&mut scene, vec![key]);
        scene.update(320, 240, 1).unwrap();
        assert!(says(&scene, Nothing::Pasted));
        assert_eq!(scene.describe(WINDOW).unwrap().revision, before, "{code}")
    }
}
