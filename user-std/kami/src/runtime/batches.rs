//! A batch of input can change the window more than once before the next picture. The result is the
//! same as if each input had waited for its picture, see [`seen`](crate::seen).
use super::{pointer_input::*, *};
use std::cell::RefCell;
use sumi_proto::{
    screen::mods,
    window::{BUTTON, COMMIT_TEXT, KEY, LocalInput, MOTION, PREEDIT, SCROLL},
};

mod clicks;
mod dialogs;
mod linked;
mod shown;
mod tables;

const DOWN: u16 = 0x51;
const RETURN: u16 = 0x28;
const SPACE: u16 = 0x2c;
const TAB: u16 = 0x2b;
const S: u16 = 22;
type Log = Rc<RefCell<Vec<String>>>;

fn key(code: u16) -> LocalInput {
    LocalInput {
        position: None,
        ..event(KEY, code, 1, (0, 0))
    }
}
fn ctrl(code: u16) -> LocalInput {
    LocalInput {
        mods: mods::CTRL,
        ..key(code)
    }
}
fn click(at: (i32, i32)) -> [LocalInput; 2] {
    [1, 0].map(|down| event(BUTTON, 1, down, at))
}
fn at(scene: &Scene, key: Id) -> (i32, i32) {
    let r = scene.tree.bounds(scene.id(key).unwrap()).unwrap();
    (r.x + 5, r.y + 5)
}
/// Where the button with this label is.
fn button(scene: &Scene, label: &str) -> (i32, i32) {
    let mut views = scene.controls.views.iter();
    let (id, _) = views.find(|(_, v)| v.label == label).unwrap();
    let r = scene.tree.bounds(*id).unwrap();
    (r.x + 5, r.y + 5)
}
fn say(log: &Log, what: &str) -> impl Fn() + use<> {
    let (log, what) = (log.clone(), what.to_owned());
    move || log.borrow_mut().push(what.clone())
}
/// A list, in which key 1 is the number of the element, and what `below` puts there.
fn window(log: &Log, below: impl Fn(&Log, bool) -> Vec<View> + 'static) -> (Scene, State<Vec<Id>>) {
    let picked = State::new(vec![]);
    let (log, selection) = (log.clone(), picked.clone());
    let scene = Scene::new(move |_| {
        let files = (1..=5).map(|i| (i, format!("File {i}"))).collect();
        let mut all = below(&log, !selection.get().is_empty());
        let list = FileTree::new(files, selection.binding());
        all.push(list.key(1));
        let mut all = Column::new(all);
        for (command, name) in [
            (Command::Open, "Open"),
            (Command::Save, "Save"),
            (Command::Close, "Close"),
        ] {
            let say = say(&log, name);
            all = all.on_command(command, |_| true, move |_| say())
        }
        all
    });
    (scene, picked)
}
/// Every way to cut these events into two batches, and all of them in one.
fn cuts(events: &[LocalInput]) -> impl Iterator<Item = [Vec<LocalInput>; 2]> {
    (1..=events.len()).map(|at| [events[..at].to_vec(), events[at..].to_vec()])
}

/// What is chosen in the list changes which commands are in the bar.
#[test]
fn a_click_on_a_tool_bar_button_never_runs_another_command() {
    use Command::{Close, Open, Save};
    let plain =
        |all: &[Command]| Row::new(Vec::from_iter(all.iter().cloned().map(Button::command)));
    type Bar = Box<dyn Fn(bool) -> View>;
    let bars: [(&str, Bar, bool); 5] = [
        (
            "one more in front",
            Box::new(move |chosen| {
                plain(if chosen {
                    &[Open, Save, Close]
                } else {
                    &[Save, Close]
                })
            }),
            false,
        ),
        (
            "swapped",
            Box::new(move |chosen| {
                plain(if chosen {
                    &[Close, Save]
                } else {
                    &[Save, Close]
                })
            }),
            false,
        ),
        (
            "another command with the same key",
            Box::new(move |chosen| {
                let (a, b) = if chosen { (Close, Save) } else { (Save, Close) };
                Row::new((Button::command(a).key(5), Button::command(b).key(6)))
            }),
            false,
        ),
        (
            "one less",
            Box::new(move |chosen| plain(if chosen { &[Close] } else { &[Save, Close] })),
            false,
        ),
        ("the same", Box::new(move |_| plain(&[Save, Close])), true),
    ];
    for (what, bar, stays) in bars {
        let log = Log::default();
        let (mut scene, picked) = window(&log, move |_, chosen| vec![bar(chosen)]);
        for name in ["Save", "Close"] {
            for held in [false, true] {
                picked.set(vec![]);
                show(&mut scene);
                let [press, release] = click(button(&scene, name));
                let mut events = click(at(&scene, 1)).to_vec();
                if held {
                    // The arrow key chooses while the button is down.
                    let list = scene.id(1).unwrap();
                    scene.focus(list).unwrap();
                    events = vec![press.clone(), key(DOWN), release.clone()]
                } else {
                    events.extend([press.clone(), release.clone()])
                }
                for batches in cuts(&events) {
                    let what = format!("{what}: {name} {held} {}", batches[0].len());
                    picked.set(vec![]);
                    show(&mut scene);
                    // A click that comes when the new picture is there is for that one.
                    let seen = |scene: &Scene| match batches[1].first() {
                        Some(e) if e.kind == BUTTON && e.value == 1 => {
                            let (x, y) = e.position.unwrap();
                            let hit = scene.tree.hit(x, y);
                            hit.map(|id| scene.controls.views[&id].label.clone())
                        }
                        _ => None,
                    };
                    receive(&mut scene, batches[0].clone());
                    show(&mut scene);
                    let seen = seen(&scene).unwrap_or(name.into());
                    receive(&mut scene, batches[1].clone());
                    let ran = log.take();
                    assert!(ran.iter().all(|run| *run == seen), "{what}: {ran:?}");
                    // Another window between the two parts of a click does not matter.
                    if stays {
                        assert_eq!(ran, [name], "{what}")
                    }
                }
            }
        }
    }
}
/// Which element is the same one, and what a click on it does if the first item went in the same
/// batch. "Keep" is for the item beside it.
#[test]
fn a_click_is_for_the_element_that_was_seen() {
    type Below = Box<dyn Fn(&Log, bool) -> Vec<View>>;
    let two = |log: &Log, names: [&str; 2]| {
        vec![Row::new(Vec::from(
            names.map(|name| Button::new(name, say(log, name))),
        ))]
    };
    let items = |key: fn(View, Id) -> View| -> Below {
        Box::new(move |log, chosen| {
            let item = |i: Id| {
                let keep = Button::new("Keep", say(log, &format!("Keep {i}")));
                key(Row::new((keep, Text::new(format!("Item {i}")))), 10 + i)
            };
            vec![Column::new(Vec::from_iter(
                (1 + Id::from(chosen)..4).map(item),
            ))]
        })
    };
    let changes: [(&str, Below, Option<&str>); 7] = [
        // The same place and the same name. This is the button of the next item, as when a picture
        // comes between.
        ("items without keys", items(|v, _| v), Some("Keep 2")),
        ("items with keys", items(|v, key| v.key(key)), None),
        (
            "another name there",
            Box::new(move |log, chosen| two(log, [if chosen { "Delete" } else { "Keep" }, "x"])),
            None,
        ),
        (
            "swapped",
            Box::new(move |log, chosen| {
                two(log, if chosen { ["x", "Keep"] } else { ["Keep", "x"] })
            }),
            None,
        ),
        (
            "another name with the same key",
            Box::new(|log, chosen| {
                let name = if chosen { "Kept" } else { "Keep" };
                vec![Button::new(name, say(log, name)).key(4)]
            }),
            Some("Kept"),
        ),
        (
            "moved with its key",
            Box::new(|log, chosen| {
                let button = |name: &str| Button::new(name, say(log, name));
                let mut all = vec![button("Keep").key(4)];
                if chosen {
                    all.insert(0, button("Delete"));
                }
                all
            }),
            Some("Keep"),
        ),
        (
            "nothing changes",
            Box::new(move |log, _| two(log, ["Keep", "x"])),
            Some("Keep"),
        ),
    ];
    for (what, below, expected) in changes {
        let log = Log::default();
        let (mut scene, picked) = window(&log, below);
        show_at(&mut scene, 400);
        let (row, keep) = (at(&scene, 1), button(&scene, "Keep"));
        for between in [vec![], vec![ctrl(S)], vec![ctrl(S), ctrl(26)]] {
            picked.set(vec![]);
            show_at(&mut scene, 400);
            let saved = between.len();
            let events = [&click(row)[..], &between, &click(keep)].concat();
            receive(&mut scene, events);
            let ran = log.take().split_off(saved);
            assert_eq!(ran, Vec::from_iter(expected), "{what}");
        }
    }
}
/// A list and a menu go on from the row that was seen, and a field from the letter.
#[test]
fn what_moved_is_pressed_where_it_is_now() {
    let log = Log::default();
    let (row, note) = (State::new(vec![]), State::new(String::new()));
    let states = (row.clone(), note.clone());
    let (mut scene, picked) = window(&log, move |_, chosen| {
        let days = [(1, "Monday"), (2, "Tuesday"), (3, "Sunday")];
        let mut days = Vec::from(days.map(|(id, day)| (id, day.to_owned())));
        let mut line = vec![TextEditor::new(states.1.binding()).key(6).grow(1)];
        let mut all = vec![];
        if chosen {
            days.remove(0);
            line.insert(0, Text::new("one more").grow(0));
            all.push(Text::new("one line more"))
        }
        all.push(FileTree::new(days, states.0.binding()).grow(0).key(5));
        all.push(Row::new(line).grow(0).key(7));
        all
    });
    let begin = |scene: &mut Scene, chosen: &[Id]| {
        picked.set(chosen.into());
        row.set(vec![]);
        note.set("0123456789".into());
        show_at(scene, 400);
        scene.focus(scene.id(1).unwrap()).unwrap();
        show_at(scene, 400);
    };
    begin(&mut scene, &[]);
    let (file, days, field) = (at(&scene, 1), at(&scene, 5), at(&scene, 6));
    let list = scene.id(5).unwrap();
    let on = |day: Id| {
        let mut down = days.1..400;
        let y = down.find(|y| scene.tree.row_at(list, days.0, *y) == Some(day));
        (days.0, y.unwrap() + 3)
    };
    // Monday goes, and Tuesday is at another place.
    for (at, expected) in [(on(1), &[][..]), (on(2), &[2]), (on(3), &[3])] {
        for button in [1, 2] {
            begin(&mut scene, &[]);
            let day = [1, 0].map(|down| event(BUTTON, button, down, at));
            receive(&mut scene, [click(file), day].concat());
            assert_eq!(row.get(), expected, "{button}");
        }
    }
    // The same letter, although the field is further to the side.
    let mut texts = vec![];
    let letter = (field.0 + 30, field.1);
    for chosen in [&[][..], &[1]] {
        begin(&mut scene, chosen);
        let place = at(&scene, 6);
        let mut events = vec![click((place.0 + 30, place.1))];
        if chosen.is_empty() {
            events = vec![click(file), click(letter)]
        }
        receive(&mut scene, events.concat());
        scene.commit_text("x");
        texts.push(note.get())
    }
    assert_eq!(texts[0], texts[1]);
    assert!(!texts[0].starts_with('x') && !texts[0].ends_with('x'));
}
/// What was seen can be gone or belong to another state by now.
#[test]
fn a_press_on_what_has_gone_does_nothing() {
    let log = Log::default();
    let texts = ["one", "two"].map(|text| State::new(text.to_owned()));
    let states = texts.clone();
    let (mut scene, picked) = window(&log, move |log, chosen| {
        let field = TextEditor::new(states[usize::from(chosen)].binding());
        let menu = field.context_menu(|m| m.command(Command::SelectAll));
        let map = Drawing::new("Map", |_, _| {}).on_point({
            let say = say(log, "Map");
            move |_, _| say()
        });
        let mut all = vec![
            menu.grow(0).key(5),
            Button::command(Command::Save).key(6),
            Button::new("Keep", say(log, "Keep")).key(7),
            MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(8)).grow(0),
            map.key(9),
        ];
        if chosen {
            all.truncate(1)
        }
        all
    });
    for target in 5..=9 {
        for button in [1, 2] {
            picked.set(vec![]);
            show_at(&mut scene, 400);
            scene.focus(scene.id(1).unwrap()).unwrap();
            show_at(&mut scene, 400);
            let place = at(&scene, target);
            let first = click(at(&scene, 1));
            let second = [1, 0].map(|down| event(BUTTON, button, down, place));
            receive(&mut scene, [first, second].concat());
            assert_eq!(log.take(), Vec::<String>::new(), "{target} {button}");
            assert!(scene.popup.is_none(), "{target} {button}");
            assert!(scene.focused().is_none() || scene.focused() != scene.id(target));
        }
    }
    assert_eq!(texts.map(|text| text.get()), ["one", "two"]);
}
/// Keys have no place on the screen. They are for what has the focus when it is their turn, also if
/// that has only just come.
#[test]
fn a_key_is_for_what_has_the_focus_now() {
    let log = Log::default();
    let (name, row, open) = (State::new(String::new()), State::new(vec![]), State::new(0));
    let (states, output) = ((name.clone(), row.clone(), open.clone()), log.clone());
    let mut scene = Scene::new(move |_| {
        let next = states.2.clone();
        let mut all = vec![Button::new("Plain", say(&output, "Plain"))];
        match states.2.get() {
            0 => (),
            1 => all.push(TextEditor::new(states.0.binding()).autofocus(true)),
            _ => {
                let rows = vec![(1, "a".into()), (2, "b".into())];
                let list = FileTree::new(rows, states.1.binding()).autofocus(true);
                let say = say(&output, "Open");
                all.push(
                    list.on_command(Command::Open, |_| true, move |_| say())
                        .context_menu(|m| m.command(Command::Open)),
                )
            }
        }
        Column::new(all).on_command(Command::Save, |_| true, move |_| next.set(next.get() + 1))
    });
    show(&mut scene);
    let plain = button(&scene, "Plain");
    receive(&mut scene, click(plain).to_vec());
    show(&mut scene);
    let events = vec![
        ctrl(S),
        key(4),
        key(5),
        ctrl(S),
        key(DOWN),
        key(DOWN),
        ctrl(18),
        key(0x65),
        key(RETURN),
    ];
    let edits = vec![typed(1, PREEDIT, "n"), typed(2, COMMIT_TEXT, "ny")];
    scene.dispatch_input(events, edits).unwrap();
    assert_eq!((&*name.get(), row.get(), open.get()), ("ny", vec![2], 2));
    assert_eq!(log.take(), ["Plain", "Open", "Open"]);

    // Also what is not finished yet.
    open.set(0);
    show(&mut scene);
    receive(&mut scene, click(plain).to_vec());
    show(&mut scene);
    let edits = vec![typed(1, PREEDIT, "n")];
    scene.dispatch_input(vec![ctrl(S), key(4)], edits).unwrap();
    let field = scene.focused().unwrap();
    let caret = |scene: &Scene| scene.tree.caret_x(field, &scene.env);
    let before = caret(&scene);
    scene.tree.cancel_preedit();
    assert_ne!(before, caret(&scene));
}
/// The wheel turns what is there by then.
#[test]
fn the_wheel_moves_what_has_just_come() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |_, chosen| {
        let rows = (0..30).map(|i| Text::new(format!("Row {i}")));
        let area = Scroll::new(Vec::from_iter(rows)).key(5);
        if chosen { vec![area] } else { vec![] }
    });
    show(&mut scene);
    let wheel = event(MOTION, SCROLL, 1, (20, 20));
    let first = click(at(&scene, 1));
    receive(&mut scene, [&first[..], &[wheel]].concat());
    show(&mut scene);
    let first = |scene: &Scene| {
        let texts = &mut scene.controls.views.iter();
        let (id, _) = texts.find(|(_, v)| v.label == "Row 0").unwrap();
        scene.tree.local_point(*id, 0, 0).unwrap().1
    };
    assert!(first(&scene) > 40)
}
/// What is above the end of an area that follows it goes up when more comes. Until the picture of
/// that is there, a click is for what the person sees.
#[test]
fn a_click_is_for_what_was_there_before_an_area_followed_its_end() {
    let (log, picked) = (Log::default(), State::new(vec![]));
    let (answer, said) = (State::new("An answer.\n".repeat(20)), log.clone());
    let (shown, rows) = (answer.clone(), picked.clone());
    let mut scene = Scene::new(move |_| {
        let more = shown.clone();
        let files = (1..=2).map(|i| (i, format!("File {i}"))).collect();
        let copy = |n: u64| Button::new(format!("Copy {n}"), say(&said, &format!("{n}"))).key(n);
        let inside = (
            Paragraph::new(shown.get()),
            Row::new((copy(11), copy(12))),
            FileTree::new(files, rows.binding()).grow(0).key(1),
            // Here more comes, and everything above goes up.
            Paragraph::new(shown.get()).key(3),
        );
        let add = move || more.update(|text| text.push_str("More.\n"));
        Column::new((
            Button::new("More", add).key(2),
            Scroll::new(inside).follow_end(true).key(4),
        ))
    });
    answer.set("One line.\n".into());
    show(&mut scene);
    let place = |scene: &Scene| at(scene, 12).1;
    let area = scene.id(4).unwrap();
    let mut moved = 0;
    for _ in 0..12 {
        // A click that makes more come, and in the same batch one on a button in the area.
        log.borrow_mut().clear();
        let (before, there) = (place(&scene), scene.tree.bounds(scene.id(12).unwrap()));
        let seen = there.unwrap().h > 10;
        let clicks = [click(at(&scene, 2)), click(at(&scene, 12))].concat();
        receive(&mut scene, clicks);
        show(&mut scene);
        if seen {
            assert_eq!(*log.borrow(), ["12"]);
            moved += u32::from(place(&scene) < before)
        }
    }
    assert!(moved > 0 && scene.tree.bounds(area).unwrap().h > 50);
    // A row goes by the picture, also if the window is newer by then.
    answer.set("One line.\n".into());
    let mut moved = 0;
    for _ in 0..3 {
        picked.set(vec![]);
        show(&mut scene);
        let (x, y) = at(&scene, 1);
        answer.update(|text| text.push_str("More.\n"));
        scene.update(300, 200, 1).unwrap();
        moved += u32::from(at(&scene, 1).1 < y);
        receive(&mut scene, click((x, y)).to_vec());
        assert_eq!(picked.get(), [1]);
    }
    assert!(moved > 0)
}
/// The other button chooses the row first, and that can close the list. What a click changes in the
/// name of its element does not matter, and a drawing is painted again.
#[test]
fn a_click_can_change_its_own_element() {
    let (row, at) = (State::new(vec![]), State::new(0));
    let (moved, states) = (Rc::new(Cell::new(0)), (row.clone(), at.clone()));
    let last = moved.clone();
    let mut scene = Scene::new(move |_| {
        let (row, at, last) = (states.0.clone(), states.1.clone(), last.clone());
        let mut all = vec![
            Drawing::new(format!("Picture {}", at.get()), |_, _| {})
                .on_context_point(move |x, _| at.set(x))
                .context_menu(|m| m.command(Command::Save)),
            Drawing::new("Plain", |_, _| {})
                .on_context_point(move |x, _| last.set(x))
                .context_menu(|m| m),
        ];
        let count = row.get().len();
        if row.get() != [2] {
            let rows = vec![(1, "a".into()), (2, "b".into())];
            let list = FileTree::new(rows, row.binding()).label(format!("Files, {count} chosen"));
            all.push(list.context_menu(|m| m.command(Command::Save)))
        }
        Column::new(all)
    });
    show(&mut scene);
    let views = scene.controls.views.iter();
    let places = views.map(|(id, _)| scene.tree.bounds(*id).unwrap());
    let places = Vec::from_iter(places.map(|r| (r.x + 5, r.y + 5)));
    let [_, picture, plain, list] = places[..] else {
        panic!()
    };
    for (place, opens) in [
        (picture, true),
        (plain, false),
        (list, true),
        ((list.0, list.1 + 24), false),
    ] {
        show(&mut scene);
        receive(
            &mut scene,
            [1, 0].map(|down| event(BUTTON, 2, down, place)).to_vec(),
        );
        assert_eq!(scene.popup.is_some(), opens, "{place:?}");
        assert!(scene.update(300, 200, 1).unwrap(), "{place:?}");
        scene.dismiss()
    }
    assert_eq!((at.get(), moved.get(), row.get()), (5, 5, vec![2]));

    // The same rows in another list are other rows.
    let (other, states) = (State::new(false), [vec![1], vec![1]].map(State::new));
    let mut scene = Scene::new(move |_| {
        let (now, next) = (other.get(), other.clone());
        FileTree::new(vec![(1, "a".into())], states[usize::from(now)].binding())
            .on_context_point(move |_, _| next.set(true))
            .context_menu(|m| m.command(Command::Save))
    });
    show(&mut scene);
    for opens in [false, true] {
        let events = [1, 0].map(|down| event(BUTTON, 2, down, (5, 5)));
        receive(&mut scene, events.to_vec());
        assert_eq!(scene.popup.is_some(), opens);
        show(&mut scene)
    }
}
/// A list, a drawing and a field have no label that would tell them apart.
#[test]
fn a_point_in_a_drawing_is_the_one_that_was_seen() {
    let log = Log::default();
    let (mut scene, picked) = window(&log, |log, chosen| {
        let (log, other) = (log.clone(), log.clone());
        let drawing = Drawing::new("Map", |_, _| {})
            .on_point(move |x, y| log.borrow_mut().push(format!("{x} {y}")))
            .context_menu(|m| m.command(Command::Open))
            .on_context_point(move |x, y| other.borrow_mut().push(format!("menu {x} {y}")));
        let mut all = vec![drawing.key(3)];
        if chosen {
            all.insert(0, Text::new("one line more").padding(2))
        }
        all
    });
    show(&mut scene);
    let (row, map) = (at(&scene, 1), at(&scene, 3));
    let [press, release] = click((map.0 + 10, map.1 + 20));
    for chosen in [true, false] {
        picked.set(vec![]);
        show(&mut scene);
        log.take();
        let mut events = vec![ctrl(S), press.clone(), release.clone()];
        if chosen {
            events.splice(0..0, click(row));
        }
        receive(&mut scene, events);
        assert_eq!(log.take(), ["Save", "15 25"]);
        // The other button too, which here has the choice in its own batch.
        picked.set(vec![]);
        show(&mut scene);
        let mut events = [1, 0]
            .map(|down| event(BUTTON, 2, down, (map.0 + 10, map.1 + 20)))
            .to_vec();
        events.insert(0, ctrl(S));
        if chosen {
            events.splice(0..0, click(row));
        }
        receive(&mut scene, events);
        assert_eq!(log.take(), ["Save", "menu 15 25"]);
        scene.dismiss()
    }
}
#[test]
fn a_menu_that_nobody_has_seen_takes_no_click() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |_, _| {
        let file = MenuBar::item("File", |m| m.command(Command::Open).command(Command::Close));
        vec![MenuBar::new(file.key(8)).grow(0)]
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    show(&mut scene);
    let bar = at(&scene, 8);
    let r = scene.tree.bounds(scene.id(8).unwrap()).unwrap();
    let first = (r.x + 5, r.y + r.h as i32 + 5);
    // In one batch it opens and stays open, and with a picture between it works.
    receive(&mut scene, [click(bar), click(first)].concat());
    assert!(log.take().is_empty());
    assert!(scene.popup.is_some());
    show(&mut scene);
    receive(&mut scene, click(first).to_vec());
    assert_eq!(log.take(), ["Open"]);
    assert!(scene.popup.is_none());
    // A click beside an open menu closes it, and the next one is for the button there.
    receive(&mut scene, click(bar).to_vec());
    show(&mut scene);
    receive(&mut scene, [click((290, 190)), click(bar)].concat());
    assert!(scene.popup.is_some());
}
/// The same rows in another list are other rows, and its state must not get them.
#[test]
fn a_held_row_is_only_chosen_in_its_own_list() {
    let (monday, tuesday) = (State::new(vec![]), State::new(vec![]));
    let (first, second) = (monday.clone(), tuesday.clone());
    let log = Log::default();
    let (mut scene, picked) = window(&log, move |_, chosen| {
        let rows = (1..=3).map(|i| (i, format!("Order {i}"))).collect();
        let state = if chosen { &second } else { &first };
        let list = FileTree::new(rows, state.binding()).grow(0);
        vec![list.on_command(Command::Close, |_| true, {
            let state = state.clone();
            move |_| state.set(vec![9])
        })]
    });
    show(&mut scene);
    let mut views = scene.controls.views.iter();
    let (&list, _) = views
        .find(|(_, v)| v.selected.is_some() && v.key.is_none())
        .unwrap();
    let r = scene.tree.bounds(list).unwrap();
    let file = click(at(&scene, 1)).to_vec();
    let [press, release] = click((r.x + 5, r.y + 5));
    let second = |down| event(BUTTON, 2, down, (r.x + 5, r.y + 5));
    let mut held = file.clone();
    held.extend([press.clone(), ctrl(S), release.clone()]);
    let mut other = file.clone();
    other.extend([second(1), ctrl(S), second(0)]);
    // The focus is in the list. Another list there is not what an arrow or a command is for.
    let mut keys = vec![press, release];
    keys.extend(file);
    for (what, events, expected) in [
        ("held", held, &[][..]),
        ("other button", other, &[]),
        ("choose", keys, &[1]),
    ] {
        for split in 1..=events.len() {
            for state in [&picked, &monday, &tuesday] {
                state.set(vec![])
            }
            show(&mut scene);
            let (now, later) = events.split_at(split);
            receive(&mut scene, now.to_vec());
            show(&mut scene);
            // A press after the picture is for Tuesday.
            if later.iter().any(|e| e.value == 1 && e.kind == BUTTON) {
                continue;
            }
            receive(&mut scene, later.to_vec());
            assert_eq!(tuesday.get(), [], "{what} {split}");
            assert_eq!(monday.get(), expected, "{what} {split}");
            scene.dismiss()
        }
    }
}
/// A bar or a divider that is held stays with its own list or split.
#[test]
fn a_held_divider_never_moves_another_one() {
    let shares = [State::new(500), State::new(500)];
    let log = Log::default();
    let states = shares.clone();
    let (mut scene, picked) = window(&log, move |_, chosen| {
        let share = states[usize::from(chosen)].binding();
        vec![Split::at((Text::new("a"), Text::new("b")), share).key(5)]
    });
    show(&mut scene);
    let r = scene.tree.bounds(scene.id(5).unwrap()).unwrap();
    let on = |x: &i32| scene.tree.bar_at(*x, r.y + 5).is_some();
    let x = (r.x..r.x + r.w as i32).find(on).unwrap() + 2;
    let moved = |x| event(MOTION, 0, 0, (x, r.y + 5));
    let press = |down, x| event(BUTTON, 1, down, (x, r.y + 5));
    for (change, shows, expected) in [
        (false, true, true),
        (true, true, false),
        (true, false, false),
    ] {
        for share in &shares {
            share.set(500)
        }
        picked.set(vec![]);
        show(&mut scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        show(&mut scene);
        receive(&mut scene, vec![press(1, x)]);
        if change {
            picked.set(vec![1]);
        }
        if shows {
            show(&mut scene)
        }
        receive(&mut scene, vec![moved(x + 40), press(0, x + 40)]);
        assert_eq!(shares[0].get() > 500, expected);
        assert_eq!(shares[1].get(), 500);
        assert!(scene.tree.dragging().is_none());
    }
}
/// A menu can close and open within the batch, and then have another command at that place.
#[test]
fn a_menu_row_is_the_one_that_was_seen() {
    for button in [1, 2] {
        let log = Log::default();
        let (mut scene, picked) = window(&log, move |_, chosen| {
            let command = if chosen {
                Command::Close
            } else {
                Command::Open
            };
            let file = MenuBar::item("File", move |m| m.command(command.clone()));
            vec![MenuBar::new(file.key(8)).grow(0)]
        });
        for changes in [true, false] {
            picked.set(vec![]);
            show(&mut scene);
            scene.focus(scene.id(1).unwrap()).unwrap();
            let bar = at(&scene, 8);
            receive(&mut scene, click(bar).to_vec());
            show(&mut scene);
            let r = scene.tree.bounds(scene.id(8).unwrap()).unwrap();
            let first = (r.x + 5, r.y + r.h as i32 + 5);
            let mut events = vec![key(0x29)];
            if changes {
                events.push(key(DOWN))
            }
            events.extend(click(bar));
            // Either button chooses in a menu.
            events.extend([1, 0].map(|down| event(BUTTON, button, down, first)));
            receive(&mut scene, events);
            assert_eq!(scene.popup.is_some(), changes);
            let expected = if changes { &[][..] } else { &["Open"] };
            assert_eq!(log.take(), expected);
            scene.dismiss();
        }
    }
}
/// The row at a place can be that of a group now, with the same name.
#[test]
fn a_row_of_a_group_is_not_the_one_beside_it() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |_, _| {
        let open = |m: Menu| m.command(Command::Open);
        let file = MenuBar::item("File", move |m| m.submenu("Open", open));
        vec![MenuBar::new(file.key(8)).grow(0)]
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    let (bar, r) = (
        at(&scene, 8),
        scene.tree.bounds(scene.id(8).unwrap()).unwrap(),
    );
    let first = (r.x + 5, r.y + r.h as i32 + 5);
    receive(&mut scene, click(bar).to_vec());
    show(&mut scene);
    let labels = |scene: &Scene| Vec::from_iter(scene.menu_rows().into_iter().map(|r| r.label));
    let group = labels(&scene);
    // The second click was made for the group too.
    receive(&mut scene, [click(first), click(first)].concat());
    assert_eq!(scene.menu_path(), ["Open"]);
    assert_eq!(labels(&scene).len(), group.len());
    assert!(log.take().is_empty());
    show(&mut scene);
    receive(&mut scene, click(first).to_vec());
    assert_eq!(log.take(), ["Open"]);
}
/// A drawing without a key is known by its name.
#[test]
fn a_press_on_a_drawing_is_for_the_one_with_that_name() {
    for renamed in [false, true] {
        let log = Log::default();
        let (mut scene, picked) = window(&log, move |log, chosen| {
            let name = if chosen && renamed { "Drop" } else { "Map" };
            let log = log.clone();
            let point = move |_, _| log.borrow_mut().push(name.into());
            vec![Drawing::new(name, |_, _| {}).on_point(point)]
        });
        show(&mut scene);
        let (map, row) = (button(&scene, "Map"), at(&scene, 1));
        receive(&mut scene, [click(row), click(map)].concat());
        assert_eq!(picked.get(), [1]);
        assert_eq!(log.take().len(), usize::from(!renamed));
    }
}
/// The menu is for a row in the list that was clicked, not in one that took its place because of it.
#[test]
fn a_menu_is_not_for_a_list_that_its_click_brought() {
    for other in [false, true] {
        let lists = [vec![], vec![]].map(State::new);
        let states = lists.clone();
        let mut scene = Scene::new(move |_| {
            let now = usize::from(other && !states[0].get().is_empty());
            let files = vec![(1, "one".into()), (2, "two".into())];
            let list = FileTree::new(files, states[now].binding())
                .context_menu(|m| m.command(Command::Copy))
                .on_command(Command::Copy, |_| true, |_| {});
            Column::new(list)
        });
        show(&mut scene);
        let events = [1, 0].map(|down| event(BUTTON, 2, down, (5, 5)));
        receive(&mut scene, events.to_vec());
        assert_eq!(lists.each_ref().map(State::get), [vec![1], vec![]]);
        assert_eq!(scene.popup.is_some(), !other);
    }
}
/// If a release was lost, the next press ends the one before, also a press on nothing.
#[test]
fn a_press_on_nothing_ends_the_one_before() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |log, _| {
        vec![Button::new("Keep", say(log, "keep")).key(2)]
    });
    show(&mut scene);
    let keep = at(&scene, 2);
    let press = |at| event(BUTTON, 1, 1, at);
    receive(&mut scene, vec![press(keep), press((900, 900))]);
    // It does not look pressed any more.
    assert!(scene.tree.release(keep.0, keep.1).is_none());
}
/// A click can start beside the menu that was open and end where that was.
#[test]
fn a_release_may_be_where_a_menu_was() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |log, _| {
        let menu = Button::new("Menu", || {})
            .context_menu(|m| m.command(Command::Open).command(Command::Save));
        vec![
            menu.key(3).grow(0),
            Button::new("Keep", say(log, "keep")).key(2),
        ]
    });
    show(&mut scene);
    let menu = at(&scene, 3);
    let events = [1, 0].map(|down| event(BUTTON, 2, down, menu));
    receive(&mut scene, events.to_vec());
    show(&mut scene);
    let r = scene.tree.bounds(scene.id(2).unwrap()).unwrap();
    let y = r.y + 2;
    let covered = |x: &i32| scene.spot(*x, y).is_some();
    let under = (r.x..r.x + r.w as i32).find(covered).unwrap();
    let beside = (r.x + r.w as i32 - 3, y);
    assert!(scene.spot(beside.0, beside.1).is_none());
    let events = vec![
        key(0x29),
        event(BUTTON, 1, 1, beside),
        event(BUTTON, 1, 0, (under, y)),
    ];
    receive(&mut scene, events);
    assert_eq!(log.take(), ["keep"]);
}
/// What has the name of another menu, or belongs to another state, is another element.
#[test]
fn a_menu_and_a_list_are_the_ones_that_were_seen() {
    let log = Log::default();
    let other = State::new(vec![]);
    let (binding, unused) = (other.clone(), State::new(vec![]));
    let (mut scene, picked) = window(&log, move |_, chosen| {
        let item = |name: &str| MenuBar::item(name, |m| m.command(Command::Open));
        let names = if chosen {
            ["Edit", "File"]
        } else {
            ["File", "Edit"]
        };
        let files = |more: &State<_>| {
            let files = vec![(7, "one".into()), (8, "two".into())];
            FileTree::new(files, more.binding()).grow(0)
        };
        let mut all = vec![MenuBar::new(Vec::from(names.map(item))).grow(0)];
        all.push(files(if chosen { &binding } else { &unused }));
        all
    });
    show(&mut scene);
    let (file, row) = (button(&scene, "File"), at(&scene, 1));
    let lists = scene.controls.views.iter();
    let mut lists = lists.filter(|(_, v)| v.selected.is_some() && v.key.is_none());
    let r = scene.tree.bounds(*lists.next().unwrap().0).unwrap();
    for (chosen, last) in [(true, file), (true, (r.x + 5, r.y + 5)), (false, file)] {
        picked.set(vec![]);
        show(&mut scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        show(&mut scene);
        let mut events = [vec![ctrl(S)], click(last).to_vec()].concat();
        if chosen {
            events.splice(0..0, click(row));
        }
        receive(&mut scene, events);
        assert_eq!(scene.popup.is_some(), !chosen);
        assert_eq!(other.get(), Vec::<Id>::new());
        scene.dismiss();
    }
}
/// An app can make a new state for each day, and that can have the address of one that is gone. A
/// press on the list or the divider of one day is still nothing for that of another.
#[test]
fn a_new_state_is_not_the_one_that_was_seen() {
    let cases = (0..64).map(|i| ([1, 2, 4, 8].map(|bit| i & bit != 0), i / 16));
    let mut wrong = vec![];
    for ([split, keys, second, apart], count) in cases {
        if split && second {
            continue;
        }
        let new = || (State::new(vec![]), State::new(500));
        let today = Rc::new(RefCell::new(new()));
        let (days, turn) = (today.clone(), State::new(0));
        let mut scene = Scene::new(move |_| {
            let (day, next, days) = (turn.get(), turn.clone(), days.clone());
            let (rows, share) = days.borrow().clone();
            let part = if split {
                Split::at((Text::new("a"), Text::new("b")), share.binding())
            } else {
                let files = (1..=3).map(|i| (i, format!("File {i}"))).collect();
                FileTree::new(files, rows.binding())
                    .context_menu(|m| m.command(Command::Copy))
                    .on_command(Command::Copy, |_| true, |_| {})
            };
            let part = if keys { part.key(5) } else { part };
            Column::new((Button::new("Stay", || {}).key(1).grow(0), part)).on_command(
                Command::Save,
                |_| true,
                move |_| {
                    days.replace(new());
                    next.set(day + 1)
                },
            )
        });
        show(&mut scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        // By now the states of the days take turns at the same few addresses.
        for _ in 0..3 {
            receive(&mut scene, vec![ctrl(S)]);
            show(&mut scene)
        }
        let find = |(_, v): &(&Id, &View)| v.selected.is_some() || v.share.is_some();
        let id = *scene.controls.views.iter().find(find).unwrap().0;
        let r = scene.tree.bounds(id).unwrap();
        let mut across = r.x..r.x + r.w as i32;
        let bar = across.find(|x| scene.tree.bar_at(*x, r.y + 5).is_some());
        let x = if split { bar.unwrap() + 2 } else { r.x + 5 };
        let button = 1 + u16::from(second);
        let press = event(BUTTON, button, 1, (x, r.y + 5));
        let to = (if split { x + 40 } else { x }, r.y + 5);
        let end = vec![event(MOTION, 0, 0, to), event(BUTTON, button, 0, to)];
        if apart {
            receive(&mut scene, vec![press]);
            for _ in 0..count {
                receive(&mut scene, vec![ctrl(S)]);
                show(&mut scene)
            }
            receive(&mut scene, end);
        } else {
            receive(
                &mut scene,
                [vec![ctrl(S); count], vec![press], end].concat(),
            );
        }
        let (rows, share) = &*today.borrow();
        let acted = !rows.get().is_empty() || share.get() != 500 || scene.popup.is_some();
        if acted != (count == 0) {
            wrong.push(format!(
                "split {split}, keys {keys}, second {second}, apart {apart}, {count} days"
            ))
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // A split without a state can get one, or lose it. It has the same place and kind then, so also
    // the same id.
    for from in [false, true] {
        for apart in [false, true] {
            let (with, share) = (State::new(from), State::new(500));
            let (own, state) = (with.clone(), share.clone());
            let mut scene = Scene::new(move |_| {
                let (now, next) = (own.get(), own.clone());
                let parts = (Text::new("a"), Button::new("b", || {}).key(1));
                let split = if now {
                    Split::at(parts, state.binding())
                } else {
                    Split::new(parts)
                };
                Column::new(split).on_command(Command::Save, |_| true, move |_| next.set(!now))
            });
            show(&mut scene);
            let button = scene.id(1).unwrap();
            scene.focus(button).unwrap();
            let at = |x: &i32| scene.tree.bar_at(*x, 9).is_some();
            let x = (0..300).find(at).unwrap() + 2;
            let mut events = vec![
                event(BUTTON, 1, 1, (x, 9)),
                ctrl(S),
                event(MOTION, 0, 0, (x + 40, 9)),
                event(BUTTON, 1, 0, (x + 40, 9)),
            ];
            let before = scene.tree.bounds(button);
            if apart {
                for e in events {
                    receive(&mut scene, vec![e]);
                    show(&mut scene)
                }
            } else {
                events.swap(0, 1);
                receive(&mut scene, events);
                show(&mut scene)
            }
            assert_eq!(with.get(), !from);
            assert_eq!((share.get(), scene.tree.bounds(button)), (500, before))
        }
    }
}
/// Another text beside a menu, a list or a field does not matter, but the state that they belong to
/// does.
#[test]
fn another_text_beside_a_list_or_a_field_loses_no_click() {
    let log = Log::default();
    let rows = State::new(vec![]);
    let (text, other) = (State::new("one".to_owned()), State::new("two".to_owned()));
    let chosen_row = rows.clone();
    let same = Rc::new(Cell::new(true));
    let stays = same.clone();
    let (mut scene, picked) = window(&log, move |_, chosen| {
        let changed = chosen && !stays.get();
        let files = FileTree::new(vec![(7, "one".into())], rows.binding()).grow(0);
        vec![
            Text::new(if chosen { "one chosen" } else { "none" }),
            MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open))).grow(0),
            files,
            TextEditor::new(if changed { &other } else { &text }.binding()).grow(0),
        ]
    });
    show(&mut scene);
    let place = |scene: &Scene, kind| {
        let mut views = scene.controls.views.iter();
        let (id, _) = views
            .find(|(_, v)| v.kind == kind && v.key.is_none())
            .unwrap();
        let r = scene.tree.bounds(*id).unwrap();
        (*id, (r.x + 5, r.y + 5))
    };
    let (_, list) = place(&scene, Kind::List);
    let (field, inside) = place(&scene, Kind::Field);
    let (_, bar) = place(&scene, Kind::MenuItem);
    let row = at(&scene, 1);
    for stays in [true, false] {
        same.set(stays);
        for last in [bar, list, inside] {
            picked.set(vec![]);
            chosen_row.set(vec![]);
            show(&mut scene);
            scene.focus(scene.id(1).unwrap()).unwrap();
            show(&mut scene);
            let events = [&click(row)[..], &[ctrl(S)], &click(last)].concat();
            receive(&mut scene, events);
            assert_eq!(scene.popup.is_some(), last == bar);
            assert_eq!(chosen_row.get() == [7], last == list);
            assert_eq!(scene.focused() == Some(field), last == inside && stays);
            scene.dismiss();
        }
    }
}
/// The bar of a list and a divider are for the one that was seen, at the place where it was.
#[test]
fn a_bar_is_only_pressed_where_it_was() {
    for (other, moves) in [(false, false), (true, false), (false, true)] {
        let log = Log::default();
        let shares = [500, 500, 200].map(State::new);
        let states = shares.clone();
        let (mut scene, picked) = window(&log, move |_, chosen| {
            let now = usize::from(chosen && other);
            let split = Split::at((Text::new("a"), Text::new("b")), states[now].binding());
            vec![split.key(5)]
        });
        show(&mut scene);
        let r = scene.tree.bounds(scene.id(5).unwrap()).unwrap();
        let on = |x: &i32| scene.tree.bar_at(*x, r.y + 5).is_some();
        let x = (r.x..r.x + r.w as i32).find(on).unwrap() + 2;
        let [press, release] = click((x, r.y + 5));
        if moves {
            // The divider goes elsewhere before the next window.
            shares[0].set(200)
        }
        let events = [&click(at(&scene, 1))[..], &[ctrl(S), press]].concat();
        receive(&mut scene, events);
        let held = scene.tree.dragging().is_some();
        assert_eq!(held, !other && !moves, "{other} {moves}");
        assert_eq!(picked.get(), [1]);
        receive(&mut scene, vec![release]);
        assert!(scene.tree.dragging().is_none())
    }
}
/// The button is the one that was seen, and it does what the commands before it led to.
#[test]
fn a_click_after_many_changes_has_what_they_left() {
    let log = Log::default();
    let (count, output) = (State::new(0), log.clone());
    let mut scene = Scene::new(move |_| {
        let (n, next) = (count.get(), count.clone());
        Column::new((
            Button::command(Command::Save).key(1),
            Button::new("Delete", say(&output, &format!("delete {n}"))),
        ))
        .on_command(Command::Save, |_| true, move |_| next.set(n + 1))
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    show(&mut scene);
    let delete = click(button(&scene, "Delete"));
    receive(&mut scene, [&vec![ctrl(S); 3][..], &delete].concat());
    assert_eq!(log.take(), ["delete 3"]);
}
/// Another divider can be there too.
#[test]
fn a_bar_is_not_the_one_that_came_in_its_place() {
    let log = Log::default();
    let shares = [500, 500].map(State::new);
    let states = shares.clone();
    let (mut scene, _) = window(&log, move |_, chosen| {
        let split = |i: usize| {
            let parts = ["a", "b"].map(Text::new);
            Split::at(<(View, View)>::from(parts), states[i].binding())
                .grow(0)
                .key(5 + i as Id)
        };
        let mut all = vec![split(0), split(1)];
        if chosen {
            all.swap(0, 1)
        }
        all
    });
    show(&mut scene);
    let r = scene.tree.bounds(scene.id(5).unwrap()).unwrap();
    let on = |x: &i32| scene.tree.bar_at(*x, r.y + 2).is_some();
    let x = (r.x..r.x + r.w as i32).find(on).unwrap() + 2;
    let [press, _] = click((x, r.y + 2));
    let [_, release] = click((x + 40, r.y + 2));
    let moved = event(MOTION, 0, 0, (x + 40, r.y + 2));
    let file = at(&scene, 1);
    receive(
        &mut scene,
        [&click(file)[..], &[ctrl(S), press, moved, release]].concat(),
    );
    assert_eq!(shares.each_ref().map(State::get), [500, 500]);
}
/// A press is over when the button goes up elsewhere, or when something came between.
#[test]
fn a_press_is_called_off() {
    let log = Log::default();
    let turn = State::new(false);
    let now = turn.clone();
    let (mut scene, picked) = window(&log, move |log, _| {
        let name = if now.get() { "Drop" } else { "Keep" };
        let command = if now.get() {
            Command::Close
        } else {
            Command::Save
        };
        vec![
            Button::new(name, say(log, name)),
            Button::command(command).key(3),
            MenuBar::new(MenuBar::item(name, |m| m.command(Command::Open)).key(4)).grow(0),
            Button::new("Menu", || {})
                .context_menu(|m| m.command(Command::Open))
                .key(6),
        ]
    });
    let begin = |scene: &mut Scene| {
        turn.set(false);
        picked.set(vec![]);
        scene.dismiss();
        show(scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        show(scene);
        log.take();
    };
    begin(&mut scene);
    let (keep, menu, file) = (button(&scene, "Keep"), at(&scene, 6), at(&scene, 1));
    let (save, bar) = (at(&scene, 3), at(&scene, 4));
    let places = [keep, save, bar];
    let nothing = |scene: &Scene, what: &str| {
        assert!(log.take().iter().all(|run| run == "Save "), "{what}");
        assert!(scene.popup.is_none(), "{what}")
    };
    let button = |button, down, at| event(BUTTON, button, down, at);
    for place in places {
        for first in [vec![], [&click(file)[..], &[key(0x65), key(0x29)]].concat()] {
            // The menu key makes another window, and Escape closes the menu.
            let start = |scene: &mut Scene, more: Vec<LocalInput>| {
                begin(scene);
                let press = button(1, 1, place);
                receive(scene, [first.clone(), vec![press], more].concat());
                assert!(log.take().is_empty())
            };
            start(&mut scene, vec![button(1, 0, menu)]);
            nothing(&scene, "elsewhere");
            // It does not look pressed any more.
            assert!(scene.tree.release(place.0, place.1).is_none());
            // The first release went to another window.
            start(&mut scene, vec![button(1, 1, (900, 900))]);
            receive(&mut scene, vec![button(1, 0, place)]);
            nothing(&scene, "a press beside it");
            start(&mut scene, vec![]);
            show(&mut scene);
            receive(&mut scene, vec![button(1, 0, menu)]);
            nothing(&scene, "elsewhere after a picture");
            start(&mut scene, vec![key(TAB)]);
            receive(&mut scene, vec![button(1, 0, place)]);
            nothing(&scene, "Tab");
            start(&mut scene, vec![button(2, 1, place), button(1, 0, place)]);
            nothing(&scene, "the other button");
            start(&mut scene, vec![]);
            scene.update(290, 200, 1).unwrap();
            receive(&mut scene, vec![button(1, 0, place)]);
            nothing(&scene, "another size");
            // Something else is there in the picture that comes between.
            start(&mut scene, vec![]);
            show(&mut scene);
            turn.set(true);
            show(&mut scene);
            receive(&mut scene, vec![button(1, 0, place)]);
            // The menu has a key, so it is the same one with another name.
            if place == bar {
                assert!(scene.popup.is_some());
                scene.dismiss()
            }
            nothing(&scene, "another picture");
            start(&mut scene, vec![]);
            receive(&mut scene, vec![button(1, 0, place)]);
            assert!(scene.popup.is_some() || log.take().len() == 1);
        }
    }
    // The pointer may move a little while the button is held, but not to something else.
    let r = scene.tree.bounds(scene.id(6).unwrap()).unwrap();
    let (edge, beside) = ((r.x + 5, r.y), (r.x + 5, r.y - 2));
    for events in [
        vec![button(2, 1, edge), button(2, 0, beside)],
        vec![button(2, 1, menu), button(2, 0, keep)],
        vec![
            button(2, 1, menu),
            button(1, 1, menu),
            button(1, 0, menu),
            button(2, 0, menu),
        ],
    ] {
        begin(&mut scene);
        receive(&mut scene, events);
        nothing(&scene, "the second button")
    }
    begin(&mut scene);
    receive(&mut scene, vec![button(2, 1, menu)]);
    scene.update(290, 200, 1).unwrap();
    receive(&mut scene, vec![button(2, 0, menu)]);
    nothing(&scene, "the second button, and another size");
    for (which, place) in [(1, save), (1, bar), (2, menu)] {
        begin(&mut scene);
        scene.focus(scene.id(6).unwrap()).unwrap();
        receive(&mut scene, vec![button(which, 1, place), key(0x65)]);
        assert!(scene.popup.is_some());
        receive(&mut scene, vec![key(0x29), button(which, 0, place)]);
        nothing(&scene, "a menu");
    }
}
/// Where nothing has the focus, the menu bar takes it, and a tool bar has nothing to work on.
#[test]
fn a_tool_bar_needs_something_that_has_the_focus() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |_, _| {
        vec![
            Button::command(Command::Save).key(3),
            MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(4)).grow(0),
        ]
    });
    show(&mut scene);
    let (save, bar) = (at(&scene, 3), at(&scene, 4));
    receive(&mut scene, click(save).to_vec());
    assert!(log.take().is_empty() && scene.focused().is_none());
    receive(&mut scene, click(bar).to_vec());
    assert!(scene.popup.is_some() && scene.focused() == scene.id(4));
}
/// The commands of a field that is gone do not change its text.
#[test]
fn a_field_that_is_gone_keeps_its_text() {
    let log = Log::default();
    let texts = ["one", "two"].map(|t| State::new(t.to_owned()));
    let (states, turn) = (texts.clone(), State::new(0));
    let now = turn.clone();
    let (mut scene, _) = window(&log, move |_, _| {
        let next = now.clone();
        let field = TextEditor::new(states[now.get()].binding()).key(5).grow(0);
        vec![field.on_command(Command::Close, |_| true, move |_| next.set(1))]
    });
    show(&mut scene);
    let place = at(&scene, 5);
    receive(&mut scene, click(place).to_vec());
    show(&mut scene);
    let events = [ctrl(26), ctrl(4), ctrl(27), ctrl(4), ctrl(27), ctrl(S)];
    receive(&mut scene, events.to_vec());
    assert_eq!(turn.get(), 1);
    assert_eq!(texts.each_ref().map(State::get), ["one", "two"]);

    // Neither do letters go into the next one, also those that are not finished.
    let edit = |index, kind, text: &str| sumi_proto::window::Edit {
        index,
        kind,
        text: text.into(),
    };
    for (kind, changed) in [(COMMIT_TEXT, "one"), (COMMIT_TEXT, "1"), (PREEDIT, "one")] {
        turn.set(0);
        texts[0].set("one".into());
        show(&mut scene);
        receive(&mut scene, click(place).to_vec());
        show(&mut scene);
        receive(&mut scene, vec![ctrl(26)]);
        // The command can change the text too.
        texts[0].set(changed.into());
        let events = [ctrl(S), key(4)];
        let events = events[usize::from(changed == "1")..].to_vec();
        let index = events.len() as u8 - 1;
        scene
            .dispatch_input(events, vec![edit(index, kind, "x")])
            .unwrap();
        assert_eq!(texts.each_ref().map(State::get), [changed, "two"]);
        let field = scene.id(5).unwrap();
        let before = scene.tree.caret_x(field, &scene.env).unwrap();
        scene.tree.cancel_preedit();
        let after = scene.tree.caret_x(field, &scene.env);
        assert_eq!(Some(before), after, "{kind} {changed}");
    }
}
/// The command and the menu are for the element that had the focus at the press.
#[test]
fn a_held_button_is_called_off_when_the_focus_goes_elsewhere() {
    let log = Log::default();
    let (mut scene, _) = window(&log, |_, _| {
        vec![
            MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(8)).grow(0),
            Button::command(Command::Save).key(7),
            TextEditor::new(State::new(String::new()).binding()).key(6),
        ]
    });
    show(&mut scene);
    for (target, moves) in [(7, false), (7, true), (8, false), (8, true)] {
        scene.focus(scene.id(6).unwrap()).unwrap();
        show(&mut scene);
        let mut events = click(at(&scene, target)).to_vec();
        if moves {
            events.insert(1, key(TAB))
        }
        receive(&mut scene, events);
        assert!(scene.focused().is_some());
        assert_eq!(scene.focused() == scene.id(6), !moves);
        assert_eq!(log.take().len(), usize::from(target == 7 && !moves));
        assert_eq!(scene.popup.is_some(), target == 8 && !moves);
        scene.dismiss();
    }
}
/// A field can leave its letters to the app. Then each letter needs what the key before it left.
#[test]
fn a_letter_for_the_app_comes_after_the_key_before_it() {
    for (events, expected) in [
        (vec![key(0x2a), key(4)], "aa"),
        (vec![key(4), key(4)], "abaa"),
        (vec![key(4), key(0x2a), key(4), key(4)], "abaa"),
    ] {
        let text = State::new("ab".to_owned());
        let value = text.clone();
        let mut scene = Scene::new(move |_| {
            let (before, next) = (value.get(), value.clone());
            let field = TextEditor::new(value.binding()).key(1);
            field.on_text(move |more| next.set(before.clone() + more))
        });
        show(&mut scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        receive(&mut scene, vec![key(0x4d)]);
        show(&mut scene);
        let letters = events.iter().enumerate().filter(|(_, e)| e.code == 4);
        let edits = letters.map(|(i, _)| typed(i as u8, COMMIT_TEXT, "a"));
        let edits = edits.collect();
        scene.dispatch_input(events, edits).unwrap();
        assert_eq!(text.get(), expected);
    }
}
/// The app can select a row itself, such as the folder that it has just made. The arrows go on from
/// what is marked, whoever marked it.
#[test]
fn the_arrows_go_on_from_what_the_app_has_selected() {
    const UP: u16 = 0x52;
    for (app, down, up) in [
        (vec![4], 5, 3),
        (vec![5], 1, 4),
        // From the first of several, unless one of them is where the person is.
        (vec![5, 3], 4, 2),
        (vec![2, 4], 3, 1),
        // Without a mark they go on from where the person is, and so if the app marks nothing that
        // is in the list.
        (vec![], 3, 1),
        (vec![99], 3, 1),
    ] {
        for (arrow, expected) in [(DOWN, down), (UP, up)] {
            for batch in [false, true] {
                let picked = State::new(vec![]);
                let (state, next) = (picked.clone(), app.clone());
                let mut scene = Scene::new(move |_| {
                    let files = (1..=5).map(|i| (i, format!("File {i}"))).collect();
                    let (save, next) = (state.clone(), next.clone());
                    let list = FileTree::new(files, state.binding()).key(1);
                    list.on_command(Command::Save, |_| true, move |_| save.set(next.clone()))
                });
                show(&mut scene);
                let list = scene.id(1).unwrap();
                scene.focus(list).unwrap();
                // The person is at row 2.
                let events = vec![key(DOWN), key(DOWN), ctrl(S), key(arrow)];
                if batch {
                    receive(&mut scene, events);
                } else {
                    for e in events {
                        receive(&mut scene, vec![e]);
                        show(&mut scene)
                    }
                }
                assert_eq!(picked.get(), [expected], "{app:?} {arrow:#x} {batch}");
                assert_eq!(scene.tree.chosen(list), Some(expected))
            }
        }
    }
}
/// A field for a name can get one from anywhere. That never ends the app, and the app never gets back
/// less than it gave.
#[test]
fn a_field_keeps_what_it_cannot_show() {
    let long = "x".repeat(5_000);
    let odd = "é\n".repeat(200);
    for (text, typed_on) in [
        ("a\nb\0", Some("a\nb\0oo")),
        ("a\u{202e}b", Some("a\u{202e}boo")),
        (&odd, Some(&*(odd.clone() + "oo"))),
        // These are shown cut, so they stay as they are.
        (&long, None),
        (&"\n".repeat(4_000), None),
    ] {
        for (batch, own) in [(false, false), (true, false), (false, true), (true, true)] {
            let value = State::new("old".to_owned());
            let (state, next) = (value.clone(), text.to_owned());
            let mut scene = Scene::new(move |_| {
                let (save, next) = (state.clone(), next.clone());
                let (letters, before) = (state.clone(), state.get());
                let field = TextEditor::new(state.binding()).key(1).on_command(
                    Command::Save,
                    |_| true,
                    move |_| save.set(next.clone()),
                );
                if own {
                    field.on_text(move |more| letters.set(before.clone() + more))
                } else {
                    field
                }
            });
            show(&mut scene);
            scene.focus(scene.id(1).unwrap()).unwrap();
            let events = [
                ctrl(S),
                key(4),
                key(4),
                key(4),
                key(0x2a),
                key(0x4a),
                key(0x4c),
            ];
            // The last two would take the first letter.
            let events = &events[..if typed_on.is_some() { 5 } else { 7 }];
            let edit = |i| match i {
                1..=2 => Some((COMMIT_TEXT, "o")),
                3 => Some((PREEDIT, "n")),
                _ => None,
            };
            let mut edits = Vec::from_iter((0..events.len()).filter_map(edit));
            if batch {
                let edits = edits.iter().zip(1..).map(|(e, i)| typed(i, e.0, e.1));
                scene
                    .dispatch_input(events.to_vec(), edits.collect())
                    .unwrap()
            } else {
                for (i, e) in events.iter().enumerate() {
                    let edit = edit(i).map(|_| edits.remove(0));
                    let edit = edit.map(|e| typed(0, e.0, e.1));
                    scene
                        .dispatch_input(vec![e.clone()], Vec::from_iter(edit))
                        .unwrap();
                    show(&mut scene)
                }
            }
            show(&mut scene);
            // Backspace took one of three, or the letters that were not there.
            let expected = typed_on.map(|text| text.strip_suffix('o').unwrap());
            assert_eq!(value.get(), expected.unwrap_or(text), "{own}");

            scene.invoke(Command::SelectAll).unwrap();
            assert_eq!(scene.selection(scene.id(1).unwrap()), Some(&*value.get()));
            assert!(scene.keyboard_menu());
            let rows = scene.menu_rows();
            let on = |label| rows.iter().find(|row| row.label == label).unwrap().enabled;
            assert!(on("Copy"));
            // A field does not take a line break back.
            let cuts = typed_on.is_some() && !text.contains(char::is_control);
            assert_eq!(on("Cut"), cuts);
            scene.dismiss();
            // The clipboard of the desktop asks here.
            assert!(Responder::new(&scene, false, false).is_some());
            assert_eq!(Responder::new(&scene, false, true).is_some(), cuts);
            let pastes = Responder::new(&scene, true, false).is_some();
            assert_eq!(pastes, typed_on.is_some());
            let window = semantics::Surface {
                session: 1,
                generation: 1,
                window: 1,
            };
            let said = scene.describe(window).unwrap();
            let field = said.nodes.iter().find(|n| n.role == semantics::Role::Field);
            let states = field.unwrap().states & semantics::state::READ_ONLY;
            assert_eq!(states != 0, typed_on.is_none());

            // With another text it is as any other field.
            value.set("new".into());
            show(&mut scene);
            scene.commit_text("!");
            assert_eq!(value.get(), "new!")
        }
    }
}
/// A line break cannot be pasted into a field, so it is not cut out of one either.
#[test]
fn what_a_field_cannot_take_back_is_not_cut() {
    for (text, may) in [("one", true), ("on\ne", false), ("on\u{202e}e", true)] {
        let value = State::new(text.to_owned());
        let field = value.clone();
        let mut scene = Scene::new(move |_| {
            TextEditor::new(field.binding())
                .key(1)
                .context_menu(|m| m.command(Command::Cut).command(Command::Copy))
        });
        show(&mut scene);
        scene.focus(scene.id(1).unwrap()).unwrap();
        scene.invoke(Command::SelectAll).unwrap();
        assert!(scene.keyboard_menu());
        let on: Vec<_> = scene.menu_rows().iter().map(|row| row.enabled).collect();
        assert_eq!(on, [may, true], "{text:?}");
        scene.dismiss();
        assert_eq!(Responder::new(&scene, false, true).is_some(), may);
        assert!(Responder::new(&scene, false, false).is_some());
        assert_eq!(scene.invoke(Command::Cut).is_ok(), may);
        assert_eq!(value.get(), if may { "" } else { text });
        if may {
            show(&mut scene);
            scene.invoke(Command::Paste).unwrap();
            assert_eq!(value.get(), text)
        }
    }
}
/// A window of its own for each letter would be much work.
#[test]
fn typing_builds_no_window_before_the_next_picture() {
    let (text, builds) = (State::new(String::new()), Rc::new(Cell::new(0)));
    let (value, count) = (text.clone(), builds.clone());
    let mut scene = Scene::new(move |_| {
        count.set(count.get() + 1);
        Column::new((
            Text::new(value.get()),
            TextEditor::new(value.binding()).key(1),
        ))
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    show(&mut scene);
    let before = builds.get();
    let typed = |index| sumi_proto::window::Edit {
        index,
        kind: COMMIT_TEXT,
        text: "a".into(),
    };
    let mut events = vec![key(4); 8];
    events.extend([0x50, 0x2a, 0x4a, 0x4c, 0x4d].map(key));
    scene
        .dispatch_input(events, (0..8).map(typed).collect())
        .unwrap();
    assert_eq!(text.get(), "aaaaaa");
    assert_eq!(builds.get(), before);
    show(&mut scene);
    assert_eq!(builds.get(), before + 1);
}
/// The keys of a few rows.
struct Numbers(Vec<Id>);
impl Rows for Numbers {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn version(&self) -> crate::table::Version {
        crate::table::Version::new()
    }
    fn key(&self, at: usize) -> Id {
        self.0[at]
    }
    fn row(&self, at: usize) -> crate::table::RowData {
        crate::table::RowData::default().cell(1, format!("Row {}", self.0[at]))
    }
}
/// What the app in the random test keeps.
struct Shop {
    turn: State<u64>,
    texts: [State<String>; 3],
    rows: RefCell<[State<Vec<Id>>; 2]>,
    share: RefCell<State<u16>>,
    /// Of the table.
    picked: RefCell<State<Picked>>,
    by: State<Option<Sort>>,
    /// How often it has made new ones of these.
    renewed: Cell<u32>,
    /// The rows that the table was last made with.
    table: RefCell<Vec<Id>>,
    backup: State<bool>,
    at: State<Option<i32>>,
    log: Log,
}
impl Shop {
    fn new(start: u64) -> Rc<Self> {
        Rc::new(Self {
            turn: State::new(start),
            texts: ["some words", "", ""].map(|text| State::new(text.to_owned())),
            rows: [vec![2], vec![]].map(State::new).into(),
            share: State::new(500).into(),
            picked: State::new(Picked::default()).into(),
            by: State::new(None),
            renewed: Cell::new(0),
            table: RefCell::default(),
            backup: State::new(false),
            at: State::new(None),
            log: Log::default(),
        })
    }
    fn rows(&self) -> [Vec<Id>; 2] {
        self.rows.borrow().each_ref().map(State::get)
    }
    fn say(&self) -> String {
        let texts = self.texts.each_ref().map(State::get);
        let rows = self.rows();
        let more = (self.share.borrow().get(), self.backup.get(), self.at.get());
        let table = (self.picked.borrow().get(), self.by.get());
        format!("{} {texts:?} {rows:?} {more:?} {table:?}", self.turn.get())
    }
    /// One window never changes, in one only a status text does, and in the others elements come and
    /// go, with keys and without. All handlers hold what the app had when their window was made.
    /// Some apps make new states for the lists and the divider with each change.
    fn scene(self: &Rc<Self>, seed: u64) -> Scene {
        let shop = self.clone();
        Scene::new(move |_| {
            let (turn, held) = (shop.turn.get(), shop.say());
            let now = if seed % 4 < 2 { 0 } else { turn % 5 };
            let mut dice = Dice((seed * 8 + now + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let act = |what: String| {
                let (shop, held) = (shop.clone(), held.clone());
                move || {
                    shop.log.borrow_mut().push(format!("{what}: {held}"));
                    if seed.is_multiple_of(5) {
                        shop.rows.replace([vec![], vec![]].map(State::new));
                        shop.share.replace(State::new(500));
                        shop.picked.replace(State::new(Picked::default()));
                        shop.renewed.set(shop.renewed.get() + 1)
                    }
                    shop.turn.set(turn + 1)
                }
            };
            let keys = seed.is_multiple_of(3);
            let maybe = |v: View, key| if keys { v.key(key) } else { v };
            let copy = |v: View, what: &str| {
                let copy = act(format!("Copy {what}"));
                v.context_menu(|m| m.command(Command::Copy)).on_command(
                    Command::Copy,
                    |_| true,
                    move |_| copy(),
                )
            };
            let mut all = vec![];
            for i in 0..13 {
                if now > 0 && dice.below(3) == 0 {
                    continue;
                }
                let part = match i {
                    0 => {
                        let shown = if seed.is_multiple_of(4) { 0 } else { turn };
                        Text::new(format!("{shown} done")).grow(0)
                    }
                    1 => Row::new((
                        maybe(Button::command(Command::Save), 1),
                        maybe(Button::command(Command::Close), 2),
                    )),
                    2 | 3 => {
                        let what = ["Keep", "Drop"][i - 2];
                        let order = dice.below(2);
                        let button = copy(Button::new(what, act(what.into())), what);
                        let beside = match dice.below(3) {
                            0 => Drawing::new("Photo", |_, _| {}),
                            1 => Progress::new(order as u8 * 20),
                            _ => Text::new(format!("Order {order}")),
                        };
                        let mut row = vec![maybe(button, 1 + order as Id), beside];
                        if dice.below(3) == 0 {
                            row.reverse()
                        }
                        Row::new(row)
                    }
                    4 => Checkbox::new("Backup", shop.backup.binding()),
                    5 => {
                        let (text, before) = (shop.texts[0].clone(), shop.texts[0].get());
                        let field = TextEditor::new(text.binding())
                            .context_menu(|m| m.command(Command::Cut).command(Command::SelectAll));
                        // Some apps want the letters themselves.
                        if seed % 7 < 3 {
                            field.on_text(move |more| text.set(before.clone() + more))
                        } else {
                            field
                        }
                    }
                    // An app opens a part to type on in it.
                    6 if now % 2 == 1 => {
                        TextEditor::new(shop.texts[1].binding()).autofocus(dice.below(2) == 0)
                    }
                    7 => {
                        let (text, note) = (shop.texts[2].clone(), shop.texts[2].get());
                        let (at, point) = (shop.at.clone(), shop.clone());
                        let note = Drawing::new("Note", |_, _| {})
                            .on_text(move |more| text.set(note.clone() + more))
                            .on_point(move |x, y| {
                                point.log.borrow_mut().push(format!("Note {x} {y}"))
                            })
                            .on_context_point(move |x, _| at.set(Some(x)));
                        let chosen = shop.at.get().is_some();
                        let copy = act("Copy Note".into());
                        note.context_menu(|m| m.command(Command::Copy)).on_command(
                            Command::Copy,
                            move |_| chosen,
                            move |_| copy(),
                        )
                    }
                    8 | 9 => {
                        let state = shop.rows.borrow()[(i - 8 + dice.below(2)) % 2].binding();
                        let from = 1 + dice.below(2) as Id;
                        let rows = (from..from + 3).map(|i| (i, format!("File {i}")));
                        let copies = [1, 2, 3, 4].map(|row| act(format!("Copy File {row}")));
                        FileTree::new(rows.collect(), state)
                            .context_menu(|m| m.command(Command::Copy))
                            .on_command(
                                Command::Copy,
                                |row| row.is_some(),
                                move |row| copies[row.unwrap() as usize - 1](),
                            )
                    }
                    10 => {
                        let inside = Button::new("Inside", act("Inside".into()));
                        Split::at((Text::new("a"), inside), shop.share.borrow().binding())
                    }
                    11 => {
                        let rows = (1..=9).map(|i| format!("Row {i}"));
                        let rows = rows.map(|row| Button::new(row.clone(), act(row)));
                        Scroll::new(Vec::from_iter(rows)).grow(1)
                    }
                    12 => {
                        // Rows and columns come, go and change places.
                        let from = 1 + dice.below(3) as Id;
                        let mut rows = Vec::from_iter(from..from + 4);
                        let by = shop.by.get();
                        if by.is_some_and(|by| by.down) != (dice.below(3) == 0) {
                            rows.reverse()
                        }
                        let mut columns = vec![(1, "Name"), (2, "Total")];
                        match dice.below(4) {
                            0 => columns.reverse(),
                            1 => drop(columns.remove(0)),
                            _ => (),
                        }
                        let columns = columns.into_iter().map(|(key, name)| TableColumn {
                            width: 90,
                            sorts: true,
                            ..TableColumn::new(key, name)
                        });
                        shop.table.replace(rows.clone());
                        let picked = shop.picked.borrow().binding();
                        Table::new(columns.collect(), Rc::new(Numbers(rows)), picked)
                            .sorted(shop.by.binding())
                            .context_menu(|m| m.command(Command::Copy))
                            .on_command(Command::Copy, |row| row.is_some(), {
                                let copies =
                                    [1, 2, 3, 4, 5, 6].map(|i| act(format!("Copy File {i}")));
                                move |row| copies[row.unwrap() as usize - 1]()
                            })
                    }
                    _ => continue,
                };
                let part = if i == 11 { part } else { part.grow(0) };
                all.push(maybe(part, 10 + i as Id))
            }
            if now > 0 && dice.below(2) == 0 {
                all.reverse()
            }
            let bar = MenuBar::item("File", |m| m.command(Command::Save).command(Command::Open));
            all.insert(0, MenuBar::new(maybe(bar, 1)).grow(0));
            // With a dialog only what is in it takes input, until that closes it or opens another one
            // beside it.
            let open = match now {
                2 | 4 if seed % 4 >= 2 => 1,
                3 if seed % 4 == 3 => 2,
                _ => 0,
            };
            for (i, answer) in ["OK", "Yes"].into_iter().take(open).enumerate() {
                let (ok, save) = (act(answer.into()), act("Save".into()));
                let name = TextEditor::new(shop.texts[1].binding());
                let name = name.on_command(Command::Save, |_| true, move |_| save());
                let mut inside = vec![maybe(name, 1), maybe(Button::new(answer, ok), 2)];
                if dice.below(2) == 0 {
                    inside.reverse()
                }
                all.push(maybe(Dialog::new(inside).grow(0), 30 + i as Id))
            }
            let mut all = Column::new(all);
            for (command, name) in [
                (Command::Open, "Open"),
                (Command::Save, "Save"),
                (Command::Close, "Close"),
            ] {
                let act = act(name.into());
                let text = (command == Command::Close).then(|| shop.texts[0].clone());
                all = all.on_command(
                    command,
                    |_| true,
                    move |_| {
                        if let Some(text) = &text {
                            text.set("other".into())
                        }
                        act()
                    },
                )
            }
            all
        })
    }
}
/// A few events that belong together, and the text of each.
type Step = Vec<(LocalInput, Option<(u8, &'static str)>)>;

/// The rule in `seen`: what comes in one batch does the same as with a picture after each event. For
/// a press that is so as long as the person would have seen the same element there. If not, only
/// that element may do something, and the first such press of either button is checked for that.
///
/// What this cannot see: `Scene::look` and `Scene::there`, the code under test, also say here what is
/// the same element. If they take two for one, only the tests above with a name for the case notice.
/// Of lists and dividers with a new state this test knows it itself. But two states that are only
/// taken for one if they get the same memory are again left to
/// `a_new_state_is_not_the_one_that_was_seen`, as here that is chance.
#[test]
fn fast_input_does_the_same_as_slow_input() {
    const HIGH: u32 = 700;
    let seeds = std::env::var("KAMI_SEEDS").map_or(200, |seeds| seeds.parse().unwrap());
    // How many clicks were the same, how many came where something else is by now, and how many of
    // those opened a menu or were behind a dialog by now.
    let mut clicks = [0; 4];
    for seed in 1_u64..=seeds {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let start = dice.below(5) as u64;
        let picture = |scene: &mut Scene| {
            assert!(scene.update(300, HIGH, 1).is_ok());
            let mut pixels = vec![0; 300 * HIGH as usize];
            let format = sumi_gfx::Format::Opaque;
            let mut canvas = Canvas::new(&mut pixels, 300, HIGH, 300, 1, format).unwrap();
            scene.paint(&mut canvas, true).unwrap();
            scene.tree.picture_sent();
            scene.tree.picture_ended(true);
            pixels
        };
        let open = || {
            let shop = Shop::new(start);
            let mut scene = shop.scene(seed);
            picture(&mut scene);
            (shop, scene)
        };
        let (_, scene) = open();
        // Points in all that can be pressed.
        let mut places = vec![];
        for (id, v) in &scene.controls.views {
            let r = scene.tree.bounds(*id).unwrap();
            if r.w < 12 || r.h < 12 || matches!(v.kind, Kind::Column | Kind::Row | Kind::Label) {
                continue;
            }
            places.push((r.x + 5, r.y + 5));
            places.push((r.x + r.w as i32 / 2 + 3, r.y + r.h as i32 - 5));
            // The scroll bar of a list or an area.
            places.push((r.x + r.w as i32 - 4, r.y + 8));
            if v.table.is_some() {
                // The name of the other column, and a row between the first and the last.
                places.extend([(r.x + 120, r.y + 5), (r.x + 5, r.y + r.h as i32 / 2)])
            }
        }
        let mut steps: Vec<Step> = vec![];
        for _ in 0..3 + dice.below(8) {
            let plain = |code| vec![(key(code), None)];
            let types = |kind, text| vec![(key(4), Some((kind, text)))];
            let shift = |code| {
                let shift = LocalInput {
                    mods: mods::SHIFT,
                    ..key(code)
                };
                vec![(shift, None)]
            };
            let typing = steps.last().is_some_and(|step: &Step| step[0].1.is_some());
            let most = if typing && dice.below(2) == 0 { 5 } else { 20 };
            let step = match dice.below(most) {
                0 | 1 => vec![(ctrl(dice.one(&[S, 26, 27, 25, 29, 28, 4, 6])), None)],
                2 | 3 => types(COMMIT_TEXT, dice.one(&["a", "b", "oo"])),
                4 => types(PREEDIT, "n"),
                5 | 6 => plain(TAB),
                7 => shift(dice.one(&[TAB, 0x50, 0x4a])),
                8 => plain(dice.one(&[RETURN, SPACE])),
                9 | 10 => {
                    let moves = [DOWN, 0x52, DOWN, 0x52, 0x50, 0x4f, 0x4a, 0x4d, 0x4b, 0x4e];
                    let mods = dice.one(&[0, 0, 0, mods::SHIFT, mods::CTRL]);
                    let code = dice.one(&moves);
                    vec![(LocalInput { mods, ..key(code) }, None)]
                }
                11 => plain(dice.one(&[0x2a, 0x4c, 0x29, 0x65])),
                12 => vec![(event(MOTION, SCROLL, 1, dice.one(&places)), None)],
                n => {
                    let at = dice.one(&places);
                    let button = if n > 16 { 2 } else { 1 };
                    let press = LocalInput {
                        mods: dice.one(&[0, 0, 0, mods::SHIFT, mods::CTRL]),
                        ..event(BUTTON, button, 1, at)
                    };
                    let mut step = vec![(press, None)];
                    if dice.below(4) == 0 {
                        // Something else changes while the button is held.
                        step.push((ctrl(dice.one(&[S, 26])), None))
                    }
                    let mut end = at;
                    if button == 1 && dice.below(4) == 0 {
                        end.0 += 30;
                        step.push((event(MOTION, 0, 0, (at.0 + 9, at.1 + 9)), None));
                        step.push((event(MOTION, 0, 0, end), None))
                    }
                    step.push((event(BUTTON, button, 0, end), None));
                    step
                }
            };
            steps.push(step)
        }
        let send = |scene: &mut Scene, events: &[(LocalInput, Option<(u8, &str)>)]| {
            let edits = events.iter().enumerate();
            let edits = edits.filter_map(|(i, (_, e))| e.map(|e| typed(i as u8, e.0, e.1)));
            let events = events.iter().map(|e| e.0.clone()).collect();
            scene.dispatch_input(events, edits.collect()).unwrap()
        };
        let look = |scene: &Scene, e: &LocalInput| {
            let (x, y) = e.position.filter(|_| e.kind == BUTTON)?;
            let seen = scene.look(x, y);
            let row = seen
                .on
                .as_ref()
                .and_then(|on| scene.tree.row_at(on.id, x, y));
            Some((seen, row))
        };
        let holds = |scene: &Scene, on: &Option<seen::Element>| {
            let v = on.as_ref().map(|on| &scene.controls.views[&on.id]);
            v.is_some_and(|v| v.selected.is_some() || v.share.is_some() || v.table.is_some())
        };
        let still = |shop: &Shop,
                     scene: &Scene,
                     e: &LocalInput,
                     seen: &Option<(seen::Seen, Option<Id>)>| {
            let (Some((now, row)), Some((seen, was))) = (look(scene, e), seen) else {
                return seen.is_none();
            };
            let same = |now: &Option<seen::Element>, seen: &Option<seen::Element>| {
                now.as_ref().map(|e| e.id) == seen.as_ref().map(|e| e.id)
                    && seen.as_ref().is_none_or(|seen| scene.there(seen))
            };
            // What was seen belongs to the first states. This does not ask the code under test.
            let old = shop.renewed.get() > 0;
            !(old && (holds(scene, &now.on) || holds(scene, &now.bar)))
                && (row, now.within) == (*was, seen.within)
                && now.spot == seen.spot
                && now.menu == seen.menu
                && same(&now.on, &seen.on)
                && same(&now.bar, &seen.bar)
        };
        // How many steps have the same at each point, one after the other.
        let (own, mut slow) = open();
        let seen: Vec<Vec<_>> = steps
            .iter()
            .map(|step| step.iter().map(|e| look(&slow, &e.0)).collect())
            .collect();
        let same = steps.iter().zip(&seen).take_while(|(step, seen)| {
            step.iter().zip(*seen).all(|(e, seen)| {
                let same = still(&own, &slow, &e.0, seen);
                send(&mut slow, std::slice::from_ref(e));
                picture(&mut slow);
                same
            })
        });
        let same = same.count();
        let press = |step: &Step| step[0].0.kind == BUTTON;
        clicks[0] += steps[..same].iter().filter(|step| press(step)).count();

        let (one, mut slow) = open();
        for e in steps[..same].iter().flatten() {
            send(&mut slow, std::slice::from_ref(e));
            picture(&mut slow);
        }
        let (two, mut fast) = open();
        send(&mut fast, &steps[..same].concat());
        let done = &steps[..same];
        assert_eq!(*two.log.borrow(), *one.log.borrow(), "{seed}: {done:?}");
        assert_eq!(two.say(), one.say(), "{seed}: {done:?}");
        assert!(picture(&mut fast) == picture(&mut slow), "{seed}: {done:?}");

        let Some(step) = steps.get(same).filter(|step| press(step)) else {
            continue;
        };
        clicks[1] += 1;
        let (shop, mut fast) = open();
        let (seen, row) = seen[same][0].as_ref().unwrap();
        let view = |on: &Option<seen::Element>| Some(&fast.controls.views[&on.as_ref()?.id]);
        let label = view(&seen.on).map(|v| v.label.clone());
        let list = view(&seen.on).and_then(|v| v.selected.as_ref());
        let list = shop
            .rows
            .borrow()
            .each_ref()
            .map(|state| list.is_some_and(|list| list.same(&state.binding())));
        let split = view(&seen.bar).is_some_and(|v| v.share.is_some());
        let table = view(&seen.on).is_some_and(|v| v.table.is_some()) && seen.bar.is_none();
        send(&mut fast, &steps[..=same].concat());
        let ran = shop.log.borrow_mut().split_off(one.log.borrow().len());
        let shortcut = step.iter().any(|e| e.0.kind == KEY);
        // A dialog has opened since, and this is behind it.
        let behind = |on: &seen::Element| {
            slow.controls.views.contains_key(&on.id) && !slow.tree.active(on.id)
        };
        let behind = seen.on.as_ref().is_some_and(behind);
        clicks[3] += usize::from(behind);
        for run in &ran {
            let own = label.as_ref().is_some_and(|label| run.starts_with(label));
            let key = shortcut && (run.starts_with("Save") || run.starts_with("Close"));
            assert!(own && !behind || key, "{seed}: {ran:?} for {label:?}")
        }
        // Only the list, the divider and the element that were seen can have changed.
        let new = shop.renewed.get() > one.renewed.get();
        let first = shop.renewed.get() == 0;
        let is = |name| label.as_deref() == Some(name);
        for (i, now) in shop.rows().iter().enumerate() {
            let before = if new { vec![] } else { one.rows()[i].clone() };
            let chosen = first && list[i] && *now == Vec::from_iter(*row);
            assert!(*now == before || chosen, "{seed}: {now:?} for {label:?}")
        }
        let before = one.picked.borrow().get();
        let before = if new { Picked::default() } else { before };
        let now = shop.picked.borrow().get();
        let chosen = first && table && now.lead == *row;
        // A shortcut can make a new table, and a row that is not in it is not selected any more.
        let there = shop.table.borrow();
        let still = |key: Option<Id>| key.filter(|key| there.contains(key));
        let left = Picked {
            keys: before
                .keys
                .iter()
                .copied()
                .filter(|key| there.contains(key))
                .collect(),
            lead: still(before.lead),
            anchor: still(before.anchor),
        };
        let left = shortcut && now == left;
        assert!(
            now == before || left || chosen,
            "{seed}: {now:?} for {label:?}"
        );
        let sorted = shop.by.get();
        let named = match seen.spot {
            Some(seen::InTable::Column(name)) => sorted.is_some_and(|by| by.column == name),
            _ => false,
        };
        assert!(sorted == one.by.get() || first && named, "{seed}");
        let before = if new { 500 } else { one.share.borrow().get() };
        assert!(
            shop.share.borrow().get() == before || split && first,
            "{seed}"
        );
        assert!(
            shop.backup.get() == one.backup.get() || is("Backup"),
            "{seed}"
        );
        assert!(shop.at.get() == one.at.get() || is("Note"), "{seed}");
        // So is a new menu. Its first command tells what it is for.
        if step[0].0.code == 2 && slow.popup.is_none() && fast.popup.is_some() {
            send(&mut fast, &[(key(RETURN), None)]);
            let of = match row {
                Some(row) => format!("Copy File {row}:"),
                None if is("File") => "Save:".into(),
                None => format!("Copy {}:", label.unwrap()),
            };
            for run in shop.log.borrow().iter().skip(one.log.borrow().len()) {
                assert!(run.starts_with(&of), "{seed}: {run} for {of}");
                clicks[2] += 1
            }
        }
    }
    let least = seeds as usize / 2;
    assert!(clicks[0] > least && clicks[1] > least / 4, "{clicks:?}");
    assert!(clicks[3] > 0, "{clicks:?}")
}
/// What a handler holds is what the input before it left, however fast it came.
#[test]
fn a_handler_has_what_was_typed_just_before() {
    for keys in [false, true] {
        let log = Log::default();
        let (text, on) = (State::new(String::new()), State::new(false));
        let (value, backup, output) = (text.clone(), on.clone(), log.clone());
        let mut scene = Scene::new(move |_| {
            let maybe = |v: View, key| if keys { v.key(key) } else { v };
            let now = format!("save {:?} {}", value.get(), backup.get());
            let (typed, before) = (value.clone(), value.get());
            let pressed = say(&output, &format!("key {before:?}"));
            let field = maybe(TextEditor::new(value.binding()), 1);
            let watched = move |code, _: u16, _: bool| {
                if code == 0x50 {
                    pressed()
                }
                false
            };
            Column::new((
                if keys { field.on_key(watched) } else { field },
                maybe(Checkbox::new("Backup", backup.binding()), 2),
                maybe(Button::new("Save", say(&output, &now)), 3),
                maybe(
                    Drawing::new("Note", |_, _| {}).on_text(move |s| typed.set(before.clone() + s)),
                    4,
                ),
            ))
            .on_command(Command::Save, |_| true, {
                let say = say(&output, &now);
                move |_| say()
            })
        });
        let places: Vec<_> = scene_places(&mut scene);
        let [field, backup, save, note] = places[..] else {
            panic!()
        };
        for (focus, more, expected) in [
            (field, vec![ctrl(S)], "a"),
            (field, vec![key(TAB), key(TAB), key(RETURN)], "a"),
            (field, click(save).to_vec(), "a"),
            (note, vec![key(4), ctrl(S)], "aa"),
            (note, click(save).to_vec(), "a"),
        ] {
            text.set(String::new());
            show(&mut scene);
            receive(&mut scene, click(focus).to_vec());
            show(&mut scene);
            let edits = (0..expected.len() as u8).map(|i| typed(i, COMMIT_TEXT, "a"));
            scene
                .dispatch_input([vec![key(4)], more].concat(), edits.collect())
                .unwrap();
            assert_eq!(log.take(), [format!("save {expected:?} false")], "{keys}");
        }
        text.set(String::new());
        show(&mut scene);
        receive(&mut scene, click(field).to_vec());
        show(&mut scene);
        let edits = vec![typed(0, COMMIT_TEXT, "a")];
        scene
            .dispatch_input(vec![key(4), key(0x50)], edits)
            .unwrap();
        let expected = keys.then_some("key \"a\"");
        assert_eq!(log.take(), Vec::from_iter(expected));
        show(&mut scene);
        receive(&mut scene, [click(backup), click(save)].concat());
        assert_eq!(log.take(), ["save \"a\" true"], "{keys}");
    }
}
fn typed(index: u8, kind: u8, text: &str) -> sumi_proto::window::Edit {
    sumi_proto::window::Edit {
        index,
        kind,
        text: text.into(),
    }
}
/// Where the elements in the root view are, from the first to the last.
fn scene_places(scene: &mut Scene) -> Vec<(i32, i32)> {
    show(scene);
    let views = scene.controls.views.keys().filter_map(|id| {
        let r = scene.tree.bounds(*id)?;
        (r.w < 300 || r.h < 150).then_some((r.x + 5, r.y + 5))
    });
    let mut all: Vec<_> = views.collect();
    all.sort_by_key(|at| at.1);
    all
}
/// The click with the other button selects what is there, and the menu is for that.
#[test]
fn a_menu_is_for_what_its_own_click_selected() {
    let log = Log::default();
    let (at, output) = (State::new(None), log.clone());
    let mut scene = Scene::new(move |_| {
        let (now, point) = (at.get(), at.clone());
        let copy = say(&output, &format!("copy {now:?}"));
        let picture = Drawing::new("Picture", |_, _| {})
            .on_context_point(move |x, _| point.set(Some(x)))
            .context_menu(|m| m.command(Command::Copy))
            .on_command(Command::Copy, move |_| now.is_some(), move |_| copy());
        Column::new(picture)
    });
    show(&mut scene);
    for apart in [true, false] {
        for x in [10, 40, 70] {
            let events = [1, 0].map(|down| event(BUTTON, 2, down, (x, 20)));
            for event in events {
                receive(&mut scene, vec![event]);
                if apart {
                    show(&mut scene)
                }
            }
            assert!(scene.menu_rows()[0].enabled, "{x}");
            receive(&mut scene, vec![key(RETURN)]);
            assert_eq!(log.take(), [format!("copy Some({x})")]);
            show(&mut scene);
        }
    }
}
/// What the app does itself counts at once, too.
#[test]
fn the_app_can_give_the_focus_after_a_command() {
    for times in [1, 2] {
        let texts = ["", ""].map(|text| State::new(text.to_owned()));
        let (states, count) = (texts.clone(), State::new(0));
        let turn = count.clone();
        let mut scene = Scene::new(move |_| {
            let (now, next) = (turn.get(), turn.clone());
            Column::new((
                Column::new(TextEditor::new(states[1].binding()).key(2)),
                Text::new(format!("{now}")),
                TextEditor::new(states[0].binding()).autofocus(now > 0),
                Button::new("Plain", || {}).key(3),
            ))
            .context_menu(|m| m.command(Command::Save))
            .on_command(Command::Save, |_| true, move |_| next.set(now + 1))
        });
        show(&mut scene);
        scene.focus(scene.id(3).unwrap()).unwrap();
        show(&mut scene);
        // The commands want the focus in the other field, and then the app wants it here.
        for _ in 0..times {
            scene.invoke(Command::Save).unwrap()
        }
        scene.focus(scene.id(2).unwrap()).unwrap();
        scene.commit_text("x");
        assert_eq!(texts.each_ref().map(State::get), ["", "x"]);
        for _ in 0..times {
            scene.invoke(Command::Save).unwrap()
        }
        assert_eq!(count.get(), 2 * times);
        assert!(scene.keyboard_menu());
    }
}
